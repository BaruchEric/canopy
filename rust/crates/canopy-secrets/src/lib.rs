//! The native secrets writer. Its on-disk files are shared with the Bun service.

pub mod audit;
pub mod config;
pub mod gate;
pub mod pending;
mod proposals;
pub mod service;
pub mod stacks;
pub mod store;
pub mod transport;
pub mod values;

/// OpenSSH parses this option as a list of files even when it is one argv word.
fn known_hosts_option(path: &str) -> String {
    let escaped = path.replace('\\', "\\\\").replace('"', "\\\"");
    format!("UserKnownHostsFile=\"{escaped}\"")
}
