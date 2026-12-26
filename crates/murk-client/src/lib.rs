//! Client state shared by every Murk frontend: buffers, unread tracking, command
//! dispatch and the input editor. Frontends own only drawing and input mapping.

pub mod app;
pub mod dcc;
pub mod editor;
pub mod emoji;
pub mod fold;
pub mod switcher;

pub use app::{
    Alert, App, Buffer, CatchUp, Delivery, Host, Invite, Network, NotifyLevel, Options, Progress,
    Queued, Reply, ViewRequest,
};
pub use editor::Editor;
