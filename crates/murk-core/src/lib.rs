//! Murk engine: connections, IRCv3 negotiation and tracked state, shared by every frontend.

#[cfg(feature = "sockets")]
mod client_cert;
pub mod config;
pub mod conn;
pub mod engine;
pub mod event;
pub mod history;
pub mod input;
pub mod session;
pub mod state;
pub mod time;

pub use config::{NetworkConfig, Pacing, Sasl, SessionLimit};
#[cfg(feature = "sockets")]
pub use conn::SocketTransport;
pub use conn::{BoxStream, CertificateError, Connecting, Endpoint, Transport};
pub use engine::Engine;
pub use event::{
    Command, ConnState, Event, Line, LineKind, ListedChannel, NetworkId, SignInFailure, Whois,
};
pub use history::{Anchor, HistoryPage, HistoryQuery, Reason, Refusal};
pub use murk_proto as proto;
pub use state::{Channel, Member, NetworkState};

#[cfg(test)]
mod answers_tests;
#[cfg(test)]
mod dial_tests;
#[cfg(test)]
mod link_tests;
#[cfg(test)]
mod refused_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod writer_tests;
