//! The cases of `src/core/openers.test.ts` that cover what is ported, each
//! named after its TS test, the agent-line cases of `harness.test.ts`
//! ("the shell's token in a typed line"), and the openers run against a
//! recording desk, so nothing opens on a real desktop.

use super::*;
use crate::agent::default_agent;
use crate::desk::Recorder;
use crate::exec::ExecResult;
use crate::host::TOKEN_REF;
use serde_json::json;

fn with(over: Value) -> Value {
    let mut a = default_agent();
    if let (Some(o), Some(m)) = (a.as_object_mut(), over.as_object()) {
        for (k, v) in m {
            o.insert(k.clone(), v.clone());
        }
    }
    a
}

fn opus_yolo() -> Value {
    json!({ "harness": "claude", "model": "opus", "effort": "high", "yolo": true, "extra": "--add-dir '../my lib'" })
}
fn codex_ask() -> Value {
    with(json!({ "harness": "codex", "model": "gpt-5.5", "yolo": false }))
}
/// the defaults with yolo off, for the tests about a bare `claude` line
fn ask() -> Value {
    with(json!({ "yolo": false }))
}

fn line(agent: &Value) -> String {
    agent_line(agent, None, &[], None)
}

fn inst() -> Vec<String> {
    kitty_instance_args("/x/kitty.sock")
}

fn s(xs: &[&str]) -> Vec<String> {
    xs.iter().map(|x| x.to_string()).collect()
}

fn paths(xs: &[&str]) -> Vec<String> {
    s(xs)
}

fn last(v: &[String]) -> &str {
    v.last().map(String::as_str).unwrap_or("")
}

// agent launch

#[test]
fn runs_claude_through_the_login_interactive_shell() {
    assert_eq!(
        agent_shell_command("/bin/zsh", &ask(), None),
        ["/bin/zsh", "-l", "-i", "-c", "claude"]
    );
}

#[test]
fn the_defaults_skip_permissions() {
    assert_eq!(
        last(&agent_shell_command("/bin/zsh", &default_agent(), None)),
        "claude --dangerously-skip-permissions"
    );
}

#[test]
fn the_repos_agent_settings_become_flags_on_that_one_line() {
    let o = opus_yolo();
    assert_eq!(
        line(&o),
        "claude --model opus --effort high --dangerously-skip-permissions --add-dir '../my lib'"
    );
    assert_eq!(last(&agent_shell_command("/bin/zsh", &o, None)), line(&o));
    assert_eq!(
        last(&kitty_agent_args("/a/x", "/bin/zsh", &o, &inst(), None)),
        line(&o)
    );
    assert_eq!(
        last(&ssh_session_args("wsl", "/home/me/x", Session::Agent, &o)),
        format!("cd '/home/me/x' && {}", line(&o))
    );
    let lines = kitty_session_lines(
        &paths(&["/a/x"]),
        SessionKind::Agent,
        "/bin/zsh",
        &|_| opus_yolo(),
        None,
        None,
    );
    assert!(lines.contains(&format!(
        "launch --hold /bin/zsh -l -i -c {}\n",
        shell_quote(&line(&o))
    )));
}

#[test]
fn codex_rides_the_same_builders_no_daemon_on_every_line() {
    let want = "codex -m gpt-5.5 -a on-request -s workspace-write --no-daemon";
    let c = codex_ask();
    assert_eq!(line(&c), want);
    assert_eq!(last(&agent_shell_command("/bin/zsh", &c, None)), want);
    assert_eq!(
        last(&ssh_session_args("wsl", "/home/me/x", Session::Agent, &c)),
        format!("cd '/home/me/x' && {want}")
    );
    assert!(
        terminal_agent_args("/a/x", &c, false, None)
            .join(" ")
            .contains(want)
    );
    assert_eq!(
        last(&linux_agent_args("/a/x", &c, "/bin/bash", &[], None)),
        want
    );
}

#[test]
fn a_first_message_rides_after_the_flags_quoted() {
    assert_eq!(
        agent_line(&ask(), Some("it's here"), &[], None),
        "claude 'it'\\''s here'"
    );
    let mut yolo = codex_ask();
    yolo["yolo"] = json!(true);
    assert_eq!(
        agent_line(&yolo, Some("go"), &[], None),
        "codex -m gpt-5.5 --dangerously-bypass-approvals-and-sandbox --no-daemon go"
    );
}

#[test]
fn kitty_gets_a_held_window_at_the_repo_running_that_shell() {
    let args = kitty_agent_args(
        "/Users/me/dev/a repo",
        "/bin/zsh",
        &ask(),
        &kitty_instance_args("/cfg/kitty.sock"),
        None,
    );
    assert_eq!(args[..4], s(&["open", "-na", "kitty.app", "--args"]));
    assert!(args.contains(&"--single-instance".to_string()));
    assert!(args.contains(&"--hold".to_string()));
    let i = args.iter().position(|a| a == "--directory").unwrap();
    assert_eq!(args[i..i + 2], s(&["--directory", "/Users/me/dev/a repo"]));
    assert_eq!(
        args[args.len() - 5..],
        s(&["/bin/zsh", "-l", "-i", "-c", "claude"])
    );
}

/// `args[args.indexOf("-e", 2) + 1]`
fn second_script(args: &[String]) -> String {
    let i = args
        .iter()
        .enumerate()
        .skip(2)
        .find(|(_, a)| *a == "-e")
        .map(|(i, _)| i)
        .unwrap();
    args[i + 1].clone()
}

#[test]
fn terminal_quotes_the_path_for_the_shell_and_the_line_for_applescript() {
    let args = terminal_agent_args("/Users/me/it's \"here\"", &ask(), false, None);
    assert_eq!(args[0], "osascript");
    // The shell sees cd '/Users/me/it'\''s "here"' once AppleScript has
    // unescaped its own backslashes.
    assert_eq!(
        second_script(&args),
        r#"do script "cd '/Users/me/it'\\''s \"here\"' && claude""#
    );
    assert!(args.contains(&"activate".to_string()));
}

// repos on another host

#[test]
fn an_ssh_session_lands_at_the_repo_in_a_shell_or_the_agent() {
    assert_eq!(
        ssh_session_args("wsl", "/home/me/a repo", Session::Shell, &default_agent()),
        s(&[
            "ssh",
            "-t",
            "--",
            "wsl",
            "cd '/home/me/a repo' && exec \"$SHELL\" -l"
        ])
    );
    assert_eq!(
        last(&ssh_session_args(
            "wsl",
            "/home/me/x",
            Session::Agent,
            &ask()
        )),
        "cd '/home/me/x' && claude"
    );
}

#[test]
fn terminal_runs_the_ssh_line_for_a_remote_agent() {
    let args = terminal_agent_args("ssh://wsl/home/me/x", &ask(), false, None);
    assert_eq!(
        second_script(&args),
        r#"do script "'ssh' '-t' '--' 'wsl' 'cd '\\''/home/me/x'\\'' && claude'""#
    );
}

#[test]
fn a_kitty_session_tab_for_a_remote_repo_launches_ssh_instead_of_cd() {
    let lines = kitty_session_lines(
        &paths(&["/Users/me/dev/a", "ssh://wsl/home/me/b"]),
        SessionKind::Kitty,
        "/bin/zsh",
        &|_| default_agent(),
        None,
        None,
    );
    assert_eq!(
        lines,
        "new_tab a\ncd /Users/me/dev/a\nlaunch\n".to_string()
            + "new_tab b\nlaunch 'ssh' '-t' '--' 'wsl' 'cd '\\''/home/me/b'\\'' && exec \"$SHELL\" -l'\n"
    );
    assert!(
        kitty_session_lines(
            &paths(&["ssh://wsl/home/me/b"]),
            SessionKind::Agent,
            "/bin/zsh",
            &|_| default_agent(),
            None,
            None
        )
        .contains("launch --hold 'ssh'")
    );
}

#[test]
fn vs_code_gets_the_remote_ssh_folder_form() {
    assert_eq!(
        remote_folder_uri("wsl", "/home/me/dev"),
        "vscode-remote://ssh-remote+wsl/home/me/dev"
    );
}

// kitty session

#[test]
fn a_plain_tab_per_repo() {
    assert_eq!(
        kitty_session_lines(
            &paths(&["/a/x", "/b/y"]),
            SessionKind::Kitty,
            "/bin/zsh",
            &|_| default_agent(),
            None,
            None
        ),
        "new_tab x\ncd /a/x\nlaunch\nnew_tab y\ncd /b/y\nlaunch\n"
    );
}

#[test]
fn the_agent_tab_launches_held() {
    assert_eq!(
        kitty_session_lines(
            &paths(&["/a/x"]),
            SessionKind::Agent,
            "/bin/zsh",
            &|_| ask(),
            None,
            None
        ),
        "new_tab x\ncd /a/x\nlaunch --hold /bin/zsh -l -i -c claude\n"
    );
}

#[test]
fn a_workspaces_agent_is_one_tab_at_the_primary_the_other_members_beside_it() {
    assert_eq!(
        kitty_session_lines(
            &paths(&["/a/x", "/b/y", "/c/z"]),
            SessionKind::Agent,
            "/bin/zsh",
            &|_| ask(),
            Some("/b/y"),
            None
        ),
        format!(
            "new_tab y\ncd /b/y\nlaunch --hold /bin/zsh -l -i -c {}\n",
            shell_quote("claude --add-dir /a/x --add-dir /c/z")
        )
    );
}

#[test]
fn the_primarys_tab_takes_its_own_repos_settings_the_folders_after_the_typed_flags() {
    let lines = kitty_session_lines(
        &paths(&["/a/x", "/b/y"]),
        SessionKind::Agent,
        "/bin/zsh",
        &|p| if p == "/a/x" { opus_yolo() } else { ask() },
        None,
        None,
    );
    assert!(lines.contains("--add-dir '\\''../my lib'\\'' --add-dir /b/y"));
}

#[test]
fn shells_stay_a_tab_per_repo_whatever_the_primary() {
    assert_eq!(
        kitty_session_lines(
            &paths(&["/a/x", "/b/y"]),
            SessionKind::Kitty,
            "/bin/zsh",
            &|_| ask(),
            Some("/b/y"),
            None
        ),
        "new_tab x\ncd /a/x\nlaunch\nnew_tab y\ncd /b/y\nlaunch\n"
    );
}

// agentTabs

fn tab(path: &str, dirs: &[&str]) -> Tab {
    Tab {
        path: path.into(),
        dirs: s(dirs),
    }
}

#[test]
fn members_on_the_primarys_machine_join_it_members_elsewhere_get_a_tab_each() {
    assert_eq!(
        agent_tabs(
            &paths(&["/a/x", "ssh://wsl/home/b", "/c/z", "ssh://wsl/home/d"]),
            Some("/c/z")
        ),
        [
            tab("/c/z", &["/a/x"]),
            tab("ssh://wsl/home/b", &[]),
            tab("ssh://wsl/home/d", &[]),
        ]
    );
}

#[test]
fn a_remote_primary_takes_the_members_on_its_own_host_by_their_paths_there() {
    assert_eq!(
        agent_tabs(
            &paths(&["/a/x", "ssh://wsl/home/b", "ssh://wsl/home/d"]),
            Some("ssh://wsl/home/b")
        ),
        [tab("ssh://wsl/home/b", &["/home/d"]), tab("/a/x", &[])]
    );
}

#[test]
fn no_primary_or_one_that_is_not_a_member_falls_to_the_first_member() {
    assert_eq!(
        agent_tabs(&paths(&["/a/x", "/b/y"]), None),
        [tab("/a/x", &["/b/y"])]
    );
    assert_eq!(
        agent_tabs(&paths(&["/a/x", "/b/y"]), Some("/gone")),
        [tab("/a/x", &["/b/y"])]
    );
    assert_eq!(agent_tabs(&[], None), []);
}

#[test]
fn an_ssh_session_at_a_remote_primary_carries_its_folders() {
    assert_eq!(
        last(&ssh_session_args(
            "wsl",
            "/home/b",
            Session::Agent,
            &with_dirs(&ask(), &s(&["/home/d"]))
        )),
        "cd '/home/b' && claude --add-dir /home/d"
    );
}

// tabs

#[test]
fn a_kitty_tab_goes_over_the_socket_at_the_folder_or_running_a_held_command() {
    assert_eq!(
        kitty_tab_args("kitten", "/cfg/kitty.sock-12", Some("/a/x"), &[], false),
        s(&[
            "kitten",
            "@",
            "--to",
            "unix:/cfg/kitty.sock-12",
            "launch",
            "--type=tab",
            "--cwd=/a/x"
        ])
    );
    assert_eq!(
        kitty_tab_args(
            "kitten",
            "/s",
            None,
            &s(&["ssh", "-t", "--", "wsl", "cd x"]),
            true
        ),
        s(&[
            "kitten",
            "@",
            "--to",
            "unix:/s",
            "launch",
            "--type=tab",
            "--hold",
            "ssh",
            "-t",
            "--",
            "wsl",
            "cd x"
        ])
    );
}

#[test]
fn every_kitty_canopy_starts_is_its_own_instance_listening_socket_only() {
    assert_eq!(
        kitty_instance_args("/cfg/kitty.sock"),
        s(&[
            "--single-instance",
            "--instance-group",
            "canopy",
            "--listen-on",
            "unix:/cfg/kitty.sock",
            "-o",
            "allow_remote_control=socket-only"
        ])
    );
    assert!(
        kitty_agent_args(
            "/a/x",
            "/bin/zsh",
            &ask(),
            &kitty_instance_args(&kitty_socket_prefix("/cfg")),
            None
        )
        .contains(&"allow_remote_control=socket-only".to_string())
    );
}

#[test]
fn a_terminal_tab_presses_cmd_t_in_the_front_window_or_opens_one_when_there_is_none() {
    let lines = |args: Vec<String>| -> Vec<String> {
        args.into_iter().filter(|a| a != "-e").skip(1).collect()
    };
    assert_eq!(
        lines(terminal_line_args("cd /a/x", false)),
        s(&[
            "tell application \"Terminal\"",
            "do script \"cd /a/x\"",
            "activate",
            "end tell"
        ])
    );
    let tab = lines(terminal_line_args("cd /a/x", true));
    assert_eq!(tab[0], "tell application \"Terminal\"");
    assert!(tab.contains(&"if (count of windows) is 0 then".to_string()));
    assert!(tab.contains(
        &"tell application \"System Events\" to keystroke \"t\" using command down".to_string()
    ));
    assert!(tab.contains(&"do script \"cd /a/x\" in front window".to_string()));
}

// fileOpenArgs

#[test]
fn a_local_file_opens_in_vs_code_at_its_line_through_g() {
    assert_eq!(
        file_open_args(None, "/Users/me/dev/app", "src/a b.ts", 12, None),
        s(&["code", "-g", "/Users/me/dev/app/src/a b.ts:12"])
    );
}

#[test]
fn a_remote_file_goes_through_the_hosts_remote_ssh_window() {
    assert_eq!(
        file_open_args(Some("wsl"), "/home/me/dev/app/", "src/a.ts", 3, Some(8)),
        s(&[
            "code",
            "--remote",
            "ssh-remote+wsl",
            "-g",
            "/home/me/dev/app/src/a.ts:3:8"
        ])
    );
}

// userShell

#[test]
fn the_login_shell_the_server_was_started_with_wins() {
    let mut d = Recorder::new("darwin", &[], "/cfg");
    d.env = vec![("SHELL".into(), "/opt/homebrew/bin/fish".into())];
    assert_eq!(user_shell(&d), "/opt/homebrew/bin/fish");
}

#[test]
fn without_one_the_platforms_default_zsh_on_a_mac_bash_elsewhere() {
    assert_eq!(
        user_shell(&Recorder::new("darwin", &[], "/cfg")),
        "/bin/zsh"
    );
    assert_eq!(
        user_shell(&Recorder::new("linux", &[], "/cfg")),
        "/bin/bash"
    );
}

// the openers on a Linux desktop

#[test]
fn kitty_detaches_at_the_folder_code_and_xdg_open_take_the_path() {
    let mut want = s(&["kitty", "--detach"]);
    want.extend(inst());
    want.extend(s(&["--directory", "/r"]));
    assert_eq!(linux_command_for("kitty", "/r", &inst()), Ok(want));
    assert_eq!(
        linux_command_for("code", "/r", &inst()),
        Ok(s(&["code", "/r"]))
    );
    assert_eq!(
        linux_command_for("finder", "/r", &inst()),
        Ok(s(&["xdg-open", "/r"]))
    );
    assert!(
        linux_command_for("terminal", "/r", &inst())
            .unwrap_err()
            .contains("Mac app")
    );
}

#[test]
fn a_repo_on_another_host_kitty_runs_the_ssh_session_code_the_remote_uri() {
    let mut want = s(&["kitty", "--detach"]);
    want.extend(inst());
    want.extend(s(&[
        "ssh",
        "-t",
        "--",
        "mini",
        "cd '/r' && exec \"$SHELL\" -l",
    ]));
    assert_eq!(
        linux_remote_command_for("kitty", "mini", "/r", &inst()),
        Ok(want)
    );
    assert_eq!(
        linux_remote_command_for("code", "mini", "/r", &inst()),
        Ok(s(&[
            "code",
            "--folder-uri",
            "vscode-remote://ssh-remote+mini/r"
        ]))
    );
    assert!(
        linux_remote_command_for("finder", "mini", "/r", &inst())
            .unwrap_err()
            .contains("another host")
    );
}

#[test]
fn the_agent_is_a_held_kitty_window_at_the_folder_or_over_ssh() {
    let mut want = s(&["kitty", "--detach"]);
    want.extend(inst());
    want.extend(s(&[
        "--hold",
        "--directory",
        "/r",
        "/bin/bash",
        "-l",
        "-i",
        "-c",
        "claude",
    ]));
    assert_eq!(
        linux_agent_args("/r", &ask(), "/bin/bash", &inst(), None),
        want
    );
    let mut want = s(&["kitty", "--detach"]);
    want.extend(inst());
    want.extend(s(&["--hold", "ssh", "-t", "--", "mini"]));
    want.push(format!("cd '/r' && {}", line(&opus_yolo())));
    assert_eq!(
        linux_agent_args("ssh://mini/r", &opus_yolo(), "/bin/bash", &inst(), None),
        want
    );
}

// a Claude provider on the opener's line

#[test]
fn rides_as_this_machines_settings_file_and_not_over_ssh_where_it_does_not_exist() {
    let local = with(json!({ "provider": "local" }));
    assert_eq!(
        agent_line(&local, None, &[], Some("/cfg/providers")),
        "claude --settings /cfg/providers/local.json --dangerously-skip-permissions"
    );
    assert_eq!(
        last(&ssh_session_args(
            "wsl",
            "/home/me/x",
            Session::Agent,
            &local
        )),
        "cd '/home/me/x' && claude --dangerously-skip-permissions"
    );
}

// harness.test.ts, "the shell's token in a typed line"

#[test]
fn codex_gets_the_reference_which_the_shell_expands_and_never_a_value() {
    let codex = with(json!({ "harness": "codex" }));
    let env = vec![
        ("CANOPY_TERM".to_string(), "t1".to_string()),
        ("CANOPY_TOKEN".to_string(), TOKEN_REF.to_string()),
    ];
    let l = agent_line(&codex, None, &env, None);
    assert!(l.contains(r#"-c 'shell_environment_policy.set.CANOPY_TOKEN="'"$CANOPY_TOKEN"'"'"#));
    assert!(!l.contains("cnp_"));
    let token = vec![("CANOPY_TOKEN".to_string(), TOKEN_REF.to_string())];
    assert!(!agent_line(&default_agent(), None, &token, None).contains("CANOPY_TOKEN"));
}

#[test]
fn no_other_word_is_ever_left_raw_from_settings_or_a_prompt() {
    let pwned = with(json!({ "yolo": false, "extra": "\u{1};echo pwned" }));
    assert_eq!(line(&pwned), "claude '\u{1};echo' pwned");
    assert_eq!(
        last(&agent_shell_command("/bin/zsh", &pwned, None)),
        "claude '\u{1};echo' pwned"
    );
    assert_eq!(
        agent_line(&ask(), Some("\u{1};echo pwned"), &[], None),
        "claude '\u{1};echo pwned'"
    );
}

// the openers run on a recording desk

#[test]
fn a_workspace_name_is_one_harmless_path_segment() {
    assert_eq!(safe_file_name("my web/app"), Ok("my_web_app".into()));
    assert_eq!(safe_file_name("..hidden"), Ok("_hidden".into()));
    assert_eq!(
        safe_file_name("a😀"),
        Ok("a__".into()),
        "one per UTF-16 unit"
    );
    assert_eq!(safe_file_name(""), Err("unusable workspace name: ".into()));
}

#[tokio::test]
async fn on_linux_each_opener_runs_its_command_and_a_missing_one_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().to_string_lossy().into_owned();
    let d = Recorder::new("linux", &["xdg-open", "code", "kitty"], &cfg);
    open_in(&d, "finder", "/r", &default_agent(), false)
        .await
        .unwrap();
    open_in(&d, "code", "/r", &default_agent(), false)
        .await
        .unwrap();
    open_file(&d, "ssh://mini/r", "a.ts", 7, None)
        .await
        .unwrap();
    let mut kitty = s(&["kitty", "--detach"]);
    kitty.extend(kitty_instance_args(&format!("{cfg}/kitty.sock")));
    kitty.extend(s(&["--directory", "/r"]));
    open_in(&d, "kitty", "/r", &default_agent(), false)
        .await
        .unwrap();
    assert_eq!(
        d.seen(),
        [
            s(&["xdg-open", "/r"]),
            s(&["code", "/r"]),
            s(&["code", "--remote", "ssh-remote+mini", "-g", "/r/a.ts:7"]),
            kitty,
        ]
    );
    let bare = Recorder::new("linux", &[], &cfg);
    assert_eq!(
        open_in(&bare, "finder", "/r", &default_agent(), false).await,
        Err("xdg-open is not on PATH here".into())
    );
    assert_eq!(
        open_file(&bare, "/r", "a.ts", 1, None).await,
        Err("the code CLI is not on PATH; opening a file needs it".into())
    );
    assert_eq!(
        open_in(&bare, "agent", "/r", &default_agent(), false).await,
        Err("the agent needs kitty on PATH here".into())
    );
    assert_eq!(
        open_in(&bare, "terminal", "/r", &default_agent(), false).await,
        Err("Terminal.app is a Mac app; use kitty on Linux".into())
    );
    assert!(bare.seen().is_empty(), "nothing ran");
}

#[tokio::test]
async fn a_failed_command_is_its_stderr_or_the_openers_own_words() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().to_string_lossy().into_owned();
    let mut d = Recorder::new("linux", &["xdg-open", "kitty"], &cfg);
    d.answer = Box::new(|argv| {
        Some(ExecResult::fail(
            1,
            if argv[0] == "xdg-open" {
                "  no handler \n"
            } else {
                ""
            },
        ))
    });
    assert_eq!(
        open_in(&d, "finder", "/r", &default_agent(), false).await,
        Err("no handler".into())
    );
    assert_eq!(
        open_in(&d, "kitty", "/r", &default_agent(), false).await,
        Err("failed to open kitty".into())
    );
    assert_eq!(
        open_in(&d, "agent", "/r", &default_agent(), false).await,
        Err("failed to open kitty for the agent".into())
    );
}

#[tokio::test]
async fn on_a_mac_the_agent_falls_back_to_terminal_when_kitty_does_not_open() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().to_string_lossy().into_owned();
    let mut d = Recorder::new("darwin", &[], &cfg);
    d.env = vec![("SHELL".into(), "/bin/zsh".into())];
    d.answer = Box::new(|argv| (argv[0] == "open").then(|| ExecResult::fail(1, "no kitty")));
    open_in(&d, "agent", "/r", &ask(), false).await.unwrap();
    let seen = d.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(
        seen[0],
        kitty_agent_args(
            "/r",
            "/bin/zsh",
            &ask(),
            &kitty_instance_args(&format!("{cfg}/kitty.sock")),
            Some(&format!("{cfg}/providers"))
        )
    );
    assert_eq!(seen[1], terminal_agent_args("/r", &ask(), false, None));
    // Finder is `open`, VS Code without its CLI is the app
    let d = Recorder::new("darwin", &[], &cfg);
    open_in(&d, "finder", "/r", &ask(), false).await.unwrap();
    open_in(&d, "code", "/r", &ask(), false).await.unwrap();
    open_in(&d, "terminal", "/r", &ask(), false).await.unwrap();
    assert_eq!(
        d.seen(),
        [
            s(&["open", "/r"]),
            s(&["open", "-a", "Visual Studio Code", "/r"]),
            s(&["open", "-a", "Terminal", "/r"]),
        ]
    );
    assert_eq!(
        open_in(&d, "finder", "ssh://mini/r", &ask(), false).await,
        Err("Finder cannot show a folder on another host".into())
    );
}

#[tokio::test]
async fn a_workspace_writes_its_file_under_the_config_dir_and_opens_it() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().to_string_lossy().into_owned();
    let d = Recorder::new("linux", &["code", "kitty"], &cfg);
    let repos = paths(&["/a/x", "ssh://mini/b/y"]);
    open_group(&d, "code", "my web", &repos, &|_| default_agent(), None)
        .await
        .unwrap();
    let file = format!("{cfg}/workspaces/my_web.code-workspace");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "{\n  \"folders\": [\n    {\n      \"path\": \"/a/x\"\n    },\n    {\n      \"uri\": \"vscode-remote://ssh-remote+mini/b/y\"\n    }\n  ]\n}\n"
    );
    open_group(&d, "kitty", "w", &repos, &|_| default_agent(), None)
        .await
        .unwrap();
    let session = format!("{cfg}/workspaces/w.kitty-session");
    assert!(
        std::fs::read_to_string(&session)
            .unwrap()
            .starts_with("new_tab x\ncd /a/x\nlaunch\n")
    );
    assert_eq!(
        d.seen(),
        [
            s(&["code", &file]),
            s(&["kitty", "--detach", "--session", &session]),
        ]
    );
    assert_eq!(
        open_group(&d, "code", "w", &[], &|_| default_agent(), None).await,
        Err("workspace has no repos".into())
    );
    assert_eq!(
        open_group(
            &d,
            "kitty",
            "w",
            &paths(&["/a\nlaunch x"]),
            &|_| default_agent(),
            None
        )
        .await,
        Err("invalid repo path: /a\nlaunch x".into())
    );
    // a window each for finder: every member runs, the first error wins
    let mut d = Recorder::new("linux", &["xdg-open"], &cfg);
    d.answer = Box::new(|argv| Some(ExecResult::fail(1, format!("no {}", argv[1]))));
    assert_eq!(
        open_group(
            &d,
            "finder",
            "w",
            &paths(&["/a", "/b"]),
            &|_| default_agent(),
            None
        )
        .await,
        Err("no /a".into())
    );
    assert_eq!(d.seen().len(), 2);
}
