//! When the channel list is asked for, and what a search finds in it.

use murk_core::ListedChannel;
use murk_proto::isupport::ISupport;
use murk_shared::browse::{Browser, COMMAND, LEAST_USERS, State, command_for};
use std::time::{Duration, Instant};

const SEC: Duration = Duration::from_secs(1);

fn channel(name: &str, users: u32, topic: &str) -> ListedChannel {
    ListedChannel {
        name: name.into(),
        users,
        topic: topic.into(),
    }
}

fn some() -> Vec<ListedChannel> {
    vec![
        channel("#Linux", 900, "The kernel"),
        channel("#rust", 500, "\x02Rust\x02 on Linux and elsewhere"),
        channel("##c", 2, "a small one"),
    ]
}

fn names(b: &Browser, query: &str, least: u32) -> Vec<String> {
    let found = b.search(1, query, least);
    found.iter().map(|c| c.name.clone()).collect()
}

#[test]
fn a_list_is_asked_for_when_missing_or_old() {
    let mut b = Browser::default();
    let t = Instant::now();
    assert_eq!(b.open(1, t).as_deref(), Some(COMMAND));
    assert_eq!(b.state(1), State::Loading);
    // Opened again while waiting: servers do not like being asked twice.
    assert_eq!(b.open(1, t + SEC), None);
    assert_eq!(b.refresh(1, t + SEC), None);
    b.received(1, some(), t + SEC);
    assert_eq!(b.state(1), State::Ready);

    // Every network has its own.
    assert!(b.open(2, t + SEC).is_some());
    assert!(b.search(2, "", 0).is_empty());

    assert_eq!(b.open(1, t + 601 * SEC), None);
    assert!(b.open(1, t + 602 * SEC).is_some());
    // The old list serves until the new one is there.
    assert_eq!(names(&b, "", 0).len(), 3);
    b.received(1, some(), t + 603 * SEC);
    assert!(b.refresh(1, t + 604 * SEC).is_some());
}

#[test]
fn no_answer_is_a_failure_only_without_a_list() {
    let mut b = Browser::default();
    let t = Instant::now();
    b.open(1, t);
    assert!(!b.poll(t + 19 * SEC));
    assert!(b.poll(t + 20 * SEC));
    assert_eq!(b.state(1), State::Failed);
    // Trying again is possible, and an empty answer is a failure as well.
    assert!(b.open(1, t + 21 * SEC).is_some());
    assert_eq!(b.state(1), State::Loading);
    b.received(1, Vec::new(), t + 22 * SEC);
    assert_eq!(b.state(1), State::Failed);

    b.received(1, some(), t + 23 * SEC);
    assert_eq!(b.state(1), State::Ready);
    b.refresh(1, t + 24 * SEC);
    b.received(1, Vec::new(), t + 25 * SEC);
    assert_eq!((b.state(1), names(&b, "", 0).len()), (State::Ready, 3));
    b.refresh(1, t + 26 * SEC);
    assert!(b.poll(t + 46 * SEC));
    assert_eq!((b.state(1), names(&b, "", 0).len()), (State::Ready, 3));
    // Neither made the list any newer.
    assert!(b.open(1, t + 624 * SEC).is_some());
}

#[test]
fn every_word_must_occur_in_name_or_topic() {
    let mut b = Browser::default();
    b.received(1, some(), Instant::now());
    assert_eq!(names(&b, "", 0), ["#Linux", "#rust", "##c"]);
    assert_eq!(names(&b, " #LINUX ", 0), ["#Linux", "#rust"]);
    assert_eq!(names(&b, "linux rust", 0), ["#rust"]);
    assert_eq!(names(&b, "rust on", 0), ["#rust"], "formatting is ignored");
    assert_eq!(names(&b, "", LEAST_USERS), ["#Linux", "#rust"]);
    assert!(names(&b, "windows", 0).is_empty());
}

#[test]
fn only_servers_that_filter_by_users_are_asked_to() {
    let mut i = ISupport::default();
    assert_eq!(command_for(&i), "/list");
    i.apply(["ELIST=CMNT"]);
    assert_eq!(command_for(&i), "/list");
    i.apply(["ELIST=CMNTU"]);
    assert_eq!(command_for(&i), COMMAND);
    assert_eq!(COMMAND, "/list >2");
}

#[test]
fn the_state_reads_as_on_the_desktop() {
    assert_eq!(State::Loading.text(0, ""), "Fetching the channel list…");
    assert!(State::Failed.text(0, "").contains("try again in a minute"));
    assert_eq!(State::Ready.text(2, " # "), "2 channels");
    assert_eq!(State::Ready.text(1, "#Rust"), "1 channel matching “rust”");
}
