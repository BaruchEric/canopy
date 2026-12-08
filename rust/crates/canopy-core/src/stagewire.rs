//! The wire between canopy and the stage runner (`src/core/stagewire.ts`):
//! one unix-socket connection per process, one JSON object per line, bytes as
//! base64. Pure, with every parser, refusal, env filter and login word ported
//! beside its tests.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use jiff::tz::TimeZone;
use regex::Regex;
use serde_json::{Map, Number, Value};
use std::sync::LazyLock;

use crate::js::slice_units;
use crate::pathx::js_trim;
use crate::runtypes::Env;
use crate::sproutnote::ymd_in;

/// Whether the stages container's fence holds, as the runner last probed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fenced {
    True,
    False,
    Unchecked,
}

/// The `fenced` field on a `refused` frame: present only on a fence refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusedFenced {
    False,
    Unchecked,
}

/// The stages' claude login as the runner reads it, never a token.
#[derive(Debug, Clone, PartialEq)]
pub enum StageLogin {
    Token,
    Login { until: Option<f64> },
    Expired { until: Option<f64> },
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeSaid {
    Ok,
    Refused,
    Unrun,
}

/// What the runner's own check of that login with Anthropic said, never a token.
#[derive(Debug, Clone, PartialEq)]
pub struct LoginProbe {
    pub said: ProbeSaid,
    pub at: f64,
    pub words: Option<String>,
}

/// a check's words past this are cut, on both sides of the wire
pub const PROBE_WORDS_MAX: usize = 300;

/// Requests canopy sends to a stage runner.
#[derive(Debug, Clone, PartialEq)]
pub enum StageRequest {
    Hello,
    Spawn {
        argv: Vec<String>,
        cwd: String,
        env: Env,
    },
    Busy {
        seed: String,
    },
    Git {
        seed: String,
        args: Vec<String>,
        env: Env,
    },
}

/// Frames sent in either direction on a stage connection (besides requests).
#[derive(Debug, Clone, PartialEq)]
pub enum StageFrame {
    In {
        d: String,
    },
    Eof,
    Kill,
    Out {
        d: String,
    },
    Err {
        d: String,
    },
    Exit {
        code: Option<i32>,
    },
    Refused {
        reason: String,
        fenced: Option<RefusedFenced>,
    },
    Hello {
        harnesses: Vec<String>,
        fenced: Fenced,
        reason: Option<String>,
        claude: Option<StageLogin>,
        probe: Option<LoginProbe>,
    },
    Busy {
        busy: bool,
    },
}

/// Either side of a wire line, as `parseFrame` returns `StageFrame | StageRequest`.
#[derive(Debug, Clone, PartialEq)]
pub enum WireMessage {
    Request(StageRequest),
    Frame(StageFrame),
}

pub const STAGE_PROGRAMS: &[&str] = &["claude", "codex", "sh"];
pub const STAGE_PASSED_ENV: &[&str] = &["CANOPY_RUN", "CANOPY_REPO", "CANOPY_BACKEND"];
pub const STAGE_BASE_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "LANG",
    "LC_ALL",
    "TERM",
    "CLAUDE_CONFIG_DIR",
    "CODEX_HOME",
];
/// The only names a git request's env may carry.
pub const SEED_GIT_ENV: &[&str] = &[
    "GIT_OPTIONAL_LOCKS",
    "GIT_AUTHOR_NAME",
    "GIT_AUTHOR_EMAIL",
    "GIT_COMMITTER_NAME",
    "GIT_COMMITTER_EMAIL",
];
/// The only names a runner may be told to pass on top of `STAGE_PASSED_ENV`.
pub const STAGE_EXTRA_ENV: &[&str] = &["CANOPY_API", "CANOPY_TOKEN"];
/// The file a runner reads its own claude token from, in its claude config folder.
pub const LOGIN_TOKEN_FILE: &str = "oauth-token.txt";
/// Default base64 chunk size (64 KiB).
pub const CHUNK: usize = 64 * 1024;

/// `STAGE_AWAY`
pub const STAGE_AWAY: &str = "the stage runner is not answering";

/// `StageAwayError`'s `name`: a start that throws it parks the flow's step
/// until the runner answers again.
pub const STAGE_AWAY_ERROR: &str = "StageAwayError";

/// Whose login a runner's hello speaks of, and where to mend it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoginSite {
    pub whose: &'static str,
    pub folder: &'static str,
    pub where_: &'static str,
}

pub const STAGES_LOGIN: LoginSite = LoginSite {
    whose: "the stages",
    folder: "~/.config/canopy-stages/claude",
    where_: "in the stages container (docs/deploy.md, Stages, step 7)",
};

pub const COORD_LOGIN: LoginSite = LoginSite {
    whose: "the coordinator",
    folder: "~/.config/canopy-coord/claude",
    where_: "in the coord container (docs/deploy.md, The coordinator, step 2)",
};

static LOGIN_REFUSED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)failed to authenticate|oauth (?:session|token)[^.\n]*(?:expired|revoked)|authentication_error|invalid (?:api key|bearer token)").unwrap()
});

static PROXY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^http://(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3}):(\d{1,5})/?$").unwrap()
});

fn json_num(n: f64) -> Value {
    if n.fract() == 0.0 && n >= i64::MIN as f64 && n <= i64::MAX as f64 {
        Value::Number(Number::from(n as i64))
    } else {
        Number::from_f64(n)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    }
}

fn env_to_value(env: &Env) -> Value {
    let mut m = Map::new();
    for (k, v) in env {
        m.insert(k.clone(), Value::String(v.clone()));
    }
    Value::Object(m)
}

fn login_to_value(login: &StageLogin) -> Value {
    let mut m = Map::new();
    match login {
        StageLogin::Token => {
            m.insert("how".into(), Value::String("token".into()));
        }
        StageLogin::None => {
            m.insert("how".into(), Value::String("none".into()));
        }
        StageLogin::Login { until } => {
            m.insert("how".into(), Value::String("login".into()));
            if let Some(u) = until {
                m.insert("until".into(), json_num(*u));
            }
        }
        StageLogin::Expired { until } => {
            m.insert("how".into(), Value::String("expired".into()));
            if let Some(u) = until {
                m.insert("until".into(), json_num(*u));
            }
        }
    }
    Value::Object(m)
}

fn probe_to_value(probe: &LoginProbe) -> Value {
    let mut m = Map::new();
    let said = match probe.said {
        ProbeSaid::Ok => "ok",
        ProbeSaid::Refused => "refused",
        ProbeSaid::Unrun => "unrun",
    };
    m.insert("said".into(), Value::String(said.into()));
    m.insert("at".into(), json_num(probe.at));
    if let Some(words) = &probe.words {
        m.insert("words".into(), Value::String(words.clone()));
    }
    Value::Object(m)
}

pub fn encode_request(req: &StageRequest) -> String {
    let mut m = Map::new();
    match req {
        StageRequest::Hello => {
            m.insert("t".into(), Value::String("hello".into()));
        }
        StageRequest::Spawn { argv, cwd, env } => {
            m.insert("t".into(), Value::String("spawn".into()));
            m.insert(
                "argv".into(),
                Value::Array(argv.iter().cloned().map(Value::String).collect()),
            );
            m.insert("cwd".into(), Value::String(cwd.clone()));
            m.insert("env".into(), env_to_value(env));
        }
        StageRequest::Busy { seed } => {
            m.insert("t".into(), Value::String("busy".into()));
            m.insert("seed".into(), Value::String(seed.clone()));
        }
        StageRequest::Git { seed, args, env } => {
            m.insert("t".into(), Value::String("git".into()));
            m.insert("seed".into(), Value::String(seed.clone()));
            m.insert(
                "args".into(),
                Value::Array(args.iter().cloned().map(Value::String).collect()),
            );
            m.insert("env".into(), env_to_value(env));
        }
    }
    format!(
        "{}\n",
        serde_json::to_string(&Value::Object(m)).unwrap_or_default()
    )
}

pub fn encode_frame(frame: &StageFrame) -> String {
    let mut m = Map::new();
    match frame {
        StageFrame::In { d } => {
            m.insert("t".into(), Value::String("in".into()));
            m.insert("d".into(), Value::String(d.clone()));
        }
        StageFrame::Eof => {
            m.insert("t".into(), Value::String("eof".into()));
        }
        StageFrame::Kill => {
            m.insert("t".into(), Value::String("kill".into()));
        }
        StageFrame::Out { d } => {
            m.insert("t".into(), Value::String("out".into()));
            m.insert("d".into(), Value::String(d.clone()));
        }
        StageFrame::Err { d } => {
            m.insert("t".into(), Value::String("err".into()));
            m.insert("d".into(), Value::String(d.clone()));
        }
        StageFrame::Exit { code } => {
            m.insert("t".into(), Value::String("exit".into()));
            m.insert(
                "code".into(),
                code.map_or(Value::Null, |c| Value::Number(Number::from(c))),
            );
        }
        StageFrame::Refused { reason, fenced } => {
            m.insert("t".into(), Value::String("refused".into()));
            m.insert("reason".into(), Value::String(reason.clone()));
            if let Some(f) = fenced {
                m.insert(
                    "fenced".into(),
                    match f {
                        RefusedFenced::False => Value::Bool(false),
                        RefusedFenced::Unchecked => Value::String("unchecked".into()),
                    },
                );
            }
        }
        StageFrame::Hello {
            harnesses,
            fenced,
            reason,
            claude,
            probe,
        } => {
            m.insert("t".into(), Value::String("hello".into()));
            m.insert(
                "harnesses".into(),
                Value::Array(harnesses.iter().cloned().map(Value::String).collect()),
            );
            m.insert(
                "fenced".into(),
                match fenced {
                    Fenced::True => Value::Bool(true),
                    Fenced::False => Value::Bool(false),
                    Fenced::Unchecked => Value::String("unchecked".into()),
                },
            );
            if let Some(r) = reason {
                m.insert("reason".into(), Value::String(r.clone()));
            }
            if let Some(c) = claude {
                m.insert("claude".into(), login_to_value(c));
            }
            if let Some(p) = probe {
                m.insert("probe".into(), probe_to_value(p));
            }
        }
        StageFrame::Busy { busy } => {
            m.insert("t".into(), Value::String("busy".into()));
            m.insert("busy".into(), Value::Bool(*busy));
        }
    }
    format!(
        "{}\n",
        serde_json::to_string(&Value::Object(m)).unwrap_or_default()
    )
}

/// A login as the wire carries it (`{"how": "login", "until": ms}`), or
/// None for anything else.
pub fn parse_login(v: Option<&Value>) -> Option<StageLogin> {
    let o = v?.as_object()?;
    let how = o.get("how")?.as_str()?;
    match how {
        "token" => Some(StageLogin::Token),
        "none" => Some(StageLogin::None),
        "login" | "expired" => {
            let until = o
                .get("until")
                .and_then(Value::as_f64)
                .filter(|n| n.is_finite());
            if how == "login" {
                Some(StageLogin::Login { until })
            } else {
                Some(StageLogin::Expired { until })
            }
        }
        _ => None,
    }
}

fn parse_probe(v: Option<&Value>) -> Option<LoginProbe> {
    let o = v?.as_object()?;
    let said = match o.get("said")?.as_str()? {
        "ok" => ProbeSaid::Ok,
        "refused" => ProbeSaid::Refused,
        "unrun" => ProbeSaid::Unrun,
        _ => return None,
    };
    let at = o.get("at")?.as_f64().filter(|n| n.is_finite())?;
    let words = o
        .get("words")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| slice_units(s, 0, Some(PROBE_WORDS_MAX)));
    Some(LoginProbe { said, at, words })
}

fn parse_str_vec(v: Option<&Value>) -> Option<Vec<String>> {
    let arr = v?.as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        out.push(item.as_str()?.to_string());
    }
    Some(out)
}

fn parse_str_map(v: Option<&Value>) -> Option<Env> {
    let obj = v?.as_object()?;
    let mut out = Vec::with_capacity(obj.len());
    for (k, val) in obj {
        out.push((k.clone(), val.as_str()?.to_string()));
    }
    Some(out)
}

/// `parseFrame()`
pub fn parse_frame(line: &str) -> Option<WireMessage> {
    let v: Value = serde_json::from_str(line).ok()?;
    let o = v.as_object()?;
    let t = o.get("t")?.as_str()?;
    match t {
        "in" => Some(WireMessage::Frame(StageFrame::In {
            d: o.get("d")?.as_str()?.to_string(),
        })),
        "out" => Some(WireMessage::Frame(StageFrame::Out {
            d: o.get("d")?.as_str()?.to_string(),
        })),
        "err" => Some(WireMessage::Frame(StageFrame::Err {
            d: o.get("d")?.as_str()?.to_string(),
        })),
        "eof" => Some(WireMessage::Frame(StageFrame::Eof)),
        "kill" => Some(WireMessage::Frame(StageFrame::Kill)),
        "hello" => {
            if !o.contains_key("harnesses") {
                return Some(WireMessage::Request(StageRequest::Hello));
            }
            let harnesses = parse_str_vec(o.get("harnesses"))?;
            let fenced = match o.get("fenced") {
                Some(Value::Bool(true)) => Fenced::True,
                Some(Value::Bool(false)) => Fenced::False,
                _ => Fenced::Unchecked,
            };
            let reason = o.get("reason").and_then(Value::as_str).map(String::from);
            let claude = parse_login(o.get("claude"));
            let probe = parse_probe(o.get("probe"));
            Some(WireMessage::Frame(StageFrame::Hello {
                harnesses,
                fenced,
                reason,
                claude,
                probe,
            }))
        }
        "busy" => {
            if let Some(seed) = o.get("seed").and_then(Value::as_str) {
                return Some(WireMessage::Request(StageRequest::Busy {
                    seed: seed.to_string(),
                }));
            }
            o.get("busy")
                .and_then(Value::as_bool)
                .map(|busy| WireMessage::Frame(StageFrame::Busy { busy }))
        }
        "exit" => {
            let code = match o.get("code") {
                Some(Value::Null) => None,
                Some(Value::Number(n)) => {
                    let f = n.as_f64()?;
                    if !f.is_finite() {
                        return None;
                    }
                    Some(f as i32)
                }
                _ => return None,
            };
            Some(WireMessage::Frame(StageFrame::Exit { code }))
        }
        "refused" => {
            let reason = o.get("reason")?.as_str()?.to_string();
            let fenced = match o.get("fenced") {
                Some(Value::Bool(false)) => Some(RefusedFenced::False),
                Some(Value::String(s)) if s == "unchecked" => Some(RefusedFenced::Unchecked),
                _ => None,
            };
            Some(WireMessage::Frame(StageFrame::Refused { reason, fenced }))
        }
        "spawn" => {
            let argv = parse_str_vec(o.get("argv"))?;
            let cwd = o.get("cwd")?.as_str()?.to_string();
            let env = parse_str_map(o.get("env"))?;
            Some(WireMessage::Request(StageRequest::Spawn { argv, cwd, env }))
        }
        "git" => {
            let seed = o.get("seed")?.as_str()?.to_string();
            let args = parse_str_vec(o.get("args"))?;
            let env = parse_str_map(o.get("env"))?;
            Some(WireMessage::Request(StageRequest::Git { seed, args, env }))
        }
        _ => None,
    }
}

/// `loginRefusal()`
pub fn login_refusal(login: Option<&StageLogin>, site: LoginSite) -> Option<String> {
    login_refusal_in(login, site, &TimeZone::system())
}

pub fn login_refusal_in(
    login: Option<&StageLogin>,
    site: LoginSite,
    tz: &TimeZone,
) -> Option<String> {
    let fix = format!(
        "save a token from claude setup-token as {}/{LOGIN_TOKEN_FILE} on the host, or log in",
        site.folder
    );
    match login? {
        StageLogin::Expired { until } => {
            let has = if site.whose.ends_with('s') {
                format!("{}'", site.whose)
            } else {
                format!("{}'s", site.whose)
            };
            let on = match until {
                Some(u) => format!(" on {}", ymd_in(*u, tz)),
                None => String::new(),
            };
            Some(format!(
                "{has} claude login expired{on}: {fix} again {}",
                site.where_
            ))
        }
        StageLogin::None => {
            let verb = if site.whose.ends_with('s') {
                "have"
            } else {
                "has"
            };
            Some(format!(
                "{} {verb} no claude login: {fix} {}",
                site.whose, site.where_
            ))
        }
        StageLogin::Token | StageLogin::Login { .. } => None,
    }
}

/// `refusesLogin()`
pub fn refuses_login(text: &str) -> bool {
    LOGIN_REFUSED.is_match(text)
}

/// `probeRefusal()`
pub fn probe_refusal(probe: Option<&LoginProbe>, site: LoginSite) -> Option<String> {
    probe_refusal_in(probe, site, &TimeZone::system())
}

pub fn probe_refusal_in(
    probe: Option<&LoginProbe>,
    site: LoginSite,
    tz: &TimeZone,
) -> Option<String> {
    let probe = probe?;
    if probe.said != ProbeSaid::Refused {
        return None;
    }
    let has = if site.whose.ends_with('s') {
        format!("{}'", site.whose)
    } else {
        format!("{}'s", site.whose)
    };
    let why = match &probe.words {
        Some(w) if !w.is_empty() => format!(" ({w})"),
        _ => String::new(),
    };
    Some(format!(
        "Anthropic refused {has} claude login when the runner checked it on {}{why}: save a fresh token from claude setup-token as {}/{LOGIN_TOKEN_FILE} on the host, or log in again {}",
        ymd_in(probe.at, tz),
        site.folder,
        site.where_
    ))
}

/// `probeWord()`
pub fn probe_word(probe: Option<&LoginProbe>) -> Option<String> {
    probe_word_in(probe, &TimeZone::system())
}

pub fn probe_word_in(probe: Option<&LoginProbe>, tz: &TimeZone) -> Option<String> {
    let probe = probe?;
    match probe.said {
        ProbeSaid::Ok => Some(format!("Anthropic took it on {}", ymd_in(probe.at, tz))),
        ProbeSaid::Unrun => {
            let why = match &probe.words {
                Some(w) if !w.is_empty() => format!(": {w}"),
                _ => String::new(),
            };
            Some(format!(
                "not checked with Anthropic on {}{why}",
                ymd_in(probe.at, tz)
            ))
        }
        ProbeSaid::Refused => None,
    }
}

/// `loginRefusedHint()`
pub fn login_refused_hint(error: &str, site: LoginSite) -> Option<String> {
    if !LOGIN_REFUSED.is_match(error) {
        return None;
    }
    let has = if site.whose.ends_with('s') {
        format!("{}'", site.whose)
    } else {
        format!("{}'s", site.whose)
    };
    Some(format!(
        "Anthropic refused {has} claude login: save a fresh token from claude setup-token as {}/{LOGIN_TOKEN_FILE} on the host, or log in again {}, then retry",
        site.folder, site.where_
    ))
}

/// `loginWord()`
pub fn login_word(login: Option<&StageLogin>) -> Option<String> {
    login_word_in(login, &TimeZone::system())
}

pub fn login_word_in(login: Option<&StageLogin>, tz: &TimeZone) -> Option<String> {
    match login? {
        StageLogin::Token => Some("signed in with a token".into()),
        StageLogin::Login { until } => match until {
            Some(u) => Some(format!("logged in until {}", ymd_in(*u, tz))),
            None => Some("logged in".into()),
        },
        StageLogin::Expired { .. } | StageLogin::None => None,
    }
}

/// `requestRefusal()`: argv and env shape only; the cwd's containment is the
/// runner's to judge.
pub fn request_refusal(req: &StageRequest) -> Option<String> {
    match req {
        StageRequest::Hello => None,
        StageRequest::Busy { seed } => {
            if seed.starts_with('/') {
                None
            } else {
                Some("the seed must be an absolute path".into())
            }
        }
        StageRequest::Git { seed, env, .. } => {
            if !seed.starts_with('/') {
                return Some("the seed must be an absolute path".into());
            }
            if let Some((off, _)) = env
                .iter()
                .find(|(k, _)| !SEED_GIT_ENV.contains(&k.as_str()))
            {
                return Some(format!(
                    "a git request carries only {}, not {off}",
                    SEED_GIT_ENV.join(", ")
                ));
            }
            None
        }
        StageRequest::Spawn { argv, cwd, .. } => {
            let prog = argv.first().map(String::as_str);
            if prog.is_none_or(|p| !STAGE_PROGRAMS.contains(&p)) {
                return Some(format!(
                    "the stage runner starts only {}, by bare program name",
                    STAGE_PROGRAMS.join(", ")
                ));
            }
            if !cwd.starts_with('/') {
                return Some("the cwd must be an absolute path".into());
            }
            None
        }
    }
}

/// `passEnvNames()`
pub fn pass_env_names(raw: Option<&str>) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    for part in raw.unwrap_or("").split(',') {
        let name = js_trim(part);
        if name.is_empty() {
            continue;
        }
        if !STAGE_EXTRA_ENV.contains(&name) {
            return Err(format!(
                "CANOPY_STAGE_PASS_ENV names {name}, but a runner passes only {} on top of its own names",
                STAGE_EXTRA_ENV.join(" and ")
            ));
        }
        if !names.iter().any(|n| n == name) {
            names.push(name.to_string());
        }
    }
    Ok(names)
}

/// `proxyEnv()`
pub fn proxy_env(raw: Option<&str>) -> Result<Env, String> {
    let v = js_trim(raw.unwrap_or(""));
    if v.is_empty() {
        return Ok(Vec::new());
    }
    let refused = || format!("CANOPY_STAGE_PROXY must be http://<IPv4 address>:<port>, not {v}");
    let caps = PROXY_RE.captures(v).ok_or_else(refused)?;
    let mut octets = [0u32; 4];
    for (i, slot) in octets.iter_mut().enumerate() {
        let n: u32 = caps
            .get(i + 1)
            .unwrap()
            .as_str()
            .parse()
            .map_err(|_| refused())?;
        if n > 255 {
            return Err(refused());
        }
        *slot = n;
    }
    let port: u32 = caps
        .get(5)
        .unwrap()
        .as_str()
        .parse()
        .map_err(|_| refused())?;
    if !(1..=65535).contains(&port) {
        return Err(refused());
    }
    let host = format!("{}.{}.{}.{}", octets[0], octets[1], octets[2], octets[3]);
    let url = format!("http://{host}:{port}");
    let no = format!("{host},127.0.0.1,localhost");
    Ok(vec![
        ("HTTPS_PROXY".into(), url.clone()),
        ("https_proxy".into(), url.clone()),
        ("HTTP_PROXY".into(), url.clone()),
        ("http_proxy".into(), url),
        ("NO_PROXY".into(), no.clone()),
        ("no_proxy".into(), no),
        (
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC".into(),
            "1".into(),
        ),
        ("DISABLE_AUTOUPDATER".into(), "1".into()),
    ])
}

/// `loginEnv()`
pub fn login_env(token: Option<&str>, program: &str) -> Env {
    match token {
        Some(t) if program == "claude" && !t.is_empty() => {
            vec![("CLAUDE_CODE_OAUTH_TOKEN".into(), t.to_string())]
        }
        _ => Vec::new(),
    }
}

pub fn env_get<'a>(env: &'a [(String, String)], key: &str) -> Option<&'a str> {
    env.iter()
        .rev()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

fn env_set(env: &mut Env, key: impl Into<String>, val: impl Into<String>) {
    let key = key.into();
    let val = val.into();
    if let Some((_, existing)) = env.iter_mut().find(|(k, _)| *k == key) {
        *existing = val;
    } else {
        env.push((key, val));
    }
}

/// `childEnv()`
pub fn child_env(
    own: &[(String, String)],
    asked: &[(String, String)],
    extra: &[String],
    net: &[(String, String)],
    login: &[(String, String)],
) -> Env {
    let mut out = Vec::new();
    for k in STAGE_BASE_ENV {
        if let Some(v) = env_get(own, k) {
            env_set(&mut out, *k, v);
        }
    }
    for k in STAGE_PASSED_ENV
        .iter()
        .copied()
        .chain(extra.iter().map(String::as_str))
    {
        if let Some(v) = env_get(asked, k) {
            env_set(&mut out, k, v);
        }
    }
    for (k, v) in login {
        env_set(&mut out, k.clone(), v.clone());
    }
    for (k, v) in net {
        env_set(&mut out, k.clone(), v.clone());
    }
    out
}

/// `gitEnv()`
pub fn git_env(own: &[(String, String)], asked: &[(String, String)], root: &str) -> Env {
    let mut out = Vec::new();
    for k in ["PATH", "LANG", "LC_ALL"] {
        if let Some(v) = env_get(own, k) {
            env_set(&mut out, k, v);
        }
    }
    for (k, v) in [
        ("HOME", "/nonexistent"),
        ("XDG_CONFIG_HOME", "/nonexistent"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ("GIT_CEILING_DIRECTORIES", root),
        ("GIT_TERMINAL_PROMPT", "0"),
    ] {
        env_set(&mut out, k, v);
    }
    for k in SEED_GIT_ENV {
        if let Some(v) = env_get(asked, k) {
            env_set(&mut out, *k, v);
        }
    }
    out
}

pub fn to_b64(bytes: &[u8]) -> String {
    B64.encode(bytes)
}

pub fn from_b64(d: &str) -> Option<Vec<u8>> {
    B64.decode(d).ok()
}

pub fn chunk_b64(bytes: &[u8], max: usize) -> Vec<String> {
    if bytes.is_empty() || max == 0 {
        return Vec::new();
    }
    bytes.chunks(max).map(to_b64).collect()
}

/// `lineSplitter()` on string chunks.
#[derive(Debug, Default)]
pub struct StrLineSplitter {
    tail: String,
}

impl StrLineSplitter {
    pub fn push(&mut self, chunk: &str) -> Vec<String> {
        self.tail.push_str(chunk);
        let mut out = Vec::new();
        while let Some(pos) = self.tail.find('\n') {
            let line = self.tail[..pos].to_string();
            self.tail.drain(..=pos);
            if !line.is_empty() {
                out.push(line);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn utc_ms(y: i16, m: i8, d: i8, h: i8, min: i8) -> f64 {
        jiff::civil::date(y, m, d)
            .at(h, min, 0, 0)
            .to_zoned_datetime(TimeZone::UTC)
            .unwrap()
            .timestamp()
            .as_millisecond() as f64
    }

    fn as_map(env: &Env) -> BTreeMap<&str, &str> {
        env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect()
    }

    fn env_of(pairs: &[(&str, &str)]) -> Env {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    #[test]
    fn frames_round_trip_one_per_line() {
        let f = StageFrame::Out {
            d: to_b64("hé\n".as_bytes()),
        };
        let line = encode_frame(&f);
        assert!(line.ends_with('\n'));
        assert!(!line[..line.len() - 1].contains('\n'));
        assert_eq!(parse_frame(&line), Some(WireMessage::Frame(f)));
    }

    #[test]
    fn a_frame_that_is_not_one_of_ours_is_null() {
        assert_eq!(parse_frame("{}"), None);
        assert_eq!(parse_frame("nope"), None);
        assert_eq!(parse_frame(r#"{"t":"out","d":3}"#), None);
        assert_eq!(
            parse_frame(r#"{"t":"spawn","argv":"sh","cwd":"/x","env":{}}"#),
            None
        );
    }

    #[test]
    fn the_runner_starts_only_claude_codex_or_sh_by_bare_name() {
        let ok = StageRequest::Spawn {
            argv: vec!["claude".into(), "-p".into()],
            cwd: "/s/coin".into(),
            env: vec![],
        };
        assert_eq!(request_refusal(&ok), None);
        for argv0 in ["/bin/sh", "bun", "../claude", "claude ", ""] {
            let r = request_refusal(&StageRequest::Spawn {
                argv: vec![argv0.into()],
                cwd: "/s/coin".into(),
                env: vec![],
            });
            assert!(r.unwrap().contains("program"));
        }
        let empty = request_refusal(&StageRequest::Spawn {
            argv: vec![],
            cwd: "/s/coin".into(),
            env: vec![],
        });
        assert!(empty.unwrap().contains("program"));
        let rel = request_refusal(&StageRequest::Spawn {
            argv: vec!["claude".into(), "-p".into()],
            cwd: "relative".into(),
            env: vec![],
        });
        assert!(rel.unwrap().contains("cwd"));
        assert_eq!(request_refusal(&StageRequest::Hello), None);
    }

    #[test]
    fn the_child_env_is_the_runners_base_plus_three_names_whatever_canopy_sends() {
        let own = env_of(&[
            ("PATH", "/usr/bin"),
            ("HOME", "/home/bun"),
            ("CLAUDE_CONFIG_DIR", "/c"),
            ("SECRET", "no"),
            ("GH_TOKEN", "no"),
        ]);
        let asked = env_of(&[
            ("CANOPY_RUN", "r1"),
            ("CANOPY_REPO", "_incubator/coin"),
            ("GH_TOKEN", "ghp_x"),
            ("VERCEL_TOKEN", "v"),
            ("PATH", "/evil"),
            ("LD_PRELOAD", "/x.so"),
        ]);
        let got = child_env(&own, &asked, &[], &[], &[]);
        assert_eq!(
            as_map(&got),
            as_map(&env_of(&[
                ("PATH", "/usr/bin"),
                ("HOME", "/home/bun"),
                ("CLAUDE_CONFIG_DIR", "/c"),
                ("CANOPY_RUN", "r1"),
                ("CANOPY_REPO", "_incubator/coin"),
            ]))
        );
    }

    #[test]
    fn claude_alone_is_handed_the_runners_own_token() {
        let own = env_of(&[("PATH", "/usr/bin"), ("HOME", "/home/bun")]);
        assert_eq!(
            login_env(Some("sk-ant-oat01-x"), "claude"),
            env_of(&[("CLAUDE_CODE_OAUTH_TOKEN", "sk-ant-oat01-x")])
        );
        assert!(login_env(Some("sk-ant-oat01-x"), "sh").is_empty());
        assert!(login_env(Some("sk-ant-oat01-x"), "codex").is_empty());
        assert!(login_env(None, "claude").is_empty());
        let asked = env_of(&[
            ("CANOPY_RUN", "r1"),
            ("CLAUDE_CODE_OAUTH_TOKEN", "from-canopy"),
        ]);
        assert_eq!(
            as_map(&child_env(
                &own,
                &asked,
                &[],
                &[],
                &login_env(Some("sk-ant-oat01-x"), "claude")
            )),
            as_map(&env_of(&[
                ("PATH", "/usr/bin"),
                ("HOME", "/home/bun"),
                ("CANOPY_RUN", "r1"),
                ("CLAUDE_CODE_OAUTH_TOKEN", "sk-ant-oat01-x"),
            ]))
        );
        assert_eq!(
            as_map(&child_env(
                &own,
                &asked,
                &[],
                &[],
                &login_env(Some("sk-ant-oat01-x"), "sh")
            )),
            as_map(&env_of(&[
                ("PATH", "/usr/bin"),
                ("HOME", "/home/bun"),
                ("CANOPY_RUN", "r1"),
            ]))
        );
    }

    #[test]
    fn hello_claude_login_is_one_of_four_states() {
        let hello = |claude: Value| {
            parse_frame(
                &serde_json::json!({
                    "t": "hello",
                    "harnesses": ["claude"],
                    "fenced": true,
                    "claude": claude,
                })
                .to_string(),
            )
        };
        let frame = |claude: Option<StageLogin>| {
            Some(WireMessage::Frame(StageFrame::Hello {
                harnesses: vec!["claude".into()],
                fenced: Fenced::True,
                reason: None,
                claude,
                probe: None,
            }))
        };
        assert_eq!(
            hello(serde_json::json!({"how": "token"})),
            frame(Some(StageLogin::Token))
        );
        assert_eq!(
            hello(serde_json::json!({"how": "login", "until": 1_800_000_000_000_i64})),
            frame(Some(StageLogin::Login {
                until: Some(1_800_000_000_000.0)
            }))
        );
        assert_eq!(
            hello(serde_json::json!({"how": "login"})),
            frame(Some(StageLogin::Login { until: None }))
        );
        assert_eq!(
            hello(serde_json::json!({"how": "expired", "until": 5})),
            frame(Some(StageLogin::Expired { until: Some(5.0) }))
        );
        assert_eq!(
            hello(serde_json::json!({"how": "none"})),
            frame(Some(StageLogin::None))
        );
        for odd in [
            Value::Null,
            serde_json::json!("token"),
            serde_json::json!({"how": "revoked"}),
            serde_json::json!({"until": 5}),
            serde_json::json!([]),
        ] {
            assert_eq!(hello(odd), frame(None));
        }
        assert_eq!(
            hello(serde_json::json!({"how": "expired", "until": "soon", "accessToken": "sk-x"})),
            frame(Some(StageLogin::Expired { until: None }))
        );
    }

    #[test]
    fn login_words_say_what_is_wrong_and_what_to_do() {
        let utc = TimeZone::UTC;
        assert_eq!(login_refusal_in(None, STAGES_LOGIN, &utc), None);
        assert_eq!(
            login_refusal_in(Some(&StageLogin::Token), STAGES_LOGIN, &utc),
            None
        );
        assert_eq!(
            login_refusal_in(
                Some(&StageLogin::Login {
                    until: Some(utc_ms(2026, 12, 1, 0, 0))
                }),
                STAGES_LOGIN,
                &utc
            ),
            None
        );
        assert_eq!(
            login_refusal_in(
                Some(&StageLogin::Expired {
                    until: Some(utc_ms(2026, 11, 1, 14, 31))
                }),
                STAGES_LOGIN,
                &utc
            )
            .as_deref(),
            Some(
                "the stages' claude login expired on 2026-11-01: save a token from claude setup-token as ~/.config/canopy-stages/claude/oauth-token.txt on the host, or log in again in the stages container (docs/deploy.md, Stages, step 7)"
            )
        );
        assert_eq!(
            login_refusal_in(
                Some(&StageLogin::Expired { until: None }),
                STAGES_LOGIN,
                &utc
            )
            .as_deref(),
            Some(
                "the stages' claude login expired: save a token from claude setup-token as ~/.config/canopy-stages/claude/oauth-token.txt on the host, or log in again in the stages container (docs/deploy.md, Stages, step 7)"
            )
        );
        assert_eq!(
            login_refusal_in(Some(&StageLogin::None), STAGES_LOGIN, &utc).as_deref(),
            Some(
                "the stages have no claude login: save a token from claude setup-token as ~/.config/canopy-stages/claude/oauth-token.txt on the host, or log in in the stages container (docs/deploy.md, Stages, step 7)"
            )
        );
        assert_eq!(
            login_refusal_in(
                Some(&StageLogin::Expired {
                    until: Some(utc_ms(2026, 12, 1, 14, 51))
                }),
                COORD_LOGIN,
                &utc
            )
            .as_deref(),
            Some(
                "the coordinator's claude login expired on 2026-12-01: save a token from claude setup-token as ~/.config/canopy-coord/claude/oauth-token.txt on the host, or log in again in the coord container (docs/deploy.md, The coordinator, step 2)"
            )
        );
        assert!(
            login_refusal_in(Some(&StageLogin::None), COORD_LOGIN, &utc)
                .unwrap()
                .starts_with(
                    "the coordinator has no claude login: save a token from claude setup-token as ~/.config/canopy-coord/claude/oauth-token.txt"
                )
        );
        assert_eq!(
            login_word_in(Some(&StageLogin::Token), &utc).as_deref(),
            Some("signed in with a token")
        );
        assert_eq!(
            login_word_in(
                Some(&StageLogin::Login {
                    until: Some(utc_ms(2026, 12, 1, 14, 51))
                }),
                &utc
            )
            .as_deref(),
            Some("logged in until 2026-12-01")
        );
        assert_eq!(
            login_word_in(Some(&StageLogin::Login { until: None }), &utc).as_deref(),
            Some("logged in")
        );
        assert_eq!(login_word_in(None, &utc), None);
    }

    #[test]
    fn hello_login_probe_parsing() {
        let hello = |probe: Value| {
            parse_frame(
                &serde_json::json!({
                    "t": "hello",
                    "harnesses": ["claude"],
                    "fenced": true,
                    "probe": probe,
                })
                .to_string(),
            )
        };
        let frame = |probe: Option<LoginProbe>| {
            Some(WireMessage::Frame(StageFrame::Hello {
                harnesses: vec!["claude".into()],
                fenced: Fenced::True,
                reason: None,
                claude: None,
                probe,
            }))
        };
        assert_eq!(
            hello(serde_json::json!({"said": "ok", "at": 5})),
            frame(Some(LoginProbe {
                said: ProbeSaid::Ok,
                at: 5.0,
                words: None,
            }))
        );
        assert_eq!(
            hello(serde_json::json!({"said": "refused", "at": 5, "words": "Invalid bearer token"})),
            frame(Some(LoginProbe {
                said: ProbeSaid::Refused,
                at: 5.0,
                words: Some("Invalid bearer token".into()),
            }))
        );
        assert_eq!(
            hello(serde_json::json!({"said": "unrun", "at": 5, "words": "no network"})),
            frame(Some(LoginProbe {
                said: ProbeSaid::Unrun,
                at: 5.0,
                words: Some("no network".into()),
            }))
        );
        for odd in [
            Value::Null,
            serde_json::json!("ok"),
            serde_json::json!({"said": "ok"}),
            serde_json::json!({"said": "maybe", "at": 5}),
            serde_json::json!({"said": "ok", "at": "now"}),
        ] {
            assert_eq!(hello(odd), frame(None));
        }
        assert_eq!(
            hello(serde_json::json!({"said": "refused", "at": 5, "words": 7, "token": "sk-x"})),
            frame(Some(LoginProbe {
                said: ProbeSaid::Refused,
                at: 5.0,
                words: None,
            }))
        );
        let long = "x".repeat(5000);
        if let Some(WireMessage::Frame(StageFrame::Hello { probe: Some(p), .. })) =
            hello(serde_json::json!({"said": "refused", "at": 5, "words": long}))
        {
            assert!(p.words.unwrap().len() <= 400);
        } else {
            panic!("expected probe");
        }
    }

    #[test]
    fn login_probe_words() {
        let utc = TimeZone::UTC;
        let at = utc_ms(2026, 11, 14, 3, 0);
        assert_eq!(
            probe_refusal_in(
                Some(&LoginProbe {
                    said: ProbeSaid::Refused,
                    at,
                    words: Some("OAuth token has been revoked".into()),
                }),
                STAGES_LOGIN,
                &utc
            )
            .as_deref(),
            Some(
                "Anthropic refused the stages' claude login when the runner checked it on 2026-11-14 (OAuth token has been revoked): save a fresh token from claude setup-token as ~/.config/canopy-stages/claude/oauth-token.txt on the host, or log in again in the stages container (docs/deploy.md, Stages, step 7)"
            )
        );
        assert!(
            probe_refusal_in(
                Some(&LoginProbe {
                    said: ProbeSaid::Refused,
                    at,
                    words: None,
                }),
                COORD_LOGIN,
                &utc
            )
            .unwrap()
            .starts_with(
                "Anthropic refused the coordinator's claude login when the runner checked it on 2026-11-14: save a fresh token"
            )
        );
        for p in [
            None,
            Some(LoginProbe {
                said: ProbeSaid::Ok,
                at,
                words: None,
            }),
            Some(LoginProbe {
                said: ProbeSaid::Unrun,
                at,
                words: Some("x".into()),
            }),
        ] {
            assert_eq!(probe_refusal_in(p.as_ref(), STAGES_LOGIN, &utc), None);
        }
        assert_eq!(
            probe_word_in(
                Some(&LoginProbe {
                    said: ProbeSaid::Ok,
                    at,
                    words: None,
                }),
                &utc
            )
            .as_deref(),
            Some("Anthropic took it on 2026-11-14")
        );
        assert_eq!(
            probe_word_in(
                Some(&LoginProbe {
                    said: ProbeSaid::Unrun,
                    at,
                    words: Some("API Error: Connection error.".into()),
                }),
                &utc
            )
            .as_deref(),
            Some("not checked with Anthropic on 2026-11-14: API Error: Connection error.")
        );
        assert_eq!(
            probe_word_in(
                Some(&LoginProbe {
                    said: ProbeSaid::Refused,
                    at,
                    words: None,
                }),
                &utc
            ),
            None
        );
        assert_eq!(probe_word_in(None, &utc), None);
        assert!(refuses_login("Failed to authenticate. API Error: 401"));
        assert!(!refuses_login("API Error: Connection error."));
    }

    #[test]
    fn login_dates_are_local_days_not_utc() {
        let la = TimeZone::get("America/Los_Angeles").unwrap();
        let at = utc_ms(2026, 11, 14, 3, 0);
        assert_eq!(
            probe_word_in(
                Some(&LoginProbe {
                    said: ProbeSaid::Ok,
                    at,
                    words: None,
                }),
                &la
            )
            .as_deref(),
            Some("Anthropic took it on 2026-11-13")
        );
        assert!(
            probe_refusal_in(
                Some(&LoginProbe {
                    said: ProbeSaid::Refused,
                    at,
                    words: None,
                }),
                STAGES_LOGIN,
                &la
            )
            .unwrap()
            .contains("checked it on 2026-11-13")
        );
        assert_eq!(
            login_word_in(Some(&StageLogin::Login { until: Some(at) }), &la).as_deref(),
            Some("logged in until 2026-11-13")
        );
        assert!(
            login_refusal_in(
                Some(&StageLogin::Expired { until: Some(at) }),
                STAGES_LOGIN,
                &la
            )
            .unwrap()
            .contains("expired on 2026-11-13")
        );
    }

    #[test]
    fn claudes_words_for_refused_login_get_the_fix() {
        let fix = "Anthropic refused the stages' claude login: save a fresh token from claude setup-token as ~/.config/canopy-stages/claude/oauth-token.txt on the host, or log in again in the stages container (docs/deploy.md, Stages, step 7), then retry";
        assert_eq!(
            login_refused_hint(
                "Failed to authenticate: OAuth session expired and could not be refreshed",
                STAGES_LOGIN
            )
            .as_deref(),
            Some(fix)
        );
        assert_eq!(
            login_refused_hint(
                r#"API Error: 401 {"type":"error","error":{"type":"authentication_error","message":"OAuth token has been revoked"}}"#,
                STAGES_LOGIN
            )
            .as_deref(),
            Some(fix)
        );
        assert_eq!(
            login_refused_hint("Invalid API key · Please run /login", STAGES_LOGIN).as_deref(),
            Some(fix)
        );
        assert!(
            login_refused_hint("Invalid bearer token", COORD_LOGIN)
                .unwrap()
                .starts_with(
                    "Anthropic refused the coordinator's claude login: save a fresh token from claude setup-token as ~/.config/canopy-coord/claude/oauth-token.txt"
                )
        );
        assert_eq!(
            login_refused_hint("the repo is not in the scan any more", STAGES_LOGIN),
            None
        );
        assert_eq!(
            login_refused_hint("the session expired on the build host", STAGES_LOGIN),
            None
        );
    }

    #[test]
    fn extra_env_names_and_pass_env_names() {
        let own = env_of(&[
            ("PATH", "/usr/bin"),
            ("HOME", "/home/bun"),
            ("CANOPY_TOKEN", "own"),
        ]);
        let asked = env_of(&[
            ("CANOPY_RUN", "r1"),
            ("CANOPY_API", "http://10.250.14.1:7850"),
            ("CANOPY_TOKEN", "cnp_x"),
            ("GH_TOKEN", "ghp_x"),
        ]);
        let extra = vec!["CANOPY_API".into(), "CANOPY_TOKEN".into()];
        assert_eq!(
            as_map(&child_env(&own, &asked, &extra, &[], &[])),
            as_map(&env_of(&[
                ("PATH", "/usr/bin"),
                ("HOME", "/home/bun"),
                ("CANOPY_RUN", "r1"),
                ("CANOPY_API", "http://10.250.14.1:7850"),
                ("CANOPY_TOKEN", "cnp_x"),
            ]))
        );
        assert_eq!(
            as_map(&child_env(&own, &asked, &[], &[], &[])),
            as_map(&env_of(&[
                ("PATH", "/usr/bin"),
                ("HOME", "/home/bun"),
                ("CANOPY_RUN", "r1"),
            ]))
        );

        assert_eq!(pass_env_names(None), Ok(vec![]));
        assert_eq!(pass_env_names(Some("")), Ok(vec![]));
        assert_eq!(pass_env_names(Some(" ")), Ok(vec![]));
        assert_eq!(
            pass_env_names(Some("CANOPY_API,CANOPY_TOKEN")),
            Ok(vec!["CANOPY_API".into(), "CANOPY_TOKEN".into()])
        );
        assert_eq!(
            pass_env_names(Some(" CANOPY_TOKEN , CANOPY_API,")),
            Ok(vec!["CANOPY_TOKEN".into(), "CANOPY_API".into()])
        );
        assert_eq!(
            pass_env_names(Some("CANOPY_API,CANOPY_API")),
            Ok(vec!["CANOPY_API".into()])
        );
        for bad in [
            "GH_TOKEN",
            "CANOPY_API,GH_TOKEN",
            "canopy_api",
            "CANOPY_TOKENS",
            "PATH",
            "LD_PRELOAD",
        ] {
            assert!(
                pass_env_names(Some(bad))
                    .unwrap_err()
                    .contains("CANOPY_STAGE_PASS_ENV")
            );
        }
    }

    #[test]
    fn proxy_env_cases() {
        assert_eq!(proxy_env(None), Ok(vec![]));
        assert_eq!(proxy_env(Some("")), Ok(vec![]));
        assert_eq!(proxy_env(Some("  ")), Ok(vec![]));

        let url = "http://10.250.14.1:3128";
        let no = "10.250.14.1,127.0.0.1,localhost";
        let want = env_of(&[
            ("HTTPS_PROXY", url),
            ("https_proxy", url),
            ("HTTP_PROXY", url),
            ("http_proxy", url),
            ("NO_PROXY", no),
            ("no_proxy", no),
            ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
            ("DISABLE_AUTOUPDATER", "1"),
        ]);
        assert_eq!(proxy_env(Some(url)), Ok(want.clone()));
        assert_eq!(proxy_env(Some(&format!(" {url}/ "))), Ok(want.clone()));

        for bad in [
            "10.250.14.1:3128",
            "https://10.250.14.1:3128",
            "http://proxy:3128",
            "http://10.250.14.1",
            "http://10.250.14.1:0",
            "http://10.250.14.1:65536",
            "http://10.250.14.256:3128",
            "http://user:pw@10.250.14.1:3128",
            "http://10.250.14.1:3128/path",
            "http://10.250.14.1:3128?x=1",
            "http://[::1]:3128",
        ] {
            assert!(
                proxy_env(Some(bad))
                    .unwrap_err()
                    .contains("CANOPY_STAGE_PROXY")
            );
        }

        let asked = env_of(&[
            ("CANOPY_RUN", "r1"),
            ("HTTPS_PROXY", "http://evil:1"),
            ("NO_PROXY", "*"),
            ("no_proxy", "*"),
            ("http_proxy", ""),
        ]);
        let extra = vec!["CANOPY_API".into(), "CANOPY_TOKEN".into()];
        let got = child_env(&env_of(&[("PATH", "/usr/bin")]), &asked, &extra, &want, &[]);
        let mut expected = env_of(&[("PATH", "/usr/bin"), ("CANOPY_RUN", "r1")]);
        expected.extend(want);
        assert_eq!(as_map(&got), as_map(&expected));
    }

    #[test]
    fn big_output_goes_in_64kib_slices_and_splitter_keeps_partial_lines() {
        let bytes = vec![65u8; 150_000];
        let parts = chunk_b64(&bytes, CHUNK);
        assert_eq!(parts.len(), 3);
        let mut joined = Vec::new();
        for p in &parts {
            joined.extend(from_b64(p).unwrap());
        }
        assert_eq!(joined, bytes);
        assert_eq!(from_b64(&parts[0]).unwrap().len(), 65536);

        let mut split = StrLineSplitter::default();
        assert_eq!(split.push(r#"{"t":"ex"#), Vec::<String>::new());
        assert_eq!(
            split.push("it\",\"code\":0}\n{\"t\":\"eo"),
            vec![r#"{"t":"exit","code":0}"#]
        );
        assert_eq!(split.push("f\"}\n"), vec![r#"{"t":"eof"}"#]);
    }

    #[test]
    fn busy_git_hello_exit_and_refused_frames() {
        let q = StageRequest::Busy {
            seed: "/s/coin".into(),
        };
        assert_eq!(
            parse_frame(&encode_request(&q)),
            Some(WireMessage::Request(q.clone()))
        );
        let a = StageFrame::Busy { busy: true };
        assert_eq!(parse_frame(&encode_frame(&a)), Some(WireMessage::Frame(a)));
        assert_eq!(parse_frame(r#"{"t":"busy"}"#), None);
        assert_eq!(parse_frame(r#"{"t":"busy","busy":"yes"}"#), None);
        assert_eq!(request_refusal(&q), None);
        assert!(
            request_refusal(&StageRequest::Busy {
                seed: "coin".into()
            })
            .unwrap()
            .contains("seed")
        );

        let g = StageRequest::Git {
            seed: "/s/coin".into(),
            args: vec!["status".into(), "--porcelain=v2".into()],
            env: env_of(&[("GIT_OPTIONAL_LOCKS", "0")]),
        };
        assert_eq!(
            parse_frame(&encode_request(&g)),
            Some(WireMessage::Request(g.clone()))
        );
        assert_eq!(
            parse_frame(r#"{"t":"git","seed":"/s/coin","args":"status","env":{}}"#),
            None
        );
        assert_eq!(
            parse_frame(r#"{"t":"git","seed":"/s/coin","args":["status"],"env":{"A":1}}"#),
            None
        );
        assert_eq!(request_refusal(&g), None);
        assert!(
            request_refusal(&StageRequest::Git {
                seed: "coin".into(),
                args: vec!["status".into()],
                env: vec![],
            })
            .unwrap()
            .contains("seed")
        );
        for name in [
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_DIR",
            "GIT_CONFIG_COUNT",
            "PATH",
            "GH_TOKEN",
        ] {
            assert!(
                request_refusal(&StageRequest::Git {
                    seed: "/s/coin".into(),
                    args: vec!["status".into()],
                    env: env_of(&[(name, "x")]),
                })
                .unwrap()
                .contains(name)
            );
        }

        let own = env_of(&[
            ("PATH", "/usr/bin"),
            ("HOME", "/home/bun"),
            ("LANG", "C.UTF-8"),
            ("GH_TOKEN", "no"),
            ("CLAUDE_CONFIG_DIR", "/c"),
        ]);
        let asked = env_of(&[
            ("GIT_OPTIONAL_LOCKS", "0"),
            ("GIT_AUTHOR_NAME", "canopy"),
            ("GIT_INDEX_FILE", "/tmp/i"),
            ("HOME", "/evil"),
        ]);
        assert_eq!(
            as_map(&git_env(&own, &asked, "/s")),
            as_map(&env_of(&[
                ("PATH", "/usr/bin"),
                ("LANG", "C.UTF-8"),
                ("HOME", "/nonexistent"),
                ("XDG_CONFIG_HOME", "/nonexistent"),
                ("GIT_CONFIG_NOSYSTEM", "1"),
                ("GIT_CONFIG_GLOBAL", "/dev/null"),
                ("GIT_CEILING_DIRECTORIES", "/s"),
                ("GIT_TERMINAL_PROMPT", "0"),
                ("GIT_OPTIONAL_LOCKS", "0"),
                ("GIT_AUTHOR_NAME", "canopy"),
            ]))
        );

        assert_eq!(
            parse_frame(r#"{"t":"hello"}"#),
            Some(WireMessage::Request(StageRequest::Hello))
        );
        assert_eq!(
            parse_frame(r#"{"t":"hello","harnesses":["claude"]}"#),
            Some(WireMessage::Frame(StageFrame::Hello {
                harnesses: vec!["claude".into()],
                fenced: Fenced::Unchecked,
                reason: None,
                claude: None,
                probe: None,
            }))
        );
        assert_eq!(
            parse_frame(r#"{"t":"hello","harnesses":["claude"],"fenced":"yes"}"#),
            Some(WireMessage::Frame(StageFrame::Hello {
                harnesses: vec!["claude".into()],
                fenced: Fenced::Unchecked,
                reason: None,
                claude: None,
                probe: None,
            }))
        );
        assert_eq!(
            parse_frame(r#"{"t":"hello","harnesses":[],"fenced":true}"#),
            Some(WireMessage::Frame(StageFrame::Hello {
                harnesses: vec![],
                fenced: Fenced::True,
                reason: None,
                claude: None,
                probe: None,
            }))
        );
        assert_eq!(
            parse_frame(
                r#"{"t":"hello","harnesses":[],"fenced":false,"reason":"the fence is down: http://x/ answered"}"#
            ),
            Some(WireMessage::Frame(StageFrame::Hello {
                harnesses: vec![],
                fenced: Fenced::False,
                reason: Some("the fence is down: http://x/ answered".into()),
                claude: None,
                probe: None,
            }))
        );
        assert_eq!(parse_frame(r#"{"t":"hello","harnesses":[1]}"#), None);
        assert_eq!(
            parse_frame(r#"{"t":"exit","code":null}"#),
            Some(WireMessage::Frame(StageFrame::Exit { code: None }))
        );
        assert_eq!(
            parse_frame(r#"{"t":"refused","reason":"r","fenced":"unchecked"}"#),
            Some(WireMessage::Frame(StageFrame::Refused {
                reason: "r".into(),
                fenced: Some(RefusedFenced::Unchecked),
            }))
        );
        assert_eq!(
            parse_frame(r#"{"t":"refused","reason":"r","fenced":true}"#),
            Some(WireMessage::Frame(StageFrame::Refused {
                reason: "r".into(),
                fenced: None,
            }))
        );
        assert_eq!(parse_frame(r#"{"t":"exit","code":"0"}"#), None);
    }
}
