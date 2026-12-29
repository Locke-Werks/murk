//! A chat-only MCP server for one IRC network, and a launcher that runs Claude
//! Code with nothing but its tools.
//!
//! Every message from the channel is untrusted. The limits live in `gate`,
//! which is the only path between the agent and the connection.

pub mod config;
pub mod gate;
pub mod irc;
pub mod launch;
pub mod memory;
pub mod relay;
pub mod secret;
pub mod server;
pub mod social;
pub mod tools;
mod transcript;
pub mod web;
