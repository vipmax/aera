//! `aera-remote`: wire protocol, client connection multiplexer, and headless remote daemon.

pub mod fs_filter;
pub mod protocol;

#[cfg(feature = "client")]
pub mod client;

#[cfg(feature = "server")]
pub mod server;
