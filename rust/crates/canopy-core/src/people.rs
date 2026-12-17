//! People, roles, teams, invites, activity words and roster persistence
//! (`src/core/people.ts`, FR-074): who a caller is, what their role lets them
//! do, which repos a team's folders cover, the refusal rules on every roster
//! change, and atomic `people.json` persistence.
//!
//! Existing Value-based helpers (`owner_of`, `person_by_id`, `find_person`,
//! `find_team`) and role exports (`Role`, `ROLES`, `OWNER_ID`, `is_role`,
//! `role_names`) stay compatible for `canopy-auth`, `canopy-cli` and
//! `canopy-server`.

use crate::js::slice_units;
use crate::pathx::{join, js_trim, js_ws};
use rand::Rng as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::fmt;
use std::fs;
use std::io::{self, Write as _};
use std::path::Path;

/// `Role`: what a person may do, from all of it to reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Owner,
    Admin,
    Member,
    Viewer,
}

/// `ROLES`, in that order.
pub const ROLES: [Role; 4] = [Role::Owner, Role::Admin, Role::Member, Role::Viewer];

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Owner => "owner",
            Role::Admin => "admin",
            Role::Member => "member",
            Role::Viewer => "viewer",
        }
    }

    pub fn parse(s: &str) -> Option<Role> {
        ROLES.into_iter().find(|r| r.as_str() == s)
    }

    /// `ROLE_WORDS[role]`: what the role is, in a line.
    pub fn words(self) -> &'static str {
        match self {
            Role::Owner => "everything, and the only one who makes or changes an owner",
            Role::Admin => "everything but changing an owner: people, sources, the kit, secrets",
            Role::Member => "runs, chats, shells and commits; no settings, people or secrets",
            Role::Viewer => "reads the board; starts and changes nothing",
        }
    }

    fn rank(self) -> u8 {
        match self {
            Role::Viewer => 0,
            Role::Member => 1,
            Role::Admin => 2,
            Role::Owner => 3,
        }
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// `OWNER_ID`: the built-in person, never in the file's list, never
/// removed or demoted.
pub const OWNER_ID: &str = "owner";

/// Every right a caller may hold, in `ALL` order.
pub const ALL_RIGHTS: [&str; 6] = ["read", "plan", "operate", "shell", "admin", "helper"];

/// Every caller kind name (`KIND_RIGHTS` keys).
pub const CALLER_KINDS: [&str; 8] = [
    "page",
    "cli",
    "shell",
    "ranger",
    "coordinator",
    "run",
    "helper",
    "none",
];

pub const NAME_MAX: usize = 40;
pub const MOST_INVITES: usize = 5;
pub const INVITE_HOURS: u64 = 72;
pub const INVITE_HOURS_MAX: u64 = 30 * 24;
pub const MOST_PLACES: usize = 12;
pub const HOUR_MS: i64 = 60 * 60 * 1000;

const BASE32: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

/// `isRole()`.
pub fn is_role(v: &str) -> bool {
    Role::parse(v).is_some()
}

/// `isKind()`: whether `v` names a known caller kind.
pub fn is_caller_kind(v: &str) -> bool {
    CALLER_KINDS.contains(&v)
}

/// The role names joined, as `ROLES.join(sep)` prints them.
pub fn role_names(sep: &str) -> String {
    ROLES.map(Role::as_str).join(sep)
}

/// What a role may hold (`ROLE_RIGHTS[role]`).
pub fn role_rights(role: Role) -> &'static [&'static str] {
    match role {
        Role::Owner | Role::Admin => &ALL_RIGHTS,
        Role::Member => &["read", "plan", "operate", "shell", "helper"],
        Role::Viewer => &["read"],
    }
}

/// `roleAllows(role, right)`.
pub fn role_allows(role: Role, right: &str) -> bool {
    right == "open" || role_rights(role).contains(&right)
}

/// `allows(kind, right)` for string kind and right names (mirrors `core/callers.ts`).
pub fn kind_allows(kind: &str, right: &str) -> bool {
    if right == "open" {
        return true;
    }
    let held: &[&str] = match kind {
        "page" => &["read", "operate", "shell", "admin"],
        "cli" => &["read", "operate", "admin"],
        "shell" | "ranger" => &["read", "operate"],
        "coordinator" | "run" => &["read", "plan"],
        "helper" => &["helper"],
        _ => &[],
    };
    held.contains(&right) || (right == "plan" && held.contains(&"operate"))
}

/// Whether a caller of `kind`, whose person has `role`, holds `right` (`allowsAs`).
pub fn allows_as(kind: &str, role: Role, right: &str) -> bool {
    kind_allows(kind, right) && role_allows(role, right)
}

/// Every right a caller holds, for the page to ask once (`rightsOf`).
pub fn rights_of(kind: &str, role: Role) -> Vec<&'static str> {
    ALL_RIGHTS
        .into_iter()
        .filter(|r| allows_as(kind, role, r))
        .collect()
}

/// Whether someone with `actor`'s role may hand out `target`'s (`mayGrant`).
/// Nobody hands out more than they hold, and only an admin or an owner hands
/// out at all.
pub fn may_grant(actor: Role, target: Role) -> bool {
    role_allows(actor, "admin") && actor.rank() >= target.rank()
}

/// The built-in owner record inside `people.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerRecord {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<u32>,
}

/// A person on a backend (`Person` in `src/core/people.ts`).
/// Field order matches `parsePeople()` and `ownerOf()` byte for byte.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    /// `p-` and eight base32 characters, or `owner`
    pub id: String,
    pub name: String,
    pub role: Role,
    /// the teams whose folders a member's or viewer's page starts on; none is the whole backend
    pub teams: Vec<String>,
    /// unix ms
    pub created: i64,
    /// a hue, 0 to 359, for their initials; one off their id when unset
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<u32>,
    /// kept on record, holding no token (omitted when false)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
}

/// A team on a backend (`Team` in `src/core/people.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Team {
    /// `t-` and eight base32 characters
    pub id: String,
    pub name: String,
    /// absolute paths (or ssh locators) on this backend; a repo under one is the team's
    pub folders: Vec<String>,
    pub created: i64,
}

/// An invite as kept: the code's SHA-256, never the code (`Invite`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invite {
    pub hash: String,
    pub person: String,
    pub created: i64,
    pub expires: i64,
    /// the person who made it
    pub by: String,
}

/// `<config dir>/people.json` (`PeopleFile`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeopleFile {
    pub owner: OwnerRecord,
    pub people: Vec<Person>,
    pub teams: Vec<Team>,
    pub invites: Vec<Invite>,
}

/// `EMPTY_PEOPLE`.
pub fn empty_people() -> PeopleFile {
    PeopleFile {
        owner: OwnerRecord {
            name: OWNER_ID.to_string(),
            color: None,
        },
        people: Vec::new(),
        teams: Vec::new(),
        invites: Vec::new(),
    }
}

/// A partial change to a person (`PersonChange`).
/// `color`: `None` = unchanged, `Some(None)` = `null` (clear), `Some(Some(v))` = set hue.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PersonChange {
    pub name: Option<String>,
    pub role: Option<Role>,
    pub teams: Option<Vec<String>>,
    pub off: Option<bool>,
    pub color: Option<Option<f64>>,
}

/// One line of `activity.jsonl` (`ActivityLine`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityLine {
    pub at: i64,
    pub person: String,
    pub kind: String,
    pub what: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(rename = "repoId", default, skip_serializing_if = "Option::is_none")]
    pub repo_id: Option<String>,
}

/// A browser a person has open on the event stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonDevice {
    pub id: String,
    pub name: String,
    pub platform: String,
}

/// A person as the roster shows them (`PersonHere`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonHere {
    #[serde(flatten)]
    pub person: Person,
    pub devices: Vec<PersonDevice>,
    pub at: Vec<String>,
    pub invited: usize,
}

/// What `/api/people` and the `people` event send (`PeopleInfo`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeopleInfo {
    pub people: Vec<PersonHere>,
    pub teams: Vec<Team>,
}

/// What `GET /api/auth` says of the caller's person (`Me`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Me {
    pub id: String,
    pub name: String,
    pub role: Role,
}

/* ---------- ids, names, colours and invites ---------- */

fn is_base32_byte(b: u8) -> bool {
    matches!(b, b'a'..=b'z' | b'2'..=b'7')
}

fn is_id_of_kind(v: &str, prefix: &str, len: usize) -> bool {
    v.strip_prefix(prefix)
        .is_some_and(|rest| rest.len() == len && rest.bytes().all(is_base32_byte))
}

fn base32_from_bytes(n: usize, bytes: &[u8]) -> Result<String, String> {
    if bytes.len() != n {
        return Err(format!("an id takes {n} random bytes"));
    }
    let mut out = String::with_capacity(n);
    for &b in bytes {
        out.push(char::from(BASE32[usize::from(b & 31)]));
    }
    Ok(out)
}

fn random_bytes(n: usize) -> Vec<u8> {
    let mut buf = vec![0u8; n];
    rand::rng().fill_bytes(&mut buf);
    buf
}

/// `isPersonId()`.
pub fn is_person_id(v: &str) -> bool {
    v == OWNER_ID || is_id_of_kind(v, "p-", 8)
}

/// `isTeamId()`.
pub fn is_team_id(v: &str) -> bool {
    is_id_of_kind(v, "t-", 8)
}

/// `mintPersonId()` with a custom random byte generator.
pub fn mint_person_id_with(rand: impl FnOnce(usize) -> Vec<u8>) -> Result<String, String> {
    Ok(format!("p-{}", base32_from_bytes(8, &rand(8))?))
}

/// `mintPersonId()`.
pub fn mint_person_id() -> String {
    mint_person_id_with(random_bytes).expect("8 random bytes")
}

/// `mintTeamId()` with a custom random byte generator.
pub fn mint_team_id_with(rand: impl FnOnce(usize) -> Vec<u8>) -> Result<String, String> {
    Ok(format!("t-{}", base32_from_bytes(8, &rand(8))?))
}

/// `mintTeamId()`.
pub fn mint_team_id() -> String {
    mint_team_id_with(random_bytes).expect("8 random bytes")
}

/// `mintInvite()` with a custom random byte generator.
pub fn mint_invite_with(rand: impl FnOnce(usize) -> Vec<u8>) -> Result<String, String> {
    Ok(format!("cnv_{}", base32_from_bytes(24, &rand(24))?))
}

/// `mintInvite()`: 120 bits, typed or pasted in a link.
pub fn mint_invite() -> String {
    mint_invite_with(random_bytes).expect("24 random bytes")
}

/// `inviteCode()`: trimmed and lowercased, or None when it is not one.
pub fn invite_code(raw: &str) -> Option<String> {
    let c = js_trim(raw).to_lowercase();
    is_id_of_kind(&c, "cnv_", 24).then_some(c)
}

/// SHA-256 hex digest of an invite code, as stored in `people.json`.
pub fn invite_hash(code: &str) -> String {
    let digest = Sha256::digest(code.as_bytes());
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// `cleanName()`: one line, no control characters, at most `NAME_MAX` UTF-16 units.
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
    let cut = slice_units(trimmed, 0, Some(NAME_MAX));
    js_trim(&cut).to_string()
}

/// `hueOf()`: a hue from an id, one of twelve, so two people rarely share one.
pub fn hue_of(id: &str) -> u32 {
    let mut h: u32 = 0;
    for u in id.encode_utf16() {
        h = h.wrapping_mul(31).wrapping_add(u32::from(u));
    }
    (h % 12) * 30
}

/// `colorOf()`.
pub fn color_of(id: &str, color: Option<u32>) -> u32 {
    color.unwrap_or_else(|| hue_of(id))
}

/// `initials()`: the first letter of the first two words, or the first two of a
/// single word, uppercased, or `"?"`.
pub fn initials(name: &str) -> String {
    let words: Vec<&str> = js_trim(name)
        .split(js_ws)
        .filter(|w| !w.is_empty())
        .collect();
    let first = words.first().copied().unwrap_or("");
    let two = if let Some(second) = words.get(1) {
        let a = first
            .chars()
            .next()
            .map(|c| c.to_string())
            .unwrap_or_default();
        let b = second
            .chars()
            .next()
            .map(|c| c.to_string())
            .unwrap_or_default();
        format!("{a}{b}")
    } else {
        first.chars().take(2).collect()
    };
    let upper = two.to_uppercase();
    if upper.is_empty() { "?".into() } else { upper }
}

/* ---------- parsing and lookups ---------- */

/// `a.toLowerCase() === b.toLowerCase()`.
fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn time_of(v: Option<&Value>) -> Option<i64> {
    v.and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n >= 0.0 && *n <= (i64::MAX as f64))
        .map(|n| n as i64)
}

fn hue_f64(n: f64) -> Option<u32> {
    (n.is_finite() && n.fract() == 0.0 && (0.0..360.0).contains(&n)).then_some(n as u32)
}

fn hue_of_value(v: Option<&Value>) -> Option<u32> {
    v.and_then(Value::as_f64).and_then(hue_f64)
}

fn strings_of(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

/// `parsePeople()`: a record that does not check out is dropped, never the file;
/// a second record with an id or a name already taken is dropped too.
pub fn parse_people(v: &Value) -> PeopleFile {
    let Some(v) = v.as_object() else {
        return empty_people();
    };
    let owner_obj = v.get("owner").and_then(Value::as_object);
    let owner_name = owner_obj
        .and_then(|o| o.get("name"))
        .and_then(Value::as_str)
        .map(clean_name)
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| OWNER_ID.to_string());
    let owner_color = owner_obj.and_then(|o| hue_of_value(o.get("color")));
    let owner = OwnerRecord {
        name: owner_name,
        color: owner_color,
    };

    let mut teams: Vec<Team> = Vec::new();
    for t in v
        .get("teams")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(t) = t.as_object() else { continue };
        let (Some(id), Some(raw_name)) = (
            t.get("id").and_then(Value::as_str),
            t.get("name").and_then(Value::as_str),
        ) else {
            continue;
        };
        if !is_team_id(id) {
            continue;
        }
        let name = clean_name(raw_name);
        if name.is_empty()
            || teams
                .iter()
                .any(|x| x.id == id || same_name(&x.name, &name))
        {
            continue;
        }
        let folders = strings_of(t.get("folders"))
            .iter()
            .filter_map(|f| clean_folder(f))
            .collect();
        teams.push(Team {
            id: id.to_string(),
            name,
            folders,
            created: time_of(t.get("created")).unwrap_or(0),
        });
    }

    let mut people: Vec<Person> = Vec::new();
    for p in v
        .get("people")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(p) = p.as_object() else { continue };
        let (Some(id), Some(raw_name), Some(role)) = (
            p.get("id").and_then(Value::as_str),
            p.get("name").and_then(Value::as_str),
            p.get("role").and_then(Value::as_str).and_then(Role::parse),
        ) else {
            continue;
        };
        if !is_id_of_kind(id, "p-", 8) {
            continue;
        }
        let name = clean_name(raw_name);
        if name.is_empty()
            || same_name(&name, &owner.name)
            || people
                .iter()
                .any(|x| x.id == id || same_name(&x.name, &name))
        {
            continue;
        }
        let color = hue_of_value(p.get("color"));
        let p_teams = strings_of(p.get("teams"))
            .into_iter()
            .filter(|tid| teams.iter().any(|t| &t.id == tid))
            .collect();
        people.push(Person {
            id: id.to_string(),
            name,
            role,
            teams: p_teams,
            created: time_of(p.get("created")).unwrap_or(0),
            color,
            off: p.get("off") == Some(&Value::Bool(true)),
        });
    }

    let mut invites: Vec<Invite> = Vec::new();
    for i in v
        .get("invites")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(i) = i.as_object() else { continue };
        let (Some(hash), Some(person)) = (
            i.get("hash").and_then(Value::as_str),
            i.get("person").and_then(Value::as_str),
        ) else {
            continue;
        };
        if hash.len() != 64 || !hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            continue;
        }
        let (Some(created), Some(expires)) = (time_of(i.get("created")), time_of(i.get("expires")))
        else {
            continue;
        };
        if person != OWNER_ID && !people.iter().any(|p| p.id == person) {
            continue;
        }
        let by = i
            .get("by")
            .and_then(Value::as_str)
            .unwrap_or(OWNER_ID)
            .to_string();
        invites.push(Invite {
            hash: hash.to_string(),
            person: person.to_string(),
            created,
            expires,
            by,
        });
    }

    PeopleFile {
        owner,
        people,
        teams,
        invites,
    }
}

impl PeopleFile {
    /// The owner as a `Person` (`ownerOf`).
    pub fn owner_person(&self) -> Person {
        Person {
            id: OWNER_ID.to_string(),
            name: self.owner.name.clone(),
            role: Role::Owner,
            teams: Vec::new(),
            created: 0,
            color: self.owner.color,
            off: false,
        }
    }

    /// Everyone, the owner first (`everyone`).
    pub fn everyone(&self) -> Vec<Person> {
        let mut all = Vec::with_capacity(self.people.len() + 1);
        all.push(self.owner_person());
        all.extend(self.people.iter().cloned());
        all
    }

    /// `personById()`.
    pub fn person_by_id(&self, id: &str) -> Option<Person> {
        if id == OWNER_ID {
            Some(self.owner_person())
        } else {
            self.people.iter().find(|p| p.id == id).cloned()
        }
    }

    /// A person by id or by name without case (`findPerson`).
    pub fn find_person(&self, r: &str) -> Option<Person> {
        let r = js_trim(r);
        self.person_by_id(r)
            .or_else(|| self.everyone().into_iter().find(|p| same_name(&p.name, r)))
    }

    /// A team by id or by name without case (`findTeam`).
    pub fn find_team(&self, r: &str) -> Option<Team> {
        let r = js_trim(r);
        self.teams
            .iter()
            .find(|t| t.id == r)
            .or_else(|| self.teams.iter().find(|t| same_name(&t.name, r)))
            .cloned()
    }

    /// The person a session with `user` belongs to: the owner for `None`, and
    /// `None` for one whose person is gone or turned off (`personOf`).
    pub fn person_of(&self, user: Option<&str>) -> Option<Person> {
        self.person_by_id(user.unwrap_or(OWNER_ID))
            .filter(|p| !p.off)
    }

    /// The invites still valid at `now` (`liveInvites`).
    pub fn live_invites(&self, now: i64) -> Vec<&Invite> {
        self.invites.iter().filter(|i| i.expires > now).collect()
    }
}

/* ---------- Value-based helpers (used by canopy-cli) ---------- */

fn list<'a>(file: &'a Value, key: &str) -> &'a [Value] {
    file.get(key)
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
}

/// `ownerOf()`: the owner as a person, so every list reads one shape.
pub fn owner_of(file: &Value) -> Value {
    let owner = file.get("owner").unwrap_or(&Value::Null);
    let mut p = json!({
        "id": OWNER_ID,
        "name": owner.get("name").cloned().unwrap_or(Value::Null),
        "role": "owner",
        "teams": [],
        "created": 0,
    });
    if let Some(c) = owner.get("color") {
        p["color"] = c.clone();
    }
    p
}

/// `personById()` over a JSON roster value.
pub fn person_by_id(file: &Value, id: &str) -> Option<Value> {
    if id == OWNER_ID {
        return Some(owner_of(file));
    }
    list(file, "people")
        .iter()
        .find(|p| p.get("id").and_then(Value::as_str) == Some(id))
        .cloned()
}

/// `findPerson()`: a person by id or by name, as a CLI names one; names
/// compare without case.
pub fn find_person(file: &Value, r: &str) -> Option<Value> {
    let r = js_trim(r);
    person_by_id(file, r).or_else(|| {
        std::iter::once(owner_of(file))
            .chain(list(file, "people").iter().cloned())
            .find(|p| {
                p.get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|n| same_name(n, r))
            })
    })
}

/// `findTeam()`: by id, then by name without case.
pub fn find_team(file: &Value, r: &str) -> Option<Value> {
    let r = js_trim(r);
    let teams = list(file, "teams");
    let field = |t: &Value, k: &str| t.get(k).and_then(Value::as_str).map(String::from);
    teams
        .iter()
        .find(|t| field(t, "id").as_deref() == Some(r))
        .or_else(|| {
            teams
                .iter()
                .find(|t| field(t, "name").is_some_and(|n| same_name(&n, r)))
        })
        .cloned()
}

/* ---------- the rules, each answering a refusal's words or None ---------- */

fn taken(file: &PeopleFile, name: &str, but: Option<&str>) -> bool {
    file.everyone()
        .iter()
        .any(|p| but != Some(p.id.as_str()) && same_name(&p.name, name))
}

fn teams_refusal(file: &PeopleFile, teams: &[String]) -> Option<String> {
    teams
        .iter()
        .find(|id| !file.teams.iter().any(|t| &t.id == *id))
        .map(|missing| format!("no team {missing}"))
}

/// `addRefusal()`.
pub fn add_refusal(
    file: &PeopleFile,
    actor: &Person,
    name: &str,
    role: Role,
    teams: &[String],
) -> Option<String> {
    if name.is_empty() {
        return Some("a person needs a name".into());
    }
    if taken(file, name, None) {
        return Some(format!("{name} is someone here already"));
    }
    if !may_grant(actor.role, role) {
        return Some(if role_allows(actor.role, "admin") {
            format!("only an owner makes an {role}")
        } else {
            "adding a person takes the admin right".into()
        });
    }
    teams_refusal(file, teams)
}

/// `setRefusal()`: why `actor` may not change `target` this way.
pub fn set_refusal(
    file: &PeopleFile,
    actor: &Person,
    target: &Person,
    change: &PersonChange,
) -> Option<String> {
    if !may_grant(actor.role, target.role) {
        return Some(if role_allows(actor.role, "admin") {
            format!("only an owner changes {}", target.name)
        } else {
            "changing a person takes the admin right".into()
        });
    }
    if let Some(name) = &change.name {
        if name.is_empty() {
            return Some("a person needs a name".into());
        }
        if taken(file, name, Some(&target.id)) {
            return Some(format!("{name} is someone here already"));
        }
    }
    if let Some(role) = change.role
        && role != target.role
    {
        if target.id == OWNER_ID {
            return Some("the owner stays the owner".into());
        }
        if target.id == actor.id {
            return Some("someone else changes your role".into());
        }
        if !may_grant(actor.role, role) {
            return Some(format!("only an owner makes an {role}"));
        }
    }
    if change.off.is_some() {
        if target.id == OWNER_ID {
            return Some("the owner cannot be turned off".into());
        }
        if target.id == actor.id {
            return Some("sign out instead; someone else turns you off".into());
        }
    }
    if let Some(Some(c)) = change.color
        && hue_f64(c).is_none()
    {
        return Some("a colour is a hue from 0 to 359".into());
    }
    change.teams.as_deref().and_then(|t| teams_refusal(file, t))
}

/// `meRefusal()`: what anyone may change about themselves (name and colour).
pub fn me_refusal(
    file: &PeopleFile,
    me: &Person,
    name: Option<&str>,
    color: Option<Option<f64>>,
) -> Option<String> {
    if let Some(name) = name {
        if name.is_empty() {
            return Some("a person needs a name".into());
        }
        if taken(file, name, Some(&me.id)) {
            return Some(format!("{name} is someone here already"));
        }
    }
    if let Some(Some(c)) = color
        && hue_f64(c).is_none()
    {
        return Some("a colour is a hue from 0 to 359".into());
    }
    None
}

/// `removeRefusal()`.
pub fn remove_refusal(actor: &Person, target: &Person) -> Option<String> {
    if target.id == OWNER_ID {
        return Some("the owner cannot be removed".into());
    }
    if target.id == actor.id {
        return Some("sign out instead; someone else removes you".into());
    }
    if !may_grant(actor.role, target.role) {
        return Some(if role_allows(actor.role, "admin") {
            format!("only an owner removes {}", target.name)
        } else {
            "removing a person takes the admin right".into()
        });
    }
    None
}

/// `handRefusal()`: why `actor` may not hand a sign-in of `target`'s out.
pub fn hand_refusal(actor: &Person, target: &Person) -> Option<String> {
    if target.off {
        return Some(format!("{} is turned off", target.name));
    }
    if !role_allows(actor.role, "admin") {
        return Some("handing out a sign-in takes the admin right".into());
    }
    if target.id != actor.id && !may_grant(actor.role, target.role) {
        return Some(format!("only an owner signs {} in", target.name));
    }
    None
}

/// `inviteLife()`: how long an invite lasts, from hours as asked: 72 unsaid, 1 to 720.
pub fn invite_life(hours: Option<&Value>) -> Option<i64> {
    match hours {
        None | Some(Value::Null) => Some((INVITE_HOURS as i64) * HOUR_MS),
        Some(Value::Number(n)) => {
            let h = n.as_f64()?;
            if !h.is_finite() || h < 1.0 || h > INVITE_HOURS_MAX as f64 {
                return None;
            }
            Some(crate::js::round(h * HOUR_MS as f64) as i64)
        }
        _ => None,
    }
}

/* ---------- teams: which repos a person sees ---------- */

/// `cleanFolder()`: an absolute path or an ssh locator with no trailing slash,
/// or None when it is neither.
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

/// `teamRefusal()`.
pub fn team_refusal(
    file: &PeopleFile,
    name: &str,
    folders: &[String],
    but: Option<&str>,
) -> Option<String> {
    if name.is_empty() {
        return Some("a team needs a name".into());
    }
    if file
        .teams
        .iter()
        .any(|t| but != Some(t.id.as_str()) && same_name(&t.name, name))
    {
        return Some(format!("there is a team {name} already"));
    }
    folders
        .iter()
        .find(|f| clean_folder(f).is_none())
        .map(|bad| format!("{bad} is not an absolute path on this backend"))
}

/// `under()`: whether a repo's path sits in a folder (the folder itself or below it).
pub fn under(path: &str, folder: &str) -> bool {
    path == folder
        || if folder == "/" {
            path.starts_with('/')
        } else {
            path.strip_prefix(folder)
                .is_some_and(|rest| rest.starts_with('/'))
        }
}

/// `focusOf()`: the folders a person's teams work in, deduplicated in order.
pub fn focus_of(teams: &[Team], person_teams: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in teams {
        if person_teams.iter().any(|id| id == &t.id) {
            for f in &t.folders {
                if !out.contains(f) {
                    out.push(f.clone());
                }
            }
        }
    }
    out
}

/// `inFocus()`: whether a repo's path is in a focus; an empty focus holds every repo.
pub fn in_focus(focus: &[String], path: &str) -> bool {
    focus.is_empty() || focus.iter().any(|f| under(path, f))
}

/* ---------- who did what ---------- */

/// The writes worth a line, with their words (`ACTIVITY`).
pub const ACTIVITY: &[(&str, &str)] = &[
    ("POST /api/repos/run", "started a run"),
    ("POST /api/repos/file", "sent a run a file"),
    ("POST /api/repos/flow", "started a workflow"),
    ("POST /api/repos/resume", "resumed a session"),
    ("POST /api/repos/agent", "started an agent in a shell"),
    ("POST /api/repos/stage", "staged changes"),
    ("POST /api/repos/commit", "committed"),
    ("POST /api/repos/push", "pushed"),
    ("POST /api/repos/pull", "pulled"),
    ("POST /api/repos/archive", "archived a repo"),
    ("POST /api/workspaces/run", "started a workspace run"),
    ("POST /api/runs/answer", "answered a prompt"),
    ("POST /api/runs/stop", "stopped a run"),
    ("POST /api/runs/interrupt", "stopped a run's turn"),
    ("POST /api/runs/fork", "forked a run"),
    ("POST /api/runs/say", "sent a run a message"),
    ("POST /api/runs/file", "sent a run a file"),
    ("DELETE /api/runs", "dismissed a run"),
    ("POST /api/flows/stop", "stopped a workflow"),
    ("POST /api/flows/resume", "continued a workflow"),
    ("POST /api/flows/pickup", "picked a workflow up"),
    ("POST /api/landing/land", "landed a branch"),
    ("POST /api/landing/land-all", "landed every ready branch"),
    ("POST /api/landing/drop", "dropped a branch"),
    ("POST /api/landing/fix", "sent a branch back for a fix"),
    ("POST /api/landing/followup", "followed a branch up"),
    ("POST /api/prs/open", "opened a PR"),
    ("POST /api/prs/close", "closed a PR"),
    ("POST /api/trees/add", "kept a worktree"),
    ("POST /api/trees/remove", "removed a worktree"),
    ("POST /api/trees/merge", "merged a worktree"),
    ("POST /api/coordinator/new", "started a goal"),
    ("POST /api/coordinator/start", "started a goal's cards"),
    ("POST /api/coordinator/hold", "held a goal"),
    ("POST /api/groups/pick", "picked a best-of-N winner"),
    ("POST /api/incubator", "started a project"),
    ("POST /api/triggers/fire", "fired a trigger"),
    ("POST /api/asks/answer", "answered an ask"),
    ("DELETE /api/terms", "closed a shell"),
    ("POST /api/sources", "added a source"),
    ("DELETE /api/sources", "removed a source"),
    ("POST /api/kit/apply", "applied the kit"),
    ("POST /api/secrets/act", "changed a secret"),
    ("POST /api/auth/approve", "approved a device"),
    ("POST /api/auth/deny", "denied a device"),
    ("POST /api/auth/revoke", "revoked a session"),
    ("POST /api/people/add", "added a person"),
    ("POST /api/people/set", "changed a person"),
    ("POST /api/people/remove", "removed a person"),
    ("POST /api/people/invite", "made an invite"),
    ("POST /api/people/team", "changed a team"),
    ("POST /api/people/team/remove", "removed a team"),
];

/// `activityWords()`.
pub fn activity_words(method: &str, path: &str) -> Option<&'static str> {
    let key = format!("{method} {path}");
    ACTIVITY
        .iter()
        .find_map(|&(k, words)| (k == key).then_some(words))
}

/// `parseActivity()`.
pub fn parse_activity(v: &Value) -> Option<ActivityLine> {
    let o = v.as_object()?;
    let at = time_of(o.get("at"))?;
    let person = o.get("person")?.as_str()?;
    let what = o.get("what")?.as_str()?;
    let kind = o.get("kind")?.as_str()?;
    if !is_caller_kind(kind) {
        return None;
    }
    let repo = o
        .get("repo")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(String::from);
    let repo_id = o
        .get("repoId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(String::from);
    Some(ActivityLine {
        at,
        person: person.to_string(),
        kind: kind.to_string(),
        what: what.to_string(),
        repo,
        repo_id,
    })
}

/// `parsePlaces()`: a browser's open repos, the first `MOST_PLACES`, each once;
/// None when the value is not a list of non-empty strings of at most 200 UTF-16 units.
pub fn parse_places(v: &Value) -> Option<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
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

/* ---------- roster changes and atomic people.json persistence ---------- */

/// A refused roster change, with the HTTP status the routes answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RosterError {
    pub status: u16,
    pub message: String,
}

impl RosterError {
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

impl fmt::Display for RosterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RosterError {}

/// An invite code returned once to the caller who minted it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MintedInvite {
    pub code: String,
    pub expires: i64,
}

/// The result of adding a person to a roster.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddedPerson {
    pub person: Person,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invite: Option<MintedInvite>,
}

/// Lay `change` over one person (including the owner's name and colour).
pub fn apply_change(
    file: &PeopleFile,
    id: &str,
    change: &PersonChange,
) -> Result<(PeopleFile, Person), RosterError> {
    if id == OWNER_ID {
        let mut next = file.clone();
        if let Some(name) = &change.name {
            next.owner.name = name.clone();
        }
        match change.color {
            Some(None) => next.owner.color = None,
            Some(Some(c)) => {
                next.owner.color = hue_f64(c);
            }
            None => {}
        }
        let out = next.owner_person();
        return Ok((next, out));
    }
    let mut next = file.clone();
    let Some(p) = next.people.iter_mut().find(|p| p.id == id) else {
        return Err(RosterError::new(404, format!("no person {id}")));
    };
    if let Some(name) = &change.name {
        p.name = name.clone();
    }
    if let Some(role) = change.role {
        p.role = role;
    }
    if let Some(teams) = &change.teams {
        p.teams = dedup_strings(teams);
    }
    match change.color {
        Some(None) => p.color = None,
        Some(Some(c)) => {
            p.color = hue_f64(c);
        }
        None => {}
    }
    if let Some(off) = change.off {
        p.off = off;
    }
    let out = p.clone();
    Ok((next, out))
}

fn dedup_strings(xs: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(xs.len());
    for x in xs {
        if !out.contains(x) {
            out.push(x.clone());
        }
    }
    out
}

/// Add a person to the roster, optionally minting an invite at the same time.
pub fn add_person(
    file: &PeopleFile,
    actor: &Person,
    raw_name: &str,
    role: Role,
    teams: &[String],
    now: i64,
    invite_life_ms: Option<i64>,
) -> Result<(PeopleFile, AddedPerson), RosterError> {
    let name = clean_name(raw_name);
    let teams = dedup_strings(teams);
    if let Some(why) = add_refusal(file, actor, &name, role, &teams) {
        return Err(RosterError::new(403, why));
    }
    let mut id = mint_person_id();
    while file.people.iter().any(|p| p.id == id) {
        id = mint_person_id();
    }
    let person = Person {
        id: id.clone(),
        name,
        role,
        teams,
        created: now,
        color: None,
        off: false,
    };
    let mut next = file.clone();
    next.people.push(person.clone());
    let invite = if let Some(life) = invite_life_ms {
        let code = mint_invite();
        let expires = now + life;
        let record = Invite {
            hash: invite_hash(&code),
            person: id,
            created: now,
            expires,
            by: actor.id.clone(),
        };
        let mut invites: Vec<Invite> = file.live_invites(now).into_iter().cloned().collect();
        invites.push(record);
        next.invites = invites;
        Some(MintedInvite { code, expires })
    } else {
        None
    };
    Ok((next, AddedPerson { person, invite }))
}

/// Change a person's fields under `set_refusal`.
pub fn set_person(
    file: &PeopleFile,
    actor: &Person,
    id: &str,
    change: &PersonChange,
) -> Result<(PeopleFile, Person), RosterError> {
    let Some(target) = file.person_by_id(id) else {
        return Err(RosterError::new(404, format!("no person {id}")));
    };
    let mut cleaned = change.clone();
    if let Some(name) = &cleaned.name {
        cleaned.name = Some(clean_name(name));
    }
    if let Some(why) = set_refusal(file, actor, &target, &cleaned) {
        return Err(RosterError::new(403, why));
    }
    apply_change(file, &target.id, &cleaned)
}

/// Change the caller's own name or colour under `me_refusal`.
pub fn set_me(
    file: &PeopleFile,
    me_id: &str,
    raw_name: Option<&str>,
    color: Option<Option<f64>>,
) -> Result<(PeopleFile, Person), RosterError> {
    let Some(me) = file.person_of(Some(me_id)) else {
        return Err(RosterError::new(
            401,
            "nobody this backend knows is calling",
        ));
    };
    let cleaned_name = raw_name.map(clean_name);
    if let Some(why) = me_refusal(file, &me, cleaned_name.as_deref(), color) {
        return Err(RosterError::new(400, why));
    }
    let change = PersonChange {
        name: cleaned_name,
        color,
        ..Default::default()
    };
    apply_change(file, &me.id, &change)
}

/// Remove a person and all of their invites under `remove_refusal`.
pub fn remove_person(
    file: &PeopleFile,
    actor: &Person,
    id: &str,
) -> Result<PeopleFile, RosterError> {
    let Some(target) = file.person_by_id(id) else {
        return Err(RosterError::new(404, format!("no person {id}")));
    };
    if let Some(why) = remove_refusal(actor, &target) {
        return Err(RosterError::new(403, why));
    }
    let mut next = file.clone();
    next.people.retain(|p| p.id != id);
    next.invites.retain(|i| i.person != id);
    Ok(next)
}

/// Mint an invite for `target_id` under `hand_refusal` and `MOST_INVITES`.
pub fn create_invite(
    file: &PeopleFile,
    actor: &Person,
    target_id: &str,
    now: i64,
    life_ms: i64,
) -> Result<(PeopleFile, MintedInvite), RosterError> {
    let Some(target) = file.person_by_id(target_id) else {
        return Err(RosterError::new(404, format!("no person {target_id}")));
    };
    if let Some(why) = hand_refusal(actor, &target) {
        return Err(RosterError::new(403, why));
    }
    let mut live: Vec<Invite> = file.live_invites(now).into_iter().cloned().collect();
    if live.iter().filter(|i| i.person == target_id).count() >= MOST_INVITES {
        return Err(RosterError::new(
            409,
            format!(
                "{MOST_INVITES} invites already wait for {}; drop them first",
                target.name
            ),
        ));
    }
    let code = mint_invite();
    let expires = now + life_ms;
    live.push(Invite {
        hash: invite_hash(&code),
        person: target_id.to_string(),
        created: now,
        expires,
        by: actor.id.clone(),
    });
    let mut next = file.clone();
    next.invites = live;
    Ok((next, MintedInvite { code, expires }))
}

/// Drop all live invites waiting for `target_id`.
pub fn drop_invites(
    file: &PeopleFile,
    actor: &Person,
    target_id: &str,
    now: i64,
) -> Result<(PeopleFile, usize), RosterError> {
    let Some(target) = file.person_by_id(target_id) else {
        return Err(RosterError::new(404, format!("no person {target_id}")));
    };
    // an invite of someone turned off is still an admin's to drop
    let on = Person {
        off: false,
        ..target
    };
    if let Some(why) = hand_refusal(actor, &on) {
        return Err(RosterError::new(403, why));
    }
    let live: Vec<Invite> = file.live_invites(now).into_iter().cloned().collect();
    let dropped = live.iter().filter(|i| i.person == target_id).count();
    let mut next = file.clone();
    next.invites = live.into_iter().filter(|i| i.person != target_id).collect();
    Ok((next, dropped))
}

/// Spend an invite code once: removes its hash (and any expired invites) and
/// returns the updated file with `(person_id, person_name)`.
pub fn redeem_invite(
    file: &PeopleFile,
    code: &str,
    now: i64,
) -> Option<(PeopleFile, String, String)> {
    let hash = invite_hash(code);
    let live = file.live_invites(now);
    let invite = live.iter().find(|i| i.hash == hash)?;
    let person = file.person_by_id(&invite.person).filter(|p| !p.off)?;
    let mut next = file.clone();
    next.invites = live
        .into_iter()
        .filter(|i| i.hash != hash)
        .cloned()
        .collect();
    Some((next, person.id, person.name))
}

/// Create or edit a team under `team_refusal`.
pub fn upsert_team(
    file: &PeopleFile,
    id: Option<&str>,
    raw_name: Option<&str>,
    folders: Option<&[String]>,
    now: i64,
) -> Result<(PeopleFile, Team), RosterError> {
    let old = match id {
        Some(id) => match file.teams.iter().find(|t| t.id == id) {
            Some(t) => Some(t),
            None => return Err(RosterError::new(404, format!("no team {id}"))),
        },
        None => None,
    };
    let cleaned_name = clean_name(raw_name.unwrap_or(""));
    let want_name = if !cleaned_name.is_empty() {
        cleaned_name
    } else {
        old.map(|t| t.name.clone()).unwrap_or_default()
    };
    let want_folders: Vec<String> = match folders {
        Some(f) => f.to_vec(),
        None => old.map(|t| t.folders.clone()).unwrap_or_default(),
    };
    if let Some(why) = team_refusal(file, &want_name, &want_folders, old.map(|t| t.id.as_str())) {
        return Err(RosterError::new(400, why));
    }
    let clean_folders: Vec<String> = dedup_strings(
        &want_folders
            .iter()
            .filter_map(|f| clean_folder(f))
            .collect::<Vec<_>>(),
    );
    let mut next = file.clone();
    if let Some(old) = old {
        let updated = Team {
            id: old.id.clone(),
            name: want_name,
            folders: clean_folders,
            created: old.created,
        };
        for t in &mut next.teams {
            if t.id == old.id {
                *t = updated.clone();
                break;
            }
        }
        Ok((next, updated))
    } else {
        let mut fresh = mint_team_id();
        while file.teams.iter().any(|t| t.id == fresh) {
            fresh = mint_team_id();
        }
        let created = Team {
            id: fresh,
            name: want_name,
            folders: clean_folders,
            created: now,
        };
        next.teams.push(created.clone());
        Ok((next, created))
    }
}

/// Remove a team and drop it from every person's `teams` list.
pub fn remove_team(file: &PeopleFile, id: &str) -> Result<PeopleFile, RosterError> {
    if !file.teams.iter().any(|t| t.id == id) {
        return Err(RosterError::new(404, format!("no team {id}")));
    }
    let mut next = file.clone();
    next.teams.retain(|t| t.id != id);
    for p in &mut next.people {
        p.teams.retain(|tid| tid != id);
    }
    Ok(next)
}

/// `<dir>/people.json`.
pub fn people_file_path(dir: &str) -> String {
    join(dir, "people.json")
}

/// Load `<dir>/people.json`. A missing file is the owner alone (`empty_people`).
pub fn load_people_file(dir: &str) -> io::Result<PeopleFile> {
    let path = people_file_path(dir);
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(empty_people()),
        Err(e) => return Err(e),
    };
    let parsed: Value =
        serde_json::from_str(&raw).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(parse_people(&parsed))
}

/// Write `<dir>/people.json` atomically at mode `0o600` inside a `0o700` dir,
/// with 2-space pretty JSON and a trailing newline, matching `src/server/people.ts`
/// byte for byte.
pub fn save_people_file(dir: &str, file: &PeopleFile) -> io::Result<()> {
    let mut dir_builder = fs::DirBuilder::new();
    dir_builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        dir_builder.mode(0o700);
    }
    dir_builder.create(dir)?;

    let target = people_file_path(dir);
    let suffix: String = random_bytes(4).iter().map(|b| format!("{b:02x}")).collect();
    let tmp = format!("{target}.tmp-{}-{suffix}", std::process::id());
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(file)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?
    );

    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let res = opts
        .open(&tmp)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .and_then(|()| {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
            }
            fs::rename(&tmp, Path::new(&target))
        });
    if let Err(err) = res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(id: &str, name: &str, role: Role) -> Person {
        Person {
            id: id.into(),
            name: name.into(),
            role,
            teams: Vec::new(),
            created: 1,
            color: None,
            off: false,
        }
    }

    fn roster(people: Vec<Person>, teams: Vec<Team>) -> PeopleFile {
        PeopleFile {
            owner: OwnerRecord {
                name: "Eric".into(),
                color: None,
            },
            people,
            teams,
            invites: Vec::new(),
        }
    }

    fn avery() -> Person {
        person("p-aaaaaaaa", "Avery", Role::Member)
    }

    fn emma() -> Person {
        person("p-bbbbbbbb", "Emma", Role::Admin)
    }

    fn guest() -> Person {
        person("p-cccccccc", "Guest", Role::Viewer)
    }

    /* ---------- existing canopy-core Value tests ---------- */

    #[test]
    fn a_person_is_found_by_id_or_by_name_without_case() {
        let f = json!({"owner": {"name": "Eric"}, "people": [{"id": "p-aaaaaaaa", "name": "Avery", "role": "member", "teams": [], "created": 1}], "teams": [], "invites": []});
        assert_eq!(find_person(&f, "avery").unwrap()["id"], "p-aaaaaaaa");
        assert_eq!(find_person(&f, "p-aaaaaaaa").unwrap()["name"], "Avery");
        assert_eq!(find_person(&f, "ERIC").unwrap()["id"], OWNER_ID);
        assert_eq!(find_person(&f, " owner ").unwrap()["name"], "Eric");
        assert!(find_person(&f, "nobody").is_none());
    }

    #[test]
    fn a_team_by_id_then_by_name() {
        let f =
            json!({"teams": [{"id": "t-aaaaaaaa", "name": "Rio", "folders": [], "created": 1}]});
        assert_eq!(find_team(&f, "rio").unwrap()["id"], "t-aaaaaaaa");
        assert_eq!(find_team(&f, "t-aaaaaaaa ").unwrap()["name"], "Rio");
        assert!(find_team(&f, "x").is_none());
    }

    #[test]
    fn the_roles_and_their_words() {
        assert!(is_role("viewer"));
        assert!(!is_role("boss"));
        assert_eq!(
            Role::Viewer.words(),
            "reads the board; starts and changes nothing"
        );
    }

    /* ---------- roles (people.test.ts) ---------- */

    #[test]
    fn a_caller_holds_what_its_kind_and_its_role_both_hold() {
        assert_eq!(
            rights_of("page", Role::Owner),
            ["read", "plan", "operate", "shell", "admin"]
        );
        assert_eq!(
            rights_of("page", Role::Member),
            ["read", "plan", "operate", "shell"]
        );
        assert_eq!(rights_of("page", Role::Viewer), ["read"]);
        assert_eq!(rights_of("cli", Role::Member), ["read", "plan", "operate"]);
        // a member's shell token is the shell's, capped by the member
        assert_eq!(
            rights_of("shell", Role::Member),
            ["read", "plan", "operate"]
        );
        assert_eq!(rights_of("shell", Role::Viewer), ["read"]);
        assert_eq!(rights_of("helper", Role::Member), ["helper"]);
        assert!(rights_of("helper", Role::Viewer).is_empty());
        assert!(rights_of("none", Role::Owner).is_empty());
    }

    #[test]
    fn open_is_everyones_whatever_the_role() {
        assert!(allows_as("none", Role::Viewer, "open"));
        assert!(!allows_as("page", Role::Viewer, "admin"));
    }

    #[test]
    fn nobody_hands_out_more_than_they_hold() {
        assert!(may_grant(Role::Owner, Role::Owner));
        assert!(!may_grant(Role::Admin, Role::Owner));
        assert!(may_grant(Role::Admin, Role::Admin));
        assert!(may_grant(Role::Admin, Role::Viewer));
        assert!(!may_grant(Role::Member, Role::Viewer));
        assert!(!may_grant(Role::Viewer, Role::Viewer));
    }

    /* ---------- ids, names and invites (people.test.ts) ---------- */

    #[test]
    fn ids_are_minted_in_their_shape() {
        let bytes = |n: usize| vec![33u8; n];
        assert_eq!(mint_person_id_with(bytes).unwrap(), "p-bbbbbbbb");
        assert_eq!(mint_team_id_with(bytes).unwrap(), "t-bbbbbbbb");
        assert_eq!(
            mint_invite_with(bytes).unwrap(),
            format!("cnv_{}", "b".repeat(24))
        );
        assert!(is_person_id(&mint_person_id()));
        assert!(is_person_id(OWNER_ID));
        assert!(!is_person_id("p-UPPER123"));
    }

    #[test]
    fn an_invite_is_read_as_typed() {
        let code = mint_invite();
        assert_eq!(
            invite_code(&format!("  {} ", code.to_uppercase())),
            Some(code)
        );
        assert_eq!(invite_code("cnv_short"), None);
        assert_eq!(invite_code(""), None);
    }

    #[test]
    fn an_invite_lasts_72_hours_unless_it_says_otherwise_within_an_hour_and_30_days() {
        assert_eq!(invite_life(None), Some(72 * 3_600_000));
        assert_eq!(invite_life(Some(&json!(1))), Some(3_600_000));
        assert_eq!(invite_life(Some(&json!(0.5))), None);
        assert_eq!(invite_life(Some(&json!(721))), None);
        assert_eq!(invite_life(Some(&json!("3"))), None);
    }

    #[test]
    fn a_name_is_one_line_cut_at_40() {
        assert_eq!(clean_name("  Avery\n Baruch  "), "Avery Baruch");
        assert_eq!(clean_name(&"x".repeat(60)).len(), 40);
        assert_eq!(clean_name("\u{0000}\t"), "");
    }

    #[test]
    fn initials_and_a_colour() {
        assert_eq!(initials("Avery Baruch"), "AB");
        assert_eq!(initials("emma"), "EM");
        assert_eq!(initials("  "), "?");
        assert_eq!(color_of("p-aaaaaaaa", Some(200)), 200);
        assert_eq!(color_of("p-aaaaaaaa", None) % 30, 0);
    }

    /* ---------- the file (people.test.ts) ---------- */

    #[test]
    fn nothing_is_the_owner_alone() {
        let f = parse_people(&Value::Null);
        assert_eq!(
            f.everyone(),
            vec![Person {
                id: "owner".into(),
                name: "owner".into(),
                role: Role::Owner,
                teams: vec![],
                created: 0,
                color: None,
                off: false,
            }]
        );
    }

    #[test]
    fn a_bad_record_is_dropped_never_the_file() {
        let f = parse_people(&json!({
            "owner": { "name": " Eric ", "color": 120 },
            "teams": [
                { "id": "t-aaaaaaaa", "name": "Rio", "folders": ["/srv/rio/", "relative", 3], "created": 5 },
                { "id": "nope", "name": "x" },
                { "id": "t-bbbbbbbb", "name": "rio" }
            ],
            "people": [
                { "id": "p-aaaaaaaa", "name": "Avery", "role": "member", "teams": ["t-aaaaaaaa", "t-zzzzzzzz"], "created": 9, "off": true },
                { "id": "p-bbbbbbbb", "name": "avery", "role": "viewer" },
                { "id": "p-cccccccc", "name": "Eric", "role": "viewer" },
                { "id": "p-dddddddd", "name": "Dana", "role": "boss" },
                { "id": "owner", "name": "Sneaky", "role": "owner" },
                "junk"
            ],
            "invites": [
                { "hash": "a".repeat(64), "person": "p-aaaaaaaa", "created": 1, "expires": 2, "by": "owner" },
                { "hash": "short", "person": "p-aaaaaaaa", "created": 1, "expires": 2 },
                { "hash": "b".repeat(64), "person": "p-gone1234", "created": 1, "expires": 2 }
            ]
        }));
        assert_eq!(
            f.owner,
            OwnerRecord {
                name: "Eric".into(),
                color: Some(120),
            }
        );
        assert_eq!(
            f.teams,
            vec![Team {
                id: "t-aaaaaaaa".into(),
                name: "Rio".into(),
                folders: vec!["/srv/rio".into()],
                created: 5,
            }]
        );
        assert_eq!(
            f.people,
            vec![Person {
                id: "p-aaaaaaaa".into(),
                name: "Avery".into(),
                role: Role::Member,
                teams: vec!["t-aaaaaaaa".into()],
                created: 9,
                color: None,
                off: true,
            }]
        );
        assert_eq!(f.invites.len(), 1);
    }

    #[test]
    fn a_session_with_no_person_is_the_owners_and_gone_or_off_is_nobodys() {
        let off_guest = Person {
            off: true,
            ..guest()
        };
        let f = roster(vec![avery(), off_guest], vec![]);
        assert_eq!(f.person_of(None), Some(f.owner_person()));
        assert_eq!(f.person_of(Some(&avery().id)).unwrap().name, "Avery");
        assert_eq!(f.person_of(Some(&guest().id)), None);
        assert_eq!(f.person_of(Some("p-gone1234")), None);
    }

    #[test]
    fn typed_person_is_found_by_id_or_by_name_without_case() {
        let f = roster(vec![avery()], vec![]);
        assert_eq!(f.find_person("avery").unwrap().id, avery().id);
        assert_eq!(f.find_person(&avery().id).unwrap().name, "Avery");
        assert_eq!(f.find_person("ERIC").unwrap().id, OWNER_ID);
        assert!(f.find_person("nobody").is_none());
    }

    /* ---------- the rules (people.test.ts) ---------- */

    fn rules_roster() -> PeopleFile {
        roster(
            vec![avery(), emma(), guest()],
            vec![Team {
                id: "t-aaaaaaaa".into(),
                name: "Rio".into(),
                folders: vec!["/srv/rio".into()],
                created: 1,
            }],
        )
    }

    #[test]
    fn adding_refusals() {
        let f = rules_roster();
        let owner = f.owner_person();
        let av = avery();
        let em = emma();
        assert_eq!(add_refusal(&f, &owner, "Dana", Role::Owner, &[]), None);
        assert_eq!(
            add_refusal(&f, &em, "Dana", Role::Admin, &["t-aaaaaaaa".into()]),
            None
        );
        assert_eq!(
            add_refusal(&f, &em, "Dana", Role::Owner, &[]).as_deref(),
            Some("only an owner makes an owner")
        );
        assert_eq!(
            add_refusal(&f, &av, "Dana", Role::Viewer, &[]).as_deref(),
            Some("adding a person takes the admin right")
        );
        assert_eq!(
            add_refusal(&f, &owner, "avery", Role::Viewer, &[]).as_deref(),
            Some("avery is someone here already")
        );
        assert_eq!(
            add_refusal(&f, &owner, "eric", Role::Viewer, &[]).as_deref(),
            Some("eric is someone here already")
        );
        assert_eq!(
            add_refusal(&f, &owner, "", Role::Viewer, &[]).as_deref(),
            Some("a person needs a name")
        );
        assert_eq!(
            add_refusal(&f, &owner, "Dana", Role::Viewer, &["t-zzzzzzzz".into()]).as_deref(),
            Some("no team t-zzzzzzzz")
        );
    }

    #[test]
    fn changing_refusals() {
        let f = rules_roster();
        let owner = f.owner_person();
        let av = avery();
        let em = emma();
        let gu = guest();
        assert_eq!(
            set_refusal(
                &f,
                &owner,
                &av,
                &PersonChange {
                    role: Some(Role::Admin),
                    ..Default::default()
                }
            ),
            None
        );
        assert_eq!(
            set_refusal(
                &f,
                &em,
                &av,
                &PersonChange {
                    role: Some(Role::Owner),
                    ..Default::default()
                }
            )
            .as_deref(),
            Some("only an owner makes an owner")
        );
        assert_eq!(
            set_refusal(
                &f,
                &em,
                &owner,
                &PersonChange {
                    name: Some("Boss".into()),
                    ..Default::default()
                }
            )
            .as_deref(),
            Some("only an owner changes Eric")
        );
        assert_eq!(
            set_refusal(
                &f,
                &owner,
                &owner,
                &PersonChange {
                    role: Some(Role::Viewer),
                    ..Default::default()
                }
            )
            .as_deref(),
            Some("the owner stays the owner")
        );
        assert_eq!(
            set_refusal(
                &f,
                &owner,
                &owner,
                &PersonChange {
                    off: Some(true),
                    ..Default::default()
                }
            )
            .as_deref(),
            Some("the owner cannot be turned off")
        );
        assert_eq!(
            set_refusal(
                &f,
                &owner,
                &owner,
                &PersonChange {
                    name: Some("Eric B".into()),
                    ..Default::default()
                }
            ),
            None
        );
        assert_eq!(
            set_refusal(
                &f,
                &em,
                &em,
                &PersonChange {
                    role: Some(Role::Viewer),
                    ..Default::default()
                }
            )
            .as_deref(),
            Some("someone else changes your role")
        );
        assert_eq!(
            set_refusal(
                &f,
                &em,
                &em,
                &PersonChange {
                    off: Some(true),
                    ..Default::default()
                }
            )
            .as_deref(),
            Some("sign out instead; someone else turns you off")
        );
        assert_eq!(
            set_refusal(
                &f,
                &owner,
                &av,
                &PersonChange {
                    name: Some("Emma".into()),
                    ..Default::default()
                }
            )
            .as_deref(),
            Some("Emma is someone here already")
        );
        assert_eq!(
            set_refusal(
                &f,
                &owner,
                &av,
                &PersonChange {
                    name: Some("AVERY".into()),
                    ..Default::default()
                }
            ),
            None
        );
        assert_eq!(
            set_refusal(
                &f,
                &owner,
                &av,
                &PersonChange {
                    color: Some(Some(400.0)),
                    ..Default::default()
                }
            )
            .as_deref(),
            Some("a colour is a hue from 0 to 359")
        );
        assert_eq!(
            set_refusal(
                &f,
                &owner,
                &av,
                &PersonChange {
                    color: Some(None),
                    ..Default::default()
                }
            ),
            None
        );
        assert_eq!(
            set_refusal(
                &f,
                &av,
                &gu,
                &PersonChange {
                    name: Some("G".into()),
                    ..Default::default()
                }
            )
            .as_deref(),
            Some("changing a person takes the admin right")
        );
    }

    #[test]
    fn removing_refusals() {
        let f = rules_roster();
        let owner = f.owner_person();
        let av = avery();
        let em = emma();
        let gu = guest();
        assert_eq!(remove_refusal(&owner, &av), None);
        assert_eq!(
            remove_refusal(&em, &owner).as_deref(),
            Some("the owner cannot be removed")
        );
        assert_eq!(
            remove_refusal(&em, &em).as_deref(),
            Some("sign out instead; someone else removes you")
        );
        assert_eq!(
            remove_refusal(&em, &person("p-dddddddd", "Co", Role::Owner)).as_deref(),
            Some("only an owner removes Co")
        );
        assert_eq!(
            remove_refusal(&av, &gu).as_deref(),
            Some("removing a person takes the admin right")
        );
    }

    #[test]
    fn handing_a_sign_in_out() {
        let f = rules_roster();
        let owner = f.owner_person();
        let av = avery();
        let em = emma();
        let off_guest = Person {
            off: true,
            ..guest()
        };
        assert_eq!(hand_refusal(&owner, &owner), None);
        assert_eq!(hand_refusal(&em, &em), None);
        assert_eq!(hand_refusal(&em, &av), None);
        assert_eq!(
            hand_refusal(&em, &owner).as_deref(),
            Some("only an owner signs Eric in")
        );
        assert_eq!(
            hand_refusal(&av, &av).as_deref(),
            Some("handing out a sign-in takes the admin right")
        );
        assert_eq!(
            hand_refusal(&owner, &off_guest).as_deref(),
            Some("Guest is turned off")
        );
    }

    #[test]
    fn a_team_needs_a_name_of_its_own_and_absolute_folders() {
        let f = rules_roster();
        assert_eq!(
            team_refusal(
                &f,
                "Family",
                &["/home/x".into(), "ssh://mini/srv".into()],
                None
            ),
            None
        );
        assert_eq!(
            team_refusal(&f, "rio", &[], None).as_deref(),
            Some("there is a team rio already")
        );
        assert_eq!(team_refusal(&f, "rio", &[], Some("t-aaaaaaaa")), None);
        assert_eq!(
            team_refusal(&f, "", &[], None).as_deref(),
            Some("a team needs a name")
        );
        assert_eq!(
            team_refusal(&f, "X", &["dev/x".into()], None).as_deref(),
            Some("dev/x is not an absolute path on this backend")
        );
    }

    /* ---------- a team's scope (people.test.ts) ---------- */

    fn scope_teams() -> Vec<Team> {
        vec![
            Team {
                id: "t-aaaaaaaa".into(),
                name: "Rio".into(),
                folders: vec!["/srv/rio".into(), "/srv/clms".into()],
                created: 1,
            },
            Team {
                id: "t-bbbbbbbb".into(),
                name: "Empty".into(),
                folders: vec![],
                created: 1,
            },
        ]
    }

    #[test]
    fn a_folder_is_kept_without_its_trailing_slash() {
        assert_eq!(clean_folder("/srv/rio//").as_deref(), Some("/srv/rio"));
        assert_eq!(clean_folder("/").as_deref(), Some("/"));
        assert_eq!(
            clean_folder("ssh://mini/srv/x/").as_deref(),
            Some("ssh://mini/srv/x")
        );
        assert_eq!(clean_folder("srv"), None);
    }

    #[test]
    fn under_is_the_folder_or_below_it_never_a_sibling_with_its_prefix() {
        assert!(under("/srv/rio", "/srv/rio"));
        assert!(under("/srv/rio/app", "/srv/rio"));
        assert!(!under("/srv/rio-old", "/srv/rio"));
        assert!(under("/anything", "/"));
    }

    #[test]
    fn a_person_on_no_team_has_no_focus_and_no_focus_holds_every_repo() {
        let f = roster(vec![], scope_teams());
        assert!(focus_of(&f.teams, &f.owner_person().teams).is_empty());
        assert!(focus_of(&f.teams, &avery().teams).is_empty());
        assert!(in_focus(&[], "/anywhere"));
    }

    #[test]
    fn a_persons_focus_is_their_teams_folders_whatever_their_role() {
        let f = roster(vec![], scope_teams());
        let focus = focus_of(&f.teams, &["t-aaaaaaaa".into()]);
        assert_eq!(focus, ["/srv/rio", "/srv/clms"]);
        assert!(in_focus(&focus, "/srv/clms/web"));
        assert!(!in_focus(&focus, "/srv/other"));
        assert_eq!(focus_of(&f.teams, &["t-aaaaaaaa".into()]), focus);
    }

    #[test]
    fn a_team_that_names_no_folder_narrows_nothing() {
        let f = roster(vec![], scope_teams());
        let focus = focus_of(&f.teams, &["t-bbbbbbbb".into()]);
        assert!(focus.is_empty());
        assert!(in_focus(&focus, "/srv/rio"));
    }

    #[test]
    fn a_person_renames_and_recolours_themselves_never_into_anothers_name() {
        let r = roster(vec![avery(), emma()], vec![]);
        let av = avery();
        assert_eq!(me_refusal(&r, &av, Some("Ari"), None), None);
        assert!(me_refusal(&r, &av, Some("emma"), None).is_some());
        assert!(me_refusal(&r, &av, Some(""), None).is_some());
        assert_eq!(me_refusal(&r, &av, None, Some(Some(200.0))), None);
        assert!(me_refusal(&r, &av, None, Some(Some(400.0))).is_some());
        assert_eq!(me_refusal(&r, &av, None, Some(None)), None);
    }

    /* ---------- activity and places (people.test.ts) ---------- */

    #[test]
    fn only_the_writes_with_words_are_logged() {
        assert_eq!(activity_words("POST", "/api/repos/push"), Some("pushed"));
        assert_eq!(activity_words("GET", "/api/repos/push"), None);
        assert_eq!(activity_words("POST", "/api/presence/beat"), None);
    }

    #[test]
    fn a_line_is_read_back_or_dropped() {
        assert_eq!(
            parse_activity(&json!({
                "at": 5, "person": "owner", "kind": "page", "what": "pushed", "repo": "clms"
            })),
            Some(ActivityLine {
                at: 5,
                person: "owner".into(),
                kind: "page".into(),
                what: "pushed".into(),
                repo: Some("clms".into()),
                repo_id: None,
            })
        );
        assert_eq!(
            parse_activity(
                &json!({ "at": 5, "person": "owner", "kind": "robot", "what": "pushed" })
            ),
            None
        );
        assert_eq!(parse_activity(&json!("x")), None);
    }

    #[test]
    fn a_place_is_at_most_twelve_repo_ids_each_once() {
        assert_eq!(
            parse_places(&json!(["a", "b", "a"])),
            Some(vec!["a".into(), "b".into()])
        );
        let twenty: Vec<String> = (0..20).map(|i| format!("r{i}")).collect();
        assert_eq!(parse_places(&json!(twenty)).unwrap().len(), 12);
        assert_eq!(parse_places(&json!(["a", 3])), None);
        assert_eq!(parse_places(&json!("a")), None);
    }

    /* ---------- roster writes, invites, teams & atomic persistence ---------- */

    #[test]
    fn roster_lifecycle_add_set_me_invite_redeem_team_remove() {
        let mut f = empty_people();
        let owner = f.owner_person();

        // create a team
        let (f2, rio) = upsert_team(
            &f,
            None,
            Some("Rio"),
            Some(&["/srv/rio/".into(), "/srv/rio".into()]),
            10,
        )
        .unwrap();
        assert!(is_team_id(&rio.id));
        assert_eq!(rio.folders, ["/srv/rio"]);
        f = f2;

        // add a member with an invite
        let (f2, added) = add_person(
            &f,
            &owner,
            "Avery",
            Role::Member,
            std::slice::from_ref(&rio.id),
            100,
            Some(HOUR_MS),
        )
        .unwrap();
        assert!(is_person_id(&added.person.id));
        let inv = added.invite.unwrap();
        assert_eq!(inv.expires, 100 + HOUR_MS);
        f = f2;

        // redeem the invite once, second attempt fails
        let (f2, pid, pname) = redeem_invite(&f, &inv.code, 150).unwrap();
        assert_eq!(
            (pid.as_str(), pname.as_str()),
            (added.person.id.as_str(), "Avery")
        );
        assert!(redeem_invite(&f2, &inv.code, 150).is_none());
        f = f2;

        // create invites up to MOST_INVITES, then 409
        for i in 0..MOST_INVITES {
            let (f2, _) =
                create_invite(&f, &owner, &added.person.id, 200 + i as i64, HOUR_MS).unwrap();
            f = f2;
        }
        let err = create_invite(&f, &owner, &added.person.id, 250, HOUR_MS).unwrap_err();
        assert_eq!(err.status, 409);

        // turn off then drop invites (still allowed for admin/owner)
        let (f2, turned_off) = set_person(
            &f,
            &owner,
            &added.person.id,
            &PersonChange {
                off: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(turned_off.off);
        let (f2, dropped) = drop_invites(&f2, &owner, &added.person.id, 260).unwrap();
        assert_eq!(dropped, MOST_INVITES);
        f = f2;

        // owner updates self
        let (f2, me) = set_me(&f, OWNER_ID, Some("Eric"), Some(Some(120.0))).unwrap();
        assert_eq!(me.name, "Eric");
        assert_eq!(me.color, Some(120));
        f = f2;

        // remove team strips it from people
        let f2 = remove_team(&f, &rio.id).unwrap();
        assert!(f2.teams.is_empty());
        assert!(f2.people[0].teams.is_empty());

        // remove person
        let f3 = remove_person(&f2, &owner, &added.person.id).unwrap();
        assert!(f3.people.is_empty());
    }

    #[test]
    fn people_json_persists_atomically_with_mode_0600_and_roundtrips_byte_for_byte() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = join(&tmp.path().to_string_lossy(), "nested-cfg");
        // missing file loads as owner alone
        assert_eq!(load_people_file(&dir).unwrap(), empty_people());

        let file = PeopleFile {
            owner: OwnerRecord {
                name: "Eric".into(),
                color: Some(120),
            },
            people: vec![Person {
                id: "p-aaaaaaaa".into(),
                name: "Avery".into(),
                role: Role::Member,
                teams: vec!["t-aaaaaaaa".into()],
                created: 9,
                color: Some(210),
                off: false,
            }],
            teams: vec![Team {
                id: "t-aaaaaaaa".into(),
                name: "Rio".into(),
                folders: vec!["/srv/rio".into()],
                created: 5,
            }],
            invites: vec![Invite {
                hash: "a".repeat(64),
                person: "p-aaaaaaaa".into(),
                created: 10,
                expires: 1000,
                by: OWNER_ID.into(),
            }],
        };

        save_people_file(&dir, &file).unwrap();
        let path = people_file_path(&dir);
        let raw = fs::read_to_string(&path).unwrap();
        assert!(raw.ends_with('\n'));
        // exact TS JSON.stringify(next, null, 2) + "\n" shape, no "off" when false
        assert!(!raw.contains("\"off\""));
        assert_eq!(load_people_file(&dir).unwrap(), file);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let file_mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(file_mode, 0o600);
            let dir_mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(dir_mode, 0o700);
        }

        // no temp files left behind
        assert!(
            fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .all(|e| !e.file_name().to_string_lossy().contains(".tmp-"))
        );
    }
}
