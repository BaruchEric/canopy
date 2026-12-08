//! A run's `mcp.json` and settings file (src/server/runtools.ts, FR-038 and
//! FR-065): `<config dir>/run-tools/<id>.mcp.json`, a 0600 file in a 0700
//! folder, holding the run's token for the `canopy` MCP server, and
//! `<id>.settings.json`, the file a loadout run's claude gets as
//! `--settings`. They sit apart from `runs/<id>/`, which the transcript owns
//! and removes whole when a credential collides with its metadata.
//!
//! `ToolsHub` is what the served process adds to those files: the callers
//! book a run's token is minted in and the address the run's MCP server
//! calls back, both known only once the port is bound (`main.rs` attaches
//! them, then sweeps what the last server left). Until then a run that asks
//! for canopy's tools hears "this server is not listening yet", as the Bun
//! server says before its own `apiUrl` is set.
//!
//! The server a run starts is `canopy-rs mcp`, by its path (`canopy_rs`):
//! the release build in canopy's checkout, where scripts/canopy-runtime
//! runs it and the image puts it, else this process when it is canopy-rs,
//! else the canopy-rs on PATH.

use canopy_auth::CallerBook;
use canopy_core::pathx::join;
use canopy_core::runtools::{McpLaunch, mcp_config_json};
use serde_json::{Map, Value};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::sync::{Arc, Mutex, OnceLock};

const SUFFIX: &str = ".mcp.json";
const SETTINGS_SUFFIX: &str = ".settings.json";
const FLOW_PREFIX: &str = "flow-";

/// `toolsDir`: the folder under a config dir.
pub fn tools_dir(config_dir: &str) -> String {
    join(config_dir, "run-tools")
}

/// `flowToolsId`: the id a coordinator's card's flow keeps its settings file
/// and `mcp.json` under, which no run's id can be.
pub fn flow_tools_id(flow_id: &str) -> String {
    format!("{FLOW_PREFIX}{flow_id}")
}

/// `mcpConfigPath`.
pub fn mcp_config_path(id: &str, dir: &str) -> String {
    join(dir, &format!("{id}{SUFFIX}"))
}

/// `settingsPath`.
pub fn settings_path(id: &str, dir: &str) -> String {
    join(dir, &format!("{id}{SETTINGS_SUFFIX}"))
}

/// `canopyMcpCommand`: the server a run starts, `canopy-rs mcp`.
pub fn canopy_mcp_command() -> McpLaunch {
    McpLaunch {
        command: canopy_rs(),
        args: vec!["mcp".into()],
    }
}

/// canopy's CLI by its path, so a run's MCP server and a workflow check
/// reach it where `canopy` is on no PATH (launchd, a container, a seed).
pub fn canopy_rs() -> String {
    canopy_rs_in(
        &canopy_core::version::canopy_dir(),
        std::env::current_exe().ok().as_deref(),
        || canopy_core::exec::which("canopy-rs"),
    )
}

/// The release build in the checkout at `dir`, else `exe` (this process)
/// when it is canopy-rs, else the canopy-rs `on_path` finds, else the bare
/// name, for the spawn to refuse in its own words.
pub(crate) fn canopy_rs_in(
    dir: &str,
    exe: Option<&std::path::Path>,
    on_path: impl FnOnce() -> Option<String>,
) -> String {
    let release = join(dir, "rust/target/release/canopy-rs");
    if std::path::Path::new(&release).is_file() {
        return release;
    }
    if let Some(exe) = exe.filter(|e| e.file_name().is_some_and(|n| n == "canopy-rs")) {
        return exe.to_string_lossy().into_owned();
    }
    on_path().unwrap_or_else(|| "canopy-rs".into())
}

/// `runConfigLaunch`: the same server for a harness that names it on its
/// command line. The path goes on argv and `canopy mcp` reads the token
/// from the file.
pub fn run_config_launch(file: &str) -> McpLaunch {
    let mut launch = canopy_mcp_command();
    launch.args.extend(["--run-config".into(), file.into()]);
    launch
}

/// `BUNDLED_TOOLS_BRIEF`: the brief bundled with canopy, which
/// `<config dir>/canopy-tools.md` replaces.
pub fn bundled_tools_brief() -> String {
    join(&canopy_core::version::canopy_dir(), "lib/canopy-tools.md")
}

/// `toolsBrief`: what a run holding the tools is told about them.
pub fn tools_brief(config_dir: &str) -> String {
    for file in [join(config_dir, "canopy-tools.md"), bundled_tools_brief()] {
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let text = canopy_core::pathx::js_trim(&text);
        if !text.is_empty() {
            return text.to_string();
        }
    }
    "You hold canopy's tools, an MCP server named canopy. You have no right to land or push, so say so rather than try.".into()
}

/// `writePrivate`: a 0600 file in a 0700 folder. Made new, so it never
/// follows a link or takes over a file that is already there.
fn write_private(file: &str, text: &str, dir: &str) -> io::Result<String> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(file)?;
    io::Write::write_all(&mut f, text.as_bytes())?;
    drop(f);
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600))?;
    Ok(file.to_string())
}

/// `writeMcpConfig`: writes the file and answers its path.
pub fn write_mcp_config(id: &str, servers: &Map<String, Value>, dir: &str) -> io::Result<String> {
    write_private(&mcp_config_path(id, dir), &mcp_config_json(servers), dir)
}

/// `writeRunSettings`: a run's own settings file, the one `--settings` its
/// claude gets. Same guarantees as `write_mcp_config`.
pub fn write_run_settings(id: &str, settings: &Value, dir: &str) -> io::Result<String> {
    let text = format!("{}\n", canopy_core::jsjson::stringify_pretty(settings));
    write_private(&settings_path(id, dir), &text, dir)
}

/// `rm(file, { force: true })`: a file already gone is nothing.
fn remove(file: &str) -> io::Result<()> {
    match std::fs::remove_file(file) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// `removeMcpConfig`.
pub fn remove_mcp_config(id: &str, dir: &str) -> io::Result<()> {
    remove(&mcp_config_path(id, dir))
}

/// `removeRunSettings`.
pub fn remove_run_settings(id: &str, dir: &str) -> io::Result<()> {
    remove(&settings_path(id, dir))
}

/// `sweepMcpConfigs`, at start: no run outlives a restart, so no run's file
/// should be here. A card flow's (`flow_tools_id`) stays, since a flow does
/// outlive one and its next step reads them; the flow's end or its going
/// takes them.
pub fn sweep_mcp_configs(dir: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(FLOW_PREFIX) {
            continue;
        }
        if name.ends_with(SUFFIX) || name.ends_with(SETTINGS_SUFFIX) {
            let _ = remove(&join(dir, &name));
        }
    }
}

/// What a run's tools need of the served process (`state.callers` and
/// `state.apiUrl` in src/server/index.ts), and where its files go.
pub struct ToolsHub {
    /// `<config dir>/run-tools`
    pub dir: String,
    /// the config dir, where a `canopy-tools.md` replaces the bundled brief
    pub config_dir: String,
    book: OnceLock<Arc<CallerBook>>,
    api: Mutex<Option<String>>,
}

impl ToolsHub {
    pub fn new(config_dir: &str) -> ToolsHub {
        ToolsHub {
            dir: tools_dir(config_dir),
            config_dir: config_dir.to_string(),
            book: OnceLock::new(),
            api: Mutex::new(None),
        }
    }

    /// The callers book and the address this server answers at, once the
    /// port is bound.
    pub fn attach(&self, book: Arc<CallerBook>, api_url: &str) {
        let _ = self.book.set(book);
        *self.api.lock().unwrap_or_else(|e| e.into_inner()) = Some(api_url.to_string());
    }

    /// The book and the address, or None before the server listens.
    pub fn served(&self) -> Option<(Arc<CallerBook>, String)> {
        let api = self.api.lock().unwrap_or_else(|e| e.into_inner()).clone()?;
        Some((self.book.get()?.clone(), api))
    }

    /// The start's sweep: every run's token and its files, since no run
    /// outlives a restart and a fix gets a fresh one.
    pub fn sweep(&self) {
        if let Some(book) = self.book.get() {
            let _ = book.drop_kind(canopy_auth::rights::CallerKind::Run);
        }
        sweep_mcp_configs(&self.dir);
    }

    /// `dropRunTools`: revokes a run's token and removes its files. Safe to
    /// call twice, and for a run that has none of them.
    pub fn drop_run(&self, id: &str) {
        if let Some(book) = self.book.get() {
            let _ = book.drop_run(id);
        }
        let _ = remove_mcp_config(id, &self.dir);
        let _ = remove_run_settings(id, &self.dir);
    }
}

#[cfg(test)]
mod tests {
    //! src/server/runtools.test.ts.
    use super::*;
    use serde_json::json;
    use std::path::Path;

    fn entry() -> Map<String, Value> {
        json!({ "canopy": { "command": "/bin/bun", "args": ["x", "mcp"], "env": { "CANOPY_TOKEN": "t" } } })
            .as_object()
            .unwrap()
            .clone()
    }

    fn scratch() -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_string_lossy().into_owned();
        (dir, path)
    }

    fn mode(path: &str) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn the_bundled_brief_says_where_a_run_stops_and_the_config_dirs_copy_replaces_it() {
        let (_keep, dir) = scratch();
        let bundled = tools_brief(&dir);
        let file = std::fs::read_to_string(bundled_tools_brief()).unwrap();
        assert_eq!(bundled, file.trim());
        for words in [
            "canopy_run_start",
            "canopy_work_note",
            "landing queue",
            "never pushes",
            "must stand alone",
            "no right to land",
        ] {
            assert!(bundled.contains(words), "{words}");
        }
        std::fs::write(join(&dir, "canopy-tools.md"), "mine\n").unwrap();
        assert_eq!(tools_brief(&dir), "mine");
    }

    #[test]
    fn codexs_launch_line_ends_in_the_path_with_no_token_in_it() {
        let launch = run_config_launch("/c/run-tools/a.mcp.json");
        assert_eq!(launch.command, canopy_mcp_command().command);
        assert_eq!(
            launch.args[launch.args.len() - 3..],
            ["mcp", "--run-config", "/c/run-tools/a.mcp.json"]
        );
    }

    #[test]
    fn is_0600_in_a_0700_folder_and_holds_the_entry() {
        let (_keep, dir) = scratch();
        let file = write_mcp_config("aaaa1111", &entry(), &dir).unwrap();
        assert_eq!(file, mcp_config_path("aaaa1111", &dir));
        assert_eq!(mode(&file), 0o600);
        assert_eq!(mode(&dir), 0o700);
        let held: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(held["mcpServers"]["canopy"]["env"]["CANOPY_TOKEN"], "t");
    }

    #[test]
    fn never_sits_in_a_runs_transcript_folder_which_the_log_may_remove_whole() {
        let config = "/c/config";
        let runs = join(config, "runs");
        assert!(
            !mcp_config_path("aaaa1111", &tools_dir(config)).starts_with(&join(&runs, "aaaa1111"))
        );
    }

    #[test]
    fn a_loose_folder_is_tightened_and_a_link_in_the_files_place_is_refused() {
        let (_keep, dir) = scratch();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        write_mcp_config("bbbb2222", &entry(), &dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
        std::os::unix::fs::symlink(join(&dir, "elsewhere"), mcp_config_path("cccc3333", &dir))
            .unwrap();
        assert!(write_mcp_config("cccc3333", &entry(), &dir).is_err());
        assert!(!Path::new(&join(&dir, "elsewhere")).exists());
    }

    #[test]
    fn going_removes_the_file_and_a_file_already_gone_is_nothing() {
        let (_keep, dir) = scratch();
        write_mcp_config("aaaa1111", &entry(), &dir).unwrap();
        remove_mcp_config("aaaa1111", &dir).unwrap();
        assert!(!Path::new(&mcp_config_path("aaaa1111", &dir)).exists());
        remove_mcp_config("never000", &dir).unwrap();
    }

    #[test]
    fn the_sweep_clears_every_runs_file_and_nothing_else_a_missing_folder_is_nothing() {
        let (_keep, dir) = scratch();
        write_mcp_config("aaaa1111", &entry(), &dir).unwrap();
        write_mcp_config("bbbb2222", &entry(), &dir).unwrap();
        std::fs::write(join(&dir, "note.txt"), "x").unwrap();
        sweep_mcp_configs(&dir);
        assert!(!Path::new(&mcp_config_path("aaaa1111", &dir)).exists());
        assert!(!Path::new(&mcp_config_path("bbbb2222", &dir)).exists());
        assert!(Path::new(&join(&dir, "note.txt")).exists());
        sweep_mcp_configs(&join(&dir, "nothing"));
    }

    #[test]
    fn canopy_rs_is_the_release_build_then_this_process_then_the_one_on_path() {
        let (_keep, dir) = scratch();
        let served = Path::new("/config/bin/canopy-rs");
        let tested = Path::new("/target/debug/deps/canopy_server-0123");
        let on_path = || Some("/usr/local/bin/canopy-rs".to_string());
        // nothing built: this process when it is canopy-rs, else PATH's
        assert_eq!(
            canopy_rs_in(&dir, Some(served), on_path),
            "/config/bin/canopy-rs"
        );
        assert_eq!(
            canopy_rs_in(&dir, Some(tested), on_path),
            "/usr/local/bin/canopy-rs"
        );
        assert_eq!(
            canopy_rs_in(&dir, None, on_path),
            "/usr/local/bin/canopy-rs"
        );
        // none anywhere: the bare name, which the spawn refuses
        assert_eq!(canopy_rs_in(&dir, Some(tested), || None), "canopy-rs");
        // a release build comes first
        let release = join(&dir, "rust/target/release");
        std::fs::create_dir_all(&release).unwrap();
        std::fs::write(join(&release, "canopy-rs"), "").unwrap();
        assert_eq!(
            canopy_rs_in(&dir, Some(served), on_path),
            join(&release, "canopy-rs")
        );
        // a run's server is canopy-rs mcp, whichever it is
        let here = canopy_mcp_command();
        assert_eq!(here.command, canopy_rs());
        assert!(here.command.ends_with("canopy-rs"));
        assert_eq!(here.args, ["mcp".to_string()]);
    }

    #[test]
    fn a_runs_settings_file_is_0600_and_goes_with_remove_run_settings_and_the_sweep() {
        let (_keep, dir) = scratch();
        let settings = json!({ "skillOverrides": { "ripe": "off" } });
        let file = write_run_settings("r1", &settings, &dir).unwrap();
        assert_eq!(file, settings_path("r1", &dir));
        assert_eq!(mode(&file), 0o600);
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), settings);
        // as `JSON.stringify(settings, null, 2)` and a newline write it
        assert_eq!(
            text,
            "{\n  \"skillOverrides\": {\n    \"ripe\": \"off\"\n  }\n}\n"
        );
        remove_run_settings("r1", &dir).unwrap();
        assert!(!Path::new(&file).exists());
        write_run_settings("r2", &json!({}), &dir).unwrap();
        sweep_mcp_configs(&dir);
        assert!(!Path::new(&settings_path("r2", &dir)).exists());
    }

    #[test]
    fn the_sweep_leaves_a_card_flows_files_which_its_steps_read_after_a_restart() {
        let (_keep, dir) = scratch();
        let id = flow_tools_id("0123abcd");
        assert_eq!(id, "flow-0123abcd");
        write_run_settings(&id, &json!({}), &dir).unwrap();
        write_mcp_config(&id, &Map::new(), &dir).unwrap();
        sweep_mcp_configs(&dir);
        assert!(Path::new(&settings_path(&id, &dir)).exists());
        assert!(Path::new(&mcp_config_path(&id, &dir)).exists());
    }

    #[test]
    fn a_hub_drops_a_runs_token_and_files_and_its_sweep_takes_every_runs() {
        let (_keep, dir) = scratch();
        let hub = ToolsHub::new(&dir);
        assert!(hub.served().is_none());
        let book = Arc::new(CallerBook::open(join(&dir, "callers.json")));
        hub.attach(book.clone(), "http://127.0.0.1:1");
        assert_eq!(hub.served().unwrap().1, "http://127.0.0.1:1");
        let kind = canopy_auth::rights::CallerKind::Run;
        for id in ["aaaa1111", "bbbb2222"] {
            book.mint(
                kind,
                canopy_auth::MintOpts::label(format!("run {id}")).run(id),
            );
            write_mcp_config(id, &entry(), &hub.dir).unwrap();
            write_run_settings(id, &json!({}), &hub.dir).unwrap();
        }
        hub.drop_run("aaaa1111");
        hub.drop_run("aaaa1111");
        assert!(!Path::new(&mcp_config_path("aaaa1111", &hub.dir)).exists());
        assert!(!Path::new(&settings_path("aaaa1111", &hub.dir)).exists());
        let runs = |book: &CallerBook| -> Vec<Option<String>> {
            book.list().into_iter().map(|c| c.run).collect()
        };
        assert_eq!(runs(&book), [Some("bbbb2222".to_string())]);
        hub.sweep();
        assert!(runs(&book).is_empty());
        assert!(!Path::new(&mcp_config_path("bbbb2222", &hub.dir)).exists());
    }
}
