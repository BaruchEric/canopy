//! Startup checks for the stage runner's user, socket and process namespace.
pub use canopy_core::unixsocket::socket_modes;

#[derive(Debug, PartialEq, Eq)]
pub struct Identity {
    pub uid: u32,
    pub gid: u32,
    pub caller_gid: u32,
}

pub fn root_identity(uid: &str, gid: &str, caller_gid: &str) -> Result<Identity, &'static str> {
    fn id(s: &str) -> Option<u32> {
        if s.starts_with('0') || !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        // chown reserves this value to mean "leave ownership unchanged".
        s.parse().ok().filter(|id| *id != u32::MAX)
    }
    let Some((uid, gid)) = id(uid).zip(id(gid)) else {
        return Err(
            "the stage runner runs as root only to drop each stage to CANOPY_STAGE_UID and CANOPY_STAGE_GID, which must be set and not 0",
        );
    };
    let caller_gid = id(caller_gid).ok_or("the stage runner as root needs CANOPY_STAGE_CALLER_GID, the group canopy reaches its socket with, set and not 0")?;
    if caller_gid == gid {
        return Err(
            "CANOPY_STAGE_CALLER_GID must not be the stage user's own group, or a stage could reach the socket",
        );
    }
    Ok(Identity {
        uid,
        gid,
        caller_gid,
    })
}

pub fn own_pid_namespace(status: &str, pid: u32, init: &str) -> bool {
    let field = |key: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(key))
            .map(str::trim)
    };
    pid == 1
        || field("NSpid:").is_some_and(|ids| ids.split_whitespace().count() > 1)
        || (field("PPid:") == Some("1") && matches!(init.trim(), "docker-init" | "tini"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_needs_distinct_stage_and_caller_groups_and_usable_ids() {
        assert_eq!(
            root_identity("1000", "1001", "1002").unwrap(),
            Identity {
                uid: 1000,
                gid: 1001,
                caller_gid: 1002
            }
        );
        for bad in ["", "0", "01", "+1", "2.5", "4294967295", "4294967296"] {
            assert!(root_identity(bad, "1001", "1002").is_err());
        }
        assert!(
            root_identity("1000", "1001", "1001")
                .unwrap_err()
                .contains("own group")
        );
        assert!(
            root_identity("1000", "1001", "")
                .unwrap_err()
                .contains("CALLER_GID")
        );
    }

    #[test]
    fn sweeps_only_inside_the_stage_namespace() {
        assert!(own_pid_namespace("", 1, ""));
        assert!(own_pid_namespace("NSpid:\t1049 2", 2, ""));
        assert!(own_pid_namespace("PPid:\t1\nNSpid:\t2", 2, "docker-init\n"));
        assert!(own_pid_namespace("PPid: 1", 2, "tini"));
        assert!(!own_pid_namespace("PPid: 1\nNSpid: 2", 2, "systemd"));
        assert!(!own_pid_namespace("PPid: 97", 2, "docker-init"));
        assert!(!own_pid_namespace("", 13, ""));
    }
}
