//! `new Date(ms).toLocaleString()` as Bun prints it, which lives in
//! canopy-core's `jsdate.rs` so the server's restored banner reads the one
//! copy too.

pub use canopy_core::jsdate::*;
