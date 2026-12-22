//! The people on a backend (`src/core/people.ts` and the hub in
//! `src/server/people.ts`): `people.json` parsed record by record, who a
//! caller is, the folders their teams hold them to, `GET /api/people` with
//! each person's browsers, and the repos each browser has open
//! (`POST /api/people/at`). Roster writes, invites and activity records use the
//! same atomic file and refusal rules as the Bun server.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::Response;
use axum::routing::any;
use axum::{Extension, Router};
use canopy_auth::people::{Me, Role, role_allows};
use canopy_auth::rights::Right;
use canopy_auth::{AuthPeople, Caller, CallersMode, Invited};
use canopy_core::js::pretty;
use canopy_core::pathx::{js_trim, js_ws};
use canopy_core::people::{
    MOST_INVITES, invite_hash, invite_life, mint_invite, mint_person_id, mint_team_id,
    parse_activity,
};
pub use canopy_core::scope::{SCOPE_CLOSED, SCOPE_OUTSIDE, in_scope as in_folders};
use canopy_core::types::now_ms;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::io::Write as _;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

pub const OWNER_ID: &str = "owner";
const NAME_MAX: usize = 40;

#[derive(Debug, Clone, PartialEq)]
pub struct Person {
    pub id: String,
    pub name: String,
    pub role: Role,
    pub teams: Vec<String>,
    pub created: Value,
    pub color: Option<u64>,
    pub off: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Team {
    pub id: String,
    pub name: String,
    pub folders: Vec<String>,
    pub created: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Invite {
    pub hash: String,
    pub person: String,
    pub created: Value,
    pub expires: f64,
    pub expires_raw: Value,
    pub by: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PeopleFile {
    pub owner_name: String,
    pub owner_color: Option<u64>,
    pub people: Vec<Person>,
    pub teams: Vec<Team>,
    pub invites: Vec<Invite>,
}

/// A name as kept: runs of whitespace and control characters as one space,
/// trimmed, at most `NAME_MAX` UTF-16 units, trimmed again.
pub fn clean_name(raw: &str) -> String {
    let mut one = String::with_capacity(raw.len());
    let mut gap = false;
    for c in raw.chars() {
        if js_ws(c) || (c as u32) <= 0x1f || c == '\u{7f}' {
            if !gap {
                one.push(' ');
            }
            gap = true;
        } else {
            one.push(c);
            gap = false;
        }
    }
    let trimmed = js_trim(&one);
    let units: Vec<u16> = trimmed.encode_utf16().take(NAME_MAX).collect();
    js_trim(&String::from_utf16_lossy(&units)).to_string()
}

/// A folder as kept: an absolute path or an ssh locator with no trailing
/// slash, or None when it is neither.
pub fn clean_folder(raw: &str) -> Option<String> {
    let f = js_trim(raw);
    if !f.starts_with('/') && !f.starts_with("ssh://") {
        return None;
    }
    let cut = if f.len() > 1 {
        f.trim_end_matches('/')
    } else {
        f
    };
    Some(if cut.is_empty() {
        "/".into()
    } else {
        cut.into()
    })
}

fn id_of_kind(v: &str, prefix: &str) -> bool {
    v.strip_prefix(prefix)
        .is_some_and(|b| b.len() == 8 && b.bytes().all(|c| matches!(c, b'a'..=b'z' | b'2'..=b'7')))
}

/// a time that is a number at or past zero
fn time_of(v: Option<&Value>) -> Option<Value> {
    v.filter(|v| v.as_f64().is_some_and(|n| n >= 0.0)).cloned()
}

/// an integer hue, 0 to 359
fn hue(v: Option<&Value>) -> Option<u64> {
    v.and_then(Value::as_f64)
        .filter(|n| n.fract() == 0.0 && (0.0..360.0).contains(n))
        .map(|n| n as u64)
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// The file read back: a record that does not check out is dropped, never
/// the file; a second record with an id or a name already taken too.
pub fn parse_people(v: &Value) -> PeopleFile {
    let empty = Map::new();
    let Some(v) = v.as_object() else {
        return PeopleFile {
            owner_name: "owner".into(),
            owner_color: None,
            people: vec![],
            teams: vec![],
            invites: vec![],
        };
    };
    let o = v.get("owner").and_then(Value::as_object).unwrap_or(&empty);
    let owner_name = o
        .get("name")
        .and_then(Value::as_str)
        .map(clean_name)
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "owner".into());
    let owner_color = hue(o.get("color"));
    let list = |k: &str| {
        v.get(k)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let mut teams: Vec<Team> = vec![];
    for t in list("teams") {
        let (Some(id), Some(name)) = (
            t.get("id").and_then(Value::as_str),
            t.get("name").and_then(Value::as_str),
        ) else {
            continue;
        };
        if !id_of_kind(id, "t-") {
            continue;
        }
        let name = clean_name(name);
        if name.is_empty()
            || teams
                .iter()
                .any(|x| x.id == id || same_name(&x.name, &name))
        {
            continue;
        }
        teams.push(Team {
            id: id.into(),
            name,
            folders: strings(t.get("folders"))
                .iter()
                .filter_map(|f| clean_folder(f))
                .collect(),
            created: time_of(t.get("created")).unwrap_or(json!(0)),
        });
    }
    let mut people: Vec<Person> = vec![];
    for p in list("people") {
        let (Some(id), Some(name), Some(role)) = (
            p.get("id").and_then(Value::as_str),
            p.get("name").and_then(Value::as_str),
            p.get("role").and_then(Value::as_str).and_then(Role::parse),
        ) else {
            continue;
        };
        if !id_of_kind(id, "p-") {
            continue;
        }
        let name = clean_name(name);
        if name.is_empty()
            || same_name(&name, &owner_name)
            || people
                .iter()
                .any(|x| x.id == id || same_name(&x.name, &name))
        {
            continue;
        }
        people.push(Person {
            id: id.into(),
            name,
            role,
            teams: strings(p.get("teams"))
                .into_iter()
                .filter(|id| teams.iter().any(|t| &t.id == id))
                .collect(),
            created: time_of(p.get("created")).unwrap_or(json!(0)),
            color: hue(p.get("color")),
            off: p.get("off") == Some(&Value::Bool(true)),
        });
    }
    let mut invites: Vec<Invite> = vec![];
    for i in list("invites") {
        let (Some(hash), Some(person)) = (
            i.get("hash").and_then(Value::as_str),
            i.get("person").and_then(Value::as_str),
        ) else {
            continue;
        };
        if hash.len() != 64 || !hash.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) {
            continue;
        }
        let (Some(created), Some(expires)) = (time_of(i.get("created")), time_of(i.get("expires")))
        else {
            continue;
        };
        if person != OWNER_ID && !people.iter().any(|p| p.id == person) {
            continue;
        }
        invites.push(Invite {
            hash: hash.into(),
            person: person.into(),
            created,
            expires: expires.as_f64().unwrap_or(0.0),
            expires_raw: expires,
            by: i
                .get("by")
                .and_then(Value::as_str)
                .unwrap_or(OWNER_ID)
                .into(),
        });
    }
    PeopleFile {
        owner_name,
        owner_color,
        people,
        teams,
        invites,
    }
}

impl PeopleFile {
    pub fn owner(&self) -> Person {
        Person {
            id: OWNER_ID.into(),
            name: self.owner_name.clone(),
            role: Role::Owner,
            teams: vec![],
            created: json!(0),
            color: self.owner_color,
            off: false,
        }
    }

    /// everyone, the owner first
    pub fn everyone(&self) -> Vec<Person> {
        let mut all = vec![self.owner()];
        all.extend(self.people.iter().cloned());
        all
    }

    pub fn by_id(&self, id: &str) -> Option<Person> {
        if id == OWNER_ID {
            Some(self.owner())
        } else {
            self.people.iter().find(|p| p.id == id).cloned()
        }
    }

    /// The person a session with this `user` is: the owner for one from
    /// before there were people, None for one whose person is gone or off.
    pub fn person_of(&self, user: Option<&str>) -> Option<Person> {
        self.by_id(user.unwrap_or(OWNER_ID)).filter(|p| !p.off)
    }

    /// The folders a person is held to: None for an owner, an admin, and
    /// anyone whose teams name no folder (`scopeOf` in core/scope.ts).
    pub fn scope_of(&self, p: &Person) -> Option<Vec<String>> {
        if matches!(p.role, Role::Owner | Role::Admin) {
            return None;
        }
        let mut out: Vec<String> = vec![];
        for t in self.teams.iter().filter(|t| p.teams.contains(&t.id)) {
            for f in &t.folders {
                if !out.contains(f) {
                    out.push(f.clone());
                }
            }
        }
        (!out.is_empty()).then_some(out)
    }

    pub fn live_invites(&self, now: f64) -> Vec<&Invite> {
        self.invites.iter().filter(|i| i.expires > now).collect()
    }
}

impl Person {
    /// the person as the file and the API keep one
    pub fn to_json(&self) -> Map<String, Value> {
        let mut o = Map::new();
        o.insert("id".into(), json!(self.id));
        o.insert("name".into(), json!(self.name));
        o.insert("role".into(), json!(self.role.as_str()));
        o.insert("teams".into(), json!(self.teams));
        o.insert("created".into(), self.created.clone());
        if let Some(c) = self.color {
            o.insert("color".into(), json!(c));
        }
        if self.off {
            o.insert("off".into(), json!(true));
        }
        o
    }
}

fn core_time(value: &Value) -> i64 {
    value
        .as_i64()
        .or_else(|| value.as_f64().map(|n| n as i64))
        .unwrap_or(0)
}

fn core_person(person: &Person) -> canopy_core::people::Person {
    canopy_core::people::Person {
        id: person.id.clone(),
        name: person.name.clone(),
        role: person.role,
        teams: person.teams.clone(),
        created: core_time(&person.created),
        color: person.color.map(|color| color as u32),
        off: person.off,
    }
}

fn core_team(team: &Team) -> canopy_core::people::Team {
    canopy_core::people::Team {
        id: team.id.clone(),
        name: team.name.clone(),
        folders: team.folders.clone(),
        created: core_time(&team.created),
    }
}

fn core_file(file: &PeopleFile) -> canopy_core::people::PeopleFile {
    canopy_core::people::PeopleFile {
        owner: canopy_core::people::OwnerRecord {
            name: file.owner_name.clone(),
            color: file.owner_color.map(|color| color as u32),
        },
        people: file.people.iter().map(core_person).collect(),
        teams: file.teams.iter().map(core_team).collect(),
        invites: file
            .invites
            .iter()
            .map(|invite| canopy_core::people::Invite {
                hash: invite.hash.clone(),
                person: invite.person.clone(),
                created: core_time(&invite.created),
                expires: invite.expires as i64,
                by: invite.by.clone(),
            })
            .collect(),
    }
}

pub fn hand_refusal(actor: &Person, target: &Person) -> Option<String> {
    canopy_core::people::hand_refusal(&core_person(actor), &core_person(target))
}

/// The roster on disk, read again when the file's mtime moves. A file that
/// cannot be read keeps the roster last read; only a missing one is nobody
/// but the owner.
pub struct People {
    dir: String,
    kept: Mutex<(Option<SystemTime>, PeopleFile)>,
    /// Every roster mutation reads the file and writes it while holding this
    /// lock, so two requests (or two auth joins) cannot spend the same invite
    /// or overwrite one another's changes.
    writes: Mutex<()>,
    /// the repos each browser has open, by its id, as its person said
    places: Mutex<HashMap<String, Place>>,
    /// how many lines of activity this server has written, and the lock
    /// that keeps them in order (`logging` and `logged`)
    logged: Mutex<u64>,
}

/// how large `activity.jsonl` grows before its older half goes
/// (`ACTIVITY_MAX`)
const ACTIVITY_MAX: u64 = 2 * 1024 * 1024;

/// how long a place outlives its browser's stream, so a place said just
/// before the stream opened is not lost
const PLACE_WAITS: f64 = 30_000.0;
/// the places kept at most, so a caller cannot grow the map without end
const MOST_BROWSERS: usize = 500;
/// the repos one place names at most (`MOST_PLACES`)
const MOST_PLACES: usize = 12;

#[derive(Debug, Clone, PartialEq)]
struct Place {
    person: String,
    repos: Vec<String>,
    said: f64,
}

/// A roster route's refusal, or a disk failure while trying to persist one.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RosterFailure {
    status: u16,
    message: String,
}

impl RosterFailure {
    fn refused(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    fn broken(message: impl Into<String>) -> Self {
        Self::refused(
            500,
            format!("people.json could not be written: {}", message.into()),
        )
    }
}

/// `parsePlaces()`: repo ids, each once, at most MOST_PLACES; None when the
/// list is not one.
pub fn parse_places(v: &Value) -> Option<Vec<String>> {
    let mut out: Vec<String> = vec![];
    for x in v.as_array()? {
        let s = x
            .as_str()
            .filter(|s| !s.is_empty() && s.encode_utf16().count() <= 200)?;
        if !out.iter().any(|o| o == s) {
            out.push(s.to_string());
        }
        if out.len() == MOST_PLACES {
            break;
        }
    }
    Some(out)
}

/// What `POST /api/people/at` answers: its status and body, and whether
/// the people list moved for every page.
pub struct PlaceReply {
    pub status: u16,
    pub body: Value,
    pub publish: bool,
}

impl People {
    pub fn new(dir: &str) -> People {
        People {
            dir: dir.into(),
            kept: Mutex::new((None, parse_people(&Value::Null))),
            writes: Mutex::new(()),
            places: Mutex::new(HashMap::new()),
            logged: Mutex::new(0),
        }
    }

    /// One line of activity in `activity.jsonl` (`note`): who did what, and
    /// the repo it names by id and name. Never fails the call it describes:
    /// a full disk is said on stderr and nothing else.
    pub fn note(&self, who: &crate::actor::Actor, what: &str, repo: Option<(&str, &str)>) {
        use std::io::Write;
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        let line = canopy_core::people::ActivityLine {
            at: canopy_core::types::now_ms(),
            person: who.person.clone(),
            kind: who.kind.as_str().to_string(),
            what: what.to_string(),
            repo: repo.map(|(_, name)| name.to_string()),
            repo_id: repo.map(|(id, _)| id.to_string()),
        };
        let file = canopy_core::pathx::join(&self.dir, "activity.jsonl");
        let mut logged = self.logged.lock().unwrap_or_else(|e| e.into_inner());
        let wrote = (|| -> std::io::Result<()> {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&self.dir)?;
            let text = serde_json::to_string(&line).map_err(std::io::Error::other)?;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .mode(0o600)
                .open(&file)?;
            f.write_all(format!("{text}\n").as_bytes())?;
            *logged += 1;
            if (*logged).is_multiple_of(50) && std::fs::metadata(&file)?.len() > ACTIVITY_MAX {
                // the older half goes (`cutActivity`)
                let raw = std::fs::read_to_string(&file)?;
                let lines: Vec<&str> = raw.split('\n').filter(|l| !l.is_empty()).collect();
                let tmp = format!(
                    "{file}.tmp-{}-{}",
                    std::process::id(),
                    &canopy_core::js::random_uuid()[..8]
                );
                let mut out = std::fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .mode(0o600)
                    .open(&tmp)?;
                out.write_all(format!("{}\n", lines[lines.len() / 2..].join("\n")).as_bytes())?;
                std::fs::rename(&tmp, &file)?;
            }
            Ok(())
        })();
        if let Err(e) = wrote {
            eprintln!("people: could not log activity ({e})");
        }
    }

    fn path(&self) -> String {
        canopy_core::pathx::join(&self.dir, "people.json")
    }

    /// The object `JSON.stringify` writes for a roster.  Keeping this as a
    /// `Value` rather than deriving `Serialize` on the server-side read model
    /// preserves the number kind and the omission of optional fields exactly
    /// as the Bun server does.
    fn value(file: &PeopleFile) -> Value {
        let mut owner = Map::new();
        owner.insert("name".into(), json!(file.owner_name));
        if let Some(color) = file.owner_color {
            owner.insert("color".into(), json!(color));
        }
        let people = file
            .people
            .iter()
            .map(|p| Value::Object(p.to_json()))
            .collect::<Vec<_>>();
        let teams = file
            .teams
            .iter()
            .map(|t| {
                let mut value = Map::new();
                value.insert("id".into(), json!(t.id));
                value.insert("name".into(), json!(t.name));
                value.insert("folders".into(), json!(t.folders));
                value.insert("created".into(), t.created.clone());
                Value::Object(value)
            })
            .collect::<Vec<_>>();
        let invites = file
            .invites
            .iter()
            .map(|i| {
                let mut value = Map::new();
                value.insert("hash".into(), json!(i.hash));
                value.insert("person".into(), json!(i.person));
                value.insert("created".into(), i.created.clone());
                value.insert("expires".into(), i.expires_raw.clone());
                value.insert("by".into(), json!(i.by));
                Value::Object(value)
            })
            .collect::<Vec<_>>();
        let mut out = Map::new();
        out.insert("owner".into(), Value::Object(owner));
        out.insert("people".into(), Value::Array(people));
        out.insert("teams".into(), Value::Array(teams));
        out.insert("invites".into(), Value::Array(invites));
        Value::Object(out)
    }

    /// Persist a complete roster through a same-directory temporary file.
    /// The target and its directory use the same private modes as Bun's
    /// `mkdir`/`writeFile` calls.
    fn write_file(&self, file: &PeopleFile) -> std::io::Result<SystemTime> {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

        let mut dir = std::fs::DirBuilder::new();
        dir.recursive(true).mode(0o700);
        dir.create(&self.dir)?;
        let target = self.path();
        let tmp = format!(
            "{target}.tmp-{}-{}",
            std::process::id(),
            &canopy_core::js::random_uuid()[..8]
        );
        let text = format!("{}\n", pretty(&Self::value(file)));
        let result = (|| {
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create_new(true).mode(0o600);
            let mut out = opts.open(&tmp)?;
            out.write_all(text.as_bytes())?;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
            std::fs::rename(&tmp, &target)?;
            std::fs::metadata(&target)?.modified()
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result
    }

    /// Read a fresh copy before each mutation.  A malformed or unreadable
    /// file keeps the last valid roster, never turning a broken file into the
    /// owner-only roster that would grant the wrong role.
    fn fresh(&self) -> PeopleFile {
        let path = self.path();
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        match std::fs::read_to_string(&path) {
            Ok(raw) => match serde_json::from_str::<Value>(&raw) {
                Ok(value) => {
                    let file = parse_people(&value);
                    *kept = (mtime, file.clone());
                    file
                }
                Err(e) => {
                    eprintln!(
                        "people: {path} could not be read ({e}); keeping the roster last read"
                    );
                    kept.1.clone()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let file = parse_people(&Value::Null);
                *kept = (None, file.clone());
                file
            }
            Err(e) => {
                eprintln!("people: {path} could not be read ({e}); keeping the roster last read");
                kept.1.clone()
            }
        }
    }

    /// Apply a mutation and atomically publish its resulting roster.  The
    /// closure runs after a fresh disk read, matching `PeopleHub.change()`.
    fn change<T>(
        &self,
        f: impl FnOnce(PeopleFile) -> Result<(PeopleFile, T), RosterFailure>,
    ) -> Result<T, RosterFailure> {
        let _serial = self.writes.lock().unwrap_or_else(|e| e.into_inner());
        let current = self.fresh();
        let (next, out) = f(current)?;
        let mtime = self
            .write_file(&next)
            .map_err(|e| RosterFailure::broken(e.to_string()))?;
        *self.kept.lock().unwrap_or_else(|e| e.into_inner()) = (Some(mtime), next);
        Ok(out)
    }

    /// The folders a named caller may reach. A removed or disabled person's
    /// token reaches no folders. Anonymous and legacy owner calls have no
    /// per-person scope after the caller gate has admitted them.
    pub async fn caller_folders(self: &Arc<Self>, user: Option<&str>) -> Option<Vec<String>> {
        let user = user?.to_owned();
        let people = self.clone();
        tokio::task::spawn_blocking(move || {
            let file = people.file();
            match file.person_of(Some(&user)) {
                Some(person) => file.scope_of(&person),
                None => Some(vec![]),
            }
        })
        .await
        .unwrap_or_else(|_| Some(vec![]))
    }

    pub fn file(&self) -> PeopleFile {
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        let path = self.path();
        let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if mtime.is_some() && mtime == kept.0 {
            return kept.1.clone();
        }
        match std::fs::read_to_string(&path) {
            Ok(raw) => match serde_json::from_str::<Value>(&raw) {
                Ok(v) => *kept = (mtime, parse_people(&v)),
                Err(e) => eprintln!(
                    "people: {path} could not be read ({e}); keeping the roster last read"
                ),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                *kept = (None, parse_people(&Value::Null));
            }
            Err(e) => {
                eprintln!("people: {path} could not be read ({e}); keeping the roster last read")
            }
        }
        kept.1.clone()
    }

    /// `info()`: every person with the browsers they have on and the repos
    /// those have open, and the teams. `devices` is the devices list now.
    pub fn here(&self, devices: &[Value], now: f64) -> Value {
        let file = self.file();
        let live = file.live_invites(now);
        let places = self.places.lock().unwrap_or_else(|e| e.into_inner());
        let people: Vec<Value> = file
            .everyone()
            .iter()
            .map(|p| {
                let mine: Vec<&Value> = devices
                    .iter()
                    .filter(|d| d.get("person").and_then(Value::as_str).unwrap_or(OWNER_ID) == p.id)
                    .collect();
                let mut at: Vec<&str> = vec![];
                for d in &mine {
                    let id = d["id"].as_str().unwrap_or_default();
                    // a place counts only for the person who said it
                    if let Some(place) = places.get(id).filter(|pl| pl.person == p.id) {
                        for r in &place.repos {
                            if !at.contains(&r.as_str()) {
                                at.push(r);
                            }
                        }
                    }
                }
                let shown: Vec<Value> = mine
                    .iter()
                    .map(|d| json!({ "id": d["id"], "name": d["name"], "platform": d["platform"] }))
                    .collect();
                let mut o = p.to_json();
                o.insert("devices".into(), json!(shown));
                o.insert("at".into(), json!(at));
                o.insert(
                    "invited".into(),
                    json!(live.iter().filter(|i| i.person == p.id).count()),
                );
                Value::Object(o)
            })
            .collect();
        let teams: Vec<Value> = file
            .teams
            .iter()
            .map(|t| json!({ "id": t.id, "name": t.name, "folders": t.folders, "created": t.created }))
            .collect();
        json!({ "people": people, "teams": teams })
    }

    /// `sawDevices()`: the devices list moved, so a place whose browser is
    /// gone and was said long enough ago is forgotten.
    pub fn saw_devices(&self, devices: &[Value], now: f64) {
        let on: Vec<&str> = devices.iter().filter_map(|d| d["id"].as_str()).collect();
        self.places
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|id, place| on.contains(&id.as_str()) || now - place.said <= PLACE_WAITS);
    }

    /// `POST /api/people/at`: the repos a browser has open, said by its own
    /// person. One not on yet is taken at its word, and shown only once its
    /// stream says the same person.
    pub fn at(
        &self,
        caller: Option<&Caller>,
        body: &Value,
        devices: &[Value],
        now: f64,
    ) -> PlaceReply {
        let reply = |status: u16, body: Value, publish: bool| PlaceReply {
            status,
            body,
            publish,
        };
        let ok = || json!({ "ok": true });
        let file = self.file();
        let Some(actor) = file.person_of(caller.and_then(|c| c.user.as_deref())) else {
            return reply(
                401,
                json!({ "error": "nobody this backend knows is calling" }),
                false,
            );
        };
        let client = body
            .get("client")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let repos = body.get("repos").and_then(parse_places);
        let is_client = client.len() == 16
            && client
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        let Some(repos) = repos.filter(|_| is_client) else {
            let error = "client is a browser's id and repos a list of repo ids";
            return reply(400, json!({ "error": error }), false);
        };
        let device = devices.iter().find(|d| d["id"] == client);
        if device.is_some_and(|d| {
            d.get("person").and_then(Value::as_str).unwrap_or(OWNER_ID) != actor.id
        }) {
            return reply(200, ok(), false);
        }
        let mut places = self.places.lock().unwrap_or_else(|e| e.into_inner());
        let was = places.get(client).cloned();
        if was
            .as_ref()
            .is_some_and(|w| w.person == actor.id && w.repos == repos)
        {
            return reply(200, ok(), false);
        }
        if repos.is_empty() {
            places.remove(client);
        } else if was.is_some() || places.len() < MOST_BROWSERS {
            places.insert(
                client.to_string(),
                Place {
                    person: actor.id.clone(),
                    repos,
                    said: now,
                },
            );
        }
        reply(200, ok(), device.is_some())
    }

    /// `GET /api/people`: who is here, and the live invites for a caller
    /// who holds admin.
    pub fn info(&self, caller: Option<&Caller>, devices: &[Value], now: f64) -> Value {
        let mut out = self.here(devices, now);
        let file = self.file();
        let live = file.live_invites(now);
        let me = file.person_of(caller.and_then(|c| c.user.as_deref()));
        let invites: Vec<Value> = if me.is_some_and(|m| role_allows(m.role, Right::Admin)) {
            live.iter()
                .map(|i| json!({ "person": i.person, "created": i.created, "expires": i.expires_raw, "by": i.by }))
                .collect()
        } else {
            vec![]
        };
        out["invites"] = json!(invites);
        out
    }

    /// The newest valid activity lines first, as `GET /api/people/activity`
    /// returns them.  A missing log is an empty list; malformed lines are
    /// skipped just like the TypeScript reader.
    pub fn activity(&self, limit: usize, person: Option<&str>) -> Result<Vec<Value>, String> {
        let path = canopy_core::pathx::join(&self.dir, "activity.jsonl");
        let raw = match std::fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.to_string()),
        };
        let mut out = Vec::new();
        for text in raw.lines().rev() {
            if out.len() >= limit {
                break;
            }
            let Ok(value) = serde_json::from_str::<Value>(text) else {
                continue;
            };
            let Some(line) = parse_activity(&value) else {
                continue;
            };
            if person.is_none_or(|wanted| line.person == wanted) {
                out.push(serde_json::to_value(line).unwrap_or(Value::Null));
            }
        }
        Ok(out)
    }
}

/* ---------- roster routes ---------- */

fn body_object(body: &[u8]) -> Map<String, Value> {
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

fn text<'a>(body: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    body.get(key).and_then(Value::as_str)
}

fn teams_of(value: Option<&Value>) -> Option<Vec<String>> {
    let values = value?.as_array()?;
    if !values.iter().all(Value::is_string) {
        return None;
    }
    let mut out = Vec::new();
    for value in values {
        let value = value.as_str().unwrap_or_default().to_string();
        if !out.contains(&value) {
            out.push(value);
        }
    }
    Some(out)
}

fn requested_color(body: &Map<String, Value>) -> Option<Option<f64>> {
    match body.get("color") {
        Some(Value::Null) => Some(None),
        Some(value) => value.as_f64().map(Some),
        None => None,
    }
}

fn role_from(value: Option<&Value>) -> Option<Role> {
    value.and_then(Value::as_str).and_then(Role::parse)
}

fn add_refusal(
    file: &PeopleFile,
    actor: &Person,
    name: &str,
    role: Role,
    teams: &[String],
) -> Option<String> {
    canopy_core::people::add_refusal(&core_file(file), &core_person(actor), name, role, teams)
}

#[derive(Debug, Clone)]
struct SetChange {
    name: Option<String>,
    role: Option<Role>,
    teams: Option<Vec<String>>,
    off: Option<bool>,
    color: Option<Option<f64>>,
}

fn set_refusal(
    file: &PeopleFile,
    actor: &Person,
    target: &Person,
    change: &SetChange,
) -> Option<String> {
    let change = canopy_core::people::PersonChange {
        name: change.name.clone(),
        role: change.role,
        teams: change.teams.clone(),
        off: change.off,
        color: change.color,
    };
    canopy_core::people::set_refusal(
        &core_file(file),
        &core_person(actor),
        &core_person(target),
        &change,
    )
}

fn me_refusal(
    file: &PeopleFile,
    me: &Person,
    name: Option<&str>,
    color: Option<Option<f64>>,
) -> Option<String> {
    canopy_core::people::me_refusal(&core_file(file), &core_person(me), name, color)
}

fn remove_refusal(actor: &Person, target: &Person) -> Option<String> {
    canopy_core::people::remove_refusal(&core_person(actor), &core_person(target))
}

fn team_refusal(
    file: &PeopleFile,
    name: &str,
    folders: &[String],
    except: Option<&str>,
) -> Option<String> {
    canopy_core::people::team_refusal(&core_file(file), name, folders, except)
}

fn person_value(person: &Person) -> Value {
    Value::Object(person.to_json())
}

fn team_value(team: &Team) -> Value {
    json!({
        "id": team.id,
        "name": team.name,
        "folders": team.folders,
        "created": team.created,
    })
}

fn refusal(error: RosterFailure) -> Response {
    crate::routes::bun_json(
        StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        json!({ "error": error.message }),
    )
}

fn publish(s: &crate::app::AppState) {
    let devices = s.presence.devices();
    crate::app::tell_people(s, &devices);
}

fn changed(s: &crate::app::AppState) {
    publish(s);
}

fn actor_of(s: &crate::app::AppState, caller: Option<&Caller>) -> Option<Person> {
    s.people
        .file()
        .person_of(caller.and_then(|caller| caller.user.as_deref()))
}

fn drop_user(book: Option<&Extension<Arc<canopy_auth::CallerBook>>>, id: &str) {
    if let Some(Extension(book)) = book {
        let _ = book.drop_user(id);
    }
}

/// The public origin an invite's link is built on, or none: the one the
/// origin gate admits (`CANOPY_PUBLIC_ORIGIN`).
#[derive(Debug, Clone)]
pub(crate) struct InviteOrigin(Option<String>);

impl InviteOrigin {
    pub(crate) fn of(policy: &canopy_auth::OriginPolicy) -> InviteOrigin {
        InviteOrigin(
            policy
                .public_url()
                .map(|url| url.origin().ascii_serialization()),
        )
    }

    /// A made invite as the routes answer it. `public` is null, not left out,
    /// when there is none, so a caller can tell that from an older backend.
    fn made(&self, code: &str, expires: i64) -> Value {
        json!({ "code": code, "expires": expires, "public": self.0 })
    }
}

/// The roster writes and activity read.  `/api/people` and `/api/people/at`
/// remain in `routes.rs` with the first-load handlers; these are the paths
/// that need the mutable hub and therefore live together here.
pub fn routes() -> Router<Arc<crate::app::AppState>> {
    Router::new()
        .route("/api/people/activity", any(route))
        .route("/api/people/me", any(route))
        .route("/api/people/add", any(route))
        .route("/api/people/set", any(route))
        .route("/api/people/remove", any(route))
        .route("/api/people/invite", any(route))
        .route("/api/people/uninvite", any(route))
        .route("/api/people/team", any(route))
        .route("/api/people/team/remove", any(route))
        .route("/api/people/", any(route))
        // PeopleHub owns the whole prefix, so an unknown subpath is its
        // ordinary 404 rather than the server-wide "not ported" fallback.
        .route("/api/people/{*rest}", any(route))
}

async fn route(
    State(s): State<Arc<crate::app::AppState>>,
    method: Method,
    uri: Uri,
    caller: Option<Extension<crate::gate::GateCaller>>,
    book: Option<Extension<Arc<canopy_auth::CallerBook>>>,
    Extension(origin): Extension<InviteOrigin>,
    body: Bytes,
) -> Response {
    let caller = caller.and_then(|Extension(crate::gate::GateCaller(c, _))| c);
    let path = uri.path();
    if path == "/api/people/activity" && method == Method::GET {
        let raw_limit = crate::routes::param(&uri, "limit")
            .and_then(|value| value.parse::<f64>().ok())
            .unwrap_or(f64::NAN);
        let floored = raw_limit.floor();
        // `Math.floor(Number(x)) || ACTIVITY_SHOWN`, then the two clamps.
        let chosen = if floored.is_nan() || floored == 0.0 {
            200.0
        } else {
            floored
        };
        let limit = chosen.clamp(1.0, 200.0) as usize;
        let person = crate::routes::param(&uri, "person");
        return match s.people.activity(limit, person.as_deref()) {
            Ok(lines) => crate::routes::bun_json(StatusCode::OK, json!({ "lines": lines })),
            Err(error) => crate::routes::bun_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": format!("people.json could not be written: {error}") }),
            ),
        };
    }
    if method != Method::POST {
        return crate::routes::bun_json(StatusCode::NOT_FOUND, json!({ "error": "not found" }));
    }
    let body = body_object(&body);
    let Some(actor) = actor_of(&s, caller.as_ref()) else {
        return crate::routes::bun_json(
            StatusCode::UNAUTHORIZED,
            json!({ "error": "nobody this backend knows is calling" }),
        );
    };
    let actor_id = actor.id.clone();
    let answer = match path {
        "/api/people/me" => route_me(&s, &body, &actor_id),
        "/api/people/add" => route_add(&s, &body, &actor_id, &origin),
        "/api/people/set" => route_set(&s, &body, &actor_id, book.as_ref()),
        "/api/people/remove" => route_remove(&s, &body, &actor_id, book.as_ref()),
        "/api/people/invite" => route_invite(&s, &body, &actor_id, &origin),
        "/api/people/uninvite" => route_uninvite(&s, &body, &actor_id),
        "/api/people/team" => route_team(&s, &body),
        "/api/people/team/remove" => route_team_remove(&s, &body),
        _ => {
            return crate::routes::bun_json(StatusCode::NOT_FOUND, json!({ "error": "not found" }));
        }
    };
    match answer {
        Ok((status, value, did_change)) => {
            if did_change {
                changed(&s);
            }
            crate::routes::bun_json(status, value)
        }
        Err(error) => refusal(error),
    }
}

type RouteAnswer = Result<(StatusCode, Value, bool), RosterFailure>;

fn route_me(s: &crate::app::AppState, body: &Map<String, Value>, actor_id: &str) -> RouteAnswer {
    let name = text(body, "name").map(clean_name);
    let color = requested_color(body);
    let id = actor_id.to_string();
    let person = s.people.change(move |file| {
        let Some(me) = file.person_of(Some(&id)) else {
            return Err(RosterFailure::refused(
                401,
                "nobody this backend knows is calling",
            ));
        };
        if let Some(why) = me_refusal(&file, &me, name.as_deref(), color) {
            return Err(RosterFailure::refused(400, why));
        }
        let mut next = file;
        if me.id == OWNER_ID {
            if let Some(name) = &name {
                next.owner_name = name.clone();
            }
            match color {
                Some(None) => next.owner_color = None,
                Some(Some(color)) => next.owner_color = Some(color as u64),
                None => {}
            }
            let out = next.owner();
            Ok((next, person_value(&out)))
        } else {
            let Some(person) = next.people.iter_mut().find(|p| p.id == me.id) else {
                return Err(RosterFailure::refused(404, format!("no person {}", me.id)));
            };
            if let Some(name) = &name {
                person.name = name.clone();
            }
            match color {
                Some(None) => person.color = None,
                Some(Some(color)) => person.color = Some(color as u64),
                None => {}
            }
            let out = person.clone();
            Ok((next, person_value(&out)))
        }
    })?;
    Ok((StatusCode::OK, json!({ "person": person }), true))
}

fn route_add(
    s: &crate::app::AppState,
    body: &Map<String, Value>,
    actor_id: &str,
    origin: &InviteOrigin,
) -> RouteAnswer {
    let name = clean_name(text(body, "name").unwrap_or_default());
    let role = match body.get("role") {
        None => Role::Member,
        Some(value) => match role_from(Some(value)) {
            Some(role) => role,
            None => {
                return Err(RosterFailure::refused(
                    400,
                    "role is owner, admin, member or viewer",
                ));
            }
        },
    };
    let teams = if body.contains_key("teams") {
        teams_of(body.get("teams"))
            .ok_or_else(|| RosterFailure::refused(400, "teams is a list of team ids"))?
    } else {
        Vec::new()
    };
    let life = if body.get("invite") == Some(&Value::Bool(true)) {
        invite_life(body.get("hours"))
            .ok_or_else(|| RosterFailure::refused(400, "hours is from 1 to 720"))?
    } else {
        0
    };
    let code = (life > 0).then(mint_invite);
    let id = actor_id.to_string();
    let out = s.people.change(move |file| {
        let Some(actor) = file.person_of(Some(&id)) else {
            return Err(RosterFailure::refused(
                401,
                "nobody this backend knows is calling",
            ));
        };
        if let Some(why) = add_refusal(&file, &actor, &name, role, &teams) {
            return Err(RosterFailure::refused(403, why));
        }
        let now = now_ms();
        let mut person_id = mint_person_id();
        while file.people.iter().any(|person| person.id == person_id) {
            person_id = mint_person_id();
        }
        let person = Person {
            id: person_id.clone(),
            name: name.clone(),
            role,
            teams: teams.clone(),
            created: json!(now),
            color: None,
            off: false,
        };
        let mut next = file;
        next.people.push(person.clone());
        let invite = code.as_ref().map(|code| {
            let expires = now + life;
            Invite {
                hash: invite_hash(code),
                person: person_id,
                created: json!(now),
                expires: expires as f64,
                expires_raw: json!(expires),
                by: actor.id.clone(),
            }
        });
        if let Some(invite) = &invite {
            let mut live: Vec<Invite> =
                next.live_invites(now as f64).into_iter().cloned().collect();
            live.push(invite.clone());
            next.invites = live;
        }
        let response = if let Some(code) = code {
            let expires = now + life;
            json!({
                "person": person_value(&person),
                "invite": origin.made(&code, expires)
            })
        } else {
            json!({ "person": person_value(&person) })
        };
        Ok((next, response))
    })?;
    Ok((StatusCode::CREATED, out, true))
}

fn route_set(
    s: &crate::app::AppState,
    body: &Map<String, Value>,
    actor_id: &str,
    book: Option<&Extension<Arc<canopy_auth::CallerBook>>>,
) -> RouteAnswer {
    let id = text(body, "id").unwrap_or_default().to_string();
    let name = text(body, "name").map(clean_name);
    let role =
        if body.contains_key("role") {
            Some(role_from(body.get("role")).ok_or_else(|| {
                RosterFailure::refused(400, "role is owner, admin, member or viewer")
            })?)
        } else {
            None
        };
    let teams = if body.contains_key("teams") {
        Some(
            teams_of(body.get("teams"))
                .ok_or_else(|| RosterFailure::refused(400, "teams is a list of team ids"))?,
        )
    } else {
        None
    };
    let off = body.get("off").and_then(Value::as_bool);
    let color = requested_color(body);
    let change = SetChange {
        name,
        role,
        teams,
        off,
        color,
    };
    let turned_off = change.off == Some(true);
    let actor_name = actor_id.to_string();
    let target_id = id.clone();
    let person = s.people.change(move |file| {
        let Some(actor) = file.person_of(Some(&actor_name)) else {
            return Err(RosterFailure::refused(
                401,
                "nobody this backend knows is calling",
            ));
        };
        let Some(target) = file.by_id(&target_id) else {
            return Err(RosterFailure::refused(
                404,
                format!("no person {target_id}"),
            ));
        };
        if let Some(why) = set_refusal(&file, &actor, &target, &change) {
            return Err(RosterFailure::refused(403, why));
        }
        let mut next = file;
        let out = if target.id == OWNER_ID {
            if let Some(name) = &change.name {
                next.owner_name = name.clone();
            }
            match change.color {
                Some(None) => next.owner_color = None,
                Some(Some(color)) => next.owner_color = Some(color as u64),
                None => {}
            }
            next.owner()
        } else {
            let Some(person) = next.people.iter_mut().find(|person| person.id == target.id) else {
                return Err(RosterFailure::refused(
                    404,
                    format!("no person {}", target.id),
                ));
            };
            if let Some(name) = &change.name {
                person.name = name.clone();
            }
            if let Some(role) = change.role {
                person.role = role;
            }
            if let Some(teams) = &change.teams {
                person.teams = teams.clone();
            }
            if let Some(off) = change.off {
                person.off = off;
            }
            match change.color {
                Some(None) => person.color = None,
                Some(Some(color)) => person.color = Some(color as u64),
                None => {}
            }
            person.clone()
        };
        Ok((next, person_value(&out)))
    })?;
    if turned_off {
        drop_user(book, &id);
    }
    Ok((StatusCode::OK, json!({ "person": person }), true))
}

fn route_remove(
    s: &crate::app::AppState,
    body: &Map<String, Value>,
    actor_id: &str,
    book: Option<&Extension<Arc<canopy_auth::CallerBook>>>,
) -> RouteAnswer {
    let target_id = text(body, "id").unwrap_or_default().to_string();
    let actor_name = actor_id.to_string();
    let target_for_change = target_id.clone();
    s.people.change(move |file| {
        let Some(actor) = file.person_of(Some(&actor_name)) else {
            return Err(RosterFailure::refused(
                401,
                "nobody this backend knows is calling",
            ));
        };
        let Some(target) = file.by_id(&target_for_change) else {
            return Err(RosterFailure::refused(
                404,
                format!("no person {target_for_change}"),
            ));
        };
        if let Some(why) = remove_refusal(&actor, &target) {
            return Err(RosterFailure::refused(403, why));
        }
        let mut next = file;
        next.people.retain(|person| person.id != target_for_change);
        next.invites
            .retain(|invite| invite.person != target_for_change);
        Ok((next, Value::Null))
    })?;
    drop_user(book, &target_id);
    s.people
        .places
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|_, place| place.person != target_id);
    Ok((StatusCode::OK, json!({ "ok": true }), true))
}

fn route_invite(
    s: &crate::app::AppState,
    body: &Map<String, Value>,
    actor_id: &str,
    origin: &InviteOrigin,
) -> RouteAnswer {
    let target_id = text(body, "id").unwrap_or_default().to_string();
    let life = invite_life(body.get("hours"))
        .ok_or_else(|| RosterFailure::refused(400, "hours is from 1 to 720"))?;
    let code = mint_invite();
    let code_for_change = code.clone();
    let actor_name = actor_id.to_string();
    let target_name = target_id.clone();
    let expires = s.people.change(move |file| {
        let Some(actor) = file.person_of(Some(&actor_name)) else {
            return Err(RosterFailure::refused(
                401,
                "nobody this backend knows is calling",
            ));
        };
        let Some(target) = file.by_id(&target_name) else {
            return Err(RosterFailure::refused(
                404,
                format!("no person {target_name}"),
            ));
        };
        if let Some(why) = hand_refusal(&actor, &target) {
            return Err(RosterFailure::refused(403, why));
        }
        let now = now_ms();
        let mut live: Vec<Invite> = file.live_invites(now as f64).into_iter().cloned().collect();
        if live
            .iter()
            .filter(|invite| invite.person == target_id)
            .count()
            >= MOST_INVITES
        {
            return Err(RosterFailure::refused(
                409,
                format!(
                    "{MOST_INVITES} invites already wait for {}; drop them first",
                    target.name
                ),
            ));
        }
        let expires = now + life;
        live.push(Invite {
            hash: invite_hash(&code_for_change),
            person: target_id.clone(),
            created: json!(now),
            expires: expires as f64,
            expires_raw: json!(expires),
            by: actor.id,
        });
        let mut next = file;
        next.invites = live;
        Ok((next, expires))
    })?;
    Ok((StatusCode::CREATED, origin.made(&code, expires), true))
}

fn route_uninvite(
    s: &crate::app::AppState,
    body: &Map<String, Value>,
    actor_id: &str,
) -> RouteAnswer {
    let target_id = text(body, "id").unwrap_or_default().to_string();
    let actor_name = actor_id.to_string();
    let dropped = s.people.change(move |file| {
        let Some(actor) = file.person_of(Some(&actor_name)) else {
            return Err(RosterFailure::refused(
                401,
                "nobody this backend knows is calling",
            ));
        };
        let Some(target) = file.by_id(&target_id) else {
            return Err(RosterFailure::refused(
                404,
                format!("no person {target_id}"),
            ));
        };
        let on = Person {
            off: false,
            ..target.clone()
        };
        if let Some(why) = hand_refusal(&actor, &on) {
            return Err(RosterFailure::refused(403, why));
        }
        let now = now_ms() as f64;
        let live: Vec<Invite> = file.live_invites(now).into_iter().cloned().collect();
        let dropped = live
            .iter()
            .filter(|invite| invite.person == target_id)
            .count();
        let mut next = file;
        next.invites = live
            .into_iter()
            .filter(|invite| invite.person != target_id)
            .collect();
        Ok((next, dropped))
    })?;
    Ok((StatusCode::OK, json!({ "dropped": dropped }), true))
}

fn route_team(s: &crate::app::AppState, body: &Map<String, Value>) -> RouteAnswer {
    let id = text(body, "id").map(str::to_string);
    let name = clean_name(text(body, "name").unwrap_or_default());
    let folders =
        if body.contains_key("folders") {
            Some(teams_of(body.get("folders")).ok_or_else(|| {
                RosterFailure::refused(400, "folders is a list of absolute paths")
            })?)
        } else {
            None
        };
    let wanted_id = id.clone();
    let team = s.people.change(move |file| {
        let old = match wanted_id.as_deref() {
            Some(id) => match file.teams.iter().find(|team| team.id == id) {
                Some(team) => Some(team.clone()),
                None => return Err(RosterFailure::refused(404, format!("no team {id}"))),
            },
            None => None,
        };
        let want_name = if name.is_empty() {
            old.as_ref()
                .map(|team| team.name.clone())
                .unwrap_or_default()
        } else {
            name.clone()
        };
        let want_folders = folders
            .clone()
            .or_else(|| old.as_ref().map(|team| team.folders.clone()))
            .unwrap_or_default();
        if let Some(why) = team_refusal(
            &file,
            &want_name,
            &want_folders,
            old.as_ref().map(|team| team.id.as_str()),
        ) {
            return Err(RosterFailure::refused(400, why));
        }
        let mut cleaned = Vec::new();
        for folder in want_folders {
            if let Some(folder) = clean_folder(&folder)
                && !cleaned.contains(&folder)
            {
                cleaned.push(folder);
            }
        }
        let mut next = file;
        let team = if let Some(old) = old {
            let team = Team {
                id: old.id.clone(),
                name: want_name,
                folders: cleaned,
                created: old.created,
            };
            if let Some(slot) = next.teams.iter_mut().find(|team| team.id == old.id) {
                *slot = team.clone();
            }
            team
        } else {
            let mut id = mint_team_id();
            while next.teams.iter().any(|team| team.id == id) {
                id = mint_team_id();
            }
            let team = Team {
                id,
                name: want_name,
                folders: cleaned,
                created: json!(now_ms()),
            };
            next.teams.push(team.clone());
            team
        };
        Ok((next, team_value(&team)))
    })?;
    let status = if id.is_some() {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    Ok((status, json!({ "team": team }), true))
}

fn route_team_remove(s: &crate::app::AppState, body: &Map<String, Value>) -> RouteAnswer {
    let id = text(body, "id").unwrap_or_default().to_string();
    s.people.change(move |file| {
        if !file.teams.iter().any(|team| team.id == id) {
            return Err(RosterFailure::refused(404, format!("no team {id}")));
        }
        let mut next = file;
        next.teams.retain(|team| team.id != id);
        for person in &mut next.people {
            person.teams.retain(|team| team != &id);
        }
        Ok((next, Value::Null))
    })?;
    Ok((StatusCode::OK, json!({ "ok": true }), true))
}

impl AuthPeople for People {
    fn me(&self, caller: Option<&Caller>, mode: CallersMode) -> Option<Me> {
        if caller.is_none() && mode == CallersMode::Enforce {
            return None;
        }
        let p = self
            .file()
            .person_of(caller.and_then(|c| c.user.as_deref()))?;
        Some(Me {
            id: p.id,
            name: p.name,
            role: p.role,
        })
    }

    fn id_of(&self, caller: Option<&Caller>) -> String {
        caller
            .and_then(|c| c.user.clone())
            .unwrap_or_else(|| OWNER_ID.into())
    }

    fn hand_refusal(&self, actor: Option<&Caller>, person: &str) -> Option<String> {
        let file = self.file();
        let Some(who) = file.person_of(actor.and_then(|c| c.user.as_deref())) else {
            return Some("handing out a sign-in takes the admin right".into());
        };
        let Some(target) = file.by_id(person) else {
            return Some(format!("no person {person}"));
        };
        hand_refusal(&who, &target)
    }

    /// Spend an invite exactly once.  `change` serializes this read/filter/
    /// write sequence, so concurrent joins cannot both mint a token.
    fn redeem(&self, code: &str) -> Result<Option<Invited>, String> {
        let hash = invite_hash(code);
        let now = now_ms() as f64;
        self.change(|file| {
            let live: Vec<Invite> = file.live_invites(now).into_iter().cloned().collect();
            let invite = live.iter().find(|i| i.hash == hash).cloned();
            let Some(invite) = invite else {
                return Err(RosterFailure::refused(403, "not an invite"));
            };
            let Some(person) = file.by_id(&invite.person).filter(|p| !p.off) else {
                return Err(RosterFailure::refused(403, "not an invite"));
            };
            let mut next = file;
            next.invites = live.into_iter().filter(|i| i.hash != hash).collect();
            let invited = Invited {
                person: person.id,
                name: person.name,
            };
            Ok((next, invited))
        })
        .map(Some)
        .or_else(|error| {
            if error.status == 403 && error.message == "not an invite" {
                Ok(None)
            } else {
                Err(error
                    .message
                    .strip_prefix("people.json could not be written: ")
                    .unwrap_or(&error.message)
                    .to_string())
            }
        })
    }

    fn scope_of(&self, caller: Option<&Caller>) -> Option<Vec<String>> {
        let file = self.file();
        let p = file.person_of(caller.and_then(|c| c.user.as_deref()))?;
        file.scope_of(&p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roster() -> Value {
        json!({
            "owner": { "name": "  Eric\n B ", "color": 30 },
            "teams": [
                { "id": "t-aaaaaaaa", "name": "Shop", "folders": ["/srv/shop/", "relative", "ssh://mini/x/"], "created": 5 },
                { "id": "t-bbbbbbbb", "name": "shop", "folders": [] },
                { "id": "bad", "name": "Bad" }
            ],
            "people": [
                { "id": "p-cccccccc", "name": "Ariel", "role": "member", "teams": ["t-aaaaaaaa", "t-zzzzzzzz"], "created": 9 },
                { "id": "p-dddddddd", "name": "ariel", "role": "viewer" },
                { "id": "p-eeeeeeee", "name": "eric b", "role": "admin" },
                { "id": "p-ffffffff", "name": "Elsa", "role": "admin", "off": true, "color": 400 },
                { "id": "p-gggggggg", "name": "Nobody", "role": "god" }
            ],
            "invites": [
                { "hash": "a".repeat(64), "person": "p-cccccccc", "created": 1, "expires": 100 },
                { "hash": "b".repeat(64), "person": "p-zzzzzzzz", "created": 1, "expires": 100 },
                { "hash": "c".repeat(64), "person": "owner", "created": 1 }
            ]
        })
    }

    #[test]
    fn the_file_drops_bad_records_and_names_already_taken() {
        let f = parse_people(&roster());
        assert_eq!(f.owner_name, "Eric B");
        assert_eq!(f.owner_color, Some(30));
        assert_eq!(f.teams.len(), 1);
        assert_eq!(f.teams[0].folders, ["/srv/shop", "ssh://mini/x"]);
        assert_eq!(
            f.people.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            ["p-cccccccc", "p-ffffffff"]
        );
        assert_eq!(f.people[0].teams, ["t-aaaaaaaa"]);
        assert_eq!(f.people[1].color, None);
        assert_eq!(f.invites.len(), 1);
        assert_eq!(f.invites[0].by, "owner");
    }

    #[test]
    fn a_member_on_a_team_with_folders_is_scoped_and_an_off_person_is_nobody() {
        let f = parse_people(&roster());
        let ariel = f.person_of(Some("p-cccccccc")).unwrap();
        assert_eq!(
            f.scope_of(&ariel),
            Some(vec!["/srv/shop".into(), "ssh://mini/x".into()])
        );
        assert_eq!(f.scope_of(&f.owner()), None);
        assert!(f.person_of(Some("p-ffffffff")).is_none());
        assert_eq!(f.person_of(None).unwrap().id, "owner");
    }

    #[test]
    fn handing_out_a_sign_in_takes_admin_and_a_rank_at_least_the_targets() {
        let f = parse_people(&roster());
        let ariel = f.by_id("p-cccccccc").unwrap();
        let elsa = f.by_id("p-ffffffff").unwrap();
        assert_eq!(
            hand_refusal(&ariel, &f.owner()).as_deref(),
            Some("handing out a sign-in takes the admin right")
        );
        assert_eq!(
            hand_refusal(&f.owner(), &elsa).as_deref(),
            Some("Elsa is turned off")
        );
        assert_eq!(hand_refusal(&f.owner(), &ariel), None);
    }

    #[test]
    fn info_shows_invites_only_to_an_admin() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("people.json"), roster().to_string()).unwrap();
        let people = People::new(dir.path().to_str().unwrap());
        let owner = people.info(None, &[], 50.0);
        assert_eq!(owner["invites"].as_array().unwrap().len(), 1);
        assert_eq!(owner["people"][1]["invited"], 1);
        assert_eq!(owner["people"][0]["name"], "Eric B");
        let member = Caller {
            id: "x".into(),
            kind: canopy_auth::rights::CallerKind::Page,
            label: "x".into(),
            created: 0,
            used: 0,
            term: None,
            run: None,
            user: Some("p-cccccccc".into()),
        };
        assert!(
            people.info(Some(&member), &[], 50.0)["invites"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert!(
            people.info(None, &[], 200.0)["invites"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_missing_file_is_the_owner_alone() {
        let dir = tempfile::tempdir().unwrap();
        let people = People::new(dir.path().to_str().unwrap());
        let me = people.me(None, CallersMode::Log).unwrap();
        assert_eq!((me.id.as_str(), me.name.as_str()), ("owner", "owner"));
        assert!(people.me(None, CallersMode::Enforce).is_none());
    }

    #[test]
    fn redeem_reports_a_persistence_failure_instead_of_an_invalid_invite() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("config");
        std::fs::create_dir_all(&dir).unwrap();
        let code = "cnv_abcdefghijklmnopqrstuvwx";
        let roster = json!({
            "owner": { "name": "Eric" },
            "people": [{ "id": "p-averyave", "name": "Avery", "role": "member", "teams": [], "created": 1 }],
            "teams": [],
            "invites": [{
                "hash": canopy_core::people::invite_hash(code),
                "person": "p-averyave",
                "created": 1,
                "expires": now_ms() + 60_000,
                "by": "owner"
            }]
        });
        std::fs::write(dir.join("people.json"), roster.to_string()).unwrap();
        let people = People::new(dir.to_str().unwrap());
        assert!(people.file().by_id("p-averyave").is_some());
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::write(&dir, "not a directory").unwrap();
        let error = people.redeem(code).unwrap_err();
        assert!(!error.is_empty());
        assert_ne!(error, "not an invite");
    }
}

#[cfg(test)]
mod server_tests;
