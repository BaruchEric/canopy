//! Sink I/O for a machine with no canopy backend.
//!
//! Every operation is one fixed POSIX script. Paths are arguments to sh and
//! new file text is base64 on stdin; no secret value is ever interpolated
//! into a shell command or passed as an argument.

use crate::{
    exec::{ExecOptions, ExecResult, on_host},
    pathx::{js_trim, js_ws},
    sinksync::{Pruned, SinkIo, is_mcp_env_file},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::future::BoxFuture;
use std::{future::Future, sync::Arc};

const PROBE_TIMEOUT: u64 = 20_000;
const CALL_TIMEOUT: u64 = 30_000;
const PROBE: &str = "printf 'up %s\\n' \"$HOME\"";

/// L symlink, N missing, F base64 regular readable file, E unreadable.
const READ: &str = r#"p=$1
if [ -L "$p" ]; then echo L; exit 0; fi
if [ ! -e "$p" ]; then echo N; exit 0; fi
if [ -f "$p" ] && [ -r "$p" ]; then printf 'F '; base64 <"$p" | tr -d '\n'; echo; exit 0; fi
echo E"#;

/// Stdin is the new text as base64; a temporary file in the same folder is
/// written mode 0600 and renamed over the destination.
const WRITE: &str = r#"p=$1
d=$(dirname "$p")
b=$(basename "$p")
if [ -L "$p" ]; then echo "$p is a symlink; canopy writes only plain files" >&2; exit 3; fi
if [ ! -d "$d" ]; then
  if [ "$(basename "$d")" = mcp-env ] && [ -d "$(dirname "$d")" ]; then mkdir -m 700 "$d" || exit 4
  else echo "no folder $d" >&2; exit 4; fi
fi
umask 077
t="$d/.$b.canopy-$$"
if ! base64 -d >"$t"; then rm -f "$t"; echo "the text did not decode" >&2; exit 5; fi
chmod 600 "$t" && mv -f "$t" "$p" || { rm -f "$t"; exit 6; }"#;

/// OK, or IN top when the path is in a work tree that does not ignore it.
const REFUSAL: &str = r#"p=$1
d=$(dirname "$p")
while [ ! -d "$d" ]; do d=$(dirname "$d"); done
top=$(git -C "$d" rev-parse --show-toplevel 2>/dev/null) || { echo OK; exit 0; }
if git -C "$top" check-ignore -q "$p"; then echo OK; else printf 'IN %s\n' "$top"; fi"#;

const LIST: &str = r#"[ -d "$1" ] || exit 0
for f in "$1"/* "$1"/.[!.]*; do [ -f "$f" ] && [ ! -L "$f" ] && printf '%s\n' "${f##*/}"; done; exit 0"#;

const REMOVE: &str = r#"d=$1; shift
for n in "$@"; do f="$d/$n"; if [ -f "$f" ] && [ ! -L "$f" ] && rm -f "$f"; then printf 'R %s\n' "$n"; else printf 'X %s\n' "$n"; fi; done"#;

/// The runner is injectable for tests. Production uses on_host; tests run
/// the same fixed scripts locally.
pub type SinkRun = Arc<
    dyn Fn(Option<String>, Vec<String>, ExecOptions) -> BoxFuture<'static, ExecResult>
        + Send
        + Sync,
>;

/// The remote sink's SinkIo implementation.
#[derive(Clone)]
pub struct SshSinkIo {
    machine: String,
    host: String,
    run: SinkRun,
}

/// A remote machine's probe, sink I/O, git refusal check, and env-file prune.
#[derive(Clone)]
pub struct RemoteSinks {
    pub machine: String,
    pub io: SshSinkIo,
}

impl SshSinkIo {
    async fn sh(
        &self,
        script: &str,
        name: &str,
        args: &[String],
        timeout_ms: u64,
        input: Option<String>,
    ) -> ExecResult {
        let mut command = vec![
            "sh".to_string(),
            "-c".to_string(),
            script.to_string(),
            name.to_string(),
        ];
        command.extend(args.iter().cloned());
        (self.run)(
            Some(self.host.clone()),
            command,
            ExecOptions {
                timeout_ms: Some(timeout_ms),
                input,
                ..Default::default()
            },
        )
        .await
    }
}

impl SinkIo for SshSinkIo {
    async fn read(&self, path: &str) -> Result<Option<String>, String> {
        let path = path.to_string();
        let result = self
            .sh(
                READ,
                "sink-read",
                std::slice::from_ref(&path),
                CALL_TIMEOUT,
                None,
            )
            .await;
        if result.code != 0 {
            return Err(format!(
                "{}: {} could not be read ({})",
                self.machine,
                path,
                reason(&result)
            ));
        }
        let line = js_trim(&result.stdout);
        if line == "N" {
            return Ok(None);
        }
        if line == "L" {
            return Err(format!(
                "{path} is a symlink on {}; canopy writes only plain files",
                self.machine
            ));
        }
        if let Some(encoded) = line.strip_prefix("F ") {
            let decoded = STANDARD
                .decode(encoded)
                .map_err(|_| format!("{path} cannot be read on {}", self.machine))?;
            return Ok(Some(String::from_utf8_lossy(&decoded).into_owned()));
        }
        if line == "F" {
            return Ok(Some(String::new()));
        }
        Err(format!("{path} cannot be read on {}", self.machine))
    }

    async fn write(&self, path: &str, text: String) -> Result<(), String> {
        let path = path.to_string();
        let encoded = STANDARD.encode(text.as_bytes());
        let result = self
            .sh(
                WRITE,
                "sink-write",
                std::slice::from_ref(&path),
                CALL_TIMEOUT,
                Some(encoded),
            )
            .await;
        if result.code == 0 {
            Ok(())
        } else {
            Err(format!("{}: {}", self.machine, reason(&result)))
        }
    }
}

impl RemoteSinks {
    /// Probe the remote and return its home, or the reason it did not answer.
    pub async fn probe(&self) -> Result<String, String> {
        let result = self
            .io
            .sh(PROBE, "sink-probe", &[], PROBE_TIMEOUT, None)
            .await;
        if result.code == 0 {
            for line in result.stdout.split('\n') {
                let Some(home) = line.strip_prefix("up ") else {
                    continue;
                };
                if !home.is_empty() && home.starts_with('/') && !home.chars().any(js_ws) {
                    return Ok(home.to_string());
                }
            }
        }
        if !js_trim(&result.stderr).is_empty() {
            Err(reason(&result))
        } else {
            Err(format!(
                "no answer from {} within {} s",
                self.io.host,
                PROBE_TIMEOUT / 1000
            ))
        }
    }

    /// Return why a sink path is unsafe to write, or None when safe.
    pub async fn refusal(&self, path: &str) -> Option<String> {
        let path = path.to_string();
        let result = self
            .io
            .sh(
                REFUSAL,
                "sink-refusal",
                std::slice::from_ref(&path),
                CALL_TIMEOUT,
                None,
            )
            .await;
        if result.code != 0 {
            return Some(format!(
                "{}: could not check {} ({})",
                self.machine,
                path,
                reason(&result)
            ));
        }
        let line = js_trim(&result.stdout);
        if line == "OK" {
            return None;
        }
        let top = line.strip_prefix("IN ").unwrap_or(line);
        Some(format!(
            "{path} is inside the repo {top} on {} and git does not ignore it there",
            self.machine
        ))
    }

    /// Remove abandoned kit env files. A prune is best effort and never
    /// turns a remote failure into a rejected request.
    pub async fn prune(&self, dir: &str, keep: &[String]) -> Pruned {
        let mut result = Pruned::default();
        let dir = dir.to_string();
        let listed = self
            .io
            .sh(
                LIST,
                "sink-list",
                std::slice::from_ref(&dir),
                CALL_TIMEOUT,
                None,
            )
            .await;
        if listed.code != 0 {
            return result;
        }
        let mut gone: Vec<String> = listed
            .stdout
            .split('\n')
            .filter(|name| is_mcp_env_file(name))
            .filter(|name| !keep.contains(&format!("{dir}/{name}")))
            .map(str::to_string)
            .collect();
        gone.sort_by(|a, b| crate::pathx::js_cmp(a, b));
        if gone.is_empty() {
            return result;
        }
        let mut args = Vec::with_capacity(gone.len() + 1);
        args.push(dir);
        args.extend(gone.iter().cloned());
        let removed = self
            .io
            .sh(REMOVE, "sink-prune", &args, CALL_TIMEOUT, None)
            .await;
        for line in removed.stdout.split('\n') {
            let Some(name) = line.strip_prefix("R ").or_else(|| line.strip_prefix("X ")) else {
                continue;
            };
            if !gone.iter().any(|known| known == name) {
                continue;
            }
            if line.starts_with("R ") {
                result.removed.push(name.to_string());
            } else {
                result.failed.push(name.to_string());
            }
        }
        for name in gone {
            if !result.removed.iter().any(|known| known == &name)
                && !result.failed.iter().any(|known| known == &name)
            {
                result.failed.push(name);
            }
        }
        result
    }
}

fn reason(result: &ExecResult) -> String {
    result
        .stderr
        .split('\n')
        .map(js_trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("exited {}", result.code))
}

/// Construct remote sink operations using the real host runner.
pub fn ssh_sinks(machine: &str, host: &str) -> RemoteSinks {
    ssh_sinks_with(machine, host, |host, command, options| async move {
        on_host(host.as_deref(), &command, &options).await
    })
}

/// Construct remote sink operations with an injected runner.
pub fn ssh_sinks_with<F, Fut>(machine: &str, host: &str, run: F) -> RemoteSinks
where
    F: Fn(Option<String>, Vec<String>, ExecOptions) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ExecResult> + Send + 'static,
{
    let run: SinkRun =
        Arc::new(move |host, command, options| Box::pin(run(host, command, options)));
    RemoteSinks {
        machine: machine.to_string(),
        io: SshSinkIo {
            machine: machine.to_string(),
            host: host.to_string(),
            run,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::on_host;
    use crate::sinksync::SinkIo;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
        sync::{Arc, Mutex},
    };

    const SECRET: &str = "p@$$ \"w0rd\" = \\ \x60x\x60 $(id)";

    type RecordedCalls = Arc<Mutex<Vec<(Vec<String>, Option<String>)>>>;

    fn local_with_calls(
        calls: RecordedCalls,
    ) -> impl Fn(Option<String>, Vec<String>, ExecOptions) -> BoxFuture<'static, ExecResult>
    + Send
    + Sync
    + 'static {
        move |_host, command, options| {
            let calls = calls.clone();
            Box::pin(async move {
                calls
                    .lock()
                    .unwrap()
                    .push((command.clone(), options.input.clone()));
                on_host(None, &command, &options).await
            })
        }
    }

    #[tokio::test]
    async fn probe_reports_home_and_away_reasons() {
        let s = ssh_sinks_with("gpd", "gpd", |_host, command, options| async move {
            on_host(None, &command, &options).await
        });
        assert_eq!(
            s.probe().await,
            Ok(std::env::var("HOME").unwrap_or_default())
        );

        let down = ssh_sinks_with("gpd", "gpd", |_host, _command, _options| async {
            ExecResult {
                code: 255,
                stdout: String::new(),
                stderr: "ssh: connect to host gpd port 22: Operation timed out\n".into(),
            }
        });
        assert_eq!(
            down.probe().await,
            Err("ssh: connect to host gpd port 22: Operation timed out".into())
        );

        let silent = ssh_sinks_with("gpd", "gpd", |_host, _command, _options| async {
            ExecResult {
                code: 124,
                stdout: String::new(),
                stderr: String::new(),
            }
        });
        assert_eq!(
            silent.probe().await,
            Err("no answer from gpd within 20 s".into())
        );
    }

    #[tokio::test]
    async fn write_uses_stdin_and_read_preserves_text_and_modes() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let s = ssh_sinks_with("gpd", "gpd", local_with_calls(calls.clone()));
        let path = dir.path().join("app.env").to_str().unwrap().to_string();
        let text = format!("KEEP=1\nTOKEN='{SECRET}'\n");
        s.io.write(&path, text.clone()).await.unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(s.io.read(&path).await.unwrap(), Some(text));
        let calls = calls.lock().unwrap();
        assert!(
            calls
                .iter()
                .all(|(command, _)| !command.join(" ").contains(SECRET))
        );
        assert!(calls.iter().any(|(_, input)| {
            input
                .as_deref()
                .is_some_and(|value| !value.contains(SECRET))
        }));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn missing_empty_symlink_and_mcp_folder_follow_contract() {
        let dir = tempfile::tempdir().unwrap();
        let s = ssh_sinks_with("gpd", "gpd", |_host, command, options| async move {
            on_host(None, &command, &options).await
        });
        let none = dir.path().join("none.env");
        assert_eq!(s.io.read(none.to_str().unwrap()).await.unwrap(), None);
        let empty = dir.path().join("empty.env");
        fs::write(&empty, "").unwrap();
        assert_eq!(
            s.io.read(empty.to_str().unwrap()).await.unwrap(),
            Some(String::new())
        );
        let link = dir.path().join("link.env");
        symlink(&empty, &link).unwrap();
        assert_eq!(
            s.io.read(link.to_str().unwrap()).await.unwrap_err(),
            format!(
                "{} is a symlink on gpd; canopy writes only plain files",
                link.display()
            )
        );
        assert!(
            s.io.write(link.to_str().unwrap(), "A=1\n".into())
                .await
                .unwrap_err()
                .contains("is a symlink")
        );
        let nested = dir.path().join("mcp-env").join("github.env");
        s.io.write(nested.to_str().unwrap(), "T=1\n".into())
            .await
            .unwrap();
        assert_eq!(
            fs::metadata(nested.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        let other = dir.path().join("other").join("x.env");
        assert!(
            s.io.write(other.to_str().unwrap(), "T=1\n".into())
                .await
                .unwrap_err()
                .contains(&format!("no folder {}", other.parent().unwrap().display()))
        );
    }

    #[tokio::test]
    async fn refusal_and_prune_use_local_git_and_only_kit_files() {
        let dir = tempfile::tempdir().unwrap();
        let s = ssh_sinks_with("gpd", "gpd", |_host, command, options| async move {
            on_host(None, &command, &options).await
        });
        let loose = dir.path().join("loose.env");
        assert_eq!(s.refusal(loose.to_str().unwrap()).await, None);
        let repo = dir.path().join("repo");
        fs::create_dir(&repo).unwrap();
        let init = crate::exec::exec(
            &["git", "init", "-q", repo.to_str().unwrap()],
            &ExecOptions::default(),
        )
        .await;
        assert_eq!(init.code, 0);
        fs::write(repo.join(".gitignore"), "mcp-env/\n").unwrap();
        assert_eq!(
            s.refusal(repo.join("mcp-env/github.env").to_str().unwrap())
                .await,
            None
        );
        assert!(
            s.refusal(repo.join(".env").to_str().unwrap())
                .await
                .is_some_and(|why| why.contains("is inside the repo"))
        );

        let mcp = dir.path().join("mcp-env");
        fs::create_dir(&mcp).unwrap();
        for name in [
            "github.env",
            "old.env",
            "old.headers.json",
            "notes.txt",
            "Bad.env",
        ] {
            fs::write(mcp.join(name), "x").unwrap();
        }
        let result = s
            .prune(
                mcp.to_str().unwrap(),
                &[mcp.join("github.env").to_str().unwrap().into()],
            )
            .await;
        assert_eq!(
            result,
            Pruned {
                removed: vec!["old.env".into(), "old.headers.json".into()],
                failed: vec![],
            }
        );
        let mut names: Vec<String> = fs::read_dir(&mcp)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, ["Bad.env", "github.env", "notes.txt"]);
        assert_eq!(
            s.prune(dir.path().join("missing").to_str().unwrap(), &[])
                .await,
            Pruned::default()
        );
    }
}
