//! Update a server's secret allowances and the matching env and header sinks together.
use crate::secretfile::{
    Obj, SINK_ID, SecretFile, SinkDef, get, is_server_sink, mcp_env_path, mcp_sink_id,
    parse_mcp_allow,
};
use std::collections::BTreeSet;

pub struct McpAllowance {
    pub server: String,
    pub hash: String,
    pub env: Obj<String>,
    pub headers: Obj<String>,
    pub homes: Obj<String>,
}

fn belongs(tag: &str, server: &str) -> bool {
    parse_mcp_allow(tag).is_some_and(|p| p.server == server)
}

fn remove_sinks(file: &mut SecretFile, server: &str) -> BTreeSet<String> {
    let mut touched = BTreeSet::new();
    file.sinks.retain(|(id, sink)| {
        let owned = is_server_sink(id, server, &sink.machine);
        if owned {
            touched.insert(id.clone());
        }
        !owned
    });
    touched
}

fn retag(
    file: &mut SecretFile,
    touched: &BTreeSet<String>,
    server: &str,
    granted: Option<(&str, &BTreeSet<&String>)>,
) {
    for (name, entry) in &mut file.secrets {
        entry.allow.retain(|tag| {
            !belongs(tag, server)
                && !tag
                    .strip_prefix("sink:")
                    .is_some_and(|id| touched.contains(id))
        });
        for (id, sink) in &file.sinks {
            if touched.contains(id) && sink.keys.iter().any(|(_, n)| n == name) {
                entry.allow.push(format!("sink:{id}"));
            }
        }
        if let Some((hash, uses)) = granted
            && uses.contains(name)
        {
            entry.allow.push(format!("mcp:{server}#{hash}"));
        }
        entry.allow.sort();
        entry.allow.dedup();
    }
}

pub fn mcp_allow_file(file: &SecretFile, grant: &McpAllowance) -> Result<SecretFile, String> {
    let server = &grant.server;
    let mut uses = BTreeSet::new();
    for (_, name) in grant.env.iter().chain(&grant.headers) {
        if get(&file.secrets, name).is_none() {
            return Err(format!(
                "{server} names {name}, which the store does not hold"
            ));
        }
        uses.insert(name);
    }
    if uses.is_empty() {
        return Err(format!("{server} names no secret; it needs no allowance"));
    }
    if grant.homes.is_empty() {
        return Err(format!("{server} is placed on no machine"));
    }
    if get(&grant.homes, "breakglass").is_some() {
        return Err("breakglass is a key, not a machine with sinks".into());
    }
    let mut result = file.clone();
    let mut touched = remove_sinks(&mut result, server);
    let mut homes: Vec<_> = grant.homes.iter().collect();
    homes.sort_by(|a, b| a.0.cmp(&b.0));
    for (machine, home) in homes {
        for (headers, keys) in [(false, &grant.env), (true, &grant.headers)] {
            if keys.is_empty() {
                continue;
            }
            let id = mcp_sink_id(server, machine, headers);
            if !SINK_ID.is_match(&id) {
                return Err(format!(
                    "the sink id {id} is too long; shorten the server's name"
                ));
            }
            let path = mcp_env_path(home, server, headers);
            if let Some((other, _)) = result
                .sinks
                .iter()
                .find(|(_, s)| s.machine == *machine && s.path == path)
            {
                return Err(format!("sink {other} already writes {path} on {machine}"));
            }
            let sink = SinkDef {
                machine: machine.clone(),
                path,
                format: if headers { "json" } else { "dotenv" }.into(),
                keys: keys.clone(),
                restart: None,
            };
            touched.insert(id.clone());
            if let Some((_, old)) = result.sinks.iter_mut().find(|(key, _)| key == &id) {
                *old = sink;
            } else {
                result.sinks.push((id, sink));
            }
        }
    }
    retag(&mut result, &touched, server, Some((&grant.hash, &uses)));
    Ok(result)
}

pub fn mcp_revoke_file(file: &SecretFile, server: &str) -> Result<SecretFile, String> {
    let mut result = file.clone();
    let touched = remove_sinks(&mut result, server);
    if touched.is_empty()
        && !result
            .secrets
            .iter()
            .any(|(_, e)| e.allow.iter().any(|s| belongs(s, server)))
    {
        return Err(format!("{server} has no allowance"));
    }
    retag(&mut result, &touched, server, None);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secretfile::{SecretEntry, empty_file};

    fn fixture() -> (SecretFile, McpAllowance) {
        let mut f = empty_file(&[]);
        f.secrets.push((
            "token".into(),
            SecretEntry {
                description: String::new(),
                tags: vec![],
                created: String::new(),
                rotated: String::new(),
                to: vec![],
                allow: vec!["sink:kept".into()],
                value: String::new(),
            },
        ));
        let x = McpAllowance {
            server: "chat".into(),
            hash: "1".repeat(64),
            env: vec![("KEY".into(), "token".into())],
            headers: vec![("Authorization".into(), "token".into())],
            homes: vec![
                ("mini".into(), "/mini".into()),
                ("mac".into(), "/mac".into()),
            ],
        };
        (f, x)
    }

    #[test]
    fn grant_replace_and_revoke_a_server() {
        let (file, mut grant) = fixture();
        let first = mcp_allow_file(&file, &grant).unwrap();
        assert_eq!(first.sinks.len(), 4);
        let (id, sink) = &first.sinks[1];
        assert_eq!(id, "mcp-chat-mac-headers");
        assert_eq!(sink.format, "json");
        assert_eq!(sink.path, "/mac/.claude/mcp-env/chat.headers.json");
        grant.homes.truncate(1);
        grant.headers.clear();
        grant.hash = "2".repeat(64);
        let changed = mcp_allow_file(&first, &grant).unwrap();
        assert_eq!(changed.sinks.len(), 1);
        assert_eq!(
            changed.secrets[0].1.allow,
            [
                format!("mcp:chat#{}", grant.hash),
                "sink:kept".into(),
                "sink:mcp-chat-mini".into()
            ]
        );
        assert_eq!(mcp_revoke_file(&changed, "chat").unwrap(), file);
        assert_eq!(
            mcp_revoke_file(&file, "chat").unwrap_err(),
            "chat has no allowance"
        );
    }

    #[test]
    fn refuses_a_missing_secret_or_conflicting_path_before_changing_the_file() {
        let (mut f, mut x) = fixture();
        let mut sink = mcp_allow_file(&f, &x).unwrap().sinks.remove(0).1;
        sink.keys.clear();
        f.sinks.push(("custom".into(), sink));
        assert!(
            mcp_allow_file(&f, &x)
                .unwrap_err()
                .starts_with("sink custom already writes")
        );
        x.env[0].1 = "absent".into();
        assert_eq!(
            mcp_allow_file(&f, &x).unwrap_err(),
            "chat names absent, which the store does not hold"
        );
        x.env.clear();
        x.headers.clear();
        assert_eq!(
            mcp_allow_file(&f, &x).unwrap_err(),
            "chat names no secret; it needs no allowance"
        );
    }
}
