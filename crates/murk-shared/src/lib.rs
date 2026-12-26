//! What a graphical Murk client shows, computed from the client state without any UI
//! toolkit, so that every front end groups, folds, counts and ranks the same way.
//!
//! The types serialize to JSON for front ends that hand their state to a script.
//! Nick completion is `App::completions_in`, and alerts are in `App::alerts`: both
//! need state that only the client has.

pub mod actions;
pub mod browse;
pub mod commands;
pub mod compose;
pub mod friends;
pub mod jump;
pub mod list;
pub mod log;
pub mod networks;
pub mod report;
pub mod rows;
pub mod settings;
pub mod text;
pub mod themes;
pub mod transfers;
pub mod upload;

pub use murk_client::{Alert, fold};
