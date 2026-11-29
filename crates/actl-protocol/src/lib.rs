//! The daemon's control interface: a Unix socket (0600, default location in [`default_socket`]), one JSON object
//! per line. The MCP server and the CLI reach the device through it; no TCP port is opened.

mod client;
pub mod env;
mod paths;
mod request;
mod response;

#[cfg(test)]
mod tests;

pub use client::*;
pub use paths::*;
pub use request::*;
pub use response::*;
