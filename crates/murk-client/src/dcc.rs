//! DCC transfers as the client sees them: offers waiting for a yes, transfers
//! in flight, and finished ones. Network work runs on tokio tasks that report
//! back over a channel the client drains on every tick.

use murk_core::{Command, Engine, NetworkId};
use murk_dcc::{TcpListener, TcpStream};
use murk_proto::dcc::{DccControl, DccControlKind, DccKind, DccOffer};
use std::collections::{HashMap, VecDeque};
use std::hash::{BuildHasher, Hasher};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;
use tokio::task::AbortHandle;

/// How long we wait for the sender to answer a RESUME before starting over.
pub const RESUME_TIMEOUT: Duration = Duration::from_secs(30);

/// How far back [`Transfer::speed`] looks.
const SPEED_WINDOW: Duration = Duration::from_secs(5);

/// An [`Outgoing::offset`] that can no longer move: the file is on its way.
const STARTED: u64 = u64::MAX;

#[derive(Debug, Clone, PartialEq)]
pub enum State {
    /// Someone offered us a file; waiting for the user.
    Offered,
    /// We offered a file; waiting for the peer to connect.
    Waiting,
    Active,
    Done,
    Failed(String),
    Declined,
}

/// Which side could not be reached when no connection came about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unreachable {
    /// We listened and the peer did not connect.
    Us,
    /// The peer listened and we could not connect.
    Them,
}

/// How long each step of setting up a transfer may take.
#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    /// For the peer to answer our offer or to connect to us.
    pub accept: Duration,
    /// For our connection to the peer.
    pub connect: Duration,
    /// For the sender to answer a RESUME before we start over.
    pub resume: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Timeouts {
            accept: murk_dcc::ACCEPT_TIMEOUT,
            connect: murk_dcc::CONNECT_TIMEOUT,
            resume: RESUME_TIMEOUT,
        }
    }
}

/// What an outgoing transfer's task and a later RESUME need to agree on.
#[derive(Debug, Default)]
struct Outgoing {
    /// Zero until the task is listening, and always for a passive offer.
    port: AtomicU32,
    /// Where to start once the peer connects; moved by an accepted RESUME.
    offset: AtomicU64,
    /// Names a passive offer in the peer's answer and RESUME.
    token: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Transfer {
    pub id: u32,
    pub network: NetworkId,
    pub peer: String,
    pub filename: String,
    pub size: Option<u64>,
    pub done: u64,
    pub state: State,
    pub outgoing: bool,
    /// Where the file is (sending) or will be (receiving, once accepted).
    pub path: Option<PathBuf>,
    /// Bytes per second over the transfer so far.
    pub rate: f64,
    /// Set on a failure for want of a connection, when we know whose side it was.
    pub unreachable: Option<Unreachable>,
    /// The user stopped it. The state is `Failed`, as for any transfer cut short.
    pub cancelled: bool,
    /// Whether the two sides have been connected. A download is `Active` from
    /// the moment it is accepted, which can be minutes earlier.
    pub connected: bool,
    started: Option<Instant>,
    /// Bytes done at recent moments, oldest first.
    samples: VecDeque<(Instant, u64)>,
    offer: Option<DccOffer>,
    /// Where the sender of an offer is known to be.
    known: Vec<IpAddr>,
    sending: Option<Arc<Outgoing>>,
}

impl Transfer {
    pub fn finished(&self) -> bool {
        matches!(self.state, State::Done | State::Failed(_) | State::Declined)
    }

    /// Bytes per second over the last few seconds. Unlike `rate`, it leaves out
    /// the wait for a connection and what an earlier attempt had transferred.
    pub fn speed(&self) -> Option<f64> {
        if self.state != State::Active {
            return None;
        }
        let (&(from, had), &(_, has)) = (self.samples.front()?, self.samples.back()?);
        let secs = from.elapsed().as_secs_f64();
        // Up to now rather than the last sample, so a stall shows. Too short a
        // time would only show how fast the first chunk was read.
        (self.samples.len() > 1 && secs >= 0.2).then(|| (has - had) as f64 / secs)
    }

    /// Seconds until the end at the current speed.
    pub fn seconds_left(&self) -> Option<u64> {
        let speed = self.speed().filter(|s| *s >= 1.0)?;
        Some((self.size?.saturating_sub(self.done) as f64 / speed).ceil() as u64)
    }

    /// Whether accepting the same file again would go on from what this ended
    /// download left. Looks at the disk.
    pub fn resumable(&self) -> bool {
        let Some(path) = self.path.as_ref() else {
            return false;
        };
        !self.outgoing
            && matches!(self.state, State::Failed(_))
            && path
                .file_name()
                .is_some_and(|n| n == self.filename.as_str())
            && resume_from(path, self.size).is_some()
    }

    /// Whether [`Transfers::retry`] applies: a send that failed or was cancelled.
    pub fn can_retry(&self) -> bool {
        self.outgoing && self.path.is_some() && matches!(self.state, State::Failed(_))
    }

    fn sample(&mut self, at: Instant, done: u64) {
        self.samples.push_back((at, done));
        while self.samples.len() > 2 && at.duration_since(self.samples[1].0) >= SPEED_WINDOW {
            self.samples.pop_front();
        }
    }
}

struct Failure {
    text: String,
    unreachable: Option<Unreachable>,
}

impl From<std::io::Error> for Failure {
    fn from(e: std::io::Error) -> Self {
        Failure {
            text: e.to_string(),
            unreachable: None,
        }
    }
}

/// Whether `ip` can only be one machine, wherever it is seen from.
fn is_public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_documentation()
                || a == 0
                || a >= 224
                // Shared by the customers of a provider, and by some VPNs.
                || (a == 100 && b & 0xc0 == 64)
                // Protocol assignments and benchmarks.
                || (a, b, c) == (192, 0, 0)
                || (a == 198 && b & 0xfe == 18))
        }
        IpAddr::V6(ip) => {
            // Only 2000::/3 is given out, and 2001:db8::/32 is for examples.
            let s = ip.segments();
            s[0] & 0xe000 == 0x2000 && (s[0], s[1]) != (0x2001, 0xdb8)
        }
    }
}

/// Whether a caller may be the sender whose offer we answered, going by the
/// addresses `known` of them. A public one settles it, for callers of its own
/// kind: somebody on IRC over IPv6 still calls us over IPv4. Private ones say
/// that the sender is behind NAT, so any public address may be theirs, but
/// another private one belongs to somebody on a network of ours.
fn may_be_sender(caller: IpAddr, known: &[IpAddr]) -> bool {
    let caller = caller.to_canonical();
    let mut known = known.iter().map(|k| k.to_canonical());
    let settles = |k: IpAddr| is_public(k) && k.is_ipv4() == caller.is_ipv4();
    known.clone().any(|k| k == caller) || (is_public(caller) && !known.any(settles))
}

/// Wait on `listener` for the peer we told to connect to it. `known` is where
/// they are, as for [`may_be_sender`]; `None` lets anyone in.
async fn await_peer(
    listener: TcpListener,
    within: Duration,
    known: Option<Vec<IpAddr>>,
) -> Result<TcpStream, Failure> {
    let mut refused = false;
    let admit = |from: SocketAddr| {
        let ok = known.as_ref().is_none_or(|k| may_be_sender(from.ip(), k));
        refused |= !ok;
        ok
    };
    let got = murk_dcc::accept_where(listener, within, admit).await;
    got.map_err(|e| {
        if e.kind() != std::io::ErrorKind::TimedOut {
            return e.into();
        }
        if refused {
            // Somebody did reach us, so that is not what went wrong.
            return Failure {
                text: "the sender did not connect to us: a call came from another address than \
                       the offer's and was refused"
                    .into(),
                unreachable: None,
            };
        }
        Failure {
            text: "nobody connected to us: this machine is probably not reachable from outside"
                .into(),
            unreachable: Some(Unreachable::Us),
        }
    })
}

/// Where running downloads save, by transfer.
type Paths = Arc<Mutex<HashMap<u32, PathBuf>>>;

/// Keeps other downloads off a path for as long as the task writing there
/// lives, which after a cancel can be a moment longer than its transfer.
struct Held {
    paths: Paths,
    id: u32,
}

impl Held {
    /// Choose a path for `name` that no other download has, and hold it. Both
    /// under one lock, so that two downloads cannot choose the same.
    fn fresh(&self, dir: &Path, name: &str) -> PathBuf {
        let mut paths = self.paths.lock().unwrap();
        let taken: Vec<PathBuf> = paths
            .iter()
            .filter(|(id, _)| **id != self.id)
            .map(|(_, p)| p.clone())
            .collect();
        let path = murk_dcc::unique_path_except(dir, name, &taken);
        paths.insert(self.id, path.clone());
        path
    }

    /// Hold `path` itself. False when another download has it.
    fn exactly(&self, path: &Path) -> bool {
        let mut paths = self.paths.lock().unwrap();
        let free = !paths
            .iter()
            .any(|(id, p)| *id != self.id && murk_dcc::paths_clash(p, path));
        if free {
            paths.insert(self.id, path.to_path_buf());
        }
        free
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.paths.lock().unwrap().remove(&self.id);
    }
}

async fn reach_peer(addr: SocketAddr, within: Duration) -> Result<TcpStream, Failure> {
    murk_dcc::connect(addr, within).await.map_err(|e| Failure {
        text: format!("could not connect to them at {addr}: {e}"),
        unreachable: Some(Unreachable::Them),
    })
}

enum Update {
    Active,
    /// The two sides are connected, and the transfer starts from this byte.
    Connected(u64, Instant),
    Progress(u64, Instant),
    Done(u64),
    Failed(Failure),
    /// A resume was agreed; progress starts from here.
    Resumed(u64),
    /// The resume fell through and the download restarted at a new path.
    Restarted(PathBuf),
}

/// A RESUME we sent, waiting for the sender's ACCEPT.
struct PendingResume {
    network: NetworkId,
    peer: String,
    port: u16,
    token: Option<String>,
    reply: oneshot::Sender<u64>,
}

pub struct Transfers {
    pub list: Vec<Transfer>,
    next: u32,
    tx: mpsc::Sender<(u32, Update)>,
    rx: mpsc::Receiver<(u32, Update)>,
    resumes: HashMap<u32, PendingResume>,
    /// Passive offers of ours that wait to hear where to connect.
    answers: HashMap<u32, oneshot::Sender<SocketAddr>>,
    running: HashMap<u32, AbortHandle>,
    saving: Paths,
    /// Bumped on any change, so views can skip identical redraws.
    pub rev: u64,
    /// Offer our files passively: the peer listens and we connect to them. For
    /// when this machine cannot be reached from outside. Not every client
    /// understands such offers.
    pub passive: bool,
    /// Used by transfers that start from now on.
    pub timeouts: Timeouts,
}

impl Default for Transfers {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Transfers {
            list: Vec::new(),
            next: 1,
            tx,
            rx,
            resumes: HashMap::new(),
            answers: HashMap::new(),
            running: HashMap::new(),
            saving: Paths::default(),
            rev: 0,
            passive: false,
            timeouts: Timeouts::default(),
        }
    }
}

pub fn human_size(n: u64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < units.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", units[u])
    }
}

fn ctcp_dcc(engine: &Engine, network: NetworkId, nick: &str, body: &str) {
    engine.send(
        network,
        Command::Raw(format!("PRIVMSG {nick} :\x01DCC {body}\x01")),
    );
}

/// Where an offered download can pick up. Only our own `.part` from an
/// earlier attempt qualifies: a shorter file under the final name may be an
/// unrelated file of the user's, and appending to it would destroy it. Only a
/// known size makes "shorter" meaningful, and a final file alongside a
/// partial is ambiguous, so neither case resumes. The bool is always false
/// now and kept so callers need not change shape.
fn resume_point(whole: Option<u64>, part: Option<u64>, size: Option<u64>) -> Option<(u64, bool)> {
    let size = size.filter(|&s| s > 0)?;
    let usable = |n: u64| n > 0 && n < size;
    match (whole, part) {
        (None, Some(p)) if usable(p) => Some((p, false)),
        _ => None,
    }
}

/// [`resume_point`] for a download to `whole`, from what is on the disk. Links
/// are not followed: a partial that is one is not ours, and a final name that
/// is one is taken.
fn resume_from(whole: &Path, size: Option<u64>) -> Option<(u64, bool)> {
    let whole_len = match std::fs::symlink_metadata(whole) {
        Ok(m) => Some(m.len()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return None,
    };
    let part = std::fs::symlink_metadata(murk_dcc::part_path(whole)).ok()?;
    resume_point(whole_len, part.is_file().then_some(part.len()), size)
}

/// The name an offered file is saved under. Not one ending in `.part`: once
/// received it would pass for our partial of another file, and the next offer
/// of that file would write into it.
fn saved_name(offered: &str) -> String {
    let name = murk_proto::dcc::safe_filename(offered);
    // Windows drops these from the end of a name.
    let name = name.trim_end_matches(['.', ' ']);
    let stem = name.len().saturating_sub(".part".len());
    match name.get(stem..) {
        Some(end) if end.eq_ignore_ascii_case(".part") => {
            format!("{}_{}", &name[..stem], &end[1..])
        }
        _ => name.to_string(),
    }
}

/// Whether a RESUME or ACCEPT names this transfer: by token when passive
/// (port 0), otherwise by port.
fn control_matches(c: &DccControl, port: u16, token: Option<&str>) -> bool {
    if c.port == 0 {
        c.token.is_some() && c.token.as_deref() == token
    } else {
        c.port == port
    }
}

impl Transfers {
    fn push(&mut self, t: Transfer) -> u32 {
        self.rev += 1;
        self.list.push(t);
        self.list.last().unwrap().id
    }

    fn reporter(&self, id: u32) -> murk_dcc::Progress {
        let tx = self.tx.clone();
        let last = std::sync::Mutex::new(Instant::now() - Duration::from_secs(1));
        Box::new(move |n| {
            // A progress report per chunk would flood the UI; four a second is plenty.
            let mut l = last.lock().unwrap();
            if l.elapsed() >= Duration::from_millis(250) {
                *l = Instant::now();
                let _ = tx.send((id, Update::Progress(n, Instant::now())));
            }
        })
    }

    /// Run a transfer to its end, or until it is cancelled: dropping `work`
    /// closes the sockets and files it holds.
    fn run(&mut self, id: u32, work: impl Future<Output = Result<u64, Failure>> + Send + 'static) {
        let tx = self.tx.clone();
        let task = tokio::spawn(async move {
            let end = match work.await {
                Ok(n) => Update::Done(n),
                Err(e) => Update::Failed(e),
            };
            let _ = tx.send((id, end));
        });
        self.running.insert(id, task.abort_handle());
    }

    /// A token for a passive offer. Random, because whoever knows it and holds
    /// the peer's nick can answer.
    fn token(&self) -> String {
        loop {
            // Some clients read tokens as a positive 32-bit number.
            let random = std::hash::RandomState::new().build_hasher().finish();
            let token = (random as u32 >> 1).to_string();
            let used = |t: &Transfer| {
                t.sending
                    .as_ref()
                    .is_some_and(|s| s.token.as_ref() == Some(&token))
            };
            if !self.list.iter().any(used) {
                return token;
            }
        }
    }

    /// If `offer` answers a passive offer of ours, connect to where it says and
    /// return a line for the user.
    fn answered(&mut self, network: NetworkId, from: &str, offer: &DccOffer) -> Option<String> {
        // With port 0 it is a passive offer of their own, whatever its token.
        let token = offer.token.as_ref().filter(|_| offer.port != 0)?;
        let t = self.list.iter().find(|t| {
            t.network == network
                && t.peer.eq_ignore_ascii_case(from)
                && t.sending
                    .as_ref()
                    .is_some_and(|s| s.token.as_ref() == Some(token))
        })?;
        let addr = SocketAddr::new(offer.ip, offer.port);
        let taken = self
            .answers
            .remove(&t.id)
            .is_some_and(|reply| reply.send(addr).is_ok());
        Some(if taken {
            format!("{from} accepted {}", t.filename)
        } else {
            format!(
                "Ignored an answer from {from}: the offer of {} is no longer open",
                t.filename
            )
        })
    }

    /// Record an incoming offer. Returns its id, or a line for the user when
    /// there is nothing to accept: the offer cannot be used, or it is the
    /// peer's answer to a passive offer of ours, which starts that transfer.
    pub fn offered(
        &mut self,
        network: NetworkId,
        from: &str,
        offer: DccOffer,
    ) -> Result<u32, String> {
        self.offered_from(network, from, None, offer)
    }

    /// Like [`Transfers::offered`], with the sender's IRC host, alone or as
    /// `user@host`. When that is an address, it helps to tell the sender of a
    /// passive offer from a stranger who connects first.
    pub fn offered_from(
        &mut self,
        network: NetworkId,
        from: &str,
        host: Option<&str>,
        offer: DccOffer,
    ) -> Result<u32, String> {
        if offer.kind == DccKind::Chat {
            return Err(format!(
                "{from} offered a DCC chat, which Murk does not support yet"
            ));
        }
        if let Some(line) = self.answered(network, from, &offer) {
            return Err(line);
        }
        let id = self.next;
        self.next += 1;
        let host = host.and_then(|h| h.rsplit('@').next()?.parse().ok());
        Ok(self.push(Transfer {
            id,
            network,
            peer: from.to_string(),
            known: host.into_iter().chain([offer.ip]).collect(),
            filename: saved_name(&offer.filename),
            size: offer.size,
            done: 0,
            state: State::Offered,
            outgoing: false,
            path: None,
            rate: 0.0,
            unreachable: None,
            cancelled: false,
            connected: false,
            started: None,
            samples: VecDeque::new(),
            offer: Some(offer),
            sending: None,
        }))
    }

    /// Accept an offer and start downloading into `dir`. When a shorter copy
    /// of the file is already there, ask the sender to resume.
    pub fn accept(&mut self, id: u32, dir: &Path, engine: &Engine) -> Result<PathBuf, String> {
        let reporter = self.reporter(id);
        let tx = self.tx.clone();
        let t = self
            .list
            .iter_mut()
            .find(|t| t.id == id && t.state == State::Offered)
            .ok_or("No such pending offer")?;
        let offer = t.offer.clone().ok_or("No offer")?;
        // Not before the checks: dropping it would give away the path of a
        // download that already runs.
        let held = Held {
            paths: self.saving.clone(),
            id,
        };
        let dir = dir.to_path_buf();
        let whole = dir.join(&t.filename);
        let part = murk_dcc::part_path(&whole);
        // A path another live transfer is writing must not be resumed into:
        // two writers on one `.part` corrupt it.
        let resume = resume_from(&whole, offer.size).filter(|_| held.exactly(&whole));
        let dest = match resume {
            Some(_) => whole.clone(),
            None => held.fresh(&dir, &t.filename),
        };
        let known = t.known.clone();
        t.path = Some(dest.clone());
        t.state = State::Active;
        t.started = Some(Instant::now());
        let (net, peer, name, size) = (
            t.network,
            t.peer.clone(),
            offer.filename.clone(),
            offer.size,
        );
        let accepted = resume.map(|(position, _)| {
            let (reply, rx) = oneshot::channel();
            self.resumes.insert(
                id,
                PendingResume {
                    network: net,
                    peer: peer.clone(),
                    port: offer.port,
                    token: offer.token.clone(),
                    reply,
                },
            );
            let body = murk_proto::dcc::encode_control(&DccControl {
                kind: DccControlKind::Resume,
                filename: name.clone(),
                port: offer.port,
                position,
                token: offer.token.clone(),
            });
            ctcp_dcc(engine, net, &peer, &body);
            rx
        });
        let engine = engine.clone();
        let local_name = self
            .list
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .filename
            .clone();
        let dest2 = dest.clone();
        let timeouts = self.timeouts;
        self.run(id, async move {
            let _ = tx.send((id, Update::Active));
            let mut dest = dest2;
            let mut offset = 0;
            if let (Some((ours, adopt)), Some(rx)) = (resume, accepted) {
                match tokio::time::timeout(timeouts.resume, rx).await {
                    // Agreeing to byte zero is no resume. It must not cost us
                    // the partial, so it goes the way of no answer.
                    Ok(Ok(pos)) if pos > 0 && pos <= ours => {
                        if adopt {
                            std::fs::rename(&whole, &part)?;
                        }
                        offset = pos;
                        let _ = tx.send((id, Update::Resumed(pos)));
                    }
                    Ok(Ok(pos)) if pos > ours => {
                        return Err(Failure {
                            text: format!(
                                "sender wants to resume at byte {pos}, but only {ours} are here"
                            ),
                            unreachable: None,
                        });
                    }
                    // No ACCEPT: the sender does not resume. Take the whole file
                    // under a fresh name so the partial survives for another try.
                    _ => {
                        dest = held.fresh(&dir, &local_name);
                        let _ = tx.send((id, Update::Restarted(dest.clone())));
                    }
                }
            }
            let stream = if offer.passive() {
                // They cannot listen; we do, and tell them where.
                let (listener, port) = murk_dcc::listen().await?;
                let body = murk_proto::dcc::encode_send(
                    &name,
                    murk_dcc::local_ip(),
                    port,
                    size.unwrap_or(0),
                    offer.token.as_deref(),
                );
                ctcp_dcc(&engine, net, &peer, &body);
                await_peer(listener, timeouts.accept, Some(known)).await?
            } else {
                reach_peer(SocketAddr::new(offer.ip, offer.port), timeouts.connect).await?
            };
            let _ = tx.send((id, Update::Connected(offset, Instant::now())));
            Ok(murk_dcc::receive_on(stream, size, &dest, offset, reporter).await?)
        });
        self.rev += 1;
        Ok(dest)
    }

    pub fn decline(&mut self, id: u32) -> bool {
        match self
            .list
            .iter_mut()
            .find(|t| t.id == id && t.state == State::Offered)
        {
            Some(t) => {
                t.state = State::Declined;
                self.rev += 1;
                true
            }
            None => false,
        }
    }

    /// Stop a waiting or running transfer of either direction and close its
    /// sockets. What a download got so far stays, to resume from. False when
    /// there is nothing to stop; an offer still to be answered is for `decline`.
    pub fn cancel(&mut self, id: u32) -> bool {
        let Some(t) = self
            .list
            .iter_mut()
            .find(|t| t.id == id && matches!(t.state, State::Waiting | State::Active))
        else {
            return false;
        };
        t.state = State::Failed("cancelled".into());
        t.cancelled = true;
        if let Some(task) = self.running.remove(&id) {
            task.abort();
        }
        self.resumes.remove(&id);
        self.answers.remove(&id);
        self.rev += 1;
        true
    }

    /// Take every transfer that has ended off the list. Files stay.
    pub fn clear_finished(&mut self) {
        let before = self.list.len();
        self.list.retain(|t| !t.finished());
        if self.list.len() != before {
            self.rev += 1;
        }
    }

    /// Take one ended transfer off the list. False when it goes on or is not there.
    pub fn remove(&mut self, id: u32) -> bool {
        let before = self.list.len();
        self.list.retain(|t| t.id != id || !t.finished());
        let gone = self.list.len() != before;
        self.rev += gone as u64;
        gone
    }

    /// Offer the file of a failed or cancelled send again, the way `passive`
    /// says now. The new transfer takes the old one's place and has a new id.
    pub fn retry(&mut self, id: u32, engine: &Engine) -> Result<u32, String> {
        let t = self
            .list
            .iter()
            .find(|t| t.id == id && t.can_retry())
            .ok_or("Only a failed send can be offered again")?;
        let (network, peer) = (t.network, t.peer.clone());
        let path = t.path.clone().ok_or("No file")?;
        let new = self.send(network, &peer, path, engine)?;
        self.list.retain(|t| t.id != id);
        Ok(new)
    }

    /// Offer `path` to `nick` and wait for them to connect, or with `passive`
    /// set, to say where we can connect.
    pub fn send(
        &mut self,
        network: NetworkId,
        nick: &str,
        path: PathBuf,
        engine: &Engine,
    ) -> Result<u32, String> {
        let meta = std::fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if !meta.is_file() {
            return Err(format!("{} is not a file", path.display()));
        }
        let size = meta.len();
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "file".into());
        let id = self.next;
        self.next += 1;
        let reporter = self.reporter(id);
        let tx = self.tx.clone();
        let engine = engine.clone();
        let shared = Arc::new(Outgoing {
            token: self.passive.then(|| self.token()),
            ..Default::default()
        });
        let shared2 = shared.clone();
        let (nick2, name2, path2) = (nick.to_string(), name.clone(), path.clone());
        let answer = self.passive.then(|| {
            let (reply, answer) = oneshot::channel();
            self.answers.insert(id, reply);
            answer
        });
        let timeouts = self.timeouts;
        self.run(id, async move {
            let ip = murk_dcc::local_ip();
            let token = shared2.token.as_deref();
            let stream = match answer {
                Some(answer) => {
                    let body = murk_proto::dcc::encode_send(&name2, ip, 0, size, token);
                    ctcp_dcc(&engine, network, &nick2, &body);
                    let Ok(Ok(addr)) = tokio::time::timeout(timeouts.accept, answer).await else {
                        return Err(Failure {
                            text: "they did not answer the offer".into(),
                            unreachable: None,
                        });
                    };
                    reach_peer(addr, timeouts.connect).await?
                }
                None => {
                    let (listener, port) = murk_dcc::listen().await?;
                    // Recorded before the offer goes out, so a RESUME can never beat it.
                    shared2.port.store(port as u32, Ordering::SeqCst);
                    let body = murk_proto::dcc::encode_send(&name2, ip, port, size, token);
                    ctcp_dcc(&engine, network, &nick2, &body);
                    // Nothing says where the peer will call from, so the first
                    // caller gets the file.
                    await_peer(listener, timeouts.accept, None).await?
                }
            };
            let offset = shared2.offset.swap(STARTED, Ordering::SeqCst);
            let _ = tx.send((id, Update::Connected(offset, Instant::now())));
            Ok(murk_dcc::send_stream(stream, &path2, offset, reporter).await?)
        });
        Ok(self.push(Transfer {
            id,
            network,
            peer: nick.to_string(),
            filename: name,
            size: Some(size),
            done: 0,
            state: State::Waiting,
            outgoing: true,
            path: Some(path),
            rate: 0.0,
            unreachable: None,
            cancelled: false,
            connected: false,
            started: Some(Instant::now()),
            samples: VecDeque::new(),
            offer: None,
            known: Vec::new(),
            sending: Some(shared),
        }))
    }

    /// Handle a DCC RESUME (we are sending) or ACCEPT (we asked to resume).
    /// Returns a line for the user when there is something to say.
    pub fn control(
        &mut self,
        network: NetworkId,
        from: &str,
        c: DccControl,
        engine: &Engine,
    ) -> Option<String> {
        match c.kind {
            DccControlKind::Resume => {
                let t = self.list.iter_mut().find(|t| {
                    t.network == network
                        && t.state == State::Waiting
                        && t.peer.eq_ignore_ascii_case(from)
                        && t.sending.as_ref().is_some_and(|s| {
                            let port = s.port.load(Ordering::SeqCst) as u16;
                            s.offset.load(Ordering::SeqCst) != STARTED
                                && control_matches(&c, port, s.token.as_deref())
                        })
                });
                let Some(t) = t else {
                    return Some(format!(
                        "Ignored DCC RESUME from {from} for {}: no matching offer",
                        c.filename
                    ));
                };
                let size = t.size.unwrap_or(0);
                if c.position > size {
                    return Some(format!(
                        "Ignored DCC RESUME from {from}: byte {} is past the end of {}",
                        c.position, t.filename
                    ));
                }
                // The task may have started in the meantime; agreeing then would
                // have the peer append the start of the file to its partial.
                // Nothing but that start changes the offset behind our back.
                let offset = &t.sending.as_ref().unwrap().offset;
                let before = offset.load(Ordering::SeqCst);
                let moved = before != STARTED
                    && offset
                        .compare_exchange(before, c.position, Ordering::SeqCst, Ordering::SeqCst)
                        .is_ok();
                if !moved {
                    return Some(format!(
                        "Ignored DCC RESUME from {from}: {} is already on its way",
                        t.filename
                    ));
                }
                t.done = c.position;
                self.rev += 1;
                let msg = format!(
                    "{from} resumes {} from {}",
                    t.filename,
                    human_size(c.position)
                );
                // Echo their filename and token back verbatim: some clients match on them.
                let body = murk_proto::dcc::encode_control(&DccControl {
                    kind: DccControlKind::Accept,
                    ..c
                });
                ctcp_dcc(engine, network, from, &body);
                Some(msg)
            }
            DccControlKind::Accept => {
                let id = self.resumes.iter().find_map(|(id, p)| {
                    (p.network == network
                        && p.peer.eq_ignore_ascii_case(from)
                        && control_matches(&c, p.port, p.token.as_deref()))
                    .then_some(*id)
                })?;
                let p = self.resumes.remove(&id)?;
                // A closed receiver means the wait already timed out and fell back.
                let _ = p.reply.send(c.position);
                None
            }
        }
    }

    /// Apply queued updates. Returns (id, message) for anything worth telling
    /// the user: finished transfers, and resumes that took or fell through.
    pub fn poll(&mut self) -> Vec<(u32, String)> {
        let mut finished = Vec::new();
        while let Ok((id, u)) = self.rx.try_recv() {
            let Some(t) = self.list.iter_mut().find(|t| t.id == id) else {
                continue;
            };
            // Sent before a cancel took hold. A file that made it is still news.
            if t.cancelled && !matches!(u, Update::Done(_)) {
                continue;
            }
            self.rev += 1;
            match u {
                Update::Active => t.state = State::Active,
                Update::Connected(n, at) => {
                    t.state = State::Active;
                    t.connected = true;
                    t.done = n;
                    t.sample(at, n);
                }
                Update::Progress(n, at) => {
                    t.state = State::Active;
                    t.done = n;
                    t.sample(at, n);
                }
                Update::Resumed(n) => {
                    t.done = n;
                    finished.push((
                        id,
                        format!("Resuming {} from {}", t.filename, human_size(n)),
                    ));
                }
                Update::Restarted(p) => {
                    t.done = 0;
                    finished.push((
                        id,
                        format!(
                            "{} did not agree to resume {}; downloading it whole to {}",
                            t.peer,
                            t.filename,
                            p.display()
                        ),
                    ));
                    t.path = Some(p);
                }
                Update::Done(n) => {
                    t.done = n;
                    t.state = State::Done;
                    t.cancelled = false;
                    let verb = if t.outgoing { "Sent" } else { "Received" };
                    let place = t
                        .path
                        .as_ref()
                        .map(|p| format!(" ({})", p.display()))
                        .unwrap_or_default();
                    finished.push((
                        id,
                        format!(
                            "{verb} {} {} {}{place}",
                            t.filename,
                            if t.outgoing { "to" } else { "from" },
                            t.peer
                        ),
                    ));
                }
                Update::Failed(Failure {
                    text: e,
                    unreachable,
                }) => {
                    t.state = State::Failed(e.clone());
                    t.unreachable = unreachable;
                    finished.push((
                        id,
                        format!("Transfer of {} with {} failed: {e}", t.filename, t.peer),
                    ));
                }
            }
            if t.finished() {
                self.resumes.remove(&id);
                self.answers.remove(&id);
                self.running.remove(&id);
            }
            if let Some(s) = t.started {
                let secs = s.elapsed().as_secs_f64().max(0.001);
                t.rate = t.done as f64 / secs;
            }
        }
        finished
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_point_rules() {
        // Our own partial resumes where it stopped.
        assert_eq!(
            resume_point(None, Some(400), Some(1000)),
            Some((400, false))
        );
        // A short file of the final name is adopted as the partial.
        assert_eq!(resume_point(Some(400), None, Some(1000)), None);
        // Complete, oversized, empty, unknown size, or ambiguous: start fresh.
        assert_eq!(resume_point(Some(1000), None, Some(1000)), None);
        assert_eq!(resume_point(None, Some(1200), Some(1000)), None);
        assert_eq!(resume_point(None, Some(0), Some(1000)), None);
        assert_eq!(resume_point(None, Some(400), None), None);
        assert_eq!(resume_point(None, Some(400), Some(0)), None);
        assert_eq!(resume_point(Some(100), Some(400), Some(1000)), None);
        assert_eq!(resume_point(None, None, Some(1000)), None);
        // Past 4 GiB the offset is still exact; only the acks wrap.
        let big = (5u64 << 30) + 3;
        assert_eq!(
            resume_point(None, Some(big), Some(6 << 30)),
            Some((big, false))
        );
    }

    #[test]
    fn who_may_be_the_sender() {
        for (caller, known, ok) in [
            // A public address settles it, whichever of the two it is.
            ("93.184.216.34", "93.184.216.34", true),
            ("::ffff:93.184.216.34", "93.184.216.34", true),
            ("93.184.216.34", "::ffff:93.184.216.34", true),
            ("93.184.216.35", "93.184.216.34", false),
            ("192.168.1.5", "93.184.216.34", false),
            ("192.168.1.5", "93.184.216.34 192.168.1.5", true),
            ("8.8.8.8", "93.184.216.34 192.168.1.5", false),
            ("2606:4700::1", "2606:4700::1", true),
            ("2606:4700::2", "2606:4700::1", false),
            // An address of the other kind says nothing about where they call from.
            ("8.8.8.8", "2606:4700::1", true),
            ("8.8.8.8", "2606:4700::1 93.184.216.34", false),
            ("192.168.1.5", "2606:4700::1", false),
            // Behind NAT: from outside anyone, from inside only that machine.
            ("192.168.1.5", "192.168.1.5", true),
            ("8.8.8.8", "192.168.1.5", true),
            ("2606:4700::2", "192.168.1.5", true),
            ("192.168.1.6", "192.168.1.5", false),
            ("10.0.0.1", "192.168.1.5", false),
            ("100.64.0.1", "192.168.1.5", false),
            ("169.254.0.1", "192.168.1.5", false),
            ("127.0.0.1", "192.168.1.5", false),
            ("::ffff:127.0.0.1", "192.168.1.5", false),
            ("::1", "192.168.1.5", false),
            ("fd00::1", "192.168.1.5", false),
            ("fe80::1", "192.168.1.5", false),
            ("127.0.0.2", "127.0.0.1", false),
            // Addresses that mean nothing count as private ones.
            ("8.8.8.8", "0.0.0.0", true),
            ("192.168.1.6", "0.0.0.0", false),
            ("8.8.8.8", "255.255.255.255", true),
            ("8.8.8.8", "::", true),
            ("8.8.8.8", "", true),
            ("10.0.0.1", "", false),
        ] {
            let list: Vec<IpAddr> = known
                .split_whitespace()
                .map(|k| k.parse().unwrap())
                .collect();
            let got = may_be_sender(caller.parse().unwrap(), &list);
            assert_eq!(got, ok, "{caller} for {known}");
        }
    }

    #[test]
    fn the_host_counts_when_it_is_an_address() {
        let mut t = Transfers::default();
        let offer = murk_proto::dcc::parse("SEND a.bin 192.168.1.5 0 9 7").unwrap();
        let lan: IpAddr = "192.168.1.5".parse().unwrap();
        let out: IpAddr = "93.184.216.34".parse().unwrap();
        for (host, known) in [
            (None, vec![lan]),
            (Some("user.example.org"), vec![lan]),
            (Some("93.184.216.34"), vec![out, lan]),
            (Some("a@b@93.184.216.34"), vec![out, lan]),
        ] {
            t.offered_from(1, "bob", host, offer.clone()).unwrap();
            assert_eq!(t.list.last().unwrap().known, known, "{host:?}");
        }
    }

    #[test]
    fn saved_names() {
        assert_eq!(saved_name("a.bin"), "a.bin");
        assert_eq!(saved_name("a.bin.part"), "a.bin_part");
        assert_eq!(saved_name("a.PART. "), "a_PART");
        assert_eq!(saved_name("part"), "part");
        assert_eq!(saved_name("añpart"), "añpart");
        // Cutting a long name can bring the ending about.
        let long = format!("{}.part.zip", "x".repeat(195));
        assert_eq!(saved_name(&long), format!("{}_part", "x".repeat(195)));
    }

    #[test]
    fn matching_by_port_or_token() {
        let mut c = murk_proto::dcc::parse_control("RESUME f 5000 10").unwrap();
        assert!(control_matches(&c, 5000, None));
        assert!(!control_matches(&c, 5001, None));
        c = murk_proto::dcc::parse_control("ACCEPT f 0 10 tok").unwrap();
        assert!(control_matches(&c, 0, Some("tok")));
        assert!(!control_matches(&c, 0, Some("other")));
        assert!(!control_matches(&c, 0, None));
        // Port 0 without a token identifies nothing.
        c = murk_proto::dcc::parse_control("ACCEPT f 0 10").unwrap();
        assert!(!control_matches(&c, 0, None));
    }
}
