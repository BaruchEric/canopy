//! Configuration for the writer and its socket health check (secrets/main.ts).

use canopy_core::secretfile::AGE_RECIPIENT;
use std::path::PathBuf;
use url::Url;

pub const DEFAULT_BREAKGLASS: &str =
    "age1xtc4cftnu55fn3enurt9jexnrenmru3w0xl93uz5q20e34mefs6stg2vra";

pub struct ServiceEnv {
    pub socket: PathBuf,
    pub caller_gid: u32,
    pub data: PathBuf,
    pub remote: Option<String>,
    pub origin: String,
    pub rp_id: String,
    pub gate_url: String,
    pub breakglass: String,
    pub sink_roots: Vec<String>,
    pub stacks: PathBuf,
    pub extra: Vec<String>,
    pub restart_dir: PathBuf,
    pub restart_host: String,
    pub restart_user: String,
}

pub(crate) fn root_refusal(path: &str, roots: &[String]) -> Option<String> {
    let inside = !path.split('/').any(|part| part == "..")
        && roots.iter().any(|root| {
            path.strip_prefix(root.trim_end_matches('/'))
                .is_some_and(|suffix| suffix.starts_with('/'))
        });
    (!inside).then(|| {
        format!(
            "{path} is outside {}, the only folders the secrets service writes",
            roots.join(", ")
        )
    })
}

fn paths(value: &str) -> Vec<String> {
    value
        .split(':')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

impl ServiceEnv {
    pub fn read(get: impl Fn(&str) -> Option<String>) -> Result<Self, &'static str> {
        let var = |key: &str, default: &str| get(key).unwrap_or_else(|| default.into());
        let gid = var("CANOPY_SECRETS_CALLER_GID", "");
        let caller_gid = gid.parse::<u32>().ok().filter(|&id| id != 0 && id != u32::MAX && id.to_string() == gid)
            .ok_or("CANOPY_SECRETS_CALLER_GID must be the group canopy reaches the socket with, set and not 0")?;
        let origin = var("CANOPY_SECRETS_ORIGIN", "https://canopy.beric.ca");
        let invalid_origin = "CANOPY_SECRETS_ORIGIN must be an exact https origin";
        let url = Url::parse(&origin).map_err(|_| invalid_origin)?;
        if url.scheme() != "https" || url.origin().ascii_serialization() != origin {
            return Err(invalid_origin);
        }
        let rp_id = url.host_str().ok_or(invalid_origin)?.to_owned();
        let breakglass = var("CANOPY_SECRETS_BREAKGLASS", DEFAULT_BREAKGLASS);
        if !AGE_RECIPIENT.is_match(&breakglass) {
            return Err("CANOPY_SECRETS_BREAKGLASS is not an X25519 age recipient");
        }
        let sink_roots = paths(&var("CANOPY_SECRETS_SINK_ROOTS", "/opt/stacks"));
        if sink_roots.is_empty()
            || sink_roots
                .iter()
                .any(|r| !r.starts_with('/') || r.split('/').any(|part| part == ".."))
        {
            return Err("CANOPY_SECRETS_SINK_ROOTS must be absolute folders");
        }
        Ok(Self {
            socket: var("CANOPY_SECRETS_SOCKET", "/run/canopy-secrets/secrets.sock").into(),
            caller_gid,
            data: var("CANOPY_SECRETS_DATA", "/data").into(),
            remote: get("CANOPY_SECRETS_REMOTE").filter(|r| !r.is_empty()),
            gate_url: format!("{origin}/?view=secrets"),
            origin,
            rp_id,
            breakglass,
            sink_roots,
            stacks: var("CANOPY_SECRETS_STACKS", "/opt/stacks").into(),
            extra: paths(&var("CANOPY_SECRETS_IMPORT", "")),
            restart_dir: var("CANOPY_RESTART_DIR", "/restart").into(),
            restart_host: var("CANOPY_RESTART_HOST", "192.168.48.1"),
            restart_user: var("CANOPY_RESTART_USER", "eric"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(vars: &[(&str, &str)]) -> Result<ServiceEnv, &'static str> {
        ServiceEnv::read(|key| {
            vars.iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.to_string())
        })
    }

    #[test]
    fn only_the_caller_group_is_required() {
        let cfg = read(&[("CANOPY_SECRETS_CALLER_GID", "7851")]).unwrap();
        assert_eq!(
            cfg.socket,
            PathBuf::from("/run/canopy-secrets/secrets.sock")
        );
        assert_eq!(cfg.caller_gid, 7851);
        assert_eq!(cfg.rp_id, "canopy.beric.ca");
        assert_eq!(cfg.breakglass, DEFAULT_BREAKGLASS);
        assert_eq!(cfg.sink_roots, ["/opt/stacks"]);
        assert!(cfg.extra.is_empty());
        assert!(cfg.remote.is_none());
    }

    #[test]
    fn origin_and_paths_are_checked_before_startup() {
        let gid = ("CANOPY_SECRETS_CALLER_GID", "42");
        for origin in [
            "http://mini",
            "https://mini/",
            "https://mini:443",
            "https://bob@mini",
            "",
        ] {
            assert!(read(&[gid, ("CANOPY_SECRETS_ORIGIN", origin)]).is_err());
        }
        for roots in ["::", "relative", "/stacks:/config/../keys"] {
            assert!(read(&[gid, ("CANOPY_SECRETS_SINK_ROOTS", roots)]).is_err());
        }
        for invalid in ["", "0", "01", "+1", "4294967295", "5000000000"] {
            assert!(read(&[("CANOPY_SECRETS_CALLER_GID", invalid)]).is_err());
        }
        let cfg = read(&[
            gid,
            ("CANOPY_SECRETS_ORIGIN", "https://mini.test:7851"),
            ("CANOPY_SECRETS_SINK_ROOTS", "/stacks::/deploy"),
            ("CANOPY_SECRETS_IMPORT", "/deploy/.env:"),
        ])
        .unwrap();
        assert_eq!(cfg.gate_url, "https://mini.test:7851/?view=secrets");
        assert_eq!(cfg.rp_id, "mini.test");
        assert_eq!(cfg.sink_roots, ["/stacks", "/deploy"]);
        assert_eq!(cfg.extra, ["/deploy/.env"]);
    }
}
