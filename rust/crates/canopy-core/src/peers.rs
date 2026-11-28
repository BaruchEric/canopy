//! Peer sync, the pure half (`src/core/peers.ts`): every machine keeps its
//! own clone of each repo and pulls the others' branches and WIP
//! snapshots. The config's peers, seed list and sync mode read back, the
//! peer's url and refspecs, the globs, the safe-path check, the
//! fast-forward decision, the parsers of git's answers, the words that say
//! a peer is missing a repo or cannot be reached, and the quoted-word
//! reader the gate uses. The passes that run git are in peersync.rs.

use crate::js::ascii_ci;
use crate::pathx::{JS_DOT, js_trim};
use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::LazyLock;

/// `PEER_SYNC`: the sync modes, off first.
pub const PEER_SYNC: [&str; 3] = ["off", "dry", "on"];

/// `DEFAULT_SEED`: the ignored files a peer copies when the config names
/// none.
pub const DEFAULT_SEED: [&str; 2] = [".env", ".env.local"];

/// A peer's part: `git` peers are fetched and cloned from, `mirror` peers
/// are not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PeerRole {
    Git,
    Mirror,
}

/// A machine this one pulls from. `alias` is an ssh_config alias; None is a
/// folder on this machine (tests, and a peer mounted locally). `root` is
/// the peer's workspace root: home-relative unless absolute.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Peer {
    pub name: String,
    pub alias: Option<String>,
    pub root: String,
    pub role: PeerRole,
    /// globs over repo ids; absent means every repo
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repos: Option<Vec<String>>,
}

impl Peer {
    /// A git peer that is a folder on this machine.
    pub fn local(name: &str, root: &str) -> Peer {
        Peer {
            name: name.into(),
            alias: None,
            root: root.into(),
            role: PeerRole::Git,
            repos: None,
        }
    }
}

/// `/^(?:[A-Za-z0-9._-]+@)?[A-Za-z0-9][A-Za-z0-9._-]*$/`: an ssh alias, a
/// user and an @ allowed in front.
fn is_ssh_alias(s: &str) -> bool {
    let word = |w: &str| {
        w.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    let host = match s.split_once('@') {
        Some((user, host)) if !user.is_empty() && word(user) => host,
        Some(_) => return false,
        None => s,
    };
    host.as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && word(host)
}

/// `normalizePeers()`: the config's peers, each with a name, an ssh alias
/// and a root without `..`; the first of a name wins.
pub fn normalize_peers(v: &Value) -> Vec<Peer> {
    let mut out: Vec<Peer> = vec![];
    for raw in v.as_array().into_iter().flatten() {
        let Some(r) = raw.as_object() else { continue };
        let Some(name) = r
            .get("name")
            .and_then(Value::as_str)
            .filter(|n| is_peer_name(n))
        else {
            continue;
        };
        let Some(alias) = r
            .get("alias")
            .and_then(Value::as_str)
            .filter(|a| is_ssh_alias(a))
        else {
            continue;
        };
        let Some(root) = r
            .get("root")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty() && !t.contains(".."))
        else {
            continue;
        };
        if out.iter().any(|p| p.name == name) {
            continue;
        }
        let role = match r.get("role").and_then(Value::as_str) {
            Some("mirror") => PeerRole::Mirror,
            _ => PeerRole::Git,
        };
        let repos = r.get("repos").and_then(Value::as_array).map(|repos| {
            repos
                .iter()
                .filter_map(Value::as_str)
                .filter(|g| !g.is_empty())
                .map(String::from)
                .collect()
        });
        out.push(Peer {
            name: name.into(),
            alias: Some(alias.into()),
            root: root.into(),
            role,
            repos,
        });
    }
    out
}

/// `normalizeSeed()`: seed entries are file names or simple globs, never
/// paths; a config with none takes `DEFAULT_SEED`.
pub fn normalize_seed(v: Option<&Value>) -> Vec<String> {
    let Some(list) = v.and_then(Value::as_array) else {
        return DEFAULT_SEED.iter().map(|s| s.to_string()).collect();
    };
    list.iter()
        .filter_map(Value::as_str)
        .filter(|s| !s.is_empty() && !s.contains('/'))
        .map(String::from)
        .collect()
}

/// The config's `peerSync`, "off" for anything but a mode.
pub fn peer_sync(raw: &Value) -> &'static str {
    let v = raw.get("peerSync").and_then(Value::as_str);
    PEER_SYNC
        .into_iter()
        .find(|m| Some(*m) == v)
        .unwrap_or("off")
}

/// What the config says of peer sync: this machine's name, its peers, the
/// files a peer copies and the mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerSettings {
    pub self_name: Option<String>,
    pub peers: Vec<Peer>,
    pub seed: Vec<String>,
    pub sync: &'static str,
}

/// The peer settings out of the config as read.
pub fn peer_settings(raw: &Value) -> PeerSettings {
    PeerSettings {
        self_name: crate::backends::config_self(raw),
        peers: normalize_peers(raw.get("peers").unwrap_or(&Value::Null)),
        seed: normalize_seed(raw.get("seed")),
        sync: peer_sync(raw),
    }
}

/// The push URL a peer remote carries, so a push never goes to a peer:
/// peers are pull-only and fast-forward only.
pub const NO_PUSH: &str = "canopy-peer-no-push";

/// A peer's name: lowercase, a letter first, at most 32, never "origin".
pub fn is_peer_name(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 32
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
        && s != "origin"
}

/// `peerUrl()`: where a peer keeps the repo `id`, `alias:root/id` over ssh
/// or a path for a local peer.
pub fn peer_url(peer: &Peer, id: &str) -> String {
    let path = format!("{}/{id}", peer.root.trim_end_matches('/'));
    match &peer.alias {
        None => path,
        Some(alias) => format!("{alias}:{path}"),
    }
}

/// `peerRefspecs()`: a peer's branches and WIP snapshots, each in the
/// peer's own namespace.
pub fn peer_refspecs(name: &str) -> [String; 2] {
    [
        format!("+refs/heads/*:refs/remotes/{name}/*"),
        format!("+refs/wip/*:refs/peer-wip/{name}/*"),
    ]
}

/// A branch run's branches (`run/<work id>-<slug>`, the landing queue)
/// never ride peer sync: a half-done run stays on the machine it runs on.
pub const RUN_BRANCH_PREFIX: &str = "run/";

pub fn is_run_branch(branch: &str) -> bool {
    branch.starts_with(RUN_BRANCH_PREFIX)
}

/// the negative refspec a peer fetch adds, so a peer's run branches stay
/// there
pub const PEER_SKIP_RUNS: &str = "^refs/heads/run/*";
/// the gate's upload-pack hides them too, for a fetch from an older canopy
pub const HIDE_RUNS: &str = "uploadpack.hideRefs=refs/heads/run/";

/// `globMatch()`: `*` within one folder, `**` across them, `?` one
/// character other than `/`, the whole string.
pub fn glob_match(glob: &str, s: &str) -> bool {
    let chars: Vec<char> = glob.chars().collect();
    let mut re = String::from("^(?:");
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '*' && chars.get(i + 1) == Some(&'*') {
            re.push_str(JS_DOT);
            re.push('*');
            i += 1;
        } else if c == '*' {
            re.push_str("[^/]*");
        } else if c == '?' {
            re.push_str("[^/]");
        } else {
            re.push_str(&regex::escape(&c.to_string()));
        }
        i += 1;
    }
    re.push_str(")$");
    Regex::new(&re).is_ok_and(|r| r.is_match(s))
}

/// `repoWanted()`: a peer with no globs takes every repo.
pub fn repo_wanted(peer: &Peer, id: &str) -> bool {
    match &peer.repos {
        None => true,
        Some(globs) => globs.iter().any(|g| glob_match(g, id)),
    }
}

/// `seedWanted()`: the allowlist matches a file's base name.
pub fn seed_wanted(allow: &[String], file: &str) -> bool {
    let base = file.rsplit('/').next().unwrap_or(file);
    allow.iter().any(|g| glob_match(g, base))
}

/// Whether a repo id or seed file name from a peer's listing is safe to
/// turn into a path here: a relative path with no empty, "." or ".."
/// segment, no leading "-" on the whole name (so it is never taken for a
/// flag), no leading "/", and no NUL or newline. A peer's listing is
/// untrusted input, whatever runs on the far end of it; anything that
/// fails this is skipped rather than guessed at.
pub fn is_safe_rel(p: &str) -> bool {
    if p.is_empty() || p.starts_with('/') || p.starts_with('-') || p.contains(['\0', '\n']) {
        return false;
    }
    p.split('/').all(|s| !s.is_empty() && s != "." && s != "..")
}

/// What marks a repo as mid-operation: a branch never moves under one.
pub const BUSY_MARKERS: [&str; 7] = [
    "MERGE_HEAD",
    "rebase-merge",
    "rebase-apply",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "BISECT_LOG",
    "index.lock",
];

/// One peer's tip of a branch, with how far it is from ours: `ahead` is
/// commits the peer has that we lack, `behind` the reverse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tip {
    pub peer: String,
    pub hash: String,
    pub ahead: u64,
    pub behind: u64,
}

/// One branch where this repo and a peer disagree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PeerBranch {
    pub branch: String,
    pub peer: String,
    pub ahead: u64,
    pub behind: u64,
}

/// Where a branch moves, and who disagrees.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FfDecision {
    /// the peer and the commit to fast-forward to
    pub to: Option<(String, String)>,
    pub diverged: Vec<PeerBranch>,
}

/// `ffTarget()`: where a branch may fast-forward to. A tip strictly ahead
/// of ours is a candidate; one that also lacks some of ours has diverged
/// from us. Of the candidates, the one that contains every other wins; when
/// none does, the peers disagree with each other and nothing moves.
pub fn ff_target(branch: &str, tips: &[Tip], contains: impl Fn(&str, &str) -> bool) -> FfDecision {
    let entry = |t: &Tip| PeerBranch {
        branch: branch.into(),
        peer: t.peer.clone(),
        ahead: t.ahead,
        behind: t.behind,
    };
    let mut diverged: Vec<PeerBranch> = tips
        .iter()
        .filter(|t| t.ahead > 0 && t.behind > 0)
        .map(entry)
        .collect();
    let ahead: Vec<&Tip> = tips
        .iter()
        .filter(|t| t.ahead > 0 && t.behind == 0)
        .collect();
    if ahead.is_empty() {
        return FfDecision { to: None, diverged };
    }
    if let Some(top) = ahead
        .iter()
        .find(|t| ahead.iter().all(|o| contains(&t.hash, &o.hash)))
    {
        return FfDecision {
            to: Some((top.peer.clone(), top.hash.clone())),
            diverged,
        };
    }
    diverged.extend(ahead.into_iter().map(entry));
    FfDecision { to: None, diverged }
}

/// A ref and the commit it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefLine {
    pub r#ref: String,
    pub hash: String,
}

/// `parseRefLines()`: `<hash> <ref>` lines; a line with no space is
/// skipped.
pub fn parse_ref_lines(out: &str) -> Vec<RefLine> {
    out.split('\n')
        .filter(|l| !l.is_empty())
        .filter_map(|l| {
            let (hash, r) = l.split_once(' ')?;
            Some(RefLine {
                r#ref: r.into(),
                hash: hash.into(),
            })
        })
        .collect()
}

/// One path a peer's WIP touches, as `git diff --name-status` names it
/// against the WIP's parent. An untracked file shows as "A": the snapshot
/// tree is built with `git add -A`, which erases that difference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PeerWipPath {
    pub status: String,
    pub path: String,
}

/// A peer's WIP snapshot of one branch, fetched here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PeerWip {
    pub peer: String,
    pub branch: String,
    pub at: i64,
    pub parent: String,
    pub hash: String,
    /// every path the WIP touches, however many `paths` lists
    pub files: usize,
    /// the first `WIP_PATHS` of them
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paths: Option<Vec<PeerWipPath>>,
}

/// `parseWipLines()`: `<hash> <unix> <parent> <ref>` lines under the
/// peer's WIP namespace, the namespace taken off the branch. The paths are
/// filled in later.
pub fn parse_wip_lines(out: &str, peer: &str) -> Vec<PeerWip> {
    let prefix = format!("refs/peer-wip/{peer}/");
    out.split('\n')
        .filter(|l| !l.is_empty())
        .filter_map(|l| {
            let mut w = l.split(' ');
            let (hash, unix, parent, r) = (w.next()?, w.next()?, w.next()?, w.next()?);
            if hash.is_empty() || unix.is_empty() || parent.is_empty() {
                return None;
            }
            let branch = r.strip_prefix(&prefix)?;
            let secs = crate::js::number_of(unix);
            Some(PeerWip {
                peer: peer.into(),
                branch: branch.into(),
                at: if secs.is_finite() {
                    (secs * 1000.0) as i64
                } else {
                    0
                },
                parent: parent.into(),
                hash: hash.into(),
                files: 0,
                paths: None,
            })
        })
        .collect()
}

/// How many of a WIP's paths ride along in PeerState. It goes out over SSE
/// on every change, so a WIP of thousands of files sends its count, not its
/// whole list.
pub const WIP_PATHS: usize = 50;

/// `parseNameStatus()`: `git diff --name-status -z --no-renames` output, a
/// status word and a path per entry, NUL-separated. --no-renames keeps
/// every entry at two fields; a rename reads as a D and an A.
pub fn parse_name_status(out: &str, cap: usize) -> (usize, Vec<PeerWipPath>) {
    let words: Vec<&str> = out.split('\0').collect();
    let mut paths: Vec<PeerWipPath> = vec![];
    let mut files = 0;
    let mut i = 0;
    while i + 1 < words.len() {
        let status = words[i].chars().next();
        let path = words[i + 1];
        i += 2;
        let Some(status) = status else { continue };
        if path.is_empty() {
            continue;
        }
        files += 1;
        if paths.len() < cap {
            paths.push(PeerWipPath {
                status: status.to_string(),
                path: path.into(),
            });
        }
    }
    (files, paths)
}

/// the gate's answer for a seed its incubator has ended; here so the fetch
/// side reads it as missing rather than as an error
pub const NO_SUCH_SEED: &str = "there is no such seed";

static MISSING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        "{}|{}|{}{JS_DOT}*{}|{}",
        ascii_ci("does not appear to be a git repository"),
        ascii_ci("not a repo:"),
        ascii_ci("repository "),
        ascii_ci(" not found"),
        ascii_ci("No such file or directory"),
    ))
    .unwrap()
});

/// `peerMissing()`: git's words for a peer that has no such repo.
pub fn peer_missing(stderr: &str) -> bool {
    MISSING.is_match(stderr) || stderr.contains(NO_SUCH_SEED)
}

static UNREACHABLE: LazyLock<Regex> = LazyLock::new(|| {
    let words = [
        "ssh: connect to host",
        "ssh: Could not resolve",
        "Connection closed",
        "Connection refused",
        "Connection timed out",
        "Connection reset",
        "Operation timed out",
        "Host is down",
        "No route to host",
        "Permission denied (publickey",
    ];
    Regex::new(&words.map(ascii_ci).join("|")).unwrap()
});

/// `peerUnreachable()`: ssh's words for a peer that did not answer.
pub fn peer_unreachable(stderr: &str) -> bool {
    UNREACHABLE.is_match(stderr)
}

/// `unreachableLine()`: the stderr line that made `peer_unreachable` true.
/// git's own closing lines ("Could not read from remote repository") say
/// nothing about why.
pub fn unreachable_line(stderr: &str) -> String {
    stderr
        .split(['\r', '\n'])
        .find(|l| UNREACHABLE.is_match(l))
        .map(|l| js_trim(l).to_string())
        .unwrap_or_default()
}

/// `parseQuotedWords()`: POSIX words as ssh hands them over: bare words,
/// single quotes (with the '\'' idiom), double quotes holding no `$`,
/// backtick or backslash. Anything a shell would expand, redirect or chain
/// is refused, so the gate never needs a shell.
pub fn parse_quoted_words(line: &str) -> Option<Vec<String>> {
    let mut words: Vec<String> = vec![];
    let mut cur = String::new();
    let mut in_word = false;
    let mut i = 0;
    while i < line.len() {
        let c = line[i..].chars().next()?;
        if c == ' ' || c == '\t' {
            if in_word {
                words.push(std::mem::take(&mut cur));
                in_word = false;
            }
            i += 1;
            continue;
        }
        in_word = true;
        if c == '\'' {
            let end = i + 1 + line[i + 1..].find('\'')?;
            cur.push_str(&line[i + 1..end]);
            i = end + 1;
        } else if c == '"' {
            let end = i + 1 + line[i + 1..].find('"')?;
            let body = &line[i + 1..end];
            if body.contains(['$', '`', '\\']) {
                return None;
            }
            cur.push_str(body);
            i = end + 1;
        } else if c == '\\' {
            let next = line[i + 1..].chars().next()?;
            // the TypeScript takes one UTF-16 unit after the backslash, and
            // the second half of a pair then fails as a bare character
            if next == '\n' || next.len_utf16() == 2 {
                return None;
            }
            cur.push(next);
            i += 1 + next.len_utf8();
        } else if c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c) {
            cur.push(c);
            i += 1;
        } else {
            return None;
        }
    }
    if in_word {
        words.push(cur);
    }
    Some(words)
}

/// A branch moved to a peer's tip.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Moved {
    pub branch: String,
    pub from: String,
    pub to: String,
    pub peer: String,
}

/// What dry mode would have moved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Would {
    pub branch: String,
    pub to: String,
    pub peer: String,
}

/// A branch only a peer has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PeerOnly {
    pub peer: String,
    pub branch: String,
}

/// An origin tracking ref carried forward to a peer's view of it; `ref`
/// is the short name (`origin/main`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Upstream {
    #[serde(rename = "ref")]
    pub r#ref: String,
    pub from: String,
    pub to: String,
    pub peer: String,
}

/// This machine's own snapshot of the branch it is on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OwnWip {
    pub branch: String,
    pub at: i64,
}

/// What a pass learned of one repo (`PeerState`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerState {
    pub moved: Vec<Moved>,
    pub diverged: Vec<PeerBranch>,
    pub wip: Vec<PeerWip>,
    pub peer_only: Vec<PeerOnly>,
    /// no git peer has this repo
    pub only_here: bool,
    pub at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub own_wip: Option<OwnWip>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// what dry mode would have moved, instead of `moved`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub would: Option<Vec<Would>>,
    /// origin tracking refs carried forward; present only when something
    /// moved
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upstreams: Option<Vec<Upstream>>,
}

/// What a pass learned of one peer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PeerSeen {
    pub name: String,
    pub ok: bool,
    pub at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `linkPeers()`: each repo with its pass state laid on, by id; a repo
/// with none, or with the same already, is left as it is.
pub fn link_peers(
    repos: Vec<crate::types::Repo>,
    states: &HashMap<String, PeerState>,
) -> Vec<crate::types::Repo> {
    repos
        .into_iter()
        .map(|mut r| {
            if let Some(p) = states.get(&r.id).and_then(|p| serde_json::to_value(p).ok())
                && r.peers.as_ref() != Some(&p)
            {
                r.peers = Some(p);
            }
            r
        })
        .collect()
}

#[cfg(test)]
mod tests;
