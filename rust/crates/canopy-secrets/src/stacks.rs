//! Talk to the compose host through the restart key's forced command.
use crate::config::ServiceEnv;
use canopy_core::{
    exec::{ExecOptions, ExecResult, exec, first_line},
    pathx::{js_len, locale_cmp},
    secretfile::{PROJECT, SecretStack},
};
use serde::Serialize;
use std::{future::Future, pin::Pin};

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Container {
    pub service: String,
    pub state: String,
    pub health: String,
}

pub fn parse_stacks(stdout: &str) -> Vec<SecretStack> {
    let mut stacks = Vec::new();
    for line in stdout.split('\n') {
        let Some((name, files)) = line.split_once('\t') else {
            continue;
        };
        if !PROJECT.is_match(name) || files.contains('\t') {
            continue;
        }
        let files: Vec<_> = files.split(',').collect();
        if files.iter().all(|f| f.starts_with('/') && js_len(f) <= 512) {
            stacks.push(SecretStack {
                name: name.into(),
                files: files.into_iter().map(str::to_owned).collect(),
            });
        }
    }
    stacks.sort_by(|a, b| locale_cmp(&a.name, &b.name));
    stacks
}

pub fn parse_containers(stdout: &str) -> Vec<Container> {
    stdout
        .split('\n')
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let service = fields.next()?;
            let state = fields.next().unwrap_or_default();
            let health = fields.next().unwrap_or_default();
            (fields.next().is_none()
                && !service.is_empty()
                && [service, state, health].iter().all(|s| js_len(s) <= 200))
            .then(|| Container {
                service: service.into(),
                state: state.into(),
                health: health.into(),
            })
        })
        .collect()
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Restart {
    pub code: i32,
    pub containers: Vec<Container>,
}

/// What a stack runner answers with.
pub type Answer<'a, T> = Pin<Box<dyn Future<Output = Result<T, String>> + Send + 'a>>;

/// The host's compose projects as the service reaches them (`StackRunner`
/// in stacks.ts). The service runs `SshStacks`; a test hands in its own.
pub trait StackRunner: Send + Sync {
    fn list(&self) -> Answer<'_, Vec<SecretStack>>;
    fn restart<'a>(&'a self, project: &'a str) -> Answer<'a, Restart>;
}

pub struct SshStacks {
    dir: String,
    destination: String,
}

impl StackRunner for SshStacks {
    fn list(&self) -> Answer<'_, Vec<SecretStack>> {
        Box::pin(SshStacks::list(self))
    }

    fn restart<'a>(&'a self, project: &'a str) -> Answer<'a, Restart> {
        Box::pin(SshStacks::restart(self, project))
    }
}

impl SshStacks {
    pub fn new(cfg: &ServiceEnv) -> Self {
        Self {
            dir: cfg.restart_dir.to_string_lossy().into_owned(),
            destination: format!("{}@{}", cfg.restart_user, cfg.restart_host),
        }
    }

    fn args(&self, request: &str) -> Vec<String> {
        [
            "ssh",
            "-i",
            &format!("{}/key", self.dir),
            "-o",
            "IdentitiesOnly=yes",
            "-o",
            "BatchMode=yes",
            "-o",
            "LogLevel=ERROR",
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
            &crate::known_hosts_option(&format!("{}/known_hosts", self.dir)),
            "-o",
            "ControlMaster=no",
            "-o",
            "ConnectTimeout=10",
            &self.destination,
            request,
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    }

    async fn run(&self, request: &str, timeout_ms: u64) -> ExecResult {
        exec(
            &self.args(request),
            &ExecOptions {
                timeout_ms: Some(timeout_ms),
                ..Default::default()
            },
        )
        .await
    }

    pub async fn list(&self) -> Result<Vec<SecretStack>, String> {
        let r = self.run("list", 20_000).await;
        if r.code != 0 {
            return Err(format!(
                "the host did not list its stacks: {}",
                reason(&r, "exit")
            ));
        }
        Ok(parse_stacks(&r.stdout))
    }

    pub async fn restart(&self, project: &str) -> Result<Restart, String> {
        if !PROJECT.is_match(project) {
            return Err(format!("{project} is not a project name"));
        }
        restart_result(self.run(&format!("restart {project}"), 150_000).await)
    }
}

fn reason(r: &ExecResult, fallback: &str) -> String {
    let line = first_line(&r.stderr);
    if line.is_empty() {
        format!("{fallback} {}", r.code)
    } else {
        line
    }
}

fn restart_result(r: ExecResult) -> Result<Restart, String> {
    if r.code == 255 || (r.code == 2 && r.stdout.is_empty()) {
        return Err(reason(&r, "ssh exited"));
    }
    Ok(Restart {
        code: r.code,
        containers: parse_containers(&r.stdout),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn project_lines_keep_all_absolute_files_in_order() {
        let rows = parse_stacks(
            "z\t/z\na\t/first,/second\nbad\t/a,relative\nb\t\nCAPS\t/file\nx\t/ok\textra\n",
        );
        assert_eq!(
            serde_json::to_value(rows).unwrap(),
            serde_json::json!([{"name":"a","files":["/first","/second"]},{"name":"z","files":["/z"]}])
        );
        assert!(parse_stacks(&format!("big\t/{}", "🎄".repeat(256))).is_empty());
    }

    #[test]
    fn compose_and_ssh_failures_keep_their_own_answers() {
        let r = restart_result(ExecResult {
            code: 2,
            stdout: "app\texited\t\nworker\nextra\ta\tb\tc\n".into(),
            stderr: String::new(),
        })
        .unwrap();
        assert_eq!(r.code, 2);
        assert_eq!(r.containers.len(), 2);
        assert_eq!(r.containers[1].health, "");
        assert!(parse_containers(&"🎄".repeat(101)).is_empty());
        assert_eq!(
            restart_result(ExecResult::fail(255, "first\nextra")).unwrap_err(),
            "first"
        );
        assert_eq!(
            restart_result(ExecResult::fail(2, "")).unwrap_err(),
            "ssh exited 2"
        );
    }

    #[tokio::test]
    async fn ssh_uses_a_pinned_key_and_checks_the_project_before_connecting() {
        let cfg =
            ServiceEnv::read(|k| (k == "CANOPY_SECRETS_CALLER_GID").then(|| "42".into())).unwrap();
        let stacks = SshStacks::new(&cfg);
        let args = stacks.args("list");
        assert_eq!(&args[..3], ["ssh", "-i", "/restart/key"]);
        for required in [
            "BatchMode=yes",
            "StrictHostKeyChecking=yes",
            "UserKnownHostsFile=\"/restart/known_hosts\"",
            "IdentitiesOnly=yes",
            "ControlMaster=no",
        ] {
            assert!(args.iter().any(|arg| arg == required));
        }
        assert_eq!(&args[args.len() - 2..], ["eric@192.168.48.1", "list"]);
        assert_eq!(
            stacks.restart("bad project").await.unwrap_err(),
            "bad project is not a project name"
        );
    }
}
