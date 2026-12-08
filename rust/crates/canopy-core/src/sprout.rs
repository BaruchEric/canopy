//! `src/core/sprout.ts`, in three files. This one holds what the CLI's
//! `canopy new` and `canopy incubator` read and what the shipper reads of a
//! hand-off: a url shown without its secret, a github.com remote and a page
//! inside a repo, a hand-off's review in words, the paths and package
//! scripts it flags and the one push it allows, the chain's next step,
//! whether a project has ended, scout's pick with its limits, the type an
//! upload is taken as and the notes canopy commits to a seed; and
//! `isSeedId`, which the flow engine reads. Clarify's untrusted question
//! file is parsed here too.
//! `sprout/stages.rs` holds intake and the stages' rules. `sprout/records.rs`
//! holds the record on disk and the inputs index, with the store of
//! `src/core/sproutstore.ts`. `SEEDS_DIR` is scan.rs's and `isSeedRepoId`
//! trigger.rs's.
//! A sprout and its review are the JSON a backend sends, read as the
//! TypeScript reads them.

use crate::clips::js_slice;
use crate::js::{ascii_ci as ci, field, list_at, num_at, str_at, template, truthy, truthy_at};
use crate::pathx::{JS_S, js_squash_ws, js_trim};
use crate::runtypes::{RunQuestion, RunQuestionOption};
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

/// `STAGE_WORKFLOWS`: every workflow a stage runs as a flow in the seed:
/// what a backend's stages need a harness for.
pub const STAGE_WORKFLOWS: &[&str] = &[
    "clarify",
    "scout",
    "build-new",
    "renovate",
    "extend",
    "retro",
];

/// Clarify asks at most this many questions at once.
pub const QUESTIONS_MAX: usize = 4;

/// `oneLine(s, max)`: every run of whitespace one space, trimmed, cut to
/// `max` UTF-16 units.
pub fn one_line(s: &str, max: usize) -> String {
    js_slice(js_trim(&js_squash_ws(s)), max)
}

/// `parseQuestions()`: clarify's `.canopy/questions.json`, read as
/// untrusted. It accepts a list or `{questions}`, keeps at most four unique
/// questions, and normalizes each question and option as the TypeScript
/// parser does.
pub fn parse_questions(text: &str) -> Result<Vec<RunQuestion>, String> {
    let raw: Value =
        serde_json::from_str(text).map_err(|_| "questions.json is not JSON".to_string())?;
    let list = match &raw {
        Value::Array(list) => list,
        Value::Object(o) => o
            .get("questions")
            .and_then(Value::as_array)
            .ok_or_else(|| "questions.json must be a list of questions".to_string())?,
        _ => return Err("questions.json must be a list of questions".into()),
    };
    let mut out = Vec::new();
    for q in list {
        let Some(q) = q.as_object() else {
            return Err("every question needs its question text".into());
        };
        let Some(text) = q.get("question").and_then(Value::as_str) else {
            return Err("every question needs its question text".into());
        };
        if js_trim(text).is_empty() {
            return Err("every question needs its question text".into());
        }
        let question = one_line(text, 300);
        if out
            .iter()
            .any(|item: &RunQuestion| item.question == question)
        {
            continue;
        }

        let mut options = Vec::new();
        if let Some(given) = q.get("options").and_then(Value::as_array) {
            for option in given.iter().take(6) {
                let (label, description) = match option {
                    Value::String(label) => (one_line(label, 60), String::new()),
                    Value::Object(option) => {
                        let label = option
                            .get("label")
                            .and_then(Value::as_str)
                            .map_or_else(String::new, |label| one_line(label, 60));
                        let description = option
                            .get("description")
                            .and_then(Value::as_str)
                            .map_or_else(String::new, |description| one_line(description, 200));
                        (label, description)
                    }
                    _ => (String::new(), String::new()),
                };
                if label.is_empty()
                    || options
                        .iter()
                        .any(|item: &RunQuestionOption| item.label == label)
                {
                    continue;
                }
                options.push(RunQuestionOption { label, description });
            }
        }
        let header = q
            .get("header")
            .and_then(Value::as_str)
            .map_or_else(String::new, |header| {
                js_trim(&crate::js::slice_units(js_trim(header), 0, Some(12))).to_string()
            });
        out.push(RunQuestion {
            question,
            header,
            options,
            multi_select: q.get("multiSelect").and_then(Value::as_bool) == Some(true),
        });
        if out.len() == QUESTIONS_MAX {
            break;
        }
    }
    Ok(out)
}

/// `[^…\s]` with JavaScript's `\s`: none of `chars` and no whitespace.
fn not_ws(chars: &str) -> String {
    format!("[^{chars}{JS_S}]")
}

/// `^[a-z][a-z0-9+.-]*:\/\/` with the `i` flag.
fn scheme_len(url: &str) -> Option<usize> {
    let b = url.as_bytes();
    if !b.first()?.is_ascii_alphabetic() {
        return None;
    }
    let mut i = 1;
    while i < b.len() && (b[i].is_ascii_alphanumeric() || matches!(b[i], b'+' | b'.' | b'-')) {
        i += 1;
    }
    url[i..].starts_with("://").then_some(i + 3)
}

/// `urlWithoutSecret()`: an http(s) url without its userinfo, any other
/// scheme's url without its password, and anything else as given. Read by
/// a string scan, so a password with a raw `/`, `?` or `#` in it still
/// goes; an `@` in a path or query after a plain host is left alone.
pub fn url_without_secret(url: &str) -> String {
    let Some(n) = scheme_len(url) else {
        return url.to_string();
    };
    let scheme = &url[..n];
    let after = &url[n..];
    // the first `/`, `?` or `#` from `from` on, or the end
    let stop = |from: usize| -> usize {
        after[from..]
            .find(['/', '?', '#'])
            .map_or(after.len(), |i| from + i)
    };
    let head = &after[..stop(0)];
    let at = match head.rfind('@') {
        Some(at) => at,
        None => {
            // an IPv6 literal is a host, never a user
            if head.starts_with('[') {
                return url.to_string();
            }
            let Some(colon) = head.rfind(':') else {
                return url.to_string();
            };
            if head[colon + 1..].bytes().all(|b| b.is_ascii_digit()) {
                return url.to_string();
            }
            let Some(past) = after[head.len()..].find('@').map(|i| head.len() + i) else {
                return url.to_string();
            };
            after[..stop(past + 1)].rfind('@').unwrap_or(past)
        }
    };
    let rest = &after[at + 1..];
    let lower = scheme.to_ascii_lowercase();
    if lower == "http://" || lower == "https://" {
        return format!("{scheme}{rest}");
    }
    let user = after[..at].split(':').next().unwrap_or("");
    let user = if user.is_empty() {
        String::new()
    } else {
        format!("{user}@")
    };
    format!("{scheme}{user}{rest}")
}

static GH_OWNER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9-]{0,38}$").unwrap());
static GH_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._-]{1,100}$").unwrap());
static GH_FORMS: LazyLock<[Regex; 3]> = LazyLock::new(|| {
    let part = not_ws("/");
    let user = not_ws("@/");
    [
        Regex::new(&format!(
            r"^https://(?:{user}+@)?github\.com/({part}+)/({part}+?)(?:\.git)?/?$"
        ))
        .unwrap(),
        Regex::new(&format!(
            r"^ssh://git@github\.com(?::22)?/({part}+)/({part}+?)(?:\.git)?/?$"
        ))
        .unwrap(),
        Regex::new(&format!(
            r"^git@github\.com:({part}+)/({part}+?)(?:\.git)?/?$"
        ))
        .unwrap(),
    ]
});

/// A github.com repo's owner and name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GithubRepo {
    pub owner: String,
    pub name: String,
}

/// `githubRepo()`: a github.com remote's owner and name, from its https,
/// ssh or scp form; None for any other host, a path, or a url naming more
/// than a repo.
pub fn github_repo(remote: &str) -> Option<GithubRepo> {
    let remote = js_trim(remote);
    for form in GH_FORMS.iter() {
        let Some(m) = form.captures(remote) else {
            continue;
        };
        let owner = m.get(1).map_or("", |g| g.as_str());
        let name = m.get(2).map_or("", |g| g.as_str());
        if !GH_OWNER.is_match(owner) || !GH_NAME.is_match(name) || name == "." || name == ".." {
            return None;
        }
        return Some(GithubRepo {
            owner: owner.into(),
            name: name.into(),
        });
    }
    None
}

/// GitHub's own sections, which sit where an owner's name would
const GH_SECTIONS: &[&str] = &[
    "orgs",
    "users",
    "settings",
    "marketplace",
    "features",
    "topics",
    "collections",
    "sponsors",
    "apps",
    "search",
    "explore",
    "notifications",
    "login",
    "join",
];

static GH_PAGE: LazyLock<Regex> = LazyLock::new(|| {
    let part = not_ws("/?#");
    Regex::new(&format!(
        r"^{http}s?://({user}+@)?(?:{www}\.)?{github}\.{com}/({part}+)/({part}+)([/?#]{rest}*)?$",
        http = ci("http"),
        www = ci("www"),
        github = ci("github"),
        com = ci("com"),
        user = not_ws("@/"),
        rest = not_ws(""),
    ))
    .unwrap()
});
static GH_RAW: LazyLock<Regex> = LazyLock::new(|| {
    let part = not_ws("/?#");
    Regex::new(&format!(
        r"^{http}s?://{raw}\.{host}\.{com}/({part}+)/({part}+)/{rest}+$",
        http = ci("http"),
        raw = ci("raw"),
        host = ci("githubusercontent"),
        com = ci("com"),
        rest = not_ws(""),
    ))
    .unwrap()
});

/// `repoPage()`: a page inside a github.com repo as the repo git clones and
/// the page itself; None for a url that names a repo and nothing more, and
/// for any other host.
pub fn repo_page(url: &str) -> Option<(String, String)> {
    let page = js_trim(url);
    let raw = GH_RAW.captures(page);
    let m = if raw.is_some() {
        None
    } else {
        GH_PAGE.captures(page)
    };
    let group = |c: &Option<regex::Captures>, i: usize| -> String {
        c.as_ref()
            .and_then(|c| c.get(i))
            .map_or(String::new(), |g| g.as_str().to_string())
    };
    let owner = if raw.is_some() {
        group(&raw, 1)
    } else {
        group(&m, 2)
    };
    let full = if raw.is_some() {
        group(&raw, 2)
    } else {
        group(&m, 3)
    };
    let name = match full.len().checked_sub(4) {
        Some(cut) if full[cut..].eq_ignore_ascii_case(".git") => full[..cut].to_string(),
        _ => full,
    };
    if !GH_OWNER.is_match(&owner)
        || !GH_NAME.is_match(&name)
        || name == "."
        || name == ".."
        || GH_SECTIONS.contains(&owner.to_ascii_lowercase().as_str())
    {
        return None;
    }
    // a repo url and nothing after it is not a page
    let rest = if raw.is_some() {
        "/".to_string()
    } else {
        group(&m, 4)
    };
    if raw.is_none() && (rest.is_empty() || rest == "/") {
        return None;
    }
    let user = group(&m, 1);
    Some((
        format!("https://{user}github.com/{owner}/{name}"),
        page.to_string(),
    ))
}

/// `s.slice(0, 12)` of a field, as a template prints it.
fn short(v: &Value, key: &str) -> String {
    js_slice(&field(v, key), 12)
}

/// `handOffText()`: a hand-off's review as the inbox and the sheet show
/// it, the flagged changes first.
pub fn hand_off_text(r: &Value) -> String {
    let remote = field(r, "remote");
    let where_ = match github_repo(&remote) {
        Some(gh) => format!("github.com/{}/{}", gh.owner, gh.name),
        None => remote,
    };
    let mut out: Vec<String> = vec![
        format!(
            "Push {} to {where_}, from {} to {}.",
            field(r, "branch"),
            short(r, "base"),
            short(r, "head")
        ),
        String::new(),
    ];
    let flagged = list_at(r, "flagged");
    if !flagged.is_empty() {
        out.push(
            "Look at these first: a push runs the repo's CI and preview builds with its secrets."
                .into(),
        );
        for f in flagged {
            out.push(format!("! {}", template(Some(f))));
        }
    } else {
        out.push("Nothing in CI, deploy config, hooks or package scripts changed.".into());
    }
    let commits = list_at(r, "commits");
    let more_commits = num_at(r, "moreCommits").unwrap_or(0.0);
    let n = commits.len() as f64 + more_commits;
    out.push(String::new());
    out.push(format!(
        "{} {}:",
        crate::js::number_string(n),
        if n == 1.0 { "commit" } else { "commits" }
    ));
    for c in commits {
        out.push(format!("  {} {}", short(c, "sha"), field(c, "subject")));
    }
    if truthy_at(r, "moreCommits") {
        out.push(format!("  and {} more", field(r, "moreCommits")));
    }
    let files = list_at(r, "files");
    let more_files = num_at(r, "moreFiles").unwrap_or(0.0);
    let n = files.len() as f64 + more_files;
    out.push(String::new());
    out.push(format!(
        "{} {} changed:",
        crate::js::number_string(n),
        if n == 1.0 { "file" } else { "files" }
    ));
    for f in files {
        let counts = match f.get("added") {
            Some(Value::Null) => "bin".to_string(),
            added => {
                let removed = match f.get("removed") {
                    None | Some(Value::Null) => "0".to_string(),
                    v => template(v),
                };
                format!("+{} -{removed}", template(added))
            }
        };
        out.push(format!("  {counts} {}", field(f, "path")));
    }
    if truthy_at(r, "moreFiles") {
        out.push(format!("  and {} more", field(r, "moreFiles")));
    }
    out.join("\n")
}

/// not a workflow: the deploy canopy carries out itself after a new or
/// renovate build
pub const SHIP: &str = "ship";

/// not a workflow: the push of an extend's branch canopy carries out itself
/// after its build
pub const HAND_OFF: &str = "hand-off";

/// `isSeedId()`: a sprout's seed by repo id, `_incubator/<slug>` on the
/// launch root, bare or qualified with another backend's `<name>|`; never a
/// dot folder.
pub fn is_seed_id(repo_id: &str) -> bool {
    let plain = repo_id.split_once('|').map_or(repo_id, |(_, rest)| rest);
    plain
        .strip_prefix("_incubator/")
        .is_some_and(|slug| !slug.is_empty() && !slug.contains('/') && !slug.starts_with('.'))
}

/// `inputType()`: the type an upload is taken as, parameters dropped: audio,
/// an image, a pdf, text or markdown by its own type, else by its extension
/// (a dropped `.md` often comes as "" or octet-stream); None for anything else.
pub fn input_type(content_type: &str, name: &str) -> Option<String> {
    let t = js_trim(content_type.split(';').next().unwrap_or("")).to_lowercase();
    let media_ok = t
        .strip_prefix("audio/")
        .or_else(|| t.strip_prefix("image/"))
        .is_some_and(|sub| {
            !sub.is_empty()
                && sub
                    .bytes()
                    .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'+' | b'-'))
        });
    if media_ok
        || matches!(
            t.as_str(),
            "application/pdf" | "text/plain" | "text/markdown"
        )
    {
        return Some(t);
    }
    let ext = name.rsplit_once('.').map(|(_, e)| e)?;
    if ext.is_empty() || !ext.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    let mapped = match ext.to_ascii_lowercase().as_str() {
        "md" | "markdown" => "text/markdown",
        "txt" => "text/plain",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "mp3" => "audio/mpeg",
        "m4a" | "mp4" => "audio/mp4",
        "wav" => "audio/wav",
        "webm" => "audio/webm",
        "ogg" | "oga" => "audio/ogg",
        "flac" => "audio/flac",
        _ => return None,
    };
    Some(mapped.into())
}

/// `isOwnStep()`: a next step canopy carries out itself, with no stage and
/// no runner.
pub fn is_own_step(name: &str) -> bool {
    name == SHIP || name == HAND_OFF
}

/// `sproutEnded()`.
pub fn sprout_ended(s: &Value) -> bool {
    matches!(
        str_at(s, "status"),
        Some("live" | "rejected" | "handed-off" | "stopped")
    )
}

/// `lastDone()`: the index of the last flow of `workflow` that finished
/// done, or -1.
pub fn last_done(s: &Value, workflow: &str) -> i64 {
    let flows = list_at(s, "flows");
    for (i, f) in flows.iter().enumerate().rev() {
        if str_at(f, "workflow") == Some(workflow) && str_at(f, "outcome") == Some("done") {
            return i as i64;
        }
    }
    -1
}

/// `nextWorkflow()`: what a queued sprout runs next: clarify until it has
/// clarified what is known now, scout until there is a pick, the pick's
/// build after the newest scout, then canopy's own ship, or for an extend
/// its hand-off.
pub fn next_workflow(s: &Value) -> String {
    if !truthy_at(s, "clarified") || truthy_at(s, "reclarify") {
        return "clarify".into();
    }
    let pick = s.get("pick");
    if !truthy(pick) {
        return "scout".into();
    }
    let kind = pick.and_then(|p| str_at(p, "kind"));
    let build = match kind {
        Some("new") => "build-new",
        Some("renovate") => "renovate",
        Some("extend") => "extend",
        _ => "undefined",
    };
    if last_done(s, build) < last_done(s, "scout") {
        return build.into();
    }
    if kind == Some("extend") {
        HAND_OFF.into()
    } else {
        SHIP.into()
    }
}

/// where a sprout may deploy (`HOSTS`)
pub const HOSTS: &[&str] = &["vercel", "vercel+firebase", "vercel+convex", "mini"];
const PICK_KINDS: &[&str] = &["new", "renovate", "extend"];

/// the licenses a renovate pick may carry (SPDX ids)
pub const ALLOWED_LICENSES: &[&str] = &[
    "MIT",
    "Apache-2.0",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "ISC",
    "MPL-2.0",
    "Unlicense",
    "0BSD",
    "GPL-2.0",
    "GPL-3.0",
    "LGPL-2.1",
    "LGPL-3.0",
];

/// the one line a vercel+convex pick parks with
pub const CONVEX_PARKED: &str = "vercel+convex is parked: canopy cannot run a Convex deploy without handing it files outside the project; pick vercel+firebase for a database";
/// the one line a mini pick parks with
pub const MINI_PARKED: &str = "the mini host is not built yet: a stage's compose file would be root on the mini; pick vercel or vercel+firebase";

/// scout's pick, as `parsePick` keeps it
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    pub kind: String,
    pub host: String,
    pub why: String,
    pub target: Option<String>,
    pub license: Option<String>,
}

impl Pick {
    /// The pick as a sprout's record keeps it, its keys in `parsePick`'s
    /// order: kind, host, why, then a target and a license when it has one.
    pub fn to_value(&self) -> Value {
        let mut o = serde_json::Map::new();
        o.insert("kind".into(), Value::String(self.kind.clone()));
        o.insert("host".into(), Value::String(self.host.clone()));
        o.insert("why".into(), Value::String(self.why.clone()));
        if let Some(target) = &self.target {
            o.insert("target".into(), Value::String(target.clone()));
        }
        if let Some(license) = &self.license {
            o.insert("license".into(), Value::String(license.clone()));
        }
        Value::Object(o)
    }

    /// A record's pick read back; None when kind, host or why is not a
    /// string, or a target or license is there and is not one. The kind and
    /// the host are not held to their lists here: `parse_pick` and the
    /// record's reader do that, and `pick_refusal` says so in words.
    pub fn from_value(v: &Value) -> Option<Pick> {
        let optional = |key: &str| match v.get(key) {
            None => Some(None),
            Some(Value::String(s)) => Some(Some(s.clone())),
            Some(_) => None,
        };
        Some(Pick {
            kind: str_at(v, "kind")?.into(),
            host: str_at(v, "host")?.into(),
            why: str_at(v, "why")?.into(),
            target: optional("target")?,
            license: optional("license")?,
        })
    }
}

static HTTPS_URL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^https://{}+$", not_ws(""))).unwrap());

/// `parsePick()`: scout's `.canopy/pick.json`, read as untrusted: extra
/// keys are dropped, `why` is one line of at most 500, a renovate target is
/// an https url kept without its secret, and a new pick carries no target.
pub fn parse_pick(text: &str) -> Result<Pick, String> {
    let raw: Value = serde_json::from_str(text).map_err(|_| "pick.json is not JSON".to_string())?;
    if !raw.is_object() {
        return Err("pick.json must be an object".into());
    }
    let kind = str_at(&raw, "kind").filter(|k| PICK_KINDS.contains(k));
    let Some(kind) = kind else {
        return Err(format!("kind must be one of {}", PICK_KINDS.join(", ")));
    };
    let Some(host) = str_at(&raw, "host").filter(|h| HOSTS.contains(h)) else {
        return Err(format!("host must be one of {}", HOSTS.join(", ")));
    };
    let why = match str_at(&raw, "why") {
        Some(w) if !js_trim(w).is_empty() => w,
        _ => return Err("why must say in a sentence why this pick".into()),
    };
    let mut pick = Pick {
        kind: kind.into(),
        host: host.into(),
        why: one_line(why, 500),
        target: None,
        license: None,
    };
    let target = str_at(&raw, "target");
    if kind == "renovate" {
        match target {
            Some(t) if HTTPS_URL.is_match(js_trim(t)) => {
                pick.target = Some(url_without_secret(js_trim(t)));
            }
            _ => return Err("a renovate pick needs target: the upstream's https url".into()),
        }
    }
    if kind == "extend" {
        match target {
            Some(t) if !js_trim(t).is_empty() => pick.target = Some(one_line(t, 300)),
            _ => return Err("an extend pick needs target: the repo it extends".into()),
        }
    }
    if let Some(l) = str_at(&raw, "license").filter(|l| !js_trim(l).is_empty()) {
        pick.license = Some(one_line(l, 40));
    }
    Ok(pick)
}

/// `pickRefusal()`: the hard limits on a pick, held in code whatever the
/// judge said.
pub fn pick_refusal(p: &Pick) -> Option<String> {
    if !HOSTS.contains(&p.host.as_str()) {
        return Some(format!(
            "{} is not one of the hosts canopy deploys to",
            p.host
        ));
    }
    if p.kind == "renovate" {
        let Some(license) = p.license.as_deref().filter(|l| !l.is_empty()) else {
            return Some("a renovate pick needs the upstream's SPDX license".into());
        };
        if !ALLOWED_LICENSES.contains(&license) {
            return Some(format!("{license} is not on the allowed license list"));
        }
    }
    None
}

/// `phaseRefusal()`: what this phase can carry out: a new or renovate pick
/// on vercel or vercel+firebase, and an extend, which never deploys.
pub fn phase_refusal(p: &Pick) -> Option<String> {
    if p.kind == "extend" {
        return None;
    }
    match p.host.as_str() {
        "vercel+convex" => Some(CONVEX_PARKED.into()),
        "mini" => Some(MINI_PARKED.into()),
        _ => None,
    }
}

/// `handOffFlag()`: why a path a hand-off flags is one a person should
/// look at (CI, deploy, package manager or git hook config), or None. The
/// review rules count these among canopy's own sensitive paths.
pub fn hand_off_flag(path: &str) -> Option<&'static str> {
    let low = path.to_lowercase();
    let parts: Vec<&str> = low.split('/').collect();
    let base = parts.last().copied().unwrap_or("");
    if parts.first() == Some(&".github") {
        return Some("GitHub Actions or repo settings");
    }
    let ci_dirs = [
        ".circleci",
        ".buildkite",
        ".gitlab",
        ".woodpecker",
        ".drone",
    ];
    if parts.iter().any(|x| ci_dirs.contains(x)) {
        return Some("CI config");
    }
    let ci_files = [
        ".gitlab-ci.yml",
        ".travis.yml",
        "azure-pipelines.yml",
        "bitbucket-pipelines.yml",
        "jenkinsfile",
        ".drone.yml",
        "cloudbuild.yaml",
        "cloudbuild.yml",
        "buildspec.yml",
    ];
    if ci_files.contains(&base) {
        return Some("CI config");
    }
    if parts.iter().any(|x| *x == ".vercel" || *x == ".netlify") {
        return Some("deploy config");
    }
    let deploy_files = [
        "vercel.json",
        "now.json",
        "netlify.toml",
        "firebase.json",
        ".firebaserc",
        "fly.toml",
        "render.yaml",
        "railway.json",
        "railway.toml",
        "app.yaml",
        "procfile",
        "amplify.yml",
        "wrangler.toml",
        "wrangler.json",
        "wrangler.jsonc",
    ];
    if deploy_files.contains(&base) {
        return Some("deploy config");
    }
    static COMPOSE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(docker-)?compose(\.[A-Za-z0-9_-]+)?\.ya?ml$").unwrap());
    if base.starts_with("dockerfile") || COMPOSE.is_match(base) {
        return Some("deploy config");
    }
    let hooks = [
        ".pre-commit-config.yaml",
        "lefthook.yml",
        "lefthook.yaml",
        ".npmrc",
        ".yarnrc",
        ".yarnrc.yml",
        "bunfig.toml",
        ".pnpmfile.cjs",
    ];
    if parts.first() == Some(&".husky") || hooks.contains(&base) {
        return Some("package manager or git hook config");
    }
    None
}

/// a url anywhere in a string: up to whitespace, a quote or an angle bracket
static URL_IN_TEXT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"[a-zA-Z][a-zA-Z0-9+.-]*://{}+", not_ws("\"'<>"))).unwrap()
});

/// `textWithoutSecrets`: free text with every url in it passed through
/// `urlWithoutSecret`.
pub fn text_without_secrets(text: &str) -> String {
    URL_IN_TEXT
        .replace_all(text, |c: &regex::Captures| url_without_secret(&c[0]))
        .into_owned()
}

/// `withoutSecrets`: a JSON value with every url in every string, whole or
/// inside free text, passed through `urlWithoutSecret`.
pub fn without_secrets(v: &Value) -> Value {
    match v {
        Value::String(s) => Value::String(text_without_secrets(s)),
        Value::Array(items) => Value::Array(items.iter().map(without_secrets).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, x)| (k.clone(), without_secrets(x)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// where the seed keeps canopy's summary of what the user answered while a stage ran
pub const ANSWERS_FILE: &str = ".canopy/answers.md";

/// what canopy commits to the seed after clarify, after answers and after a stage; nothing raw
pub const SEED_FILES: &[&str] = &[
    ".canopy/brief.md",
    ".canopy/intent.md",
    ".canopy/inputs.md",
    ANSWERS_FILE,
];

/// what canopy commits to the seed after scout, beside SEED_FILES
pub const SCOUT_FILES: &[&str] = &[
    ".canopy/research.md",
    ".canopy/pick.json",
    ".canopy/eval.md",
];

/// what canopy commits to the seed after build-new: the smoke and accept notes
pub const BUILD_FILES: &[&str] = &[".canopy/smoke.md", ".canopy/accept.md"];

/// Every note of the incubator's own in a seed: what a rebuild carries over,
/// what an extend's target may not already track, and what no commit on an
/// extend's branch may touch.
pub const NOTE_FILES: &[&str] = &[
    ".canopy/brief.md",
    ".canopy/intent.md",
    ".canopy/inputs.md",
    ANSWERS_FILE,
    ".canopy/questions.json",
    ".canopy/research.md",
    ".canopy/pick.json",
    ".canopy/eval.md",
    ".canopy/smoke.md",
    ".canopy/accept.md",
    ".canopy/retro.md",
    ".canopy/advice.json",
];

/// the web app config keys firebase-tools prints, and the env name each takes
/// on Vercel after its prefix
pub const FIREBASE_ENV: &[(&str, &str)] = &[
    ("apiKey", "API_KEY"),
    ("authDomain", "AUTH_DOMAIN"),
    ("projectId", "PROJECT_ID"),
    ("storageBucket", "STORAGE_BUCKET"),
    ("messagingSenderId", "MESSAGING_SENDER_ID"),
    ("appId", "APP_ID"),
];

/// the prefixes the Firebase config goes to Vercel under: Vite's and Next.js's public ones
pub const FIREBASE_ENV_PREFIXES: &[&str] = &["VITE_FIREBASE_", "NEXT_PUBLIC_FIREBASE_"];

/// `extendBranch`: the branch an extend builds in its seed and canopy pushes to the target.
pub fn extend_branch(slug: &str) -> String {
    format!("new/{slug}")
}

/// `showPath`: a name as one line, with every control character escaped.
pub fn show_path(p: &str) -> String {
    let mut out = String::with_capacity(p.len());
    for c in p.chars() {
        let code = c as u32;
        if code <= 0x1f || code == 0x7f {
            out.push_str(&format!("\\u{code:04x}"));
        } else {
            out.push(c);
        }
    }
    out
}

/// `scriptsFlag`: what changed in a package.json's scripts from `before` to
/// `after` (None for no file), as a flag line's why, or None when they are
/// the same.
pub fn scripts_flag(before: Option<&str>, after: Option<&str>) -> Option<String> {
    let parse_scripts = |text: Option<&str>| -> Result<serde_json::Map<String, Value>, ()> {
        let Some(text) = text else {
            return Ok(serde_json::Map::new());
        };
        // as JavaScript holds what it parsed: an object's whole-number keys
        // first and in order, and 1.0 the same number as 1
        let raw = crate::jsjson::to_js(&serde_json::from_str::<Value>(text).map_err(|_| ())?);
        let obj = raw.as_object().ok_or(())?;
        match obj.get("scripts") {
            None => Ok(serde_json::Map::new()),
            Some(Value::Object(s)) => Ok(s.clone()),
            Some(_) => Err(()),
        }
    };
    let (Ok(a), Ok(b)) = (parse_scripts(before), parse_scripts(after)) else {
        return Some("does not parse as a package.json, so its scripts cannot be checked".into());
    };
    let mut keys: Vec<&str> = Vec::new();
    for k in a.keys().chain(b.keys()) {
        if !keys.contains(&k.as_str()) {
            keys.push(k.as_str());
        }
    }
    // `JSON.stringify(scripts[k])`. An object with no `__proto__` key of its
    // own answers that name with Object.prototype, which prints as "{}".
    let printed = |m: &serde_json::Map<String, Value>, k: &str| match m.get(k) {
        Some(v) => serde_json::to_string(v).ok(),
        None => (k == "__proto__").then(|| "{}".to_string()),
    };
    let names: Vec<&str> = keys
        .into_iter()
        .filter(|k| printed(&a, k) != printed(&b, k))
        .collect();
    if names.is_empty() {
        return None;
    }
    let shown: Vec<String> = names.iter().take(10).map(|n| show_path(n)).collect();
    let more = if names.len() > shown.len() {
        format!(" and {} more", names.len() - shown.len())
    } else {
        String::new()
    };
    Some(format!("scripts changed: {}{more}", shown.join(", ")))
}

/// `branchPushRefusal`: why canopy will not push this, or None.
pub fn branch_push_refusal(
    push_remote: &str,
    push_ref: &str,
    want_remote: &str,
    want_slug: &str,
) -> Option<String> {
    if github_repo(want_remote).is_none() {
        return Some(format!("{want_remote} is not a github.com repo"));
    }
    if push_remote != want_remote {
        return Some(format!(
            "canopy pushes only to {want_remote}, the extend target's own remote"
        ));
    }
    let ref_name = format!("refs/heads/{}", extend_branch(want_slug));
    if push_ref != ref_name {
        return Some(format!("canopy pushes only {ref_name}, not {push_ref}"));
    }
    None
}

/// `recordLine`: the retro's note, where its record is.
pub fn record_line(file: &str) -> String {
    format!("This project's record is {file}.")
}

mod records;
mod stages;
pub use stages::*;

pub use records::{
    DISMISSED_DIR, Save as SproutSave, SproutFiles, inputs_index, is_sprout_id, list_records,
    parse_sprout_record,
};

#[cfg(test)]
mod handoff_tests;
#[cfg(test)]
mod tests;
