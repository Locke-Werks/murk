//! What a front end can ask for beyond what every one of them gets.

use super::catchup::CatchUp;
use std::time::Duration;

/// Set these before the first network connects. The defaults change nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// Fetch what was said while we were away, from the last logged message on, in
    /// place of the last lines of every channel. Needs the log.
    pub catch_up: Option<CatchUp>,
    /// Tell the server how far we have read, and take over what other devices say.
    pub sync_read: bool,
    /// Count what was missed as unread, also from the log when a conversation opens,
    /// and put messages for us among it into `App::alerts`.
    pub count_missed: bool,
    /// Do not write into a conversation that a message waits or was not sent. The
    /// front end shows `App::outbox` instead, where messages the server refused and
    /// those it may not have received turn up as well.
    pub quiet_outbox: bool,
    /// Keep waiting messages and drafts in the log at any time, for programs that
    /// may be stopped without notice. That includes messages on their way out, which
    /// come back as ones that may have arrived. Messages still waiting when the
    /// program is closed are kept in any case.
    pub keep_unsent: bool,
    /// Keep in the log which conversations are open, for `App::restore`.
    pub open_views: bool,
    /// Lines of a conversation held in memory. Older ones are paged in again.
    pub line_cap: usize,
    /// Stop at a server certificate that is not trusted until somebody decides, see
    /// `App::certificates`, instead of trying again.
    pub hold_untrusted: bool,
    /// How long a message may wait before it is only sent when asked to.
    pub queue_age: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            catch_up: None,
            sync_read: false,
            count_missed: false,
            quiet_outbox: false,
            keep_unsent: false,
            open_views: false,
            line_cap: 5000,
            hold_untrusted: false,
            queue_age: Duration::from_secs(600),
        }
    }
}
