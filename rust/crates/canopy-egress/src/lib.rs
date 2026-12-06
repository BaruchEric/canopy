//! The coordinator's standalone HTTPS CONNECT egress proxy.

mod allow;
pub mod proxy;

pub use allow::{
    ALLOWED_HOSTS, ConnectRefusal, ConnectTarget, allowed_host, is_public_v4, is_public_v4_addr,
    parse_connect,
};
pub use proxy::{EGRESS_PORT, EgressOptions, EgressProxy, start_egress_proxy};
