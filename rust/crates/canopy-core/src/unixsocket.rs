//! Unix socket ownership shared by the stage runner and secrets writer.
use std::{
    fs, io,
    os::unix::fs::{PermissionsExt, chown},
    path::Path,
};

pub fn socket_modes(dir: &Path, socket: Option<&Path>, gid: u32) -> io::Result<()> {
    fn set(path: &Path, gid: u32, mode: u32) -> io::Result<()> {
        chown(path, Some(0), Some(gid))?;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
    }
    set(dir, gid, 0o750)?;
    if let Some(socket) = socket {
        set(socket, gid, 0o660)?;
    }
    Ok(())
}
