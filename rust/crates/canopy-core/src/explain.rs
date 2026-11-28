//! A permission prompt in plain words (`src/core/explain.ts`): what a shell
//! command does, step by step, and the few things worth a second look (it
//! deletes, writes, reaches the network, runs code, commits or pushes, or
//! works outside the project). The reading is a guide, never a guarantee.
//! It also lists the files a line writes, for a run's tool steps
//! (`written_paths`, FR-040), and says why a path is in a place code runs
//! from (`guarded_why`), which the review rules read.
//!
//! The TypeScript walks a line by UTF-16 unit; this walks it by character,
//! which reads the same since no character it acts on is outside the BMP.
//! Lengths and cuts a reader sees (a clipped path, a long pattern) count
//! UTF-16 units, as JavaScript's do.

use crate::pathx::{JS_S, js_len, js_trim};
use crate::shellwords::{exec_option, prog_name};
use regex::Regex;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::LazyLock;

/// `ExplainFlag`: what a human deciding on a prompt would want flagged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ExplainFlag {
    Deletes,
    Push,
    Commit,
    Outside,
    Network,
    Writes,
    Code,
}

/// `EXPLAIN_FLAGS`: the flags in the order shown.
pub const EXPLAIN_FLAGS: [ExplainFlag; 7] = [
    ExplainFlag::Deletes,
    ExplainFlag::Push,
    ExplainFlag::Commit,
    ExplainFlag::Outside,
    ExplainFlag::Network,
    ExplainFlag::Writes,
    ExplainFlag::Code,
];

impl ExplainFlag {
    /// `FLAG_WORDS`.
    pub fn words(self) -> &'static str {
        match self {
            ExplainFlag::Deletes => "deletes",
            ExplainFlag::Push => "pushes or publishes",
            ExplainFlag::Commit => "git commit",
            ExplainFlag::Outside => "outside the project",
            ExplainFlag::Network => "network",
            ExplainFlag::Writes => "writes files",
            ExplainFlag::Code => "runs code",
        }
    }
}

use ExplainFlag as F;

/// `Explained`: a line's reading. The three marks are left out of the JSON
/// when false, as the TypeScript leaves them out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Explained {
    pub says: String,
    pub flags: Vec<ExplainFlag>,
    #[serde(skip_serializing_if = "is_false")]
    pub vague: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub opaque: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub guarded: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/* ---------- splitting: a command line into its simple commands ---------- */

/// `SimpleCommand`: one simple command of a line.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SimpleCommand {
    pub words: Vec<String>,
    pub writes: Vec<String>,
    pub reads: Vec<String>,
    /// the surrounding subshell scopes, outermost first
    pub cwd_scopes: Option<Vec<usize>>,
    /// scopes entered before this command
    pub cwd_scope_starts: Option<Vec<usize>>,
    /// scopes exited after this command
    pub cwd_scope_ends: Option<Vec<usize>>,
    /// the pipeline (id, depth) it is in
    pub cwd_pipeline: Option<(usize, usize)>,
    pub heredoc: Option<String>,
}

enum Token {
    Word(String),
    Sep(&'static str),
    Redir(&'static str),
    Heredoc(String),
}

fn text(c: &[char], a: usize, b: usize) -> String {
    c[a.min(c.len())..b.min(c.len())].iter().collect()
}

fn find(c: &[char], ch: char, from: usize) -> Option<usize> {
    c.get(from..)?
        .iter()
        .position(|x| *x == ch)
        .map(|p| p + from)
}

/// `closeParen`: the text up to the `)` that closes a `$(` opened just
/// before `from`, quotes respected; the end is past the `)`.
fn close_paren(c: &[char], from: usize) -> (String, usize) {
    let mut depth = 1;
    let mut i = from;
    while i < c.len() {
        let ch = c[i];
        if ch == '\'' {
            i = find(c, '\'', i + 1).map_or(c.len(), |x| x + 1);
            continue;
        }
        if ch == '\\' {
            i += 2;
            continue;
        }
        if ch == '(' {
            depth += 1;
        }
        if ch == ')' {
            depth -= 1;
            if depth == 0 {
                return (text(c, from, i), i + 1);
            }
        }
        i += 1;
    }
    (text(c, from, c.len()), c.len())
}

const REDIRS: [&str; 9] = ["<<<", "<<-", "<<", ">>", ">&", "<&", ">|", ">", "<"];

/// `tokenize`: tokens of a command line, tolerant. Substitutions' inner
/// text goes to `subs`.
fn tokenize(s: &str, subs: &mut Vec<String>) -> Vec<Token> {
    let c: Vec<char> = s.chars().collect();
    let mut out: Vec<Token> = vec![];
    let mut word = String::new();
    let mut in_word = false;
    // heredoc delimiters waiting for the end of their line
    let mut pending: Vec<(String, bool)> = vec![];
    let mut want_delim: Option<bool> = None;
    macro_rules! end {
        () => {
            if in_word {
                if let Some(strip) = want_delim.take() {
                    pending.push((std::mem::take(&mut word), strip));
                } else {
                    out.push(Token::Word(std::mem::take(&mut word)));
                }
                word.clear();
                in_word = false;
            }
        };
    }
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        let next = c.get(i + 1).copied();
        if ch == '\\' && next == Some('\n') {
            i += 2;
            continue;
        }
        if ch == ' ' || ch == '\t' || ch == '\r' {
            end!();
            i += 1;
            continue;
        }
        if ch == '\n' {
            end!();
            i += 1;
            for (delim, strip) in std::mem::take(&mut pending) {
                let mut body: Vec<String> = vec![];
                while i < c.len() {
                    let nl = find(&c, '\n', i);
                    let line = text(&c, i, nl.unwrap_or(c.len()));
                    i = nl.map_or(c.len(), |n| n + 1);
                    let cmp = if strip {
                        line.trim_start_matches('\t').to_string()
                    } else {
                        line.clone()
                    };
                    if cmp == delim {
                        break;
                    }
                    body.push(line);
                }
                out.push(Token::Heredoc(body.join("\n")));
            }
            out.push(Token::Sep("\n"));
            continue;
        }
        if ch == '#' && !in_word {
            i = find(&c, '\n', i).unwrap_or(c.len());
            continue;
        }
        if ch == '\'' {
            let close = find(&c, '\'', i + 1);
            word.push_str(&text(&c, i + 1, close.unwrap_or(c.len())));
            in_word = true;
            i = close.map_or(c.len(), |x| x + 1);
            continue;
        }
        if ch == '"' {
            i += 1;
            in_word = true;
            while i < c.len() && c[i] != '"' {
                if c[i] == '\\' && i + 1 < c.len() {
                    word.push(c[i + 1]);
                    i += 2;
                    continue;
                }
                word.push(c[i]);
                i += 1;
            }
            i += 1;
            continue;
        }
        if ch == '\\' {
            if let Some(n) = next {
                word.push(n);
            }
            in_word = true;
            i += 2;
            continue;
        }
        if ch == '$' && next == Some('(') {
            let (inner, e) = close_paren(&c, i + 2);
            subs.push(inner);
            word.push_str("$(…)");
            in_word = true;
            i = e;
            continue;
        }
        if ch == '`' {
            let close = find(&c, '`', i + 1);
            subs.push(text(&c, i + 1, close.unwrap_or(c.len())));
            word.push_str("`…`");
            in_word = true;
            i = close.map_or(c.len(), |x| x + 1);
            continue;
        }
        if ch == ';' || ch == '|' || ch == '(' || ch == ')' {
            end!();
            let op: &'static str = match ch {
                '|' if next == Some('|') => "||",
                '|' => "|",
                ';' => ";",
                '(' => "(",
                _ => ")",
            };
            out.push(Token::Sep(op));
            i += op.len();
            continue;
        }
        if ch == '&' {
            if next == Some('>') {
                end!();
                let op = if c.get(i + 2) == Some(&'>') {
                    "&>>"
                } else {
                    "&>"
                };
                out.push(Token::Redir(op));
                i += op.len();
                continue;
            }
            end!();
            let op = if next == Some('&') { "&&" } else { "&" };
            out.push(Token::Sep(op));
            i += op.len();
            continue;
        }
        if ch == '>' || ch == '<' {
            // a file descriptor written right before it is part of the redirect
            if in_word && !word.is_empty() && word.bytes().all(|b| b.is_ascii_digit()) {
                word.clear();
                in_word = false;
            } else {
                end!();
            }
            let rest = text(&c, i, (i + 3).min(c.len()));
            let op = REDIRS
                .iter()
                .find(|op| rest.starts_with(**op))
                .copied()
                .unwrap_or(if ch == '>' { ">" } else { "<" });
            i += op.len();
            if op == "<<" || op == "<<-" {
                want_delim = Some(op == "<<-");
            } else {
                out.push(Token::Redir(op));
            }
            continue;
        }
        word.push(ch);
        in_word = true;
        i += 1;
    }
    // the last word, as `end` takes it, with nothing read after it
    if in_word {
        if let Some(strip) = want_delim.take() {
            pending.push((word, strip));
        } else {
            out.push(Token::Word(word));
        }
    }
    // a heredoc whose line never ended has no body
    for _ in 0..pending.len() {
        out.push(Token::Heredoc(String::new()));
    }
    out
}

/// `splitShell`: a command line as its simple commands, in order, those
/// inside `$(…)` and backticks after them. Never fails.
pub fn split_shell(line: &str) -> Vec<SimpleCommand> {
    let mut subs: Vec<String> = vec![];
    let tokens = tokenize(line, &mut subs);
    let mut out: Vec<SimpleCommand> = vec![];
    let mut cur = SimpleCommand::default();
    let mut scope_seq = 0usize;
    let mut pipeline_seq = 0usize;
    let mut scopes: Vec<usize> = vec![];
    let mut pending_starts: Vec<usize> = vec![];
    let mut pipelines: HashMap<usize, (usize, usize)> = HashMap::new();
    let flush = |cur: &mut SimpleCommand,
                 out: &mut Vec<SimpleCommand>,
                 scopes: &[usize],
                 pending_starts: &mut Vec<usize>,
                 pipelines: &HashMap<usize, (usize, usize)>| {
        if !cur.words.is_empty() || !cur.writes.is_empty() || cur.heredoc.is_some() {
            if !scopes.is_empty() {
                cur.cwd_scopes = Some(scopes.to_vec());
            }
            if !pending_starts.is_empty() {
                cur.cwd_scope_starts = Some(std::mem::take(pending_starts));
            }
            for depth in (0..=scopes.len()).rev() {
                if let Some(p) = pipelines.get(&depth) {
                    cur.cwd_pipeline = Some(*p);
                    break;
                }
            }
            out.push(std::mem::take(cur));
        }
        *cur = SimpleCommand::default();
    };
    let mut i = 0;
    while i < tokens.len() {
        match &tokens[i] {
            Token::Sep(op) => match *op {
                "(" => {
                    flush(&mut cur, &mut out, &scopes, &mut pending_starts, &pipelines);
                    scope_seq += 1;
                    scopes.push(scope_seq);
                    pending_starts.push(scope_seq);
                }
                ")" => {
                    flush(&mut cur, &mut out, &scopes, &mut pending_starts, &pipelines);
                    pipelines.remove(&scopes.len());
                    if let Some(id) = scopes.pop() {
                        let in_last = out
                            .last()
                            .and_then(|l| l.cwd_scopes.as_ref())
                            .is_some_and(|s| s.contains(&id));
                        if in_last {
                            let last = out.last_mut().expect("a last command");
                            last.cwd_scope_ends.get_or_insert_with(Vec::new).push(id);
                        } else if let Some(at) = pending_starts.iter().position(|x| *x == id) {
                            pending_starts.remove(at);
                        }
                    }
                }
                "|" => {
                    let depth = scopes.len();
                    pipelines.entry(depth).or_insert_with(|| {
                        pipeline_seq += 1;
                        (pipeline_seq, depth)
                    });
                    flush(&mut cur, &mut out, &scopes, &mut pending_starts, &pipelines);
                }
                "&" => {
                    let depth = scopes.len();
                    pipelines.entry(depth).or_insert_with(|| {
                        pipeline_seq += 1;
                        (pipeline_seq, depth)
                    });
                    flush(&mut cur, &mut out, &scopes, &mut pending_starts, &pipelines);
                    pipelines.remove(&scopes.len());
                }
                _ => {
                    flush(&mut cur, &mut out, &scopes, &mut pending_starts, &pipelines);
                    pipelines.remove(&scopes.len());
                }
            },
            Token::Heredoc(body) => {
                // the body belongs to the command that opened it
                if !cur.words.is_empty() {
                    cur.heredoc = Some(body.clone());
                } else if let Some(last) = out.last_mut() {
                    last.heredoc = Some(body.clone());
                }
            }
            Token::Redir(op) => {
                let Some(Token::Word(target)) = tokens.get(i + 1) else {
                    i += 1;
                    continue;
                };
                i += 1;
                if !(*op == ">&" || *op == "<&" || *op == "<<<") {
                    if op.contains('>') {
                        cur.writes.push(target.clone());
                    } else {
                        cur.reads.push(target.clone());
                    }
                }
            }
            Token::Word(v) => cur.words.push(v.clone()),
        }
        i += 1;
    }
    flush(&mut cur, &mut out, &scopes, &mut pending_starts, &pipelines);
    for sub in subs {
        out.extend(split_shell(&sub));
    }
    out
}

/* ---------- paths: what is inside the project ---------- */

/// `norm`: `p` against `base`, `.` and `..` folded, no trailing slash.
fn norm(p: &str, base: &str) -> String {
    let joined = if p.starts_with('/') {
        p.to_string()
    } else {
        format!("{base}/{p}")
    };
    let mut parts: Vec<&str> = vec![];
    for seg in joined.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            parts.pop();
        } else {
            parts.push(seg);
        }
    }
    format!("/{}", parts.join("/"))
}

/// `normalizeHomePath`: a home shorthand normalized without resolving it.
fn normalize_home_path(p: &str, base: &str) -> String {
    let joined = if p.starts_with('~') {
        p.to_string()
    } else {
        format!("{base}/{p}")
    };
    let mut parts = joined.split('/');
    let home = parts.next().unwrap_or("~");
    let mut tail: Vec<&str> = vec![];
    for seg in parts {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            tail.pop();
        } else {
            tail.push(seg);
        }
    }
    if tail.is_empty() {
        home.to_string()
    } else {
        format!("{home}/{}", tail.join("/"))
    }
}

fn inside(p: &str, root: &str) -> bool {
    p == root
        || p.starts_with(&if root == "/" {
            "/".to_string()
        } else {
            format!("{root}/")
        })
}

/// where paths are judged from: the project's folder and where the command is
#[derive(Debug, Clone)]
struct Where {
    root: Option<String>,
    cwd: String,
}

/// where a `cd ~` lands: a stand-in for the home folder
const HOME: &str = "/~home";

/// `s.slice(-n)` in UTF-16 units.
fn last_units(s: &str, n: usize) -> String {
    let mut out: Vec<char> = vec![];
    let mut used = 0;
    for ch in s.chars().rev() {
        let w = ch.len_utf16();
        if used + w > n {
            break;
        }
        used += w;
        out.push(ch);
    }
    out.into_iter().rev().collect()
}

/// `s.slice(0, n)` in UTF-16 units.
fn first_units(s: &str, n: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for ch in s.chars() {
        let w = ch.len_utf16();
        if used + w > n {
            break;
        }
        used += w;
        out.push(ch);
    }
    out
}

fn clip_path(p: &str) -> String {
    if js_len(p) > 48 {
        format!("…{}", last_units(p, 47))
    } else {
        p.to_string()
    }
}

/// `shown`: a path as the line shows it.
fn shown(p: &str, w: &Where) -> String {
    if p.starts_with('~') {
        return clip_path(p);
    }
    let abs = norm(p, &w.cwd);
    if abs == HOME || abs.starts_with(&format!("{HOME}/")) {
        return clip_path(&format!("~{}", &abs[HOME.len()..]));
    }
    let Some(root) = &w.root else {
        return clip_path(p);
    };
    if inside(&abs, root) {
        return clip_path(if &abs == root {
            "."
        } else {
            &abs[root.len() + 1..]
        });
    }
    clip_path(if p.starts_with('/') { p } else { &abs })
}

static DEV_FILE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^/dev/(?:null|stdout|stderr|stdin|fd/[0-9]+|tty)$").unwrap());

/// `outsidePath`: whether a word names a place outside the project.
fn outside_path(p: &str, w: &Where) -> bool {
    let Some(root) = &w.root else { return false };
    if p.contains("://") {
        return false;
    }
    if p.starts_with('~') {
        return true;
    }
    if DEV_FILE.is_match(p) {
        return false;
    }
    !inside(&norm(p, &w.cwd), root)
}

/// `pathy`: a word worth an outside check.
fn pathy(word: &str) -> bool {
    word.starts_with('~') || word.contains('/') || word == ".."
}

/// `reaches`: the places one argument may name: the word itself, an
/// option's value, an operand's value, a curl `@file`, and each part of a
/// colon or comma list.
pub fn reaches(arg: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let eq = arg.find('=');
    if arg.starts_with("--") {
        if let Some(e) = eq {
            out.push(arg[e + 1..].to_string());
        }
    } else if arg.starts_with('-') {
        let rest: String = arg.chars().skip(2).collect();
        if arg.chars().count() > 2 {
            out.push(rest);
        }
        if let Some(e) = eq {
            out.push(arg[e + 1..].to_string());
        }
    } else {
        out.push(arg.to_string());
        if let Some(e) = eq {
            out.push(arg[e + 1..].to_string());
        }
    }
    let mut more: Vec<String> = vec![];
    for v in &out {
        if let Some(rest) = v.strip_prefix('@') {
            more.push(rest.to_string());
        }
        if v.contains(':') && !v.contains("://") {
            more.extend(v.split(':').map(String::from));
        }
        if v.contains(',') {
            more.extend(v.split(',').map(String::from));
        }
    }
    out.into_iter()
        .chain(more)
        .filter(|v| !v.is_empty())
        .collect()
}

/// folders in a project whose files run code when something reads them
const GUARDED_DIRS: [&str; 9] = [
    ".git",
    ".canopy",
    ".claude",
    ".codex",
    ".vscode",
    ".husky",
    ".githooks",
    ".devcontainer",
    ".idea",
];
/// files that do the same
const GUARDED_FILES: [&str; 7] = [
    "package.json",
    ".npmrc",
    ".yarnrc",
    ".yarnrc.yml",
    "bunfig.toml",
    ".envrc",
    ".gitmodules",
];

/// `guardedPath`: whether a path is in a place code runs from, judged by
/// its parts below the project's own folder; with no project, or outside
/// it, by every part as written. Case is folded.
pub fn guarded_path(p: &str, root: Option<&str>, cwd: Option<&str>) -> bool {
    let cwd = cwd.unwrap_or(root.unwrap_or("/"));
    let abs = norm(p, cwd);
    let r = root.map(|r| norm(r, "/"));
    let segs: &str = match &r {
        Some(r) if inside(&abs, r) => &abs[r.len()..],
        _ => p,
    };
    segs.split('/').any(|x| {
        let low = x.to_lowercase();
        GUARDED_DIRS.contains(&low.as_str()) || GUARDED_FILES.contains(&low.as_str())
    })
}

/// `guardedWhy`: why a path inside a project is in a place code runs from,
/// in words, or None.
pub fn guarded_why(rel: &str) -> Option<String> {
    for x in rel.split('/') {
        let low = x.to_lowercase();
        if GUARDED_DIRS.contains(&low.as_str()) {
            return Some(format!("under {low}/, whose files run code"));
        }
        if GUARDED_FILES.contains(&low.as_str()) {
            return Some(format!("{low}, which names programs that run"));
        }
    }
    None
}

/* ---------- reading one simple command ---------- */

type Many = Rc<dyn Fn(usize) -> String>;

#[derive(Clone, Default)]
struct Part {
    /// parts with the same key fold into one
    key: String,
    one: String,
    many: Option<Many>,
    flags: Vec<ExplainFlag>,
    vague: bool,
    opaque: bool,
    guarded: bool,
}

fn part(
    key: impl Into<String>,
    one: impl Into<String>,
    many: Option<Many>,
    flags: &[ExplainFlag],
) -> Part {
    Part {
        key: key.into(),
        one: one.into(),
        many,
        flags: flags.to_vec(),
        ..Default::default()
    }
}

fn many(f: impl Fn(usize) -> String + 'static) -> Option<Many> {
    Some(Rc::new(f))
}

/// a step canopy only names
fn vague_part(key: impl Into<String>, one: impl Into<String>, flags: &[ExplainFlag]) -> Part {
    Part {
        vague: true,
        ..part(key, one, None, flags)
    }
}

/// only flags, no words
fn flag_part(flags: &[ExplainFlag]) -> Part {
    part("", "", None, flags)
}

/// no words: code runs that canopy cannot read
fn opaque() -> Part {
    Part {
        opaque: true,
        ..Default::default()
    }
}

fn outside_part() -> Part {
    part("outside", "", None, &[F::Outside])
}

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// `operands`: non-flag words, skipping the value of each option in `takes`.
fn operands(args: &[String], takes: &[&str]) -> Vec<String> {
    let mut out = vec![];
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--" {
            out.extend(args[i + 1..].iter().cloned());
            break;
        }
        if a.starts_with('-') && a != "-" {
            if takes.contains(&a.as_str()) {
                i += 1;
            }
            i += 1;
            continue;
        }
        out.push(a.clone());
        i += 1;
    }
    out
}

static HOST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[a-z]+://([^/?#]+)").unwrap());

fn host(url: &str) -> String {
    HOST.captures(url)
        .map_or(url.to_string(), |c| c[1].to_string())
}

fn lang_of(base: &str) -> Option<&'static str> {
    Some(match base {
        "python" | "python3" => "Python",
        "node" => "Node",
        "ruby" => "Ruby",
        "perl" => "Perl",
        "php" => "PHP",
        "deno" => "Deno",
        "osascript" => "AppleScript",
        _ => return None,
    })
}

const SHELLS: [&str; 8] = ["sh", "bash", "zsh", "dash", "fish", "ksh", "csh", "tcsh"];

const OPAQUE_PROGRAMS: [&str; 47] = [
    "sudo",
    "doas",
    "su",
    "watch",
    "ssh",
    "mosh",
    "parallel",
    "flock",
    "chroot",
    "strace",
    "dtrace",
    "script",
    "builtin",
    "eval",
    "source",
    ".",
    "awk",
    "gawk",
    "nawk",
    "mawk",
    "xargs",
    "vi",
    "vim",
    "nvim",
    "emacs",
    "ed",
    "ex",
    "tmux",
    "screen",
    "lua",
    "rscript",
    "tclsh",
    "expect",
    "gdb",
    "lldb",
    "crontab",
    "at",
    "batch",
    "defaults",
    "launchctl",
    "systemctl",
    "open",
    "xdg-open",
    "alias",
    "trap",
    "hash",
    "enable",
];

fn opaque_program(name: &str) -> bool {
    OPAQUE_PROGRAMS.contains(&name)
}

const PLAIN_ENV: [&str; 10] = [
    "GIT_AUTHOR_NAME",
    "GIT_AUTHOR_EMAIL",
    "GIT_COMMITTER_NAME",
    "GIT_COMMITTER_EMAIL",
    "CI",
    "NODE_ENV",
    "TZ",
    "LANG",
    "NO_COLOR",
    "FORCE_COLOR",
];

fn plain_env(name: &str) -> bool {
    PLAIN_ENV.contains(&name) || name.starts_with("LC_")
}

const DECLARERS: [&str; 5] = ["export", "declare", "typeset", "readonly", "local"];

/// `.` in a JavaScript regex: anything but a line terminator.
const DOT: &str = r"[^\n\r\x{2028}\x{2029}]";

/// The sed address, with JavaScript's `\s` and an ASCII `\d`.
fn sed_addr() -> String {
    let s = JS_S;
    format!(
        r"(?:[0-9]+|\$|/(?:\\{DOT}|[^/\\])*/)?(?:,(?:[0-9]+|\$|/(?:\\{DOT}|[^/\\])*/))?{s}*!?{s}*"
    )
}

static SED_SIMPLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^{}[pdqPD=]?$", sed_addr())).unwrap());
static SED_SUB: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"^{}([sy])([^\n\r\x{{2028}}\x{{2029}}])",
        sed_addr()
    ))
    .unwrap()
});

/// `plainSed`: a sed script canopy can read.
fn plain_sed(script: &str) -> bool {
    script.split([';', '\n']).all(|raw| {
        let piece = js_trim(raw);
        if piece.is_empty() || SED_SIMPLE.is_match(piece) {
            return true;
        }
        let Some(m) = SED_SUB.captures(piece) else {
            return false;
        };
        let kind = m[1].to_string();
        let d = regex::escape(&m[2]);
        let body = format!(r"(?:\\{DOT}|[^{d}\\])*");
        let flags = if kind == "s" { "[gpiI0-9]*" } else { "" };
        let full = format!(r"^{}[sy]{d}{body}{d}{body}{d}{flags}$", sed_addr());
        Regex::new(&full).is_ok_and(|r| r.is_match(piece))
    })
}

static SED_FILE_FLAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-[a-zA-Z]*f").unwrap());

/// `sedPlain`: a sed run `plain_sed` reads.
fn sed_plain(args: &[String]) -> bool {
    if args
        .iter()
        .any(|a| a == "-f" || a.starts_with("--file") || SED_FILE_FLAG.is_match(a))
    {
        return false;
    }
    let mut scripts: Vec<String> = vec![];
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "-e" || a == "--expression" {
            i += 1;
            scripts.push(args.get(i).cloned().unwrap_or_default());
        } else if let Some(rest) = a.strip_prefix("--expression=") {
            scripts.push(rest.to_string());
        }
        i += 1;
    }
    if scripts.is_empty() {
        scripts.push(
            operands(args, &["-l"])
                .into_iter()
                .find(|a| !a.is_empty())
                .unwrap_or_default(),
        );
    }
    scripts.iter().all(|s| plain_sed(s))
}

const WRAPPERS: [&str; 10] = [
    "sudo", "env", "time", "nohup", "nice", "timeout", "command", "exec", "doas", "stdbuf",
];

fn quiet_of(base: &str) -> Option<&'static str> {
    Some(match base {
        "pwd" => "prints the folder",
        "whoami" | "id" => "prints the user",
        "date" => "prints the date",
        "hostname" => "prints the host name",
        "uname" | "uptime" => "reads system info",
        "df" => "reads disk usage",
        "du" => "reads folder sizes",
        "printenv" => "reads the environment",
        "which" | "type" => "looks up a program",
        "ps" => "reads the process list",
        "lsof" => "reads open files",
        "sleep" => "waits",
        "tsc" => "type-checks",
        "stat" | "file" | "realpath" | "readlink" | "basename" | "dirname" => "reads file info",
        "diff" | "cmp" => "compares files",
        "md5sum" | "shasum" | "sha256sum" => "checksums files",
        "sort" | "uniq" | "cut" | "tr" | "jq" | "awk" | "column" => "filters output",
        "base64" | "xxd" | "od" | "hexdump" | "strings" => "reads file bytes",
        "kill" | "pkill" | "killall" => "stops a process",
        "pbcopy" => "copies to the clipboard",
        _ => return None,
    })
}

const SILENT: [&str; 13] = [
    "true", "false", "test", "[", "[[", ":", "set", "export", "local", "shift", "exit", "return",
    "wait",
];
const READERS: [&str; 5] = ["cat", "less", "more", "bat", "nl"];
const REMOVERS: [&str; 5] = ["rm", "rmdir", "unlink", "shred", "trash"];

fn starts_with_any(rest: &[String], a: &str) -> Option<String> {
    rest.iter()
        .find_map(|x| x.strip_prefix(a).map(String::from))
}

/// The value of an option given as `--opt=v` or `--opt v`.
fn option_value(rest: &[String], name: &str) -> Option<String> {
    if let Some(v) = starts_with_any(rest, &format!("{name}=")) {
        return Some(v);
    }
    let at = rest.iter().position(|a| a == name)?;
    rest.get(at + 1).cloned()
}

static SPACES_LT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"{JS_S}*<{DOT}*$")).unwrap());

fn git_part(args: &[String], w: &Where, who: Option<String>) -> Vec<Part> {
    let mut i = 0;
    let mut as_name = who;
    let mut parts: Vec<Part> = vec![];
    while i < args.len() && args[i].starts_with('-') {
        let a = &args[i];
        if a == "--config-env"
            || a.starts_with("--config-env=")
            || a == "--exec-path"
            || a.starts_with("--exec-path=")
        {
            parts.push(flag_part(&[F::Code]));
        }
        if a == "-c" || a == "-C" {
            let v = args.get(i + 1).map_or("", String::as_str);
            if a == "-c" && v.starts_with("user.name=") {
                as_name = Some(v["user.name=".len()..].to_string());
            } else if a == "-c" && !v.starts_with("user.email=") {
                parts.push(flag_part(&[F::Code]));
            }
            if a == "-C" && pathy(v) && outside_path(v, w) {
                parts.push(outside_part());
            }
            i += 2;
            continue;
        }
        i += 1;
    }
    let sub = args.get(i).cloned().unwrap_or_default();
    let rest: Vec<String> = args.get(i + 1..).unwrap_or(&[]).to_vec();
    let ops = operands(
        &rest,
        &["-m", "-c", "-C", "-F", "--author", "-b", "-B", "-u"],
    );
    let author = option_value(&rest, "--author");
    let has = |x: &str| rest.iter().any(|a| a == x);
    let g = |parts: &[Part], key: &str, one: String, flags: &[ExplainFlag]| -> Vec<Part> {
        let mut out = parts.to_vec();
        out.push(part(format!("git {key}"), one, None, flags));
        out
    };
    let out = option_value(&rest, "--output");
    if let Some(out) = out
        && ["diff", "show", "log", "shortlog", "reflog"].contains(&sub.as_str())
    {
        let what = if sub == "diff" || sub == "show" {
            "changes"
        } else {
            "history"
        };
        return g(
            &parts,
            "output",
            format!("writes git {what} to {out}"),
            &[F::Writes],
        );
    }
    match sub.as_str() {
        "status" => g(&parts, "status", "reads git status".into(), &[]),
        "diff" | "show" => g(&parts, "diff", "reads git changes".into(), &[]),
        "log" | "shortlog" | "reflog" | "blame" => {
            g(&parts, "log", "reads git history".into(), &[])
        }
        "rev-parse" | "ls-files" | "ls-tree" | "cat-file" | "describe" | "remote" | "grep" => {
            g(&parts, "info", "reads git info".into(), &[])
        }
        "config" => {
            if has("--get") || has("--list") || has("-l") || ops.len() < 2 {
                g(&parts, "info", "reads git info".into(), &[])
            } else {
                g(&parts, "config", "changes git config".into(), &[F::Writes])
            }
        }
        "branch" | "tag" => {
            if has("-d") || has("-D") || has("--delete") {
                let list = if ops.is_empty() {
                    String::new()
                } else {
                    format!(" {}", ops.join(", "))
                };
                return g(
                    &parts,
                    &format!("{sub} delete"),
                    format!("deletes {sub}{list}"),
                    &[F::Deletes],
                );
            }
            if ops.is_empty() || has("--list") || has("-l") {
                let what = if sub == "tag" { "tags" } else { "branches" };
                g(&parts, &sub, format!("lists {what}"), &[])
            } else {
                g(&parts, &sub, format!("makes a {sub}"), &[F::Writes])
            }
        }
        "add" => g(&parts, "add", "stages changes".into(), &[F::Writes]),
        "commit" => {
            let name = match author.filter(|a| !a.is_empty()) {
                Some(a) => Some(SPACES_LT.replace(&a, "").into_owned()),
                None => as_name,
            };
            let by = name
                .filter(|n| !n.is_empty())
                .map(|n| format!(" as {n}"))
                .unwrap_or_default();
            g(
                &parts,
                "commit",
                format!("commits to git{by}"),
                &[F::Commit],
            )
        }
        "push" => g(
            &parts,
            "push",
            format!(
                "pushes to {}",
                ops.first().map_or("the remote", String::as_str)
            ),
            &[F::Push, F::Network],
        ),
        "pull" => g(
            &parts,
            "pull",
            format!(
                "pulls from {}",
                ops.first().map_or("the remote", String::as_str)
            ),
            &[F::Network, F::Writes],
        ),
        "fetch" => g(
            &parts,
            "fetch",
            format!(
                "fetches from {}",
                ops.first().map_or("the remote", String::as_str)
            ),
            &[F::Network],
        ),
        "clone" => g(
            &parts,
            "clone",
            format!(
                "clones {}",
                ops.first().map_or("a repo".to_string(), |o| host(o))
            ),
            &[F::Network, F::Writes],
        ),
        "checkout" | "switch" | "restore" => g(
            &parts,
            "checkout",
            "switches branch or restores files".into(),
            &[F::Writes],
        ),
        "reset" => {
            if has("--hard") {
                g(
                    &parts,
                    "reset",
                    "resets the branch, dropping changes".into(),
                    &[F::Deletes, F::Writes],
                )
            } else {
                g(&parts, "reset", "resets the branch".into(), &[F::Writes])
            }
        }
        "clean" => g(
            &parts,
            "clean",
            "deletes untracked files".into(),
            &[F::Deletes],
        ),
        "rm" => g(&parts, "rm", "removes files from git".into(), &[F::Deletes]),
        "mv" => g(&parts, "mv", "moves files in git".into(), &[F::Writes]),
        "stash" => match ops.first().map(String::as_str) {
            Some("drop") => g(&parts, "stash drop", "drops a stash".into(), &[F::Deletes]),
            Some("clear") => g(
                &parts,
                "stash clear",
                "drops every stash".into(),
                &[F::Deletes],
            ),
            _ => g(&parts, "stash", "stashes changes".into(), &[F::Writes]),
        },
        "merge" | "rebase" | "cherry-pick" | "revert" | "am" | "apply" => {
            let one = match sub.as_str() {
                "cherry-pick" => "cherry-picks".to_string(),
                "am" => "applies patches".to_string(),
                "apply" => "applies a patch".to_string(),
                s => format!("{s}s"),
            };
            g(&parts, &sub, one, &[F::Writes])
        }
        "init" | "worktree" | "submodule" => {
            g(&parts, &sub, format!("runs git {sub}"), &[F::Writes])
        }
        "" => {
            let mut out = parts;
            out.push(vague_part("git", "runs git", &[]));
            out
        }
        _ => {
            let mut out = parts;
            out.push(vague_part(
                format!("git {sub}"),
                format!("runs git {sub}"),
                &[],
            ));
            out
        }
    }
}

/// `packagePart`: a package manager's line.
fn package_part(prog: &str, args: &[String]) -> Vec<Part> {
    let sub = args.first().cloned().unwrap_or_default();
    let ops = operands(args.get(1..).unwrap_or(&[]), &[]);
    let s = sub.as_str();
    if ["install", "i", "add", "ci", "sync"].contains(&s) {
        let one = if !ops.is_empty() && s == "add" {
            format!("adds {}", ops.join(", "))
        } else {
            "installs packages".into()
        };
        return vec![part("install", one, None, &[F::Network, F::Writes])];
    }
    if ["remove", "rm", "uninstall"].contains(&s) {
        return vec![part("uninstall", "removes packages", None, &[F::Writes])];
    }
    if s == "test" || s == "t" {
        return vec![part("test", "runs the tests", None, &[F::Code])];
    }
    if s == "run"
        && let Some(o) = ops.first().filter(|o| !o.is_empty())
    {
        let one = if prog == "uv" {
            format!("runs {o}")
        } else {
            format!("runs the {o} script")
        };
        return vec![part(format!("run {o}"), one, None, &[F::Code])];
    }
    if s == "x" || s == "dlx" || s == "exec" {
        let first = ops.first().cloned();
        return vec![part(
            format!("x {}", first.clone().unwrap_or_default()),
            format!(
                "runs {} via {prog}",
                first.unwrap_or_else(|| "a tool".into())
            ),
            None,
            &[F::Code],
        )];
    }
    if s == "pip" {
        return package_part("pip", args.get(1..).unwrap_or(&[]));
    }
    if s == "build" {
        return vec![part("build", "builds the project", None, &[F::Code])];
    }
    if s == "publish" {
        return vec![part(
            "publish",
            "publishes the package",
            None,
            &[F::Push, F::Network],
        )];
    }
    if !s.is_empty() && !s.starts_with('-') {
        return vec![vague_part(
            format!("{prog} {s}"),
            format!("runs {prog} {s}"),
            &[F::Code],
        )];
    }
    vec![vague_part(prog, format!("runs {prog}"), &[F::Code])]
}

const READ_KEYS: [&str; 9] = [
    "list",
    "read",
    "filter",
    "search",
    "count",
    "git status",
    "git diff",
    "git log",
    "git info",
];

/// `onlyReads`: a step's parts are a known reader's and nothing else.
fn only_reads(parts: &[Part]) -> bool {
    parts.iter().any(|p| READ_KEYS.contains(&p.key.as_str()))
        && parts.iter().all(|p| {
            !p.opaque
                && !p.vague
                && p.flags.iter().all(|f| *f == F::Outside)
                && (READ_KEYS.contains(&p.key.as_str()) || p.one.is_empty())
        })
}

/// `commandParts`: what one simple command does, marked guarded when a
/// word of it names a place code runs from, unless the step only reads.
fn command_parts(cmd: &SimpleCommand, w: &mut Where, root: Option<&str>) -> Vec<Part> {
    let from = w.cwd.clone();
    let mut parts = command_parts_of(cmd, w, root);
    let named: Vec<String> = cmd
        .words
        .iter()
        .flat_map(|x| reaches(x))
        .chain(cmd.writes.iter().cloned())
        .chain(cmd.reads.iter().cloned())
        .collect();
    if !only_reads(&parts) && named.iter().any(|x| guarded_path(x, root, Some(&from))) {
        parts.push(Part {
            guarded: true,
            ..Default::default()
        });
    }
    parts
}

struct NormalizedCommand {
    words: Vec<String>,
    who: Option<String>,
    hidden: Vec<Part>,
    assigned: Vec<String>,
}

static ASSIGN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^([A-Za-z_][A-Za-z0-9_]*)=({DOT}*)$")).unwrap());
static ASSIGN_LIKE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*=").unwrap());
static SPLIT_STRING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-[a-zA-Z]*S").unwrap());
static SUBST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[$`]").unwrap());
static BRACE_LIST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r",|\.\.").unwrap());

/// `normalizeCommandWords`: leading assignments and the wrappers both the
/// reading and the path extraction understand, stripped.
fn normalize_command_words(raw: &[String]) -> NormalizedCommand {
    let mut words: Vec<String> = raw.iter().filter(|x| !x.is_empty()).cloned().collect();
    let mut who: Option<String> = None;
    let mut hidden: Vec<Part> = vec![];
    let mut assigned: Vec<String> = vec![];
    loop {
        let first = words.first().cloned().unwrap_or_default();
        if let Some(c) = ASSIGN.captures(&first) {
            if &c[1] == "GIT_AUTHOR_NAME" || &c[1] == "GIT_COMMITTER_NAME" {
                who = Some(c[2].to_string());
            }
            assigned.push(first.clone());
            words.remove(0);
            continue;
        }
        let name = prog_name(&first);
        if opaque_program(&name)
            || (name == "env"
                && words.iter().any(|x| {
                    x == "-S" || x.starts_with("--split-string") || SPLIT_STRING.is_match(x)
                }))
        {
            hidden.push(opaque());
        }
        if words
            .iter()
            .any(|x| SUBST.is_match(x) || (x.contains('{') && BRACE_LIST.is_match(x)))
        {
            hidden.push(opaque());
        }
        if WRAPPERS.contains(&name.as_str()) {
            let mut k = 1;
            while k < words.len() {
                let wk = &words[k];
                let digit = wk.bytes().next().is_some_and(|b| b.is_ascii_digit());
                if !(wk.starts_with('-')
                    || ASSIGN_LIKE.is_match(wk)
                    || (name == "timeout" && digit))
                {
                    break;
                }
                if ASSIGN_LIKE.is_match(wk) {
                    assigned.push(wk.clone());
                }
                if name == "sudo" && (wk == "-u" || wk == "-g") {
                    k += 1;
                }
                if name == "nice" && wk == "-n" {
                    k += 1;
                }
                k += 1;
            }
            words = words.get(k..).unwrap_or(&[]).to_vec();
            continue;
        }
        break;
    }
    NormalizedCommand {
        words,
        who,
        hidden,
        assigned,
    }
}

static DOT_GLOB: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:^|/)\.[*?\[]").unwrap());
static INLINE_FLAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-[a-z]*[ce]$").unwrap());
static VOWEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[AEIOU]").unwrap());
static UNPACK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-?[a-z]*x").unwrap());
static URLISH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]+(?:\.[A-Za-z0-9_-]+)+(?:/|$)").unwrap());
static SENDS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^(?:-d|--data{DOT}*|-F|--form|-T)$")).unwrap());
static METHOD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:POST|PUT|PATCH|DELETE)$").unwrap());
static SCRIPT_FILE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.(?:ts|tsx|js|mjs|cjs)$").unwrap());

/// `flagOutside`: an outside part when the word reaches out of the project.
fn flag_outside(p: &str, w: &Where, parts: &mut Vec<Part>) {
    let out = |x: &String| DOT_GLOB.is_match(x) || (pathy(x) && outside_path(x, w));
    if reaches(p).iter().any(out) {
        parts.push(outside_part());
    }
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// `commandPartsOf`: what one simple command does, as parts. `w.cwd`
/// moves with a `cd`.
fn command_parts_of(cmd: &SimpleCommand, w: &mut Where, root: Option<&str>) -> Vec<Part> {
    let NormalizedCommand {
        words,
        who,
        hidden,
        mut assigned,
    } = normalize_command_words(&cmd.words);
    if DECLARERS.contains(&prog_name(words.first().map_or("", String::as_str)).as_str()) {
        assigned.extend(
            words
                .iter()
                .skip(1)
                .filter(|x| ASSIGN_LIKE.is_match(x))
                .cloned(),
        );
    }
    let mut parts: Vec<Part> = hidden;
    if assigned
        .iter()
        .any(|a| !plain_env(&a[..a.find('=').unwrap_or(a.len())]))
    {
        parts.push(opaque());
    }
    if !words.is_empty() && exec_option(&words).is_some() {
        parts.push(opaque());
    }
    if cmd
        .writes
        .iter()
        .chain(&cmd.reads)
        .any(|x| SUBST.is_match(x))
    {
        parts.push(opaque());
    }
    for a in &assigned {
        flag_outside(a, w, &mut parts);
    }
    for t in &cmd.writes {
        if t.starts_with("/dev/") {
            continue;
        }
        flag_outside(t, w, &mut parts);
        parts.push(part(
            "write",
            format!("writes {}", shown(t, w)),
            many(|n| format!("writes {}", plural(n, "file"))),
            &[F::Writes],
        ));
    }
    for t in &cmd.reads {
        flag_outside(t, w, &mut parts);
    }
    let Some(prog) = words.first().cloned() else {
        return parts;
    };
    let args: Vec<String> = words[1..].to_vec();
    let base = prog_name(&prog);
    if prog.contains('/') {
        flag_outside(&prog, w, &mut parts);
    }
    let ops = |takes: &[&str]| operands(&args, takes);
    let push = |mut parts: Vec<Part>, more: Vec<Part>| -> Vec<Part> {
        parts.extend(more);
        parts
    };

    // interpreters and shells: their snippet is code, never read for paths
    let lang: Option<String> = lang_of(&base)
        .map(String::from)
        .or_else(|| SHELLS.contains(&base.as_str()).then(|| "shell".to_string()));
    if let Some(lang) = lang {
        let inline = args.iter().position(|a| {
            INLINE_FLAG.is_match(a)
                || a == "-p"
                || a == "--eval"
                || a == "--print"
                || a == "--command"
                || a.starts_with("--eval=")
        });
        let skipped = inline.and_then(|at| args.get(at + 1));
        for a in &args {
            if inline.is_none() || Some(a) != skipped {
                flag_outside(a, w, &mut parts);
            }
        }
        if lang == "shell"
            && let Some(at) = inline
        {
            let script = args.get(at + 1).cloned().unwrap_or_default();
            parts.push(opaque());
            let more = explain_parts(&script, w, root);
            return push(parts, more);
        }
        if let Some(m) = args.iter().position(|a| a == "-m")
            && let Some(module) = args.get(m + 1).filter(|x| !x.is_empty())
        {
            parts.push(opaque());
            parts.push(part(
                format!("mod {module}"),
                format!("runs the {module} module with {lang}"),
                None,
                &[F::Code],
            ));
            return parts;
        }
        let file = if base == "deno" {
            operands(&args, &[]).into_iter().find(|a| a != "run")
        } else {
            operands(&args, &[]).into_iter().next()
        };
        let deno_snippet = base == "deno" && matches!(file.as_deref(), Some("eval" | "repl"));
        if inline.is_some()
            || deno_snippet
            || cmd.heredoc.is_some()
            || file.is_none()
            || file.as_deref() == Some("-")
        {
            parts.push(opaque());
            let an = if VOWEL.is_match(&lang) { "n" } else { "" };
            let l2 = lang.clone();
            parts.push(part(
                format!("snippet {lang}"),
                format!("runs a{an} {lang} snippet"),
                many(move |n| format!("runs {n} {l2} snippets")),
                &[F::Code],
            ));
            return parts;
        }
        let file = file.unwrap_or_default();
        let with = if lang == "shell" {
            "the shell".to_string()
        } else {
            lang.clone()
        };
        parts.push(part(
            format!("script {file}"),
            format!("runs {} with {with}", shown(&file, w)),
            None,
            &[F::Code],
        ));
        return parts;
    }

    if base == "cd" {
        let to = operands(&args, &[]).into_iter().next();
        if to.as_deref() == Some("-") {
            return parts;
        }
        w.cwd = match &to {
            None => "~".into(),
            Some(t) => norm(t, &w.cwd),
        };
        if to.as_ref().is_none_or(|t| t.starts_with('~')) {
            let rest: String = to
                .as_deref()
                .map(|t| t.chars().skip(1).collect())
                .unwrap_or_default();
            w.cwd = norm(&format!("{HOME}/{rest}"), "/");
            if root.is_some() {
                parts.push(outside_part());
            }
            return parts;
        }
        let to = to.unwrap_or_default();
        let target = if to.starts_with('/') {
            to
        } else {
            w.cwd.clone()
        };
        flag_outside(&target, w, &mut parts);
        return parts;
    }

    // every other program: its path-like words are checked against the project
    if base != "echo" && base != "printf" {
        for a in &args {
            flag_outside(a, w, &mut parts);
        }
    }
    let b = base.as_str();
    if SILENT.contains(&b) {
        return parts;
    }
    if b == "echo" || b == "printf" {
        if !cmd.writes.is_empty() {
            return parts;
        }
        parts.push(part("print", "prints text", None, &[]));
        return parts;
    }
    if b == "tree" && args.iter().any(|a| a.starts_with("-o")) {
        parts.push(part("write", "writes a file listing", None, &[F::Writes]));
        return parts;
    }
    if b == "ls" || b == "tree" || b == "exa" || b == "eza" {
        let dirs = ops(&["-I", "-L", "--ignore"]);
        if dirs.is_empty() {
            parts.push(part(
                "list",
                "lists files",
                many(|n| format!("lists files {n} times")),
                &[],
            ));
            return parts;
        }
        let more = dirs
            .iter()
            .map(|d| {
                part(
                    "list",
                    format!("lists files in {}", shown(d, w)),
                    many(|n| format!("lists files in {}", plural(n, "folder"))),
                    &[],
                )
            })
            .collect();
        return push(parts, more);
    }
    let reads = |parts: Vec<Part>, files: Vec<String>, w: &Where| -> Vec<Part> {
        let more = files
            .iter()
            .map(|f| {
                part(
                    "read",
                    format!("reads {}", shown(f, w)),
                    many(|n| format!("reads {}", plural(n, "file"))),
                    &[],
                )
            })
            .collect();
        push(parts, more)
    };
    if READERS.contains(&b) {
        let files = ops(&[]);
        if files.is_empty() {
            parts.push(part("filter", "filters output", None, &[]));
            return parts;
        }
        return reads(parts, files, w);
    }
    if b == "head" || b == "tail" {
        let files: Vec<String> = ops(&["-n", "-c"])
            .into_iter()
            .filter(|f| !digits(f))
            .collect();
        if files.is_empty() {
            parts.push(part("filter", "filters output", None, &[]));
            return parts;
        }
        return reads(parts, files, w);
    }
    if b == "wc" {
        let one = if args.iter().any(|a| a == "-l") {
            "counts lines"
        } else {
            "counts words"
        };
        parts.push(part("count", one, None, &[]));
        return parts;
    }
    if b == "sed" && !sed_plain(&args) {
        parts.push(opaque());
    }
    if b == "sed" || (b == "perl" && args.iter().any(|a| a == "-i")) {
        let in_place = args
            .iter()
            .any(|a| a.starts_with("-i") || a == "--in-place");
        if !in_place {
            parts.push(part("filter", "filters output", None, &[]));
            return parts;
        }
        let all = ops(&["-e", "-f"]);
        let skip = if args.iter().any(|a| a == "-e") { 0 } else { 1 };
        let files: Vec<String> = all.into_iter().skip(skip).collect();
        let what = if files.len() == 1 {
            shown(&files[0], w)
        } else {
            plural(files.len(), "file")
        };
        parts.push(part(
            "edit",
            format!("edits {what} in place"),
            None,
            &[F::Writes],
        ));
        return parts;
    }
    if ["grep", "rg", "ag", "egrep", "fgrep"].contains(&b) {
        let e_idx = args.iter().position(|a| a == "-e");
        let rest = ops(&[
            "-e",
            "-f",
            "-A",
            "-B",
            "-C",
            "-m",
            "-g",
            "-t",
            "--type",
            "--glob",
            "--max-count",
        ]);
        let pattern = match e_idx {
            Some(at) => args.get(at + 1).cloned().unwrap_or_default(),
            None => rest.first().cloned().unwrap_or_default(),
        };
        let place: Vec<String> = if e_idx.is_some() {
            rest
        } else {
            rest.into_iter().skip(1).collect()
        };
        let pat = if js_len(&pattern) > 32 {
            format!("{}…", first_units(&pattern, 31))
        } else {
            pattern
        };
        let tail = match place.len() {
            0 => String::new(),
            1 => format!(" in {}", shown(&place[0], w)),
            n => format!(" in {}", plural(n, "place")),
        };
        parts.push(part(
            "search",
            format!("searches for {pat}{tail}"),
            many(|n| format!("runs {n} searches")),
            &[],
        ));
        return parts;
    }
    if b == "find" || b == "fd" {
        let start: Vec<&String> = if b == "find" {
            args.iter()
                .enumerate()
                .filter(|(i, a)| {
                    !a.starts_with('-') && args[..*i].iter().all(|x| !x.starts_with('-'))
                })
                .map(|(_, a)| a)
                .collect()
        } else {
            vec![]
        };
        let mut flags: Vec<ExplainFlag> = vec![];
        let exec_at = args.iter().position(|a| {
            a == "-exec" || a == "-execdir" || a == "-ok" || a == "-x" || a == "--exec"
        });
        let runs = exec_at
            .and_then(|at| args.get(at + 1))
            .cloned()
            .unwrap_or_default();
        let runs_base = runs.rsplit('/').next().unwrap_or("");
        if args.iter().any(|a| a == "-delete") || REMOVERS.contains(&runs_base) {
            flags.push(F::Deletes);
        }
        if exec_at.is_some() {
            flags.push(F::Code);
        }
        let place = match start.first() {
            Some(s) if !s.is_empty() && s.as_str() != "." => format!(" in {}", shown(s, w)),
            _ => String::new(),
        };
        let verb = if flags.contains(&F::Deletes) {
            "finds and deletes files"
        } else {
            "finds files"
        };
        parts.push(part(
            format!("find{place}"),
            format!("{verb}{place}"),
            None,
            &flags,
        ));
        return parts;
    }
    if b == "rm" || b == "rmdir" || b == "unlink" || b == "trash" {
        let more = ops(&[])
            .iter()
            .map(|f| {
                part(
                    "delete",
                    format!("deletes {}", shown(f, w)),
                    many(|n| format!("deletes {}", plural(n, "file"))),
                    &[F::Deletes],
                )
            })
            .collect();
        return push(parts, more);
    }
    if b == "shred" {
        let more = ops(&["-n", "-s"])
            .iter()
            .map(|f| {
                part(
                    "shred",
                    format!("shreds {}", shown(f, w)),
                    many(|n| format!("shreds {}", plural(n, "file"))),
                    &[F::Deletes],
                )
            })
            .collect();
        return push(parts, more);
    }
    if b == "truncate" {
        let files = ops(&["-s", "-r", "--size", "--reference"]);
        let what = if files.len() == 1 {
            shown(&files[0], w)
        } else {
            plural(files.len(), "file")
        };
        parts.push(part(
            "truncate",
            format!("truncates {what}"),
            None,
            &[F::Deletes, F::Writes],
        ));
        return parts;
    }
    if b == "crontab" {
        if args.iter().any(|a| a == "-r") {
            parts.push(part(
                "crontab -r",
                "removes the crontab",
                None,
                &[F::Deletes],
            ));
            return parts;
        }
        if args.iter().any(|a| a == "-l") {
            parts.push(part("crontab", "reads the crontab", None, &[]));
        } else {
            parts.push(part("crontab", "replaces the crontab", None, &[F::Writes]));
        }
        return parts;
    }
    if b == "mkdir" {
        let more = ops(&["-m"])
            .iter()
            .map(|d| {
                part(
                    "mkdir",
                    format!("makes folder {}", shown(d, w)),
                    many(|n| format!("makes {}", plural(n, "folder"))),
                    &[F::Writes],
                )
            })
            .collect();
        return push(parts, more);
    }
    if b == "touch" {
        let more = ops(&[])
            .iter()
            .map(|f| {
                part(
                    "touch",
                    format!("creates {}", shown(f, w)),
                    many(|n| format!("creates {}", plural(n, "file"))),
                    &[F::Writes],
                )
            })
            .collect();
        return push(parts, more);
    }
    if b == "tee" {
        let more = ops(&[])
            .iter()
            .map(|f| {
                part(
                    "write",
                    format!("writes {}", shown(f, w)),
                    many(|n| format!("writes {}", plural(n, "file"))),
                    &[F::Writes],
                )
            })
            .collect();
        return push(parts, more);
    }
    if b == "cp" || b == "mv" || b == "ln" || b == "install" {
        let verb = match b {
            "mv" => "moves",
            "ln" => "links",
            _ => "copies",
        };
        let o = ops(&["-t", "-S"]);
        let what = if o.len() > 2 {
            plural(o.len() - 1, "file")
        } else {
            shown(o.first().map_or("", String::as_str), w)
        };
        let to = match o.last() {
            Some(t) if !t.is_empty() && o.len() > 1 => format!(" to {}", shown(t, w)),
            _ => String::new(),
        };
        parts.push(part(b, format!("{verb} {what}{to}"), None, &[F::Writes]));
        return parts;
    }
    if b == "chmod" || b == "chown" || b == "chgrp" {
        parts.push(part("perm", "changes file permissions", None, &[F::Writes]));
        return parts;
    }
    if ["tar", "zip", "unzip", "gzip", "gunzip"].contains(&b) {
        let one = if b == "unzip" || b == "gunzip" || args.iter().any(|a| UNPACK.is_match(a)) {
            "unpacks files"
        } else {
            "packs files"
        };
        parts.push(part("pack", one, None, &[F::Writes]));
        return parts;
    }
    if ["curl", "wget", "http", "xh"].contains(&b) {
        let o = ops(&[
            "-o",
            "-X",
            "-d",
            "-H",
            "-u",
            "-F",
            "-A",
            "-e",
            "-w",
            "-T",
            "--data",
            "--header",
            "--output",
            "--request",
            "--user",
            "--form",
            "-O",
            "--max-time",
            "-m",
        ]);
        let urls: Vec<String> = o
            .into_iter()
            .filter(|a| a.contains("://") || URLISH.is_match(a))
            .collect();
        let writes = args
            .iter()
            .any(|a| a == "-o" || a == "--output" || a == "-O" || a == "-T")
            || b == "wget";
        let method_at = args.iter().position(|a| a == "-X").map_or(0, |at| at + 1);
        let sends = args.iter().any(|a| SENDS.is_match(a))
            || METHOD.is_match(args.get(method_at).map_or("", String::as_str));
        let flags: Vec<ExplainFlag> = if writes {
            vec![F::Network, F::Writes]
        } else {
            vec![F::Network]
        };
        if urls.is_empty() {
            parts.push(part(
                "fetch",
                "fetches a URL",
                many(|n| format!("fetches {}", plural(n, "URL"))),
                &flags,
            ));
            return parts;
        }
        let more = urls
            .iter()
            .map(|u| {
                if sends {
                    part(
                        format!("send {}", host(u)),
                        format!("sends a request to {}", host(u)),
                        None,
                        &flags,
                    )
                } else {
                    part(
                        "fetch",
                        format!("fetches {}", host(u)),
                        many(|n| format!("fetches {}", plural(n, "URL"))),
                        &flags,
                    )
                }
            })
            .collect();
        return push(parts, more);
    }
    if b == "ssh" || b == "mosh" {
        let to = ops(&["-p", "-i", "-o", "-l", "-J", "-F"])
            .into_iter()
            .next()
            .unwrap_or_else(|| "a host".into());
        parts.push(part(
            "ssh",
            format!("connects to {to}"),
            None,
            &[F::Network, F::Code],
        ));
        return parts;
    }
    if b == "scp" || b == "rsync" || b == "sftp" {
        parts.push(part(
            "copy-net",
            "copies files over the network",
            None,
            &[F::Network, F::Writes],
        ));
        return parts;
    }
    if [
        "ping",
        "dig",
        "nslookup",
        "nc",
        "telnet",
        "host",
        "traceroute",
    ]
    .contains(&b)
    {
        let what = ops(&[])
            .into_iter()
            .next()
            .unwrap_or_else(|| "the network".into());
        parts.push(part("net", format!("checks {what}"), None, &[F::Network]));
        return parts;
    }
    if b == "git" {
        let more = git_part(&args, w, who);
        return push(parts, more);
    }
    if b == "gh" {
        let o = operands(&args, &[]);
        let deletes = o
            .iter()
            .take(3)
            .any(|a| a == "delete" || a == "remove" || a == "rm");
        let key = format!(
            "gh {}",
            args.iter().take(2).cloned().collect::<Vec<_>>().join(" ")
        );
        let said = o.iter().take(2).cloned().collect::<Vec<_>>().join(" ");
        let flags: &[ExplainFlag] = if deletes {
            &[F::Deletes, F::Network]
        } else {
            &[F::Network]
        };
        parts.push(part(
            key,
            format!(
                "uses GitHub: {}",
                if said.is_empty() { "gh" } else { &said }
            ),
            None,
            flags,
        ));
        return parts;
    }
    if b == "aws" {
        let o = operands(&args, &["--profile", "--region", "--output", "--query"]);
        let deletes = o.iter().any(|a| {
            a == "rm" || a == "rb" || a.starts_with("delete-") || a.starts_with("terminate-")
        });
        let writes = o.first().map(String::as_str) == Some("s3")
            && ["cp", "mv", "sync"].contains(&o.get(1).map_or("", String::as_str));
        let flags: &[ExplainFlag] = if deletes {
            &[F::Deletes, F::Network]
        } else if writes {
            &[F::Network, F::Writes]
        } else {
            &[F::Network]
        };
        let two = o.iter().take(2).cloned().collect::<Vec<_>>().join(" ");
        parts.push(part(
            format!("aws {two}"),
            format!("uses AWS: {}", if two.is_empty() { "aws" } else { &two }),
            None,
            flags,
        ));
        return parts;
    }
    if ["firebase", "vercel", "netlify", "wrangler", "fly", "flyctl"].contains(&b) {
        let sub = operands(&args, &[]).into_iter().next();
        let deploys = matches!(sub.as_deref(), Some("deploy" | "publish"))
            || args.iter().any(|a| a == "--prod")
            || (b == "vercel" && sub.is_none());
        if deploys {
            parts.push(part(
                format!("deploy {b}"),
                format!("deploys with {b}"),
                None,
                &[F::Push, F::Network],
            ));
            return parts;
        }
        let s = sub.unwrap_or_default();
        let one = if s.is_empty() {
            format!("runs {b}")
        } else {
            format!("runs {b} {s}")
        };
        parts.push(vague_part(format!("{b} {s}"), one, &[F::Network]));
        return parts;
    }
    if [
        "bun", "npm", "pnpm", "yarn", "uv", "pip", "pip3", "cargo", "go",
    ]
    .contains(&b)
    {
        if b == "bun"
            && let Some(first) = args
                .first()
                .filter(|a| !a.is_empty() && SCRIPT_FILE.is_match(a))
        {
            parts.push(part(
                format!("script {first}"),
                format!("runs {} with Bun", shown(first, w)),
                None,
                &[F::Code],
            ));
            return parts;
        }
        if b == "bun"
            && args
                .iter()
                .any(|a| a == "-e" || a == "--eval" || a == "-p" || a == "--print")
        {
            parts.push(opaque());
            parts.push(part("snippet Bun", "runs a Bun snippet", None, &[F::Code]));
            return parts;
        }
        let more = package_part(b, &args);
        return push(parts, more);
    }
    if ["bunx", "npx", "uvx", "pnpx"].contains(&b) {
        let tool = operands(&args, &[])
            .into_iter()
            .next()
            .unwrap_or_else(|| "a tool".into());
        parts.push(part(
            format!("x {tool}"),
            format!("runs {tool} via {b}"),
            None,
            &[F::Code],
        ));
        return parts;
    }
    if b == "xargs" {
        let rest = operands(&args, &["-n", "-I", "-P", "-L", "-d", "-s"]);
        if rest.is_empty() {
            parts.push(part("print", "prints text", None, &[]));
            return parts;
        }
        let inner = SimpleCommand {
            words: rest,
            ..Default::default()
        };
        let more = command_parts(&inner, w, root);
        return push(parts, more);
    }
    if b == "eval" || b == "source" || b == "." {
        let one = if b == "eval" {
            "runs a shell snippet".to_string()
        } else {
            format!(
                "runs {} in this shell",
                shown(args.first().map_or("a file", String::as_str), w)
            )
        };
        parts.push(part(b, one, None, &[F::Code]));
        return parts;
    }
    if b == "open" || b == "xdg-open" {
        let what = match ops(&[]).first() {
            Some(o) if !o.is_empty() => shown(o, w),
            _ => "something".into(),
        };
        parts.push(part("open", format!("opens {what}"), None, &[]));
        return parts;
    }
    if b == "docker" || b == "podman" || b == "kubectl" {
        let o = operands(&args, &[]);
        let sub = o.first().cloned();
        if o.iter()
            .take(2)
            .any(|a| a == "rm" || a == "rmi" || a == "prune" || a == "delete")
        {
            let two = o.iter().take(2).cloned().collect::<Vec<_>>().join(" ");
            parts.push(part(
                format!("{b} delete"),
                format!("deletes with {b} {two}"),
                None,
                &[F::Deletes],
            ));
            return parts;
        }
        let s = sub.unwrap_or_default();
        let one = if s.is_empty() {
            format!("runs {b}")
        } else {
            format!("runs {b} {s}")
        };
        parts.push(vague_part(format!("{b} {s}"), one, &[F::Code]));
        return parts;
    }
    if b == "make" {
        let s = operands(&args, &[]).into_iter().next().unwrap_or_default();
        let one = if s.is_empty() {
            "runs make".to_string()
        } else {
            format!("runs make {s}")
        };
        parts.push(part(format!("make {s}"), one, None, &[F::Code]));
        return parts;
    }
    if let Some(q) = quiet_of(b) {
        parts.push(part(q, q, None, &[]));
        return parts;
    }
    if prog.contains('/') {
        flag_outside(&prog, w, &mut parts);
        parts.push(vague_part(
            format!("run {prog}"),
            format!("runs {}", shown(&prog, w)),
            &[F::Code],
        ));
        return parts;
    }
    let shown_name = prog.rsplit('/').next().unwrap_or("").to_string();
    parts.push(vague_part(
        format!("run {shown_name}"),
        format!("runs {shown_name}"),
        &[F::Code],
    ));
    parts
}

/// `explainParts`: every part of a line, `w.cwd` moving with its `cd`s.
fn explain_parts(line: &str, w: &mut Where, root: Option<&str>) -> Vec<Part> {
    split_shell(line)
        .iter()
        .flat_map(|c| command_parts(c, w, root))
        .collect()
}

/// steps named before the rest is only counted
const MAX_STEPS: usize = 5;

fn fold(parts: &[Part]) -> Explained {
    let mut groups: Vec<(String, Vec<&Part>)> = vec![];
    let mut flags: HashSet<ExplainFlag> = HashSet::new();
    let mut vague = false;
    let mut opaque = false;
    let mut guarded = false;
    for p in parts {
        flags.extend(p.flags.iter().copied());
        vague |= p.vague;
        opaque |= p.opaque;
        guarded |= p.guarded;
        if p.one.is_empty() {
            continue;
        }
        match groups.iter_mut().find(|(k, _)| *k == p.key) {
            Some((_, g)) => g.push(p),
            None => groups.push((p.key.clone(), vec![p])),
        }
    }
    let mut phrases: Vec<String> = vec![];
    for (_, g) in &groups {
        let Some(first) = g.first() else { continue };
        let mut distinct: Vec<&str> = vec![];
        for p in g {
            if !distinct.contains(&p.one.as_str()) {
                distinct.push(&p.one);
            }
        }
        let phrase = match &first.many {
            Some(m) if distinct.len() > 1 => m(distinct.len()),
            _ => first.one.clone(),
        };
        if !phrases.contains(&phrase) {
            phrases.push(phrase);
        }
    }
    let says = if phrases.is_empty() {
        "runs a shell command".to_string()
    } else if phrases.len() > MAX_STEPS {
        format!(
            "{}, and {} more steps",
            phrases[..MAX_STEPS].join(", "),
            phrases.len() - MAX_STEPS
        )
    } else if phrases.len() == 1 {
        phrases[0].clone()
    } else {
        format!(
            "{} and {}",
            phrases[..phrases.len() - 1].join(", "),
            phrases[phrases.len() - 1]
        )
    };
    Explained {
        says,
        flags: EXPLAIN_FLAGS
            .into_iter()
            .filter(|f| flags.contains(f))
            .collect(),
        vague: vague || phrases.is_empty(),
        opaque,
        guarded,
    }
}

/// `explainCommand`: a shell command in plain words. `root` is the
/// project's folder (no root, no outside), `cwd` where the command runs
/// when the request says, else the project's folder. An empty string reads
/// as absent, as JavaScript's truthiness has it.
pub fn explain_command(command: &str, root: Option<&str>, cwd: Option<&str>) -> Explained {
    let root = root.filter(|r| !r.is_empty());
    let cwd = cwd.filter(|c| !c.is_empty());
    let r = root.map(|r| norm(r, "/"));
    let start = match cwd {
        Some(c) => norm(c, r.as_deref().unwrap_or("/")),
        None => r.clone().unwrap_or_else(|| "/".into()),
    };
    let mut w = Where {
        root: r.clone(),
        cwd: start.clone(),
    };
    let mut parts = explain_parts(command, &mut w, r.as_deref());
    if let Some(r) = &r
        && cwd.is_some()
        && !inside(&start, r)
    {
        parts.push(outside_part());
    }
    fold(&parts)
}

/// `WrittenPaths`: what a Bash line writes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WrittenPaths {
    /// files the line writes, moves, removes or restores, as paths from
    /// `root`; one outside it is kept absolute
    pub paths: Vec<String>,
    /// folders a command moved or removed whole
    pub dirs: Vec<String>,
    /// the line was opaque or vague, or a later relative path had an
    /// unknown cwd
    pub unknown: bool,
}

/// `writtenPath`: a shell path in the touched set, relative to `root`
/// inside it, absolute outside.
fn written_path(p: &str, root: &str, cwd: &str) -> Option<String> {
    if p.is_empty() {
        return None;
    }
    if p.starts_with('~') {
        return Some(normalize_home_path(p, "~"));
    }
    if cwd == "?" && !p.starts_with('/') {
        return None;
    }
    if cwd.starts_with('~') && !p.starts_with('/') {
        return Some(normalize_home_path(p, cwd));
    }
    let r = norm(root, "/");
    let abs = norm(p, cwd);
    if abs == HOME || abs.starts_with(&format!("{HOME}/")) {
        return Some(format!("~{}", &abs[HOME.len()..]));
    }
    if abs == r {
        return None;
    }
    Some(if inside(&abs, &r) {
        abs[if r == "/" { 1 } else { r.len() + 1 }..].to_string()
    } else {
        abs
    })
}

fn recursive(args: &[String]) -> bool {
    args.iter().any(|a| {
        a == "--recursive"
            || (a.starts_with('-') && !a.starts_with("--") && a[1..].contains(['r', 'R']))
    })
}

/// `inPlaceFiles`: the files a `sed -i` or `perl -i` edits.
fn in_place_files(args: &[String]) -> Vec<String> {
    let mut seen: Vec<String> = vec![];
    let mut expression = false;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--" {
            seen.extend(args[i + 1..].iter().cloned());
            break;
        }
        if a == "-i" || a == "--in-place" {
            if args.get(i + 1).is_some_and(|n| n.is_empty()) {
                i += 1;
            }
            i += 1;
            continue;
        }
        if a.starts_with("-i") || a.starts_with("--in-place=") {
            i += 1;
            continue;
        }
        if a == "-e" || a == "--expression" {
            expression = true;
            i += 2;
            continue;
        }
        if a.starts_with("--expression=") || (a.starts_with("-e") && a.chars().count() > 2) {
            expression = true;
            i += 1;
            continue;
        }
        if a == "-f" || a == "--file" {
            i += 2;
            continue;
        }
        if a.starts_with('-') && a != "-" {
            i += 1;
            continue;
        }
        seen.push(a.clone());
        i += 1;
    }
    if expression {
        seen
    } else {
        seen.into_iter().skip(1).collect()
    }
}

#[derive(Debug, Clone)]
struct CwdState {
    cwd: String,
    previous: Option<String>,
    depth: i64,
}

/// An insertion-ordered set, as a JavaScript `Set` keeps one.
fn add_once(list: &mut Vec<String>, v: String) {
    if !list.contains(&v) {
        list.push(v);
    }
}

/// Where a `cd` lands from `from`.
fn cd_to(to: Option<&str>, from: &str) -> String {
    match to {
        None => HOME.into(),
        Some(t) if t.starts_with('~') => normalize_home_path(t, "~"),
        Some(t) if t.starts_with('/') => norm(t, "/"),
        Some(_) if from == "?" => "?".into(),
        Some(t) if from.starts_with('~') => normalize_home_path(t, from),
        Some(t) => norm(t, from),
    }
}

/// `writtenPaths(command, root, cwd)`: the files a shell line writes, for
/// the touched set (FR-040). An opaque or vague line writes nothing canopy
/// can name, and says so.
pub fn written_paths(command: &str, root: &str, cwd: &str) -> WrittenPaths {
    let explained = explain_command(command, Some(root), Some(cwd));
    if explained.opaque || explained.vague {
        return WrittenPaths {
            paths: vec![],
            dirs: vec![],
            unknown: true,
        };
    }
    let mut paths: Vec<String> = vec![];
    let mut dirs: Vec<String> = vec![];
    let normalized_root = norm(root, "/");
    let mut current = norm(cwd, &normalized_root);
    let mut previous: Option<String> = None;
    let mut unknown = false;
    let mut scope_cwds: HashMap<usize, CwdState> = HashMap::new();
    let mut pipeline_cwds: HashMap<usize, (String, Option<String>)> = HashMap::new();
    let add = |values: &[String],
               folder: bool,
               at: &str,
               paths: &mut Vec<String>,
               dirs: &mut Vec<String>| {
        for v in values {
            if let Some(p) = written_path(v, root, at) {
                add_once(if folder { dirs } else { paths }, p);
            }
        }
    };

    for cmd in split_shell(command) {
        let scope_ids: Vec<usize> = cmd.cwd_scopes.clone().unwrap_or_default();
        let inherited: Option<CwdState> = scope_ids
            .iter()
            .rev()
            .find_map(|s| scope_cwds.get(s))
            .cloned();
        let mut pipeline_state: Option<(String, Option<String>)> = None;
        if let Some((id, _)) = cmd.cwd_pipeline {
            let state = pipeline_cwds
                .entry(id)
                .or_insert_with(|| match &inherited {
                    Some(s) => (s.cwd.clone(), s.previous.clone()),
                    None => (current.clone(), previous.clone()),
                })
                .clone();
            pipeline_state = Some(state);
        }
        let pipeline_depth: i64 = cmd.cwd_pipeline.map_or(-1, |(_, d)| d as i64);
        let scope_base: (String, Option<String>) = match (&inherited, &pipeline_state) {
            (Some(s), _) if s.depth > pipeline_depth => (s.cwd.clone(), s.previous.clone()),
            (_, Some(p)) => p.clone(),
            _ => (current.clone(), previous.clone()),
        };
        for scope in cmd.cwd_scope_starts.clone().unwrap_or_default() {
            let depth = scope_ids
                .iter()
                .position(|x| *x == scope)
                .map_or(0, |p| p as i64 + 1);
            scope_cwds.insert(
                scope,
                CwdState {
                    cwd: scope_base.0.clone(),
                    previous: scope_base.1.clone(),
                    depth,
                },
            );
        }
        let local: Option<usize> = scope_ids
            .iter()
            .rev()
            .find(|s| {
                scope_cwds
                    .get(s)
                    .is_some_and(|st| st.depth > pipeline_depth)
            })
            .copied();
        let command_cwd: String = match local {
            Some(id) => scope_cwds[&id].cwd.clone(),
            None => match &pipeline_state {
                Some(p) => p.0.clone(),
                None => current.clone(),
            },
        };
        for p in &cmd.writes {
            if !DEV_FILE.is_match(p) {
                add(
                    std::slice::from_ref(p),
                    false,
                    &command_cwd,
                    &mut paths,
                    &mut dirs,
                );
            }
        }
        let words = normalize_command_words(&cmd.words).words;
        let prog = words.first().cloned().unwrap_or_default();
        let base = prog.rsplit('/').next().unwrap_or("").to_string();
        let args: Vec<String> = words.get(1..).unwrap_or(&[]).to_vec();

        if base == "cd" {
            let to: Option<String> = if args.iter().any(|a| a == "-") {
                Some("-".into())
            } else {
                operands(&args, &[]).into_iter().next()
            };
            if let Some(id) = local {
                let st = scope_cwds.get_mut(&id).expect("the local scope");
                if to.as_deref() == Some("-") {
                    match st.previous.take() {
                        None => {
                            st.cwd = "?".into();
                            unknown = true;
                        }
                        Some(prev) => {
                            let prior = std::mem::replace(&mut st.cwd, prev);
                            st.previous = Some(prior);
                        }
                    }
                } else {
                    st.previous = Some(command_cwd.clone());
                    st.cwd = cd_to(to.as_deref(), &command_cwd);
                }
            } else if cmd.cwd_pipeline.is_none() {
                if to.as_deref() == Some("-") {
                    match previous.take() {
                        None => {
                            current = "?".into();
                            unknown = true;
                        }
                        Some(prev) => {
                            let prior = std::mem::replace(&mut current, prev);
                            previous = Some(prior);
                        }
                    }
                } else {
                    previous = Some(command_cwd.clone());
                    current = cd_to(to.as_deref(), &command_cwd);
                }
            }
        } else if base == "tee" || base == "touch" {
            add(
                &operands(&args, &[]),
                false,
                &command_cwd,
                &mut paths,
                &mut dirs,
            );
        } else if base == "cp" || base == "install" {
            let takes: &[&str] = if base == "cp" {
                &["-t", "-S"]
            } else {
                &["-m", "-S", "-t"]
            };
            let files = operands(&args, takes);
            if files.len() > 1 {
                add(
                    &files[files.len() - 1..],
                    false,
                    &command_cwd,
                    &mut paths,
                    &mut dirs,
                );
            }
        } else if base == "mv" {
            add(
                &operands(&args, &[]),
                true,
                &command_cwd,
                &mut paths,
                &mut dirs,
            );
        } else if base == "rm" || base == "unlink" || base == "trash" {
            add(
                &operands(&args, &[]),
                recursive(&args),
                &command_cwd,
                &mut paths,
                &mut dirs,
            );
        } else if base == "rmdir" {
            add(
                &operands(&args, &[]),
                true,
                &command_cwd,
                &mut paths,
                &mut dirs,
            );
        } else if (base == "sed" || base == "perl")
            && args
                .iter()
                .any(|a| a.starts_with("-i") || a == "--in-place")
        {
            add(
                &in_place_files(&args),
                false,
                &command_cwd,
                &mut paths,
                &mut dirs,
            );
        } else if base == "git" {
            let mut sub = 0;
            while sub < args.len() && args[sub].starts_with('-') {
                if ["-c", "-C", "--git-dir", "--work-tree", "--namespace"]
                    .contains(&args[sub].as_str())
                {
                    sub += 1;
                }
                sub += 1;
            }
            let name = args.get(sub).map(String::as_str);
            let rest: Vec<String> = args.get(sub + 1..).unwrap_or(&[]).to_vec();
            match name {
                Some("mv") => add(
                    &operands(&rest, &[]),
                    true,
                    &command_cwd,
                    &mut paths,
                    &mut dirs,
                ),
                Some("rm") => add(
                    &operands(&rest, &[]),
                    recursive(&rest),
                    &command_cwd,
                    &mut paths,
                    &mut dirs,
                ),
                Some("checkout") => {
                    if let Some(sep) = rest.iter().position(|a| a == "--") {
                        add(&rest[sep + 1..], false, &command_cwd, &mut paths, &mut dirs);
                    }
                }
                Some("restore") => add(
                    &operands(&rest, &["-s", "--source", "--pathspec-from-file"]),
                    false,
                    &command_cwd,
                    &mut paths,
                    &mut dirs,
                ),
                _ => {}
            }
        }
        for scope in cmd.cwd_scope_ends.clone().unwrap_or_default() {
            scope_cwds.remove(&scope);
        }
    }
    WrittenPaths {
        paths,
        dirs,
        unknown,
    }
}

/// `ExplainInput`: what a permission prompt carries that the reading reads.
#[derive(Debug, Clone, Default)]
pub struct ExplainInput {
    pub tool: String,
    pub title: String,
    pub command: Option<String>,
    pub paths: Option<Vec<String>>,
    pub cwd: Option<String>,
}

fn file_verb(tool: &str) -> Option<(&'static str, &'static [ExplainFlag])> {
    Some(match tool {
        "Read" | "NotebookRead" => ("reads", &[]),
        "Write" => ("writes", &[F::Writes]),
        "Edit" | "MultiEdit" | "NotebookEdit" => ("edits", &[F::Writes]),
        _ => return None,
    })
}

/// `startsOutside`: whether a request starts outside the project.
pub fn starts_outside(p: &ExplainInput, root: Option<&str>) -> bool {
    let Some(root) = root.filter(|r| !r.is_empty()) else {
        return false;
    };
    let r = norm(root, "/");
    let cwd = p.cwd.as_deref().filter(|c| !c.is_empty());
    if let Some(c) = cwd
        && !inside(&norm(c, &r), &r)
    {
        return true;
    }
    let w = Where {
        root: Some(r.clone()),
        cwd: cwd.map_or(r.clone(), |c| norm(c, &r)),
    };
    p.paths
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .any(|x| outside_path(x, &w))
}

/// `explainPrompt`: a permission prompt in plain words.
pub fn explain_prompt(p: &ExplainInput, root: Option<&str>) -> Explained {
    if p.tool == "Bash"
        && let Some(c) = p.command.as_deref().filter(|c| !js_trim(c).is_empty())
    {
        return explain_command(c, root, p.cwd.as_deref());
    }
    let r = root.filter(|r| !r.is_empty()).map(|r| norm(r, "/"));
    let w = Where {
        root: r.clone(),
        cwd: r.clone().unwrap_or_else(|| "/".into()),
    };
    if let (Some((verb, flags)), Some(paths)) = (
        file_verb(&p.tool),
        p.paths.as_ref().filter(|x| !x.is_empty()),
    ) {
        let out = paths.iter().any(|x| outside_path(x, &w));
        let says = if paths.len() == 1 {
            format!("{verb} {}", shown(&paths[0], &w))
        } else {
            format!("{verb} {}", plural(paths.len(), "file"))
        };
        return Explained {
            says,
            flags: EXPLAIN_FLAGS
                .into_iter()
                .filter(|f| {
                    if *f == F::Outside {
                        out
                    } else {
                        flags.contains(f)
                    }
                })
                .collect(),
            vague: false,
            opaque: false,
            guarded: false,
        };
    }
    let net = p.tool == "WebFetch" || p.tool == "WebSearch" || p.tool == "Network";
    Explained {
        says: p.title.clone(),
        flags: if net { vec![F::Network] } else { vec![] },
        vague: !net,
        opaque: false,
        guarded: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const ROOT: &str = "/home/me/dev/proj";

    fn ex(c: &str) -> Explained {
        explain_command(c, Some(ROOT), None)
    }

    fn ex_at(c: &str, cwd: &str) -> Explained {
        explain_command(c, Some(ROOT), Some(cwd))
    }

    fn says(said: &str, flags: &[ExplainFlag]) -> Explained {
        Explained {
            says: said.into(),
            flags: flags.to_vec(),
            vague: false,
            opaque: false,
            guarded: false,
        }
    }

    fn wp(c: &str) -> WrittenPaths {
        written_paths(c, ROOT, ROOT)
    }

    fn wp_at(c: &str, cwd: &str) -> WrittenPaths {
        written_paths(c, ROOT, cwd)
    }

    fn paths(list: &[&str]) -> WrittenPaths {
        WrittenPaths {
            paths: list.iter().map(|s| s.to_string()).collect(),
            dirs: vec![],
            unknown: false,
        }
    }

    fn unknown() -> WrittenPaths {
        WrittenPaths {
            paths: vec![],
            dirs: vec![],
            unknown: true,
        }
    }

    fn input(tool: &str, title: &str) -> ExplainInput {
        ExplainInput {
            tool: tool.into(),
            title: title.into(),
            ..Default::default()
        }
    }

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_request_that_runs_or_touches_files_outside_the_project_which_no_remembered_rule_answers() {
        let bash = |cwd: Option<&str>| ExplainInput {
            command: Some("git push".into()),
            cwd: cwd.map(String::from),
            ..input("Bash", "")
        };
        assert!(starts_outside(&bash(Some("/tmp/elsewhere")), Some(ROOT)));
        assert!(!starts_outside(
            &bash(Some(&format!("{ROOT}/sub"))),
            Some(ROOT)
        ));
        assert!(!starts_outside(&bash(None), Some(ROOT)));
        let edit = |p: &str| ExplainInput {
            paths: Some(vec![p.into()]),
            ..input("Edit", "")
        };
        assert!(starts_outside(&edit("/etc/hosts"), Some(ROOT)));
        assert!(!starts_outside(&edit(&format!("{ROOT}/a.ts")), Some(ROOT)));
        let ls = ExplainInput {
            command: Some("ls".into()),
            cwd: Some("/tmp".into()),
            ..input("Bash", "")
        };
        assert!(!starts_outside(&ls, None));
    }

    #[test]
    fn splits_on_chains_pipes_and_newlines_keeping_quoted_text_whole() {
        let cmds =
            split_shell("ls -la src && cat \"a; b.txt\" | head -n 3\ngit status; echo 'x && y'");
        let words: Vec<Vec<String>> = cmds.into_iter().map(|c| c.words).collect();
        assert_eq!(
            words,
            vec![
                strings(&["ls", "-la", "src"]),
                strings(&["cat", "a; b.txt"]),
                strings(&["head", "-n", "3"]),
                strings(&["git", "status"]),
                strings(&["echo", "x && y"]),
            ]
        );
    }

    #[test]
    fn redirects_name_what_they_write_and_read_and_are_not_words() {
        let c = &split_shell("sort < in.txt > out.txt 2>&1")[0];
        assert_eq!(c.words, strings(&["sort"]));
        assert_eq!(c.writes, strings(&["out.txt"]));
        assert_eq!(c.reads, strings(&["in.txt"]));
        assert_eq!(
            split_shell("echo x 2>/dev/null >> log.txt")[0].writes,
            strings(&["/dev/null", "log.txt"])
        );
    }

    #[test]
    fn a_heredocs_body_belongs_to_its_command_and_is_not_parsed_as_commands() {
        let cmds = split_shell("python3 - <<'EOF'\nimport os; os.remove('x')\nrm -rf /\nEOF\nls");
        let words: Vec<Vec<String>> = cmds.iter().map(|c| c.words.clone()).collect();
        assert_eq!(words, vec![strings(&["python3", "-"]), strings(&["ls"])]);
        assert_eq!(
            cmds[0].heredoc.as_deref(),
            Some("import os; os.remove('x')\nrm -rf /")
        );
    }

    #[test]
    fn a_command_substitutions_command_is_listed_too() {
        let cmds = split_shell("echo $(git rev-parse HEAD) done");
        let first: Vec<&str> = cmds.iter().map(|c| c.words[0].as_str()).collect();
        assert_eq!(first, vec!["echo", "git"]);
    }

    #[test]
    fn comments_and_line_continuations() {
        let words: Vec<Vec<String>> = split_shell("ls \\\n  -la # list it\npwd")
            .into_iter()
            .map(|c| c.words)
            .collect();
        assert_eq!(words, vec![strings(&["ls", "-la"]), strings(&["pwd"])]);
    }

    #[test]
    fn an_unclosed_quote_takes_the_rest_of_the_line_rather_than_failing() {
        let words: Vec<Vec<String>> = split_shell("echo 'oops")
            .into_iter()
            .map(|c| c.words)
            .collect();
        assert_eq!(words, vec![strings(&["echo", "oops"])]);
    }

    #[test]
    fn redirects_tee_touch_cps_last_operand_sed_i() {
        assert_eq!(wp("echo hi > notes.md"), paths(&["notes.md"]));
        assert_eq!(wp("echo hi > 'file=literal'"), paths(&["file=literal"]));
        assert_eq!(wp("touch 'file=literal'"), paths(&["file=literal"]));
        assert_eq!(wp("ls src 2>/dev/null >> build.log"), paths(&["build.log"]));
        assert_eq!(wp("ls src | tee -a out.txt"), paths(&["out.txt"]));
        assert_eq!(
            wp("touch src/new.ts docs/x.md"),
            paths(&["src/new.ts", "docs/x.md"])
        );
        assert_eq!(wp("cp a.ts b.ts src/c.ts"), paths(&["src/c.ts"]));
        assert_eq!(
            wp("sed -i '' 's/a/b/' src/a.ts src/b.ts"),
            paths(&["src/a.ts", "src/b.ts"])
        );
        assert_eq!(wp("sed -i -e s/a/b/ x.ts"), paths(&["x.ts"]));
    }

    #[test]
    fn moves_and_removals_whole_folders_apart() {
        let dirs = |p: &[&str], d: &[&str]| WrittenPaths {
            paths: strings(p),
            dirs: strings(d),
            unknown: false,
        };
        assert_eq!(wp("mv src/a src/b"), dirs(&[], &["src/a", "src/b"]));
        assert_eq!(wp("rm src/a.ts"), paths(&["src/a.ts"]));
        assert_eq!(
            wp("rm -rf docs/old build"),
            dirs(&[], &["docs/old", "build"])
        );
        assert_eq!(
            wp("git mv src/a src/b && git rm -r docs/old && git rm x.ts"),
            dirs(&["x.ts"], &["src/a", "src/b", "docs/old"])
        );
        assert_eq!(
            wp("git checkout -- src/a.ts && git restore --staged src/b.ts"),
            paths(&["src/a.ts", "src/b.ts"])
        );
    }

    #[test]
    fn a_heredoc_into_a_file_the_cwd_and_a_path_outside_the_repo_kept_absolute() {
        assert_eq!(wp("cat > notes.md <<'EOF'\nhi\nEOF"), paths(&["notes.md"]));
        assert_eq!(
            wp_at("touch x.ts", &format!("{ROOT}/src")),
            paths(&["src/x.ts"])
        );
        assert_eq!(wp("cp a.ts /tmp/a.ts"), paths(&["/tmp/a.ts"]));
    }

    #[test]
    fn a_known_cd_changes_later_redirects_and_operands_wrappers_keep_their_writer() {
        assert_eq!(wp("cd src && touch x.ts"), paths(&["src/x.ts"]));
        assert_eq!(wp("cd src && echo hi > out.txt"), paths(&["src/out.txt"]));
        assert_eq!(wp("cd /tmp && touch x.ts"), paths(&["/tmp/x.ts"]));
        assert_eq!(wp("cd ~ && touch x.ts"), paths(&["~/x.ts"]));
        assert_eq!(wp("cd ~alice && touch x.ts"), paths(&["~alice/x.ts"]));
        assert_eq!(
            wp("command touch x.ts && env touch y.ts && LANG=C touch z.ts"),
            paths(&["x.ts", "y.ts", "z.ts"])
        );
    }

    #[test]
    fn a_pipeline_cd_stays_in_its_child_and_a_subshell_restores_the_parent_cwd() {
        assert_eq!(wp("cd src | cat; touch x.ts"), paths(&["x.ts"]));
        assert_eq!(
            wp("cd src | touch piped.ts; touch after.ts"),
            paths(&["piped.ts", "after.ts"])
        );
        assert_eq!(
            wp("(cd src; touch inside.ts); touch outside.ts"),
            paths(&["src/inside.ts", "outside.ts"])
        );
        assert_eq!(wp("echo hi | (cd src; touch x.ts)"), paths(&["src/x.ts"]));
    }

    #[test]
    fn cwd_follows_process_nesting_in_each_command() {
        for (command, want) in [
            (
                "(cd src | cat; touch x.ts); touch parent.ts",
                vec!["x.ts", "parent.ts"],
            ),
            (
                "echo hi | (cd src; touch x.ts); touch parent.ts",
                vec!["src/x.ts", "parent.ts"],
            ),
            (
                "(cd src; cd lib | touch piped.ts; touch local.ts); touch parent.ts",
                vec!["src/piped.ts", "src/local.ts", "parent.ts"],
            ),
            (
                "(cd src; (cd lib; touch nested.ts); touch local.ts); touch parent.ts",
                vec!["src/lib/nested.ts", "src/local.ts", "parent.ts"],
            ),
            (
                "echo hi | (cd src; cd lib | cat; touch local.ts); touch parent.ts",
                vec!["src/local.ts", "parent.ts"],
            ),
            (
                "(cd src; echo hi | (cd lib; touch nested.ts); touch local.ts); touch parent.ts",
                vec!["src/lib/nested.ts", "src/local.ts", "parent.ts"],
            ),
        ] {
            assert_eq!(wp(command), paths(&want), "{command}");
        }
    }

    #[test]
    fn reads_add_nothing_an_opaque_or_vague_line_adds_nothing_and_says_so() {
        assert_eq!(wp("cat a.ts && grep x src && git diff"), paths(&[]));
        assert_eq!(wp("sh -c 'touch x'"), unknown());
        assert_eq!(wp("echo $(date) > out.txt"), unknown());
        assert_eq!(wp("frobnicate --out x.ts"), unknown());
    }

    #[test]
    fn lists_files_in_a_folder() {
        assert_eq!(
            ex("ls -la workspace/src"),
            says("lists files in workspace/src", &[])
        );
    }

    #[test]
    fn reads_several_files_as_a_count() {
        assert_eq!(ex("cat a.ts b.ts c.ts").says, "reads 3 files");
        assert_eq!(ex("cat a.ts && head -n 5 b.ts").says, "reads 2 files");
        assert_eq!(ex("cat README.md").says, "reads README.md");
    }

    #[test]
    fn joins_different_steps_in_order() {
        assert_eq!(
            ex("ls src && cat a.ts | wc -l").says,
            "lists files in src, reads a.ts and counts lines"
        );
    }

    #[test]
    fn a_python_snippet_runs_code_whatever_the_snippet_says() {
        assert_eq!(
            ex("python3 - <<'EOF'\nprint(1)\nEOF"),
            Explained {
                opaque: true,
                ..says("runs a Python snippet", &[F::Code])
            }
        );
        assert_eq!(ex("python3 -c 'print(1)'").says, "runs a Python snippet");
        assert_eq!(ex("node -e 'console.log(1)'").says, "runs a Node snippet");
        assert_eq!(
            ex("python3 scripts/count.py"),
            says("runs scripts/count.py with Python", &[F::Code])
        );
    }

    #[test]
    fn a_shells_c_script_is_read_for_what_it_runs() {
        assert_eq!(
            ex("bash -lc 'ls src; cat a.ts'").says,
            "lists files in src and reads a.ts"
        );
    }

    #[test]
    fn fetches_count_their_urls_and_say_network_wget_saves_what_it_fetches() {
        assert_eq!(
            ex("curl -s https://a.com/x; curl https://b.com/y && curl https://c.com/z"),
            says("fetches 3 URLs", &[F::Network])
        );
        assert_eq!(
            ex("wget https://c.com/z").flags,
            vec![F::Network, F::Writes]
        );
        assert_eq!(
            ex("curl -X POST -d '{}' https://api.a.com/v1").says,
            "sends a request to api.a.com"
        );
        assert_eq!(
            ex("curl -sL https://example.com/api").says,
            "fetches example.com"
        );
        assert_eq!(
            ex("curl -o out.json https://a.com/x").flags,
            vec![F::Network, F::Writes]
        );
    }

    #[test]
    fn git_commit_with_the_identity_it_names_push_with_its_remote() {
        assert_eq!(
            ex("git -c user.name=canopy -c user.email=c@x commit -m 'msg'"),
            says("commits to git as canopy", &[F::Commit])
        );
        assert_eq!(
            ex("git add -A && git commit -m x").says,
            "stages changes and commits to git"
        );
        assert_eq!(
            ex("git push origin main"),
            says("pushes to origin", &[F::Push, F::Network])
        );
        assert_eq!(
            ex("git status --short && git log --oneline -5").says,
            "reads git status and reads git history"
        );
        assert_eq!(ex("git -C sub status").says, "reads git status");
    }

    #[test]
    fn deletes_say_what_they_delete() {
        assert_eq!(ex("rm -rf build"), says("deletes build", &[F::Deletes]));
        assert_eq!(ex("rm a.txt b.txt").says, "deletes 2 files");
        assert!(
            ex("find . -name '*.tmp' -delete")
                .flags
                .contains(&F::Deletes)
        );
    }

    #[test]
    fn writes_through_a_redirect_tee_mkdir_and_touch() {
        assert_eq!(
            ex("echo hi > out.txt"),
            says("writes out.txt", &[F::Writes])
        );
        assert_eq!(ex("echo hi"), says("prints text", &[]));
        assert_eq!(ex("echo hi 2>/dev/null").flags, vec![]);
        assert_eq!(
            ex("mkdir -p a/b && touch a/b/c").says,
            "makes folder a/b and creates a/b/c"
        );
        assert_eq!(ex("mkdir -p a/b").flags, vec![F::Writes]);
    }

    #[test]
    fn outside_the_project_absolute_paths_a_cd_away_a_parent_folder_the_requests_own_folder() {
        assert_eq!(
            ex("cat /etc/hosts"),
            says("reads /etc/hosts", &[F::Outside])
        );
        assert_eq!(ex(&format!("cat {ROOT}/a.ts")), says("reads a.ts", &[]));
        assert_eq!(ex("cd /tmp && ls").flags, vec![F::Outside]);
        assert_eq!(ex("ls ../other").flags, vec![F::Outside]);
        assert_eq!(ex_at("ls", "/var/tmp").flags, vec![F::Outside]);
        assert_eq!(ex_at("ls", &format!("{ROOT}/src")).flags, vec![]);
        assert_eq!(ex("cat ~/.ssh/id_rsa").flags, vec![F::Outside]);
        assert_eq!(ex("echo x > /dev/null").flags, vec![]);
    }

    #[test]
    fn outside_the_project_a_parent_folder_mid_path_an_options_value_an_operands_value() {
        assert!(ex("rm sub/../../other").flags.contains(&F::Outside));
        assert!(
            ex("cat sub/../../../.ssh/id_rsa")
                .flags
                .contains(&F::Outside)
        );
        assert!(ex("bun build --outdir=/tmp/x").flags.contains(&F::Outside));
        assert!(ex("dd if=a of=/etc/x").flags.contains(&F::Outside));
        assert!(ex("cc -I/usr/include a.c").flags.contains(&F::Outside));
        assert_eq!(ex("cat sub/../a.ts").flags, vec![]);
        assert!(!ex("bun build --outdir=dist").flags.contains(&F::Outside));
        assert!(ex("rm -rf .*").flags.contains(&F::Outside));
    }

    #[test]
    fn an_interpreters_inline_snippet_a_pipe_into_a_shell_and_a_programs_own_exec_are_opaque() {
        for c in [
            "python -c x",
            "Python3 -c x",
            "sh -c ls",
            "curl x | sh",
            "eval ls",
            "awk 1 f",
            "git -c a=b log",
            "rg x --pre y",
            "bun install",
            "ls | xargs rm",
            "rm -rf $HOME",
            "rm $(cat list)",
            "rm {..,a}",
            "echo x > $F",
        ] {
            assert!(explain_command(c, Some(ROOT), None).opaque, "{c}");
        }
        for c in [
            "ls src",
            "bun test",
            "git status",
            "sed -n 1p f",
            "python3 x.py",
        ] {
            assert!(!explain_command(c, Some(ROOT), None).opaque, "{c}");
        }
        assert_eq!(
            explain_command("Python3 -c x", Some(ROOT), None).says,
            "runs a Python snippet"
        );
    }

    #[test]
    fn a_word_that_reaches_where_code_runs_from_hooks_agent_settings_package_scripts_is_guarded() {
        let guarded = |c: &str| explain_command(c, Some(ROOT), None).guarded;
        assert!(guarded("tee .git/hooks/pre-commit"));
        assert!(guarded("echo x > package.json"));
        assert!(guarded("cp a .Claude/settings.json"));
        assert!(!guarded("ls src"));
        assert!(guarded("git diff --output=.git/hooks/pre-commit"));
        assert!(guarded("git log --output .git/config"));
        assert_eq!(
            ex("git log --output=notes.txt"),
            says("writes git history to notes.txt", &[F::Writes])
        );
        assert!(!guarded("git log -- .husky"));
        assert!(!explain_command("ls src", Some("/home/me/.claude/worktrees/a"), None).guarded);
    }

    #[test]
    fn searches_say_what_they_look_for() {
        assert_eq!(ex("grep -rn 'TODO' src").says, "searches for TODO in src");
        assert_eq!(ex("rg foo").says, "searches for foo");
    }

    #[test]
    fn package_managers_install_test_a_script_a_one_off_tool() {
        assert_eq!(
            ex("bun install"),
            Explained {
                opaque: true,
                ..says("installs packages", &[F::Network, F::Writes])
            }
        );
        assert_eq!(ex("bun test"), says("runs the tests", &[F::Code]));
        assert_eq!(ex("bun run build").says, "runs the build script");
        assert_eq!(
            ex("bunx tsc --noEmit"),
            says("runs tsc via bunx", &[F::Code])
        );
    }

    #[test]
    fn an_unknown_program_runs_it_and_says_canopy_has_no_reading_of_its_own() {
        let vague = |s: &str, f: &[ExplainFlag]| Explained {
            vague: true,
            ..says(s, f)
        };
        assert_eq!(ex("frobnicate --all"), vague("runs frobnicate", &[F::Code]));
        assert_eq!(ex("   "), vague("runs a shell command", &[]));
        assert_eq!(ex("git frob"), vague("runs git frob", &[]));
        assert!(ex("ls src && frobnicate").vague);
        assert!(!ex("ls src").vague);
    }

    #[test]
    fn git_deletes_say_so() {
        assert_eq!(
            ex("git branch -D old"),
            says("deletes branch old", &[F::Deletes])
        );
        assert_eq!(ex("git branch --delete old").flags, vec![F::Deletes]);
        assert_eq!(ex("git tag -d v1"), says("deletes tag v1", &[F::Deletes]));
        assert_eq!(ex("git stash drop"), says("drops a stash", &[F::Deletes]));
        assert_eq!(ex("git stash clear").flags, vec![F::Deletes]);
        assert_eq!(ex("git stash").says, "stashes changes");
    }

    #[test]
    fn git_c_can_run_code_an_identity_cannot() {
        assert!(ex("git -c alias.x='!rm -rf ~' x").flags.contains(&F::Code));
        assert_eq!(ex("git -c core.pager=evil log").flags, vec![F::Code]);
        assert_eq!(ex("git -c user.name=a log").flags, vec![]);
    }

    #[test]
    fn deletes_elsewhere_than_rm() {
        for c in [
            "find . -name '*.tmp' -exec rm {} \\;",
            "gh repo delete me/x --yes",
            "kubectl delete pod web",
            "docker rm box",
            "docker rmi img",
            "docker system prune -f",
            "aws s3 rm s3://b/k",
            "crontab -r",
            "shred secret.txt",
            "truncate -s 0 log.txt",
        ] {
            assert!(ex(c).flags.contains(&F::Deletes), "{c}");
        }
    }

    #[test]
    fn publishing_and_deploying_push_to_the_network() {
        for c in [
            "npm publish",
            "bun publish",
            "cargo publish",
            "firebase deploy",
            "vercel --prod",
            "vercel deploy --prod",
        ] {
            let f = ex(c).flags;
            assert!(f.contains(&F::Push) && f.contains(&F::Network), "{c}");
        }
        assert_eq!(ex("npm publish").says, "publishes the package");
        assert_eq!(ex("firebase deploy").says, "deploys with firebase");
    }

    #[test]
    fn a_cd_home_shows_home_as_tilde() {
        assert_eq!(
            ex("cd ~ && rm -rf x"),
            says("deletes ~/x", &[F::Deletes, F::Outside])
        );
        assert_eq!(ex("cd && cat notes.txt").says, "reads ~/notes.txt");
    }

    #[test]
    fn env_assignments_and_wrappers_are_read_through() {
        assert_eq!(ex("FOO=1 sudo ls /root").says, "lists files in /root");
        assert_eq!(ex("sudo ls /root").flags, vec![F::Outside]);
    }

    #[test]
    fn many_steps_are_cut_short() {
        assert!(
            ex("ls a; pwd; whoami; date; uname -a; hostname; df -h")
                .says
                .ends_with("and 2 more steps")
        );
    }

    #[test]
    fn a_shell_prompt_reads_its_command() {
        let p = ExplainInput {
            command: Some("ls src".into()),
            ..input("Bash", "ls")
        };
        assert_eq!(explain_prompt(&p, Some(ROOT)).says, "lists files in src");
    }

    #[test]
    fn file_tools_name_the_file_and_flag_a_write_or_the_outside() {
        let with = |tool: &str, title: &str, p: &[&str]| ExplainInput {
            paths: Some(strings(p)),
            ..input(tool, title)
        };
        assert_eq!(
            explain_prompt(
                &with("Read", "read a.ts", &[&format!("{ROOT}/a.ts")]),
                Some(ROOT)
            ),
            says("reads a.ts", &[])
        );
        assert_eq!(
            explain_prompt(&with("Write", "write x", &["/etc/x"]), Some(ROOT)),
            says("writes /etc/x", &[F::Outside, F::Writes])
        );
        assert_eq!(
            explain_prompt(
                &with(
                    "Edit",
                    "edit a.ts",
                    &[&format!("{ROOT}/a.ts"), &format!("{ROOT}/b.ts")]
                ),
                Some(ROOT)
            ),
            says("edits 2 files", &[F::Writes])
        );
    }

    #[test]
    fn web_tools_are_network_anything_else_keeps_its_title() {
        assert_eq!(
            explain_prompt(&input("WebFetch", "WebFetch"), Some(ROOT)).flags,
            vec![F::Network]
        );
        assert_eq!(
            explain_prompt(&input("Network", "network access to a.com"), Some(ROOT)),
            says("network access to a.com", &[F::Network])
        );
        assert_eq!(
            explain_prompt(&input("Skill", "skill pdf"), Some(ROOT)),
            Explained {
                vague: true,
                ..says("skill pdf", &[])
            }
        );
    }

    #[test]
    fn a_codex_commands_own_folder_counts() {
        let p = ExplainInput {
            command: Some("ls".into()),
            cwd: Some("/elsewhere".into()),
            ..input("Bash", "ls")
        };
        assert_eq!(explain_prompt(&p, Some(ROOT)).flags, vec![F::Outside]);
    }

    #[test]
    fn the_reading_serializes_as_the_typescript_leaves_its_marks_out() {
        assert_eq!(
            serde_json::to_value(ex("npm install")).unwrap(),
            json!({"says": "installs packages", "flags": ["network", "writes"], "opaque": true})
        );
    }

    /// Lines the TypeScript read with `writtenPaths` and `explainCommand`
    /// on 2026-11-28 (a scratch bun script over src/core/explain.ts), and
    /// what it answered.
    const CHECKED: &str = r###"[
 {
  "c": "git log",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "reads git history",
   "flags": []
  }
 },
 {
  "c": "bun run dev",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "runs the dev script",
   "flags": [
    "code"
   ]
  }
 },
 {
  "c": "git status",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "reads git status",
   "flags": []
  }
 },
 {
  "c": "bun test",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "runs the tests",
   "flags": [
    "code"
   ]
  }
 },
 {
  "c": "rm x",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "x"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "deletes x",
   "flags": [
    "deletes"
   ]
  }
 },
 {
  "c": "echo hi > out.txt",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "out.txt"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "writes out.txt",
   "flags": [
    "writes"
   ]
  }
 },
 {
  "c": "ls -la",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "lists files",
   "flags": []
  }
 },
 {
  "c": "cat a | grep b",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "reads a and searches for b",
   "flags": []
  }
 },
 {
  "c": "npm install",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [],
   "dirs": [],
   "unknown": true
  },
  "ex": {
   "says": "installs packages",
   "flags": [
    "network",
    "writes"
   ],
   "opaque": true
  }
 },
 {
  "c": "make",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "runs make",
   "flags": [
    "code"
   ]
  }
 },
 {
  "c": "git commit -m x",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "commits to git",
   "flags": [
    "commit"
   ]
  }
 },
 {
  "c": "cd sub && rm y",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "sub/y"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "deletes sub/y",
   "flags": [
    "deletes"
   ]
  }
 },
 {
  "c": "cd - && touch a",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [],
   "dirs": [],
   "unknown": true
  },
  "ex": {
   "says": "creates a",
   "flags": [
    "writes"
   ]
  }
 },
 {
  "c": "cd src && cd - && touch a",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "a"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "creates src/a",
   "flags": [
    "writes"
   ]
  }
 },
 {
  "c": "(cd src && cd -) ; touch b",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "b"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "creates src/b",
   "flags": [
    "writes"
   ]
  }
 },
 {
  "c": "cp -r a b c/",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "c"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "copies 2 files to c",
   "flags": [
    "writes"
   ]
  }
 },
 {
  "c": "install -m 755 bin /usr/local/bin/x",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "/usr/local/bin/x"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "copies 2 files to /usr/local/bin/x",
   "flags": [
    "outside",
    "writes"
   ]
  }
 },
 {
  "c": "mv a ../b",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [],
   "dirs": [
    "a",
    "/home/me/dev/b"
   ],
   "unknown": false
  },
  "ex": {
   "says": "moves a to /home/me/dev/b",
   "flags": [
    "outside",
    "writes"
   ]
  }
 },
 {
  "c": "rm -r -- -weird",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [],
   "dirs": [
    "-weird"
   ],
   "unknown": false
  },
  "ex": {
   "says": "deletes -weird",
   "flags": [
    "deletes"
   ]
  }
 },
 {
  "c": "unlink a; trash b",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "a",
    "b"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "deletes 2 files",
   "flags": [
    "deletes"
   ]
  }
 },
 {
  "c": "rmdir build",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [],
   "dirs": [
    "build"
   ],
   "unknown": false
  },
  "ex": {
   "says": "deletes build",
   "flags": [
    "deletes"
   ]
  }
 },
 {
  "c": "perl -i -pe 's/a/b/' f.txt",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [],
   "dirs": [],
   "unknown": true
  },
  "ex": {
   "says": "runs a Perl snippet",
   "flags": [
    "code"
   ],
   "opaque": true
  }
 },
 {
  "c": "sed --in-place=.bak 's/x/y/' g.txt",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "filters output",
   "flags": []
  }
 },
 {
  "c": "sed -e s/a/b/ -i h.txt",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "h.txt"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "edits h.txt in place",
   "flags": [
    "writes"
   ]
  }
 },
 {
  "c": "git -C sub rm -r old",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [],
   "dirs": [
    "old"
   ],
   "unknown": false
  },
  "ex": {
   "says": "removes files from git",
   "flags": [
    "deletes"
   ]
  }
 },
 {
  "c": "git restore -s HEAD~1 a.ts",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "a.ts"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "switches branch or restores files",
   "flags": [
    "writes"
   ]
  }
 },
 {
  "c": "git checkout main",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "switches branch or restores files",
   "flags": [
    "writes"
   ]
  }
 },
 {
  "c": "touch ~/x ../y /etc/z",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "~/x",
    "/home/me/dev/y",
    "/etc/z"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "creates 3 files",
   "flags": [
    "outside",
    "writes"
   ]
  }
 },
 {
  "c": "cd ~ && cd proj && touch q",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "~/proj/q"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "creates ~/proj/q",
   "flags": [
    "outside",
    "writes"
   ]
  }
 },
 {
  "c": "echo > /dev/null; echo > /dev/fd/2",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [],
   "dirs": [],
   "unknown": true
  },
  "ex": {
   "says": "runs a shell command",
   "flags": [],
   "vague": true
  }
 },
 {
  "c": "tee -a a b < c",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "a",
    "b"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "writes 2 files",
   "flags": [
    "writes"
   ]
  }
 },
 {
  "c": "echo hi &> both.log",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "both.log"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "writes both.log",
   "flags": [
    "writes"
   ]
  }
 },
 {
  "c": "echo hi >| clobber.txt 2>> err.log",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "clobber.txt",
    "err.log"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "writes 2 files",
   "flags": [
    "writes"
   ]
  }
 },
 {
  "c": "cat <<EOF > gen.txt\nbody\nEOF",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "gen.txt"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "writes gen.txt and filters output",
   "flags": [
    "writes"
   ]
  }
 },
 {
  "c": "touch a & touch b",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "a",
    "b"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "creates 2 files",
   "flags": [
    "writes"
   ]
  }
 },
 {
  "c": "cd src & touch c",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "c"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "creates src/c",
   "flags": [
    "writes"
   ]
  }
 },
 {
  "c": "true || touch d",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "d"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "creates d",
   "flags": [
    "writes"
   ]
  }
 },
 {
  "c": "sudo touch x",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [],
   "dirs": [],
   "unknown": true
  },
  "ex": {
   "says": "creates x",
   "flags": [
    "writes"
   ],
   "opaque": true
  }
 },
 {
  "c": "timeout 5 touch t",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "t"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "creates t",
   "flags": [
    "writes"
   ]
  }
 },
 {
  "c": "nice -n 5 touch n",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "n"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "creates n",
   "flags": [
    "writes"
   ]
  }
 },
 {
  "c": "env -i FOO=1 touch e",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [],
   "dirs": [],
   "unknown": true
  },
  "ex": {
   "says": "creates e",
   "flags": [
    "writes"
   ],
   "opaque": true
  }
 },
 {
  "c": "touch x",
  "cwd": "/home/me/dev/proj/src/deep",
  "wp": {
   "paths": [
    "src/deep/x"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "creates src/deep/x",
   "flags": [
    "writes"
   ]
  }
 },
 {
  "c": "touch ../x",
  "cwd": "/home/me/dev/proj/src",
  "wp": {
   "paths": [
    "x"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "creates x",
   "flags": [
    "writes"
   ]
  }
 },
 {
  "c": "touch x",
  "cwd": "/tmp",
  "wp": {
   "paths": [
    "/tmp/x"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "creates /tmp/x",
   "flags": [
    "outside",
    "writes"
   ]
  }
 },
 {
  "c": "rm -f a.txt b.txt",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "a.txt",
    "b.txt"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "deletes 2 files",
   "flags": [
    "deletes"
   ]
  }
 },
 {
  "c": "mkdir -p a/b && touch a/b/c",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "a/b/c"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "makes folder a/b and creates a/b/c",
   "flags": [
    "writes"
   ]
  }
 },
 {
  "c": "python3 x.py > out.json",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "out.json"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "writes out.json and runs x.py with Python",
   "flags": [
    "writes",
    "code"
   ]
  }
 },
 {
  "c": "bun build --outdir=dist",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "builds the project",
   "flags": [
    "code"
   ]
  }
 },
 {
  "c": "grep -rn TODO src > todo.txt",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "todo.txt"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "writes todo.txt and searches for TODO in src",
   "flags": [
    "writes"
   ]
  }
 },
 {
  "c": "cd /home/me/dev/proj/sub && touch abs",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "sub/abs"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "creates sub/abs",
   "flags": [
    "writes"
   ]
  }
 },
 {
  "c": "cd .. && touch up",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "/home/me/dev/up"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "creates /home/me/dev/up",
   "flags": [
    "outside",
    "writes"
   ]
  }
 },
 {
  "c": "echo $(touch inner) > o",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [],
   "dirs": [],
   "unknown": true
  },
  "ex": {
   "says": "writes o and creates inner",
   "flags": [
    "writes"
   ],
   "opaque": true
  }
 },
 {
  "c": "ls `pwd`",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [],
   "dirs": [],
   "unknown": true
  },
  "ex": {
   "says": "lists files in `…` and prints the folder",
   "flags": [],
   "opaque": true
  }
 },
 {
  "c": "cat 'a b' > \"c d\"",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "c d"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "writes c d and reads a b",
   "flags": [
    "writes"
   ]
  }
 },
 {
  "c": "echo 'unterminated > x",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "prints text",
   "flags": []
  }
 },
 {
  "c": "(touch a; (touch b)) | cat",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [
    "a",
    "b"
   ],
   "dirs": [],
   "unknown": false
  },
  "ex": {
   "says": "creates 2 files and filters output",
   "flags": [
    "writes"
   ]
  }
 },
 {
  "c": "",
  "cwd": "/home/me/dev/proj",
  "wp": {
   "paths": [],
   "dirs": [],
   "unknown": true
  },
  "ex": {
   "says": "runs a shell command",
   "flags": [],
   "vague": true
  }
 }
]"###;

    #[test]
    fn written_paths_and_the_reading_match_what_the_typescript_answered_for_each_checked_line() {
        let cases: Vec<Value> = serde_json::from_str(CHECKED).unwrap();
        assert!(cases.len() > 50);
        for case in cases {
            let c = case["c"].as_str().unwrap();
            let cwd = case["cwd"].as_str().unwrap();
            let got = written_paths(c, ROOT, cwd);
            let got_json = json!({"paths": got.paths, "dirs": got.dirs, "unknown": got.unknown});
            assert_eq!(&got_json, &case["wp"], "writtenPaths of {c:?} at {cwd}");
            let read = serde_json::to_value(explain_command(c, Some(ROOT), Some(cwd))).unwrap();
            assert_eq!(&read, &case["ex"], "explainCommand of {c:?} at {cwd}");
        }
    }
}
