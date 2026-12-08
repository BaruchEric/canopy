//! The pure parts of `bun run stage-token` (`src/core/stagetoken.ts`): one
//! command that mints a `claude setup-token` token and saves it as a stage
//! runner's `LOGIN_TOKEN_FILE` on a backend's host, so nobody copies a token
//! or types a path. `TokenFilter` reads the token out of what claude prints
//! and keeps it off the screen, `parse_token_args` says which host and which
//! logins, and `save_command` is what runs on the host with the token on its
//! stdin. Nothing here spawns or reads a file.

use crate::pathx::JS_S;
use crate::stagewire::{COORD_LOGIN, LOGIN_TOKEN_FILE, LoginSite, STAGES_LOGIN};
use regex::Regex;
use std::sync::LazyLock;

/// what the screen shows where claude printed the token
pub const TOKEN_MASK: &str = "(the token: saved for you, not shown)";

/// how every Anthropic key starts; a run of key characters after it is looked at whole
const START: &str = "sk-ant-";
const WHOLE_PREFIX: &str = "sk-ant-oat01-";

/// the terminal claude gets is at least this wide, so it prints a token (about 110 characters) on one line
pub const MINT_COLS: usize = 140;

pub const TOKEN_USAGE: &str =
    "usage: bun run stage-token [mini | desoto | here] [stages | coord | all]";

static JS_WS_RUN: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("[{JS_S}]+")).unwrap());
static ANY_TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"sk-ant-[A-Za-z0-9_-]+").unwrap());

fn is_key_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn is_whole_token(run: &str) -> bool {
    run.strip_prefix(WHOLE_PREFIX)
        .is_some_and(|rest| rest.len() >= 40 && rest.bytes().all(is_key_char))
}

/// how many of `text`'s last characters could be the start of `START`, cut short by the chunk's end
fn cut_prefix(text: &str) -> usize {
    let bytes = text.as_bytes();
    let start = START.as_bytes();
    let max = (start.len() - 1).min(bytes.len());
    for n in (1..=max).rev() {
        if start.starts_with(&bytes[bytes.len() - n..]) {
            return n;
        }
    }
    0
}

fn pad_end_spaces(text: &str, width: usize) -> String {
    if text.len() >= width {
        return text.to_string();
    }
    let mut out = String::with_capacity(width);
    out.push_str(text);
    for _ in 0..(width - text.len()) {
        out.push(' ');
    }
    out
}

/// Reads a setup-token token out of a terminal's output as it streams, and
/// gives back the text to show with the token replaced by `TOKEN_MASK`,
/// padded with spaces to the token's own width. A token cut by a chunk's end
/// is held until its last character has come, so no part of one reaches the
/// screen. claude colors the token and never breaks it while the terminal is
/// wide enough (`MINT_COLS`), so a token is one unbroken run of key characters.
#[derive(Debug, Default, Clone)]
pub struct TokenFilter {
    held: String,
    found: Option<String>,
}

impl TokenFilter {
    pub fn new() -> Self {
        Self::default()
    }

    /// the last whole token seen, or None
    pub fn token(&self) -> Option<&str> {
        self.found.as_deref()
    }

    pub fn push(&mut self, chunk: &str) -> String {
        let mut text = if self.held.is_empty() {
            chunk.to_string()
        } else {
            let mut joined = std::mem::take(&mut self.held);
            joined.push_str(chunk);
            joined
        };
        let mut out = String::new();
        loop {
            let Some(at) = text.find(START) else {
                let keep = cut_prefix(&text);
                let split = text.len() - keep;
                self.held = text[split..].to_string();
                out.push_str(&text[..split]);
                return out;
            };
            out.push_str(&text[..at]);
            let rest = &text[at..];
            let run_len = START.len()
                + rest.as_bytes()[START.len()..]
                    .iter()
                    .take_while(|b| is_key_char(**b))
                    .count();
            if run_len == rest.len() {
                // the run may go on in the next chunk
                self.held = rest.to_string();
                return out;
            }
            let run = &rest[..run_len];
            out.push_str(&self.take(run));
            text = rest[run_len..].to_string();
        }
    }

    /// the stream is over: what was held, shown or masked
    pub fn end(&mut self) -> String {
        let last = std::mem::take(&mut self.held);
        if last.starts_with(START) {
            self.take(&last)
        } else {
            last
        }
    }

    fn take(&mut self, run: &str) -> String {
        if !is_whole_token(run) {
            return run.to_string();
        }
        self.found = Some(run.to_string());
        // as wide as the token: claude redraws its screen in place without
        // clearing a line, so a shorter mask leaves the old line's end showing
        pad_end_spaces(TOKEN_MASK, run.len())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StageLoginName {
    Stages,
    Coord,
}

impl StageLoginName {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stages => "stages",
            Self::Coord => "coord",
        }
    }

    pub const fn site(self) -> LoginSite {
        match self {
            Self::Stages => STAGES_LOGIN,
            Self::Coord => COORD_LOGIN,
        }
    }

    /// the health check that says a saved token was read
    pub const fn check(self) -> &'static str {
        match self {
            Self::Stages => "stages' claude login",
            Self::Coord => "coordinator's claude login",
        }
    }
}

pub const LOGIN_SITES: &[(StageLoginName, LoginSite)] = &[
    (StageLoginName::Stages, STAGES_LOGIN),
    (StageLoginName::Coord, COORD_LOGIN),
];

pub const LOGIN_CHECK: &[(StageLoginName, &str)] = &[
    (StageLoginName::Stages, "stages' claude login"),
    (StageLoginName::Coord, "coordinator's claude login"),
];

fn env_nonempty<'a>(env: &'a [(String, String)], key: &str) -> Option<&'a str> {
    env.iter()
        .rev()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
        .filter(|v| !v.is_empty())
}

/// The backends by name and how ssh reaches each: `scripts/redeploy.sh`'s
/// own list, read from the same two variables so one setting moves both.
pub fn deploy_targets(env: &[(String, String)]) -> Vec<(String, String)> {
    let default_list;
    let list = match env_nonempty(env, "CANOPY_DEPLOY_TARGETS") {
        Some(v) => v,
        None => {
            let mini = env_nonempty(env, "CANOPY_DEPLOY_MINI").unwrap_or("macmini-2018");
            default_list = format!("mini={mini} desoto=eric@desoto-canopy");
            &default_list
        }
    };
    let mut out: Vec<(String, String)> = Vec::new();
    for pair in JS_WS_RUN.split(list) {
        if let Some(eq) = pair.find('=')
            && eq > 0
            && eq < pair.len() - 1
        {
            let k = &pair[..eq];
            let v = &pair[eq + 1..];
            if let Some(existing) = out.iter_mut().find(|(ek, _)| ek == k) {
                existing.1 = v.to_string();
            } else {
                out.push((k.to_string(), v.to_string()));
            }
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenPlan {
    Ok {
        /// the backend's name, or "here" for this machine
        backend: String,
        /// where ssh goes, or None to save on this machine
        dest: Option<String>,
        logins: Vec<StageLoginName>,
    },
    Err {
        error: String,
    },
}

/// Which host and which logins a run is for. With no backend named it is
/// the mini from a Mac, as for a redeploy, and this machine anywhere else
/// (a backend's own host). With no login named it is the stages'.
pub fn parse_token_args(args: &[&str], env: &[(String, String)], platform: &str) -> TokenPlan {
    let targets = deploy_targets(env);
    let mut backend: Option<String> = None;
    let mut which: Option<&str> = None;
    for &a in args {
        if a == "stages" || a == "coord" || a == "all" {
            if let Some(prev) = which {
                return TokenPlan::Err {
                    error: format!("two logins named, {prev} and {a}. {TOKEN_USAGE}"),
                };
            }
            which = Some(a);
        } else if a == "here" || targets.iter().any(|(k, _)| k == a) {
            if let Some(ref prev) = backend {
                return TokenPlan::Err {
                    error: format!("two backends named, {prev} and {a}. {TOKEN_USAGE}"),
                };
            }
            backend = Some(a.to_string());
        } else {
            let mut names: Vec<&str> = targets.iter().map(|(k, _)| k.as_str()).collect();
            names.push("here");
            return TokenPlan::Err {
                error: format!(
                    "{a} is not a backend ({}) or a login (stages, coord, all). {TOKEN_USAGE}",
                    names.join(", ")
                ),
            };
        }
    }
    let backend = backend.unwrap_or_else(|| {
        if platform == "darwin" && targets.iter().any(|(k, _)| k == "mini") {
            "mini".to_string()
        } else {
            "here".to_string()
        }
    });
    let logins = match which {
        Some("all") => vec![StageLoginName::Stages, StageLoginName::Coord],
        Some("coord") => vec![StageLoginName::Coord],
        _ => vec![StageLoginName::Stages],
    };
    let dest = if backend == "here" {
        None
    } else {
        targets
            .iter()
            .find(|(k, _)| k == &backend)
            .map(|(_, v)| v.clone())
    };
    TokenPlan::Ok {
        backend,
        dest,
        logins,
    }
}

/// a login's folder as the host's shell reads it
fn host_folder(site: &LoginSite) -> String {
    match site.folder.strip_prefix("~/") {
        Some(rest) => format!("$HOME/{rest}"),
        None => site.folder.to_string(),
    }
}

/// The shell line that says whether a login's folder is on the host: run
/// before a token is minted, so none is made for a host that has no place
/// for it.
pub fn folder_check(site: &LoginSite) -> String {
    let d = host_folder(site);
    format!("test -d \"{d}\" && test -w \"{d}\"")
}

/// The shell lines that save the token on their stdin as the login's
/// `LOGIN_TOKEN_FILE`: written whole beside it under a private mask, then
/// moved into place, so the runner never reads half a token. The folder
/// must be there already (compose mounts it); a host without it is not a
/// backend's. Prints nothing of the token.
pub fn save_command(site: &LoginSite) -> String {
    let d = host_folder(site);
    [
        "set -eu".to_string(),
        format!("d=\"{d}\""),
        "[ -d \"$d\" ] || { echo \"no $d on this host\" >&2; exit 3; }".to_string(),
        "umask 077".to_string(),
        format!("cat > \"$d/.{LOGIN_TOKEN_FILE}.new\""),
        format!(
            "[ -s \"$d/.{LOGIN_TOKEN_FILE}.new\" ] || {{ rm -f \"$d/.{LOGIN_TOKEN_FILE}.new\"; echo \"no token came through\" >&2; exit 4; }}"
        ),
        format!("mv -f \"$d/.{LOGIN_TOKEN_FILE}.new\" \"$d/{LOGIN_TOKEN_FILE}\""),
    ]
    .join("; ")
}

/// a token never rides in an error's words
pub fn without_tokens(text: &str) -> String {
    ANY_TOKEN.replace_all(text, TOKEN_MASK).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio};

    fn make_token() -> String {
        format!("sk-ant-oat01-{}", "a1B2_c3-".repeat(12))
    }

    fn run_chunks(chunks: &[&str]) -> (String, Option<String>) {
        let mut f = TokenFilter::new();
        let mut shown = String::new();
        for c in chunks {
            shown.push_str(&f.push(c));
        }
        shown.push_str(&f.end());
        (shown, f.token().map(str::to_string))
    }

    fn sample_screen(token: &str) -> String {
        format!(
            "\u{001b}[32m✓\u{001b}[39m Long-lived authentication token created successfully!\r\n\r\nYour OAuth token (valid for 1 year):\r\n\r\n\u{001b}[33m{token}\u{001b}[39m\r\n\r\nStore this token securely.\r\nUse this token by setting: export CLAUDE_CODE_OAUTH_TOKEN=<token>\r\n"
        )
    }

    #[test]
    fn finds_the_token_and_shows_the_screen_without_it() {
        let token = make_token();
        let masked = pad_end_spaces(TOKEN_MASK, token.len());
        let screen = sample_screen(&token);
        let (shown, found) = run_chunks(&[&screen]);
        assert_eq!(found.as_deref(), Some(token.as_str()));
        assert!(!shown.contains("sk-ant-oat01-"));
        assert_eq!(shown, screen.replace(&token, &masked));
    }

    #[test]
    fn a_token_cut_anywhere_by_a_chunks_end_never_reaches_the_screen_in_part() {
        let token = make_token();
        let masked = pad_end_spaces(TOKEN_MASK, token.len());
        let screen = sample_screen(&token);
        let boundaries: Vec<usize> = screen.char_indices().map(|(i, _)| i).skip(1).collect();
        for cut in boundaries {
            let mut f = TokenFilter::new();
            let first = f.push(&screen[..cut]);
            assert!(!first.contains("sk-ant-oat01-a"));
            let mut shown = first;
            shown.push_str(&f.push(&screen[cut..]));
            shown.push_str(&f.end());
            assert_eq!(f.token(), Some(token.as_str()));
            assert_eq!(shown, screen.replace(&token, &masked));
        }
    }

    #[test]
    fn one_character_at_a_time_gives_the_same_screen() {
        let token = make_token();
        let masked = pad_end_spaces(TOKEN_MASK, token.len());
        let screen = sample_screen(&token);
        let chars: Vec<String> = screen.chars().map(|c| c.to_string()).collect();
        let refs: Vec<&str> = chars.iter().map(String::as_str).collect();
        let (shown, found) = run_chunks(&refs);
        assert_eq!(found.as_deref(), Some(token.as_str()));
        assert_eq!(shown, screen.replace(&token, &masked));
    }

    #[test]
    fn a_token_that_ends_the_stream_is_taken_at_the_end() {
        let token = make_token();
        let masked = pad_end_spaces(TOKEN_MASK, token.len());
        let (shown, found) = run_chunks(&["here it is: ", &token[..30], &token[30..]]);
        assert_eq!(found.as_deref(), Some(token.as_str()));
        assert_eq!(shown, format!("here it is: {masked}"));
    }

    #[test]
    fn words_that_only_start_like_a_token_are_shown_as_they_are() {
        for text in [
            "a key starts sk-ant- and goes on\n",
            "sk-ant-api03-short\n",
            "sk-a",
            "ask-an",
            "risk-ant",
            "sk-ant-oat01-tooshort ",
        ] {
            let (shown, found) = run_chunks(&[text]);
            assert_eq!(found, None);
            assert_eq!(shown, text);
        }
    }

    #[test]
    fn the_last_whole_token_wins_and_each_is_masked() {
        let token = make_token();
        let masked = pad_end_spaces(TOKEN_MASK, token.len());
        let other = format!("sk-ant-oat01-{}", "z9".repeat(40));
        let other_masked = pad_end_spaces(TOKEN_MASK, other.len());
        let c1 = format!("{other}\n");
        let c2 = format!("{token}\n");
        let (shown, found) = run_chunks(&[&c1, &c2]);
        assert_eq!(found.as_deref(), Some(token.as_str()));
        assert_eq!(shown, format!("{other_masked}\n{masked}\n"));
    }

    #[test]
    fn parse_token_args_no_words_defaults() {
        assert_eq!(
            parse_token_args(&[], &[], "darwin"),
            TokenPlan::Ok {
                backend: "mini".into(),
                dest: Some("macmini-2018".into()),
                logins: vec![StageLoginName::Stages],
            }
        );
        assert_eq!(
            parse_token_args(&[], &[], "linux"),
            TokenPlan::Ok {
                backend: "here".into(),
                dest: None,
                logins: vec![StageLoginName::Stages],
            }
        );
    }

    #[test]
    fn parse_token_args_backend_and_login_in_either_order() {
        assert_eq!(
            parse_token_args(&["desoto", "stages"], &[], "darwin"),
            TokenPlan::Ok {
                backend: "desoto".into(),
                dest: Some("eric@desoto-canopy".into()),
                logins: vec![StageLoginName::Stages],
            }
        );
        assert_eq!(
            parse_token_args(&["all", "mini"], &[], "darwin"),
            TokenPlan::Ok {
                backend: "mini".into(),
                dest: Some("macmini-2018".into()),
                logins: vec![StageLoginName::Stages, StageLoginName::Coord],
            }
        );
        assert_eq!(
            parse_token_args(&["coord"], &[], "linux"),
            TokenPlan::Ok {
                backend: "here".into(),
                dest: None,
                logins: vec![StageLoginName::Coord],
            }
        );
        assert_eq!(
            parse_token_args(&["here", "all"], &[], "darwin"),
            TokenPlan::Ok {
                backend: "here".into(),
                dest: None,
                logins: vec![StageLoginName::Stages, StageLoginName::Coord],
            }
        );
    }

    #[test]
    fn deploy_targets_uses_redeploy_settings() {
        assert_eq!(
            deploy_targets(&[]),
            vec![
                ("mini".into(), "macmini-2018".into()),
                ("desoto".into(), "eric@desoto-canopy".into()),
            ]
        );
        let custom_mini = vec![("CANOPY_DEPLOY_MINI".into(), "macmini-ts".into())];
        assert_eq!(
            deploy_targets(&custom_mini)
                .into_iter()
                .find(|(k, _)| k == "mini")
                .map(|(_, v)| v),
            Some("macmini-ts".into())
        );
        let custom_list = vec![(
            "CANOPY_DEPLOY_TARGETS".into(),
            "lab=eric@lab  barn=barn.local".into(),
        )];
        assert_eq!(
            deploy_targets(&custom_list),
            vec![
                ("lab".into(), "eric@lab".into()),
                ("barn".into(), "barn.local".into()),
            ]
        );
        let single_lab = vec![("CANOPY_DEPLOY_TARGETS".into(), "lab=eric@lab".into())];
        assert_eq!(
            parse_token_args(&["lab"], &single_lab, "darwin"),
            TokenPlan::Ok {
                backend: "lab".into(),
                dest: Some("eric@lab".into()),
                logins: vec![StageLoginName::Stages],
            }
        );
        // a Mac whose list has no mini falls back to this machine, never a guess
        assert_eq!(
            parse_token_args(&[], &single_lab, "darwin"),
            TokenPlan::Ok {
                backend: "here".into(),
                dest: None,
                logins: vec![StageLoginName::Stages],
            }
        );
    }

    #[test]
    fn unknown_or_duplicate_args_refused_with_usage() {
        for args in [
            &["staging"][..],
            &["mini", "desoto"][..],
            &["stages", "coord"][..],
            &["--force"][..],
        ] {
            match parse_token_args(args, &[], "darwin") {
                TokenPlan::Err { error } => assert!(error.contains(TOKEN_USAGE), "{error}"),
                TokenPlan::Ok { .. } => panic!("expected error for {args:?}"),
            }
        }
    }

    fn run_sh(line: &str, home: &std::path::Path, stdin_text: &str) -> (i32, String) {
        let mut child = Command::new("sh")
            .args(["-c", line])
            .env_clear()
            .env(
                "PATH",
                std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into()),
            )
            .env("HOME", home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(stdin_text.as_bytes()).unwrap();
        }
        let out = child.wait_with_output().unwrap();
        (
            out.status.code().unwrap_or(1),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    #[test]
    fn host_folders_are_the_runners_own() {
        assert!(save_command(&STAGES_LOGIN).contains(r#"d="$HOME/.config/canopy-stages/claude""#));
        assert!(save_command(&COORD_LOGIN).contains(r#"d="$HOME/.config/canopy-coord/claude""#));
        assert_eq!(
            folder_check(&COORD_LOGIN),
            r#"test -d "$HOME/.config/canopy-coord/claude" && test -w "$HOME/.config/canopy-coord/claude""#
        );
    }

    #[test]
    fn saves_the_token_whole_private_over_an_old_one_and_leaves_nothing_beside_it() {
        let token = make_token();
        let home = tempfile::tempdir().unwrap();
        let site = LoginSite {
            folder: "~/stages/claude",
            ..STAGES_LOGIN
        };
        let dir = home.path().join("stages/claude");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("oauth-token.txt");
        std::fs::write(&file, "an old token\n").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();

        assert_eq!(run_sh(&folder_check(&site), home.path(), "").0, 0);
        let (code, err) = run_sh(&save_command(&site), home.path(), &format!("{token}\n"));
        assert_eq!((code, err.as_str()), (0, ""));
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            format!("{token}\n")
        );
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let mut entries: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        entries.sort();
        assert_eq!(entries, vec!["oauth-token.txt"]);
    }

    #[test]
    fn missing_folder_and_empty_stdin_refused_preserving_old_token() {
        let token = make_token();
        let home = tempfile::tempdir().unwrap();
        let site = LoginSite {
            folder: "~/stages/claude",
            ..STAGES_LOGIN
        };
        assert_ne!(run_sh(&folder_check(&site), home.path(), "").0, 0);
        let (code, err) = run_sh(&save_command(&site), home.path(), &format!("{token}\n"));
        assert_eq!(code, 3);
        assert!(err.contains("on this host"), "{err}");

        let dir = home.path().join("stages/claude");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("oauth-token.txt");
        std::fs::write(&file, "an old token\n").unwrap();
        let (empty_code, _) = run_sh(&save_command(&site), home.path(), "");
        assert_eq!(empty_code, 4);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "an old token\n");
        let entries: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["oauth-token.txt"]);
    }

    #[test]
    fn without_tokens_strips_tokens_from_errors() {
        let token = make_token();
        assert_eq!(
            without_tokens(&format!("401 for {token}: revoked")),
            format!("401 for {TOKEN_MASK}: revoked")
        );
        assert_eq!(without_tokens("nothing here"), "nothing here");
    }
}
