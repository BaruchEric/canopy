//! A stand-in for the claude CLI, for tests only (`src/core/kitfake.ts`):
//! it appends its argv to `$FAKE_CLAUDE_LOG` as one JSON line and edits
//! `$HOME/.claude.json` the way `claude mcp add-json --scope user` and
//! `remove --scope user` do, refusing an add over an existing name with
//! claude's own words.
//! `FAKE_CLAUDE_FAIL=add-once` makes the first add fail with an error that
//! echoes its JSON, as a CLI might; a marker file beside the script makes
//! every later add (a rollback's re-add) go through. `FAKE_CLAUDE_FAIL=add`
//! makes every add fail that way, the rollback's included.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::OnceLock;

/// Resolve bun's own executable, past a version manager's shim (mise's needs
/// the real HOME), so `fake-claude` can run under a scratch `HOME` and a
/// restricted `PATH`.
fn bun_shebang() -> &'static str {
    static SHEBANG: OnceLock<String> = OnceLock::new();
    SHEBANG.get_or_init(|| {
        let bun = crate::exec::which("bun").or_else(|| {
            ["/usr/local/bin/bun", "/usr/bin/bun", "/bin/bun"]
                .into_iter()
                .find(|p| Path::new(p).exists())
                .map(str::to_string)
        });
        let Some(bun) = bun else {
            return "#!/usr/bin/env bun".into();
        };
        let real = std::process::Command::new(&bun)
            .args(["-e", "process.stdout.write(process.execPath)"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .filter(|p| !p.is_empty())
            .unwrap_or(bun);
        if real.contains(char::is_whitespace) {
            "#!/usr/bin/env bun".into()
        } else {
            format!("#!{real}")
        }
    })
}

fn script(marker: &str) -> String {
    let shebang = bun_shebang();
    let marker_json = serde_json::to_string(marker).unwrap_or_else(|_| "\"\"".into());
    format!(
        r#"{shebang}
const fs = require("node:fs");
const args = process.argv.slice(2);
if (process.env.FAKE_CLAUDE_LOG) fs.appendFileSync(process.env.FAKE_CLAUDE_LOG, JSON.stringify(args) + "\n");
const file = process.env.HOME + "/.claude.json";
const j = fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, "utf8")) : {{}};
j.mcpServers ??= {{}};
const at = args.indexOf("--scope");
if (args[0] !== "mcp" || at < 0 || args[at + 1] !== "user") {{ console.error("usage"); process.exit(2); }}
const rest = args.filter((_, i) => i > 1 && i !== at && i !== at + 1);
if (args[1] === "add-json") {{
  const fail = process.env.FAKE_CLAUDE_FAIL;
  if (fail === "add" || (fail === "add-once" && !fs.existsSync({marker_json}))) {{
    fs.writeFileSync({marker_json}, "");
    console.error("Invalid configuration: " + rest[1]);
    process.exit(1);
  }}
  if (j.mcpServers[rest[0]]) {{ console.error("MCP server " + rest[0] + " already exists in user config"); process.exit(1); }}
  j.mcpServers[rest[0]] = JSON.parse(rest[1]);
}} else if (args[1] === "remove") {{
  if (!j.mcpServers[rest[0]]) {{ console.error("No user-scoped MCP server found with name: " + rest[0]); process.exit(1); }}
  delete j.mcpServers[rest[0]];
}} else {{ console.error("usage"); process.exit(2); }}
fs.writeFileSync(file, JSON.stringify(j, null, 2));
"#
    )
}

/// Write `fake-claude` into `dir` with mode `0755` and return its path (`fakeClaude`).
pub fn fake_claude(dir: impl AsRef<Path>) -> String {
    let dir = dir.as_ref();
    let path = dir.join("fake-claude");
    let marker = dir.join("fake-claude-failed");
    let body = script(&marker.to_string_lossy());
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o755)
        .open(&path)
        .expect("create fake-claude");
    f.write_all(body.as_bytes()).expect("write fake-claude");
    drop(f);
    let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o755));
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::process::Command;
    use tempfile::tempdir;

    #[test]
    fn fake_claude_adds_and_removes_an_mcp_server() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir(&home).unwrap();
        let log = dir.path().join("claude.log");
        let fake = fake_claude(dir.path());
        let run = |args: &[&str]| {
            Command::new(&fake)
                .args(args)
                .env("HOME", &home)
                .env("FAKE_CLAUDE_LOG", &log)
                .output()
                .unwrap()
        };
        let add = run(&[
            "mcp",
            "add-json",
            "github",
            r#"{"type":"stdio","command":"echo","args":["hi"]}"#,
            "--scope",
            "user",
        ]);
        assert!(
            add.status.success(),
            "add failed: {}",
            String::from_utf8_lossy(&add.stderr)
        );
        let file = home.join(".claude.json");
        let added: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(
            added["mcpServers"]["github"]["command"],
            Value::String("echo".into())
        );

        let remove = run(&["mcp", "remove", "github", "--scope", "user"]);
        assert!(
            remove.status.success(),
            "remove failed: {}",
            String::from_utf8_lossy(&remove.stderr)
        );
        let removed: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert!(removed["mcpServers"].get("github").is_none());
        assert_eq!(fs::read_to_string(log).unwrap().lines().count(), 2);
    }
}
