//! The pure half of Library synchronization (`src/core/libsync.ts`).
//!
//! Library files are deliberately treated as JSON rather than as Rust structs:
//! the adapter owns their shape, and the sync protocol shares only selected
//! entries.  This module therefore contains no filesystem or network code.  It
//! flattens the selected entries, stamps changes, and merges a peer's stamped
//! document.  The server-side synchronization hub supplies I/O around it.

use indexmap::IndexMap;
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map as JsonMap, Value};
use std::cmp::Ordering;
use std::collections::HashSet;

/// JSON values as they are read from a Library file.
pub type Json = Value;
/// Shared values keyed by their sync key. `serde_json`'s preserve-order map
/// is used so non-index keys retain JavaScript's insertion order.
pub type Entries = IndexMap<String, Json>;

/// The five files participating in Library synchronization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum LibFile {
    Categories,
    References,
    Tags,
    Relations,
    Health,
}

impl LibFile {
    pub const ALL: [Self; 5] = [
        Self::Categories,
        Self::References,
        Self::Tags,
        Self::Relations,
        Self::Health,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Categories => "categories.json",
            Self::References => "references.json",
            Self::Tags => "tags.json",
            Self::Relations => "relations.json",
            Self::Health => "health.json",
        }
    }
}

/// The file names in the same order as `LIB_FILES` in the TypeScript module.
pub const LIB_FILE_NAMES: [&str; 5] = [
    "categories.json",
    "references.json",
    "tags.json",
    "relations.json",
    "health.json",
];

/// Parsed Library files. `None` means the file is missing (or was not part of
/// a read); `Some(Value::Null)` is a present file containing JSON null.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LibFiles {
    pub categories: Option<Json>,
    pub references: Option<Json>,
    pub tags: Option<Json>,
    pub relations: Option<Json>,
    pub health: Option<Json>,
}

impl LibFiles {
    pub fn get(&self, file: LibFile) -> Option<&Json> {
        match file {
            LibFile::Categories => self.categories.as_ref(),
            LibFile::References => self.references.as_ref(),
            LibFile::Tags => self.tags.as_ref(),
            LibFile::Relations => self.relations.as_ref(),
            LibFile::Health => self.health.as_ref(),
        }
    }

    pub fn insert(&mut self, file: LibFile, value: Json) {
        match file {
            LibFile::Categories => self.categories = Some(value),
            LibFile::References => self.references = Some(value),
            LibFile::Tags => self.tags = Some(value),
            LibFile::Relations => self.relations = Some(value),
            LibFile::Health => self.health = Some(value),
        }
    }

    /// Present files in `LIB_FILES` order.
    pub fn present(&self) -> impl Iterator<Item = (LibFile, &Json)> {
        LibFile::ALL
            .into_iter()
            .filter_map(|file| self.get(file).map(|value| (file, value)))
    }
}

/// `LibrarySyncMode` from `src/core/types.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LibrarySyncMode {
    Off,
    Dry,
    On,
}

pub const LIBRARY_SYNC_MODES: [LibrarySyncMode; 3] = [
    LibrarySyncMode::Off,
    LibrarySyncMode::Dry,
    LibrarySyncMode::On,
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stamp {
    pub at: f64,
    pub by: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Held {
    pub h: String,
    pub at: f64,
    pub by: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JoinHow {
    Seed,
    Adopt,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Joined {
    pub how: JoinHow,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub at: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncState {
    pub v: u8,
    pub joined: Joined,
    #[serde(serialize_with = "serialize_js_index_map")]
    pub entries: IndexMap<String, Held>,
    #[serde(serialize_with = "serialize_js_index_map")]
    pub tombs: IndexMap<String, Stamp>,
}

/// One entry in the ready sync document. Its field order is the order of the
/// TypeScript object literal (`v`, `at`, `by`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DocEntry {
    pub v: Json,
    pub at: f64,
    pub by: String,
}

pub type DocEntries = IndexMap<String, DocEntry>;
pub type Tombs = IndexMap<String, Stamp>;

/// The answer a backend gives to `/api/library/sync`.
#[derive(Debug, Clone, PartialEq)]
pub enum SyncDoc {
    NotReady {
        backend: String,
    },
    Ready {
        backend: String,
        entries: DocEntries,
        tombs: Tombs,
    },
}

impl SyncDoc {
    pub fn backend(&self) -> &str {
        match self {
            Self::NotReady { backend } | Self::Ready { backend, .. } => backend,
        }
    }

    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }
}

impl Serialize for SyncDoc {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::NotReady { backend } => {
                let mut map = serializer.serialize_map(Some(2))?;
                map.serialize_entry("backend", backend)?;
                map.serialize_entry("ready", &false)?;
                map.end()
            }
            Self::Ready {
                backend,
                entries,
                tombs,
            } => {
                let mut map = serializer.serialize_map(Some(4))?;
                map.serialize_entry("backend", backend)?;
                map.serialize_entry("ready", &true)?;
                map.serialize_entry("entries", &JsIndexMap(entries))?;
                map.serialize_entry("tombs", &JsIndexMap(tombs))?;
                map.end()
            }
        }
    }
}

struct JsIndexMap<'a, V>(&'a IndexMap<String, V>);

impl<V: Serialize> Serialize for JsIndexMap<'_, V> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serialize_js_index_map(self.0, serializer)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryPeerStatus {
    pub name: String,
    pub url: Option<String>,
    pub at: Option<f64>,
    pub ok: Option<f64>,
    pub away: Option<String>,
    pub held: Option<String>,
    pub taken: usize,
    pub deleted: usize,
    pub kept: Vec<String>,
    pub dry: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibrarySyncStatus {
    pub mode: LibrarySyncMode,
    #[serde(rename = "self")]
    pub self_name: Option<String>,
    pub joined: Option<Joined>,
    pub peers: Vec<LibraryPeerStatus>,
    pub error: Option<String>,
}

const DICTS: [(&str, &str); 4] = [
    ("cat", "categories"),
    ("ovr", "overrides"),
    ("link", "links"),
    ("note", "notes"),
];
const SETS: [(&str, &str); 4] = [
    ("arch", "archived"),
    ("fav", "favorites"),
    ("pin", "pinned"),
    ("ign", "ignore"),
];
const SHARED_SETTINGS: [&str; 3] = ["stale_days", "github_login", "dev_port_base"];

/// `fileOf(key)`: which Library file owns a shared key.
pub fn file_of(key: &str) -> Option<LibFile> {
    let (prefix, _) = key.split_once(':')?;
    if prefix.is_empty() {
        return None;
    }
    if DICTS.iter().any(|(p, _)| *p == prefix)
        || SETS.iter().any(|(p, _)| *p == prefix)
        || prefix == "set"
    {
        Some(LibFile::Categories)
    } else if prefix == "ref" {
        Some(LibFile::References)
    } else if prefix == "tag" {
        Some(LibFile::Tags)
    } else if prefix == "rel" {
        Some(LibFile::Relations)
    } else if prefix == "health" {
        Some(LibFile::Health)
    } else {
        None
    }
}

/// JavaScript's own-property key order: array-index keys numerically first,
/// then all other keys in insertion order. JSON object maps retain insertion
/// order because this crate enables serde_json's `preserve_order` feature.
fn js_key_order<V>(map: &IndexMap<String, V>) -> Vec<&String> {
    crate::js::key_order(map.keys())
}

fn js_entries<V>(map: &IndexMap<String, V>) -> impl Iterator<Item = (&String, &V)> {
    js_key_order(map).into_iter().map(|key| (key, &map[key]))
}

fn json_key_order(map: &JsonMap<String, Json>) -> Vec<&String> {
    crate::js::key_order(map.keys())
}

fn json_entries(map: &JsonMap<String, Json>) -> impl Iterator<Item = (&String, &Json)> {
    json_key_order(map).into_iter().map(|key| (key, &map[key]))
}

fn json_order_map(map: JsonMap<String, Json>) -> JsonMap<String, Json> {
    let keys = json_key_order(&map);
    let mut out = JsonMap::new();
    for key in keys {
        if let Some(value) = map.get(key) {
            out.insert(key.clone(), value.clone());
        }
    }
    out
}

fn serialize_js_index_map<S, V>(map: &IndexMap<String, V>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
    V: Serialize,
{
    let mut out = serializer.serialize_map(Some(map.len()))?;
    for key in crate::js::key_order(map.keys()) {
        out.serialize_entry(key, map.get(key).expect("key came from this map"))?;
    }
    out.end()
}

fn is_object(value: Option<&Json>) -> Option<&JsonMap<String, Json>> {
    value.and_then(Json::as_object)
}

fn strings(value: Option<&Json>) -> Vec<String> {
    value
        .and_then(Json::as_array)
        .into_iter()
        .flat_map(|items| items.iter())
        .filter_map(Json::as_str)
        .map(String::from)
        .collect()
}

/// JSON with every object's keys sorted using JavaScript's UTF-16 string
/// ordering, so a reordered value hashes the same way as in Bun.
pub fn canonical(value: &Json) -> String {
    match value {
        Json::Null | Json::Bool(_) | Json::String(_) => crate::js::stringify(value),
        Json::Number(number) => number
            .as_f64()
            .map(crate::js::number_string)
            .unwrap_or_else(|| crate::js::stringify(value)),
        Json::Array(items) => format!(
            "[{}]",
            items.iter().map(canonical).collect::<Vec<_>>().join(",")
        ),
        Json::Object(object) => {
            let mut keys: Vec<&String> = object.keys().collect();
            keys.sort_by(|a, b| crate::pathx::js_cmp(a, b));
            let body = keys
                .into_iter()
                .map(|key| {
                    format!(
                        "{}:{}",
                        crate::js::stringify(&Json::String(key.clone())),
                        canonical(&object[key])
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            format!("{{{body}}}")
        }
    }
}

/// The first 16 hexadecimal characters of the canonical value's SHA-256.
pub fn hash_of(value: &Json) -> String {
    crate::spec::sha256(&canonical(value))[..16].to_string()
}

fn rel_key(a: &str, b: &str) -> String {
    format!("rel:{a}|{b}")
}

/// The relation file's pairs, normalized as `save_relations` keeps them.
fn pairs_of(value: Option<&Json>) -> Vec<[String; 2]> {
    let raw = value.and_then(|v| v.as_object().and_then(|o| o.get("pairs")).or(Some(v)));
    let Some(raw) = raw.and_then(Json::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for pair in raw {
        let Some(pair) = pair.as_array() else {
            continue;
        };
        if pair.len() != 2 {
            continue;
        }
        let (Some(a), Some(b)) = (pair[0].as_str(), pair[1].as_str()) else {
            continue;
        };
        let (a, b) = if crate::pathx::js_cmp(a, b) == Ordering::Greater {
            (b, a)
        } else {
            (a, b)
        };
        if a != b {
            out.push([a.to_string(), b.to_string()]);
        }
    }
    out
}

fn set_entry(out: &mut Entries, key: String, value: Json) {
    out.insert(key, value);
}

/// The shared entries in the files given. A missing file contributes none.
pub fn flatten(files: &LibFiles) -> Entries {
    let mut out = Entries::new();
    if let Some(cfg) = is_object(files.categories.as_ref()) {
        for (prefix, section) in DICTS {
            if let Some(dict) = cfg.get(section).and_then(Json::as_object) {
                for (key, value) in json_entries(dict) {
                    set_entry(&mut out, format!("{prefix}:{key}"), value.clone());
                }
            }
        }
        for (prefix, section) in SETS {
            for value in strings(cfg.get(section)) {
                set_entry(&mut out, format!("{prefix}:{value}"), Json::Bool(true));
            }
        }
        for setting in SHARED_SETTINGS {
            if let Some(value) = cfg.get(setting) {
                set_entry(&mut out, format!("set:{setting}"), value.clone());
            }
        }
    }
    if let Some(references) = files.references.as_ref().and_then(Json::as_array) {
        for reference in references {
            let Some(object) = reference.as_object() else {
                continue;
            };
            let Some(id) = object.get("id").and_then(Json::as_str) else {
                continue;
            };
            let key = format!("ref:{id}");
            if !out.contains_key(&key) {
                set_entry(&mut out, key, reference.clone());
            }
        }
    }
    if let Some(tags) = files.tags.as_ref().and_then(Json::as_object) {
        for (key, value) in json_entries(tags) {
            set_entry(&mut out, format!("tag:{key}"), value.clone());
        }
    }
    if files.relations.is_some() {
        for [a, b] in pairs_of(files.relations.as_ref()) {
            set_entry(
                &mut out,
                rel_key(&a, &b),
                Json::Array(vec![a.into(), b.into()]),
            );
        }
    }
    if let Some(health) = files.health.as_ref().and_then(Json::as_object) {
        for (key, value) in json_entries(health) {
            set_entry(&mut out, format!("health:{key}"), value.clone());
        }
    }
    out
}

/// Entries under one prefix, with the names sorted as JavaScript's
/// `Object.keys(entries).filter(...).sort()` does.
fn under(entries: &Entries, prefix: &str) -> Vec<(String, Json)> {
    let wanted = format!("{prefix}:");
    let mut out: Vec<(String, Json)> = js_entries(entries)
        .filter_map(|(key, value)| {
            key.strip_prefix(&wanted)
                .map(|name| (name.to_string(), value.clone()))
        })
        .collect();
    out.sort_by(|(a, _), (b, _)| crate::pathx::js_cmp(a, b));
    out
}

/// A dictionary rebuilt from entries: the base's surviving order first, then
/// new names in sorted order.
fn dict_from(base: Option<&Json>, items: &[(String, Json)]) -> JsonMap<String, Json> {
    let mut out = JsonMap::new();
    let have: JsonMap<String, Json> = items.iter().cloned().collect();
    if let Some(base) = base.and_then(Json::as_object) {
        for key in json_key_order(base) {
            if let Some(value) = have.get(key) {
                out.insert(key.clone(), value.clone());
            }
        }
    }
    for (key, value) in items {
        if !out.contains_key(key) {
            out.insert(key.clone(), value.clone());
        }
    }
    json_order_map(out)
}

/// A list-as-set rebuilt in the same order as the TypeScript helper.
fn set_from(base: Option<&Json>, items: &[(String, Json)]) -> Vec<Json> {
    let names: HashSet<&str> = items.iter().map(|(key, _)| key.as_str()).collect();
    let mut out = Vec::new();
    if let Some(base) = base.and_then(Json::as_array) {
        let mut seen = HashSet::new();
        for value in base {
            let Some(name) = value.as_str() else {
                continue;
            };
            if names.contains(name) && seen.insert(name) {
                out.push(Json::String(name.to_string()));
            }
        }
    }
    for (name, _) in items {
        if !out.iter().any(|value| value.as_str() == Some(name)) {
            out.push(Json::String(name.clone()));
        }
    }
    out
}

/// Files rebuilt from `entries` on top of `base`. Only files that differ from
/// `base` are returned; categories are never created when missing.
pub fn unflatten(entries: &Entries, base: &LibFiles) -> LibFiles {
    let mut out = LibFiles::default();
    let changed = |file: LibFile, next: Json, empty: bool, out: &mut LibFiles| {
        let was = base.get(file);
        if (was.is_none() && !empty) || was.is_some_and(|was| canonical(was) != canonical(&next)) {
            out.insert(file, next);
        }
    };

    let cfg_base = is_object(base.categories.as_ref());
    let mut cfg = cfg_base.cloned().unwrap_or_default();
    for (prefix, section) in DICTS {
        let items = under(entries, prefix);
        if !items.is_empty() || cfg_base.is_some_and(|object| object.contains_key(section)) {
            cfg.insert(
                section.to_string(),
                Json::Object(dict_from(
                    cfg_base.and_then(|object| object.get(section)),
                    &items,
                )),
            );
        }
    }
    for (prefix, section) in SETS {
        let items = under(entries, prefix);
        if !items.is_empty() || cfg_base.is_some_and(|object| object.contains_key(section)) {
            cfg.insert(
                section.to_string(),
                Json::Array(set_from(
                    cfg_base.and_then(|object| object.get(section)),
                    &items,
                )),
            );
        }
    }
    for setting in SHARED_SETTINGS {
        let key = format!("set:{setting}");
        if let Some(value) = entries.get(&key) {
            cfg.insert(setting.to_string(), value.clone());
        } else {
            cfg.remove(setting);
        }
    }
    if base.categories.is_some() {
        changed(
            LibFile::Categories,
            Json::Object(json_order_map(cfg)),
            false,
            &mut out,
        );
    }

    let reference_items = under(entries, "ref");
    let reference_map: JsonMap<String, Json> = reference_items.iter().cloned().collect();
    let mut references = Vec::new();
    let mut seen = HashSet::new();
    if let Some(base_references) = base.references.as_ref().and_then(Json::as_array) {
        for reference in base_references {
            let Some(object) = reference.as_object() else {
                references.push(reference.clone());
                continue;
            };
            let Some(id) = object.get("id").and_then(Json::as_str) else {
                references.push(reference.clone());
                continue;
            };
            if seen.contains(id) || !reference_map.contains_key(id) {
                continue;
            }
            seen.insert(id.to_string());
            references.push(reference_map.get(id).cloned().unwrap_or(Value::Null));
        }
    }
    for (id, value) in &reference_items {
        if !seen.contains(id) {
            references.push(value.clone());
        }
    }
    changed(
        LibFile::References,
        Json::Array(references),
        reference_map.is_empty(),
        &mut out,
    );

    let tag_items = under(entries, "tag");
    changed(
        LibFile::Tags,
        Json::Object(dict_from(base.tags.as_ref(), &tag_items)),
        tag_items.is_empty(),
        &mut out,
    );

    let mut pairs: Vec<[String; 2]> = under(entries, "rel")
        .into_iter()
        .filter_map(|(_, value)| {
            let pair = value.as_array()?;
            if pair.len() != 2 {
                return None;
            }
            let (a, b) = (pair[0].as_str()?, pair[1].as_str()?);
            let (a, b) = if crate::pathx::js_cmp(a, b) == Ordering::Greater {
                (b, a)
            } else {
                (a, b)
            };
            Some([a.to_string(), b.to_string()])
        })
        .collect();
    pairs.sort_by(|a, b| {
        crate::pathx::js_cmp(&a[0], &b[0]).then_with(|| crate::pathx::js_cmp(&a[1], &b[1]))
    });
    let pair_values: Vec<Json> = pairs
        .into_iter()
        .map(|[a, b]| Json::Array(vec![a.into(), b.into()]))
        .collect();
    changed(
        LibFile::Relations,
        serde_json::json!({ "pairs": pair_values }),
        pair_values.is_empty(),
        &mut out,
    );

    let health_items = under(entries, "health");
    changed(
        LibFile::Health,
        Json::Object(dict_from(base.health.as_ref(), &health_items)),
        health_items.is_empty(),
        &mut out,
    );
    out
}

/// Stamp every change in `current` since `prev`, limited to the files in
/// `scope`. A change's timestamp is strictly after the stamp it replaces.
pub fn stamp_pass(
    prev: &SyncState,
    current: &Entries,
    scope: &[LibFile],
    now: f64,
    self_name: &str,
) -> StampPassResult {
    let mut entries = prev.entries.clone();
    let mut tombs = prev.tombs.clone();
    let mut changed = Vec::new();
    let in_scope = |file| scope.contains(&file);
    let after = |key: &str, entries: &IndexMap<String, Held>, tombs: &IndexMap<String, Stamp>| {
        let old = entries
            .get(key)
            .map(|stamp| stamp.at)
            .or_else(|| tombs.get(key).map(|stamp| stamp.at))
            .unwrap_or(-1.0);
        now.max(old + 1.0)
    };
    for (key, value) in js_entries(current) {
        let Some(file) = file_of(key) else {
            continue;
        };
        if !in_scope(file) {
            continue;
        }
        let hash = hash_of(value);
        if entries.get(key).is_some_and(|held| held.h == hash) {
            continue;
        }
        let at = after(key, &entries, &tombs);
        entries.insert(
            key.clone(),
            Held {
                h: hash,
                at,
                by: self_name.to_string(),
            },
        );
        tombs.shift_remove(key);
        changed.push(key.clone());
    }
    for key in js_key_order(&prev.entries) {
        let Some(file) = file_of(key) else {
            continue;
        };
        if !in_scope(file) || current.contains_key(key) {
            continue;
        }
        let at = after(key, &entries, &tombs);
        tombs.insert(
            key.clone(),
            Stamp {
                at,
                by: self_name.to_string(),
            },
        );
        entries.shift_remove(key);
        changed.push(key.clone());
    }
    StampPassResult {
        state: SyncState {
            v: prev.v,
            joined: prev.joined.clone(),
            entries,
            tombs,
        },
        changed,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StampPassResult {
    pub state: SyncState,
    pub changed: Vec<String>,
}

/// A first stamp for `--seed`: each entry uses its file's modification time.
pub fn seed_state(
    current: &Entries,
    mtimes: &[(LibFile, f64)],
    self_name: &str,
    now: f64,
) -> SyncState {
    let mut entries = IndexMap::new();
    for (key, value) in js_entries(current) {
        let Some(file) = file_of(key) else {
            continue;
        };
        let at = mtimes
            .iter()
            .find(|(candidate, _)| *candidate == file)
            .map_or(now, |(_, mtime)| mtime.floor());
        entries.insert(
            key.clone(),
            Held {
                h: hash_of(value),
                at,
                by: self_name.to_string(),
            },
        );
    }
    SyncState {
        v: 1,
        joined: Joined {
            how: JoinHow::Seed,
            from: None,
            at: now,
        },
        entries,
        tombs: IndexMap::new(),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AdoptResult {
    pub values: Entries,
    pub state: SyncState,
}

/// `--adopt`: take another backend's complete ready document and stamps.
pub fn adopt_doc(doc: &SyncDoc, now: f64) -> Option<AdoptResult> {
    let SyncDoc::Ready {
        backend,
        entries: theirs,
        tombs: their_tombs,
    } = doc
    else {
        return None;
    };
    let mut values = Entries::new();
    let mut entries = IndexMap::new();
    for (key, entry) in js_entries(theirs) {
        if file_of(key).is_none() {
            continue;
        }
        values.insert(key.clone(), entry.v.clone());
        entries.insert(
            key.clone(),
            Held {
                h: hash_of(&entry.v),
                at: entry.at,
                by: entry.by.clone(),
            },
        );
    }
    let mut tombs = IndexMap::new();
    for (key, tomb) in js_entries(their_tombs) {
        if file_of(key).is_some() && !entries.contains_key(key) {
            tombs.insert(key.clone(), tomb.clone());
        }
    }
    Some(AdoptResult {
        values,
        state: SyncState {
            v: 1,
            joined: Joined {
                how: JoinHow::Adopt,
                from: Some(backend.clone()),
                at: now,
            },
            entries,
            tombs,
        },
    })
}

/// The ready document this backend answers peers with.
pub fn doc_of(backend: &str, state: &SyncState, values: &Entries) -> SyncDoc {
    let mut entries = DocEntries::new();
    for (key, value) in js_entries(values) {
        let Some(stamp) = state.entries.get(key) else {
            continue;
        };
        entries.insert(
            key.clone(),
            DocEntry {
                v: value.clone(),
                at: stamp.at,
                by: stamp.by.clone(),
            },
        );
    }
    SyncDoc::Ready {
        backend: backend.to_string(),
        entries,
        tombs: state.tombs.clone(),
    }
}

/// Whether stamp `a` beats `b`: later wins, and a tie goes to the greater
/// backend name under JavaScript's string comparison.
pub fn newer(a: &Stamp, b: Option<&Stamp>) -> bool {
    b.is_none_or(|b| {
        a.at > b.at || (a.at == b.at && crate::pathx::js_cmp(&a.by, &b.by) == Ordering::Greater)
    })
}

pub const MASS_DELETE: usize = 20;

/// Whether `deleted` deletions out of `total` entries are a mass deletion.
pub fn mass_deletion(deleted: usize, total: usize) -> bool {
    deleted > MASS_DELETE || (deleted >= 5 && deleted.saturating_mul(5) > total)
}

/// Options for a merge. The callback is called with the category name without
/// its `cat:` prefix.
#[derive(Default)]
pub struct MergeOptions<'a> {
    pub keep_category: Option<&'a dyn Fn(&str) -> bool>,
    pub accept: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MergeResult {
    pub values: Entries,
    pub state: SyncState,
    pub taken: Vec<String>,
    pub deleted: Vec<String>,
    pub restamped: Vec<String>,
    pub kept_categories: Vec<String>,
    pub held: Option<String>,
}

/// Merge a peer's document key by key with the newer stamp winning.
pub fn merge(
    mine: (&SyncState, &Entries),
    theirs: &SyncDoc,
    opts: MergeOptions<'_>,
) -> Option<MergeResult> {
    let SyncDoc::Ready {
        backend,
        entries: their_entries,
        tombs: their_tombs,
    } = theirs
    else {
        return None;
    };
    let (mine_state, mine_values) = mine;
    let mut values = mine_values.clone();
    let mut entries = mine_state.entries.clone();
    let mut tombs = mine_state.tombs.clone();
    let mut taken = Vec::new();
    let mut deleted = Vec::new();
    let mut restamped = Vec::new();
    let mut kept_categories = Vec::new();
    let mine_stamp =
        |key: &str, entries: &IndexMap<String, Held>, tombs: &IndexMap<String, Stamp>| {
            entries
                .get(key)
                .map(|held| Stamp {
                    at: held.at,
                    by: held.by.clone(),
                })
                .or_else(|| tombs.get(key).cloned())
        };
    for (key, entry) in js_entries(their_entries) {
        if file_of(key).is_none() {
            continue;
        }
        let old = mine_stamp(key, &entries, &tombs);
        if !newer(
            &Stamp {
                at: entry.at,
                by: entry.by.clone(),
            },
            old.as_ref(),
        ) {
            continue;
        }
        let hash = hash_of(&entry.v);
        let same = values.contains_key(key) && entries.get(key).is_some_and(|held| held.h == hash);
        entries.insert(
            key.clone(),
            Held {
                h: hash,
                at: entry.at,
                by: entry.by.clone(),
            },
        );
        tombs.shift_remove(key);
        if same {
            restamped.push(key.clone());
        } else {
            values.insert(key.clone(), entry.v.clone());
            taken.push(key.clone());
        }
    }
    for (key, stamp) in js_entries(their_tombs) {
        if file_of(key).is_none() || their_entries.contains_key(key) {
            continue;
        }
        let old = mine_stamp(key, &entries, &tombs);
        if !newer(stamp, old.as_ref()) {
            continue;
        }
        if key.starts_with("cat:")
            && values.contains_key(key)
            && opts
                .keep_category
                .is_some_and(|keep| keep(&key["cat:".len()..]))
        {
            kept_categories.push(key.clone());
            continue;
        }
        if values.shift_remove(key).is_some() {
            deleted.push(key.clone());
        }
        entries.shift_remove(key);
        tombs.insert(key.clone(), stamp.clone());
    }
    let held = if !opts.accept && mass_deletion(deleted.len(), mine_values.len()) {
        Some(format!(
            "{backend} would delete {} of {} entries",
            deleted.len(),
            mine_values.len()
        ))
    } else {
        None
    };
    if let Some(held) = held {
        return Some(MergeResult {
            values: mine_values.clone(),
            state: mine_state.clone(),
            taken: Vec::new(),
            deleted,
            restamped: Vec::new(),
            kept_categories,
            held: Some(held),
        });
    }
    Some(MergeResult {
        values,
        state: SyncState {
            v: mine_state.v,
            joined: mine_state.joined.clone(),
            entries,
            tombs,
        },
        taken,
        deleted,
        restamped,
        kept_categories,
        held: None,
    })
}

fn value_entries(value: Option<&Json>) -> Vec<(String, Json)> {
    match value {
        Some(Json::Object(object)) => json_entries(object)
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
        Some(Json::Array(items)) => items
            .iter()
            .enumerate()
            .map(|(index, value)| (index.to_string(), value.clone()))
            .collect(),
        // Object.entries(a primitive) is empty except for strings. A string's
        // UTF-16 units that are lone surrogates cannot be represented by a
        // serde_json::Value, and can never pass the stamp/doc validators, so
        // there is no useful entry to retain here.
        _ => Vec::new(),
    }
}

fn valid_stamp(value: Option<&Json>) -> Option<Stamp> {
    let object = value?.as_object()?;
    Some(Stamp {
        at: object.get("at")?.as_f64()?,
        by: object.get("by")?.as_str()?.to_string(),
    })
}

/// Parse `sync.json`, returning None for a malformed document while retaining
/// valid stamped keys exactly as the TypeScript validator does.
pub fn parse_sync_state(raw: &Json) -> Option<SyncState> {
    let object = raw.as_object()?;
    let joined_object = object.get("joined")?.as_object()?;
    let version = object.get("v")?.as_f64()?;
    if version != 1.0 {
        return None;
    }
    let how = match joined_object.get("how")?.as_str()? {
        "seed" => JoinHow::Seed,
        "adopt" => JoinHow::Adopt,
        _ => return None,
    };
    let at = joined_object.get("at")?.as_f64()?;
    let from = joined_object
        .get("from")
        .and_then(Json::as_str)
        .map(String::from);
    let mut entries = IndexMap::new();
    for (key, value) in value_entries(object.get("entries")) {
        let Some(stamp) = valid_stamp(Some(&value)) else {
            continue;
        };
        let Some(entry) = value.as_object() else {
            continue;
        };
        let Some(hash) = entry.get("h").and_then(Json::as_str) else {
            continue;
        };
        entries.insert(
            key,
            Held {
                h: hash.to_string(),
                at: stamp.at,
                by: stamp.by,
            },
        );
    }
    let mut tombs = IndexMap::new();
    for (key, value) in value_entries(object.get("tombs")) {
        if let Some(stamp) = valid_stamp(Some(&value)) {
            tombs.insert(key, stamp);
        }
    }
    Some(SyncState {
        v: 1,
        joined: Joined { how, from, at },
        entries,
        tombs,
    })
}

/// Parse a peer's answer, returning None when it is not a sync document.
pub fn parse_sync_doc(raw: &Json) -> Option<SyncDoc> {
    let object = raw.as_object()?;
    let backend = object.get("backend")?.as_str()?.to_string();
    match object.get("ready") {
        Some(Json::Bool(false)) => Some(SyncDoc::NotReady { backend }),
        Some(Json::Bool(true)) => {
            let entries_value = object.get("entries")?;
            let tombs_value = object.get("tombs")?;
            if !matches!(entries_value, Json::Object(_) | Json::Array(_))
                || !matches!(tombs_value, Json::Object(_) | Json::Array(_))
            {
                return None;
            }
            let mut entries = DocEntries::new();
            for (key, value) in value_entries(Some(entries_value)) {
                let Some(entry) = value.as_object() else {
                    continue;
                };
                let (Some(at), Some(by), Some(v)) = (
                    entry.get("at").and_then(Json::as_f64),
                    entry.get("by").and_then(Json::as_str),
                    entry.get("v"),
                ) else {
                    continue;
                };
                entries.insert(
                    key,
                    DocEntry {
                        v: v.clone(),
                        at,
                        by: by.to_string(),
                    },
                );
            }
            let mut tombs = Tombs::new();
            for (key, value) in value_entries(Some(tombs_value)) {
                if let Some(stamp) = valid_stamp(Some(&value)) {
                    tombs.insert(key, stamp);
                }
            }
            Some(SyncDoc::Ready {
                backend,
                entries,
                tombs,
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn files(
        categories: Json,
        references: Json,
        tags: Json,
        relations: Json,
        health: Json,
    ) -> LibFiles {
        LibFiles {
            categories: Some(categories),
            references: Some(references),
            tags: Some(tags),
            relations: Some(relations),
            health: Some(health),
        }
    }

    fn state(values: &Entries, by: &str) -> SyncState {
        seed_state(
            values,
            &[
                (LibFile::Categories, 10.9),
                (LibFile::References, 10.9),
                (LibFile::Tags, 10.9),
                (LibFile::Relations, 10.9),
                (LibFile::Health, 10.9),
            ],
            by,
            20.0,
        )
    }

    fn fixture_files() -> LibFiles {
        files(
            json!({
                "version": 1,
                "_comment": "local only",
                "stale_days": 120,
                "host_root": "/home/eric/dev",
                "github_login": "BaruchEric",
                "helper_port": 7333,
                "trusted_origins": [],
                "terminal_app": "Terminal",
                "ignore": ["skills", "references"],
                "categories": {
                    "web-apps": {"label": "Web apps", "blurb": "Apps.", "keywords": ["react"]},
                    "dev-tools": {"label": "Dev tools", "blurb": "Tools.", "keywords": ["cli"]}
                },
                "overrides": {"canopy": "dev-tools"},
                "links": {"ripe": {"deployed": "https://ripe.fit", "dev_port": 6101}},
                "notes": {"canopy": "the workbench"},
                "archived": ["old"],
                "favorites": ["ripe"],
                "pinned": ["canopy"],
                "dev_port_base": 6100
            }),
            json!([
                {"id": "aa", "type": "link", "url": "https://a.example", "title": "A", "category": "notes"},
                {"type": "link", "url": "https://no-id.example", "title": "no id"},
                {"id": "bb", "type": "youtube", "url": "https://b.example", "title": "B", "category": "ai-tools"}
            ]),
            json!({"ripe": ["firebase", "react"], "canopy": ["cli"]}),
            json!({"pairs": [["project:canopy", "project:ripe"]]}),
            json!({"https://ripe.fit": {"status": 200, "ok": true, "checked": "2026-10-01T00:00:00-07:00"}}),
        )
    }

    fn all_scope() -> [LibFile; 5] {
        LibFile::ALL
    }

    fn joined_state() -> SyncState {
        SyncState {
            v: 1,
            joined: Joined {
                how: JoinHow::Seed,
                from: None,
                at: 1.0,
            },
            entries: IndexMap::new(),
            tombs: IndexMap::new(),
        }
    }

    fn backend(values: Entries, at: f64, by: &str) -> (SyncState, Entries) {
        let state = stamp_pass(&joined_state(), &values, &all_scope(), at, by).state;
        (state, values)
    }

    fn ready_doc(
        backend: &str,
        entries: IndexMap<String, DocEntry>,
        tombs: IndexMap<String, Stamp>,
    ) -> SyncDoc {
        SyncDoc::Ready {
            backend: backend.into(),
            entries,
            tombs,
        }
    }

    #[test]
    fn ts_flatten_every_shared_section_leaves_host_keys_out() {
        let entries = flatten(&fixture_files());
        assert_eq!(
            entries["cat:web-apps"],
            json!({"label":"Web apps","blurb":"Apps.","keywords":["react"]})
        );
        assert_eq!(entries["ovr:canopy"], json!("dev-tools"));
        assert_eq!(
            entries["link:ripe"],
            json!({"deployed":"https://ripe.fit","dev_port":6101})
        );
        assert_eq!(entries["note:canopy"], json!("the workbench"));
        assert_eq!(entries["arch:old"], json!(true));
        assert_eq!(entries["fav:ripe"], json!(true));
        assert_eq!(entries["pin:canopy"], json!(true));
        assert_eq!(entries["ign:skills"], json!(true));
        assert_eq!(entries["set:stale_days"], json!(120));
        assert_eq!(entries["set:github_login"], json!("BaruchEric"));
        assert_eq!(entries["set:dev_port_base"], json!(6100));
        assert_eq!(entries["ref:aa"]["url"], json!("https://a.example"));
        assert_eq!(entries["tag:ripe"], json!(["firebase", "react"]));
        assert_eq!(
            entries["rel:project:canopy|project:ripe"],
            json!(["project:canopy", "project:ripe"])
        );
        assert_eq!(entries["health:https://ripe.fit"]["status"], json!(200));
        let keys = entries.keys().cloned().collect::<Vec<_>>().join(" ");
        for host in [
            "host_root",
            "helper_port",
            "trusted_origins",
            "terminal_app",
            "version",
            "_comment",
            "no-id",
        ] {
            assert!(!keys.contains(host), "host key leaked: {host}");
        }
    }

    #[test]
    fn ts_flatten_legacy_bare_relations_and_unsorted_pair_normalize() {
        let files = LibFiles {
            relations: Some(json!([["b", "a"]])),
            ..LibFiles::default()
        };
        let mut expected = Entries::new();
        expected.insert("rel:a|b".into(), json!(["a", "b"]));
        assert_eq!(flatten(&files), expected);
    }

    #[test]
    fn ts_flatten_every_key_maps_to_a_known_file() {
        for key in flatten(&fixture_files()).keys() {
            assert!(file_of(key).is_some(), "unknown flattened key: {key}");
        }
        assert_eq!(file_of("place:canopy"), None);
    }

    #[test]
    fn ts_unflatten_own_entries_change_nothing() {
        let files = fixture_files();
        assert_eq!(unflatten(&flatten(&files), &files), LibFiles::default());
    }

    #[test]
    fn ts_unflatten_keeps_hosts_order_appends_names_and_drops_deletions() {
        let files = fixture_files();
        let mut entries = flatten(&files);
        entries.insert(
            "cat:ai-tools".into(),
            json!({"label":"AI tools","blurb":"","keywords":[]}),
        );
        entries.shift_remove("cat:web-apps");
        entries.insert("fav:canopy".into(), json!(true));
        entries.insert("set:stale_days".into(), json!(90));
        entries.insert("tag:canopy".into(), json!(["cli", "bun"]));
        entries.insert(
            "ref:cc".into(),
            json!({"id":"cc","url":"https://c.example"}),
        );
        entries.shift_remove("ref:aa");
        entries.shift_remove("health:https://ripe.fit");
        let out = unflatten(&entries, &files);
        let cfg = out.categories.as_ref().expect("categories changed");
        assert_eq!(cfg["host_root"], json!("/home/eric/dev"));
        assert_eq!(cfg["helper_port"], json!(7333));
        assert_eq!(cfg["_comment"], json!("local only"));
        let category_names = cfg["categories"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(category_names, ["dev-tools", "ai-tools"]);
        assert_eq!(cfg["favorites"], json!(["ripe", "canopy"]));
        assert_eq!(cfg["stale_days"], json!(90));
        let references = out.references.as_ref().unwrap().as_array().unwrap();
        assert_eq!(
            references
                .iter()
                .map(|r| r["url"].as_str().unwrap())
                .collect::<Vec<_>>(),
            [
                "https://no-id.example",
                "https://b.example",
                "https://c.example",
            ]
        );
        assert_eq!(out.tags.as_ref().unwrap()["canopy"], json!(["cli", "bun"]));
        assert_eq!(out.health, Some(json!({})));
        assert_eq!(out.relations, None);
    }

    #[test]
    fn ts_unflatten_shared_setting_deleted_on_other_side_is_deleted_here() {
        let files = fixture_files();
        let mut entries = flatten(&files);
        entries.shift_remove("set:dev_port_base");
        let cfg = unflatten(&entries, &files).categories.unwrap();
        assert!(!cfg.as_object().unwrap().contains_key("dev_port_base"));
    }

    #[test]
    fn ts_unflatten_missing_file_is_written_only_once_it_has_entries() {
        let files = LibFiles {
            categories: Some(json!({"categories": {}})),
            ..LibFiles::default()
        };
        assert_eq!(unflatten(&flatten(&files), &files), LibFiles::default());
        let mut entries = Entries::new();
        entries.insert("tag:x".into(), json!(["a"]));
        assert_eq!(unflatten(&entries, &files).tags, Some(json!({"x":["a"]})));
    }

    #[test]
    fn ts_stamp_change_tombstone_and_unchanged_entry() {
        let entries = flatten(&fixture_files());
        let first = stamp_pass(&joined_state(), &entries, &all_scope(), 100.0, "mac").state;
        let mut next = entries.clone();
        next.insert("tag:ripe".into(), json!(["firebase"]));
        next.shift_remove("note:canopy");
        let result = stamp_pass(&first, &next, &all_scope(), 200.0, "mac");
        let mut changed = result.changed.clone();
        changed.sort();
        assert_eq!(changed, ["note:canopy", "tag:ripe"]);
        assert_eq!(result.state.entries["tag:ripe"].at, 200.0);
        assert_eq!(result.state.entries["ovr:canopy"].at, 100.0);
        assert_eq!(
            result.state.tombs["note:canopy"],
            (Stamp {
                at: 200.0,
                by: "mac".into()
            })
        );
        assert!(!result.state.entries.contains_key("note:canopy"));
    }

    #[test]
    fn ts_stamp_outside_scope_keeps_existing_stamps() {
        let entries = flatten(&fixture_files());
        let first = stamp_pass(&joined_state(), &entries, &all_scope(), 100.0, "mac").state;
        let mut no_tags = entries.clone();
        no_tags.retain(|key, _| !key.starts_with("tag:"));
        let scope = [
            LibFile::Categories,
            LibFile::References,
            LibFile::Relations,
            LibFile::Health,
        ];
        let result = stamp_pass(&first, &no_tags, &scope, 200.0, "mac");
        assert!(result.changed.is_empty());
        assert_eq!(result.state.entries["tag:ripe"].at, 100.0);
    }

    #[test]
    fn ts_stamp_key_order_change_is_not_a_change() {
        let mut first_values = Entries::new();
        first_values.insert("link:x".into(), json!({"a":1,"b":2}));
        let first = stamp_pass(&joined_state(), &first_values, &all_scope(), 100.0, "mac").state;
        let mut next = Entries::new();
        next.insert("link:x".into(), json!({"b":2,"a":1}));
        assert!(
            stamp_pass(&first, &next, &all_scope(), 200.0, "mac")
                .changed
                .is_empty()
        );
        assert_eq!(canonical(&json!({"b":2,"a":1})), r#"{"a":1,"b":2}"#);
    }

    #[test]
    fn ts_stamp_value_written_after_tombstone_is_stamped_again() {
        let mut value = Entries::new();
        value.insert("fav:x".into(), json!(true));
        let first = stamp_pass(&joined_state(), &value, &all_scope(), 100.0, "mac").state;
        let gone = stamp_pass(&first, &Entries::new(), &all_scope(), 200.0, "mac").state;
        let back = stamp_pass(&gone, &value, &all_scope(), 300.0, "mac").state;
        assert_eq!(back.entries["fav:x"].at, 300.0);
        assert!(!back.tombs.contains_key("fav:x"));
    }

    #[test]
    fn ts_seed_stamps_each_entry_at_its_file_time() {
        let entries = flatten(&fixture_files());
        let state = seed_state(
            &entries,
            &[(LibFile::Categories, 5000.7), (LibFile::Tags, 7000.0)],
            "mac",
            9000.0,
        );
        assert_eq!(
            state.joined,
            (Joined {
                how: JoinHow::Seed,
                from: None,
                at: 9000.0
            })
        );
        assert_eq!(state.entries["tag:ripe"].at, 7000.0);
        assert_eq!(state.entries["ovr:canopy"].at, 5000.0);
        assert_eq!(state.entries["ref:aa"].at, 9000.0);
        assert_eq!(state.entries["tag:ripe"].by, "mac");
    }

    #[test]
    fn ts_adopt_takes_peer_values_and_stamps_them_whole() {
        let mut values = Entries::new();
        values.insert("tag:ripe".into(), json!(["a"]));
        values.insert("fav:x".into(), json!(true));
        let (state, values) = backend(values, 100.0, "mac");
        let mut with_tomb = state.clone();
        with_tomb.tombs.insert(
            "note:gone".into(),
            Stamp {
                at: 50.0,
                by: "mac".into(),
            },
        );
        let doc = doc_of("mac", &with_tomb, &values);
        let adopted = adopt_doc(&doc, 999.0).expect("ready doc");
        assert_eq!(adopted.values, values);
        assert_eq!(
            adopted.state.joined,
            (Joined {
                how: JoinHow::Adopt,
                from: Some("mac".into()),
                at: 999.0
            })
        );
        assert_eq!(adopted.state.entries["fav:x"], state.entries["fav:x"]);
        assert_eq!(
            adopted.state.tombs["note:gone"],
            (Stamp {
                at: 50.0,
                by: "mac".into()
            })
        );
    }

    #[test]
    fn ts_merge_newer_peer_entry_wins_and_older_one_does_not() {
        let mut mini_values = Entries::new();
        mini_values.insert("tag:ripe".into(), json!(["old"]));
        mini_values.insert("note:x".into(), json!("mine"));
        let (mini_state, mini_values) = backend(mini_values, 100.0, "mini");
        let mut mac_values = Entries::new();
        mac_values.insert("tag:ripe".into(), json!(["new"]));
        mac_values.insert("note:x".into(), json!("theirs"));
        let (mut mac_state, mac_values) = backend(mac_values, 50.0, "mac");
        mac_state.entries.get_mut("tag:ripe").unwrap().at = 200.0;
        let result = merge(
            (&mini_state, &mini_values),
            &doc_of("mac", &mac_state, &mac_values),
            MergeOptions::default(),
        )
        .unwrap();
        assert_eq!(result.held, None);
        assert_eq!(result.taken, ["tag:ripe"]);
        assert_eq!(result.values["tag:ripe"], json!(["new"]));
        assert_eq!(result.values["note:x"], json!("mine"));
        assert_eq!(result.state.entries["tag:ripe"].at, 200.0);
        assert_eq!(result.state.entries["tag:ripe"].by, "mac");
    }

    #[test]
    fn ts_merge_new_peer_key_is_taken_and_missing_mine_key_is_not_deleted() {
        let mut mine_values = Entries::new();
        mine_values.insert("fav:a".into(), json!(true));
        let (mine_state, mine_values) = backend(mine_values, 100.0, "mini");
        let mut peer_values = Entries::new();
        peer_values.insert("fav:b".into(), json!(true));
        let (peer_state, peer_values) = backend(peer_values, 50.0, "mac");
        let result = merge(
            (&mine_state, &mine_values),
            &doc_of("mac", &peer_state, &peer_values),
            MergeOptions::default(),
        )
        .unwrap();
        assert_eq!(result.values["fav:a"], json!(true));
        assert_eq!(result.values["fav:b"], json!(true));
        assert!(result.deleted.is_empty());
    }

    #[test]
    fn ts_merge_tie_goes_to_greater_backend_name() {
        assert!(newer(
            &Stamp {
                at: 1.0,
                by: "mini".into()
            },
            Some(&Stamp {
                at: 1.0,
                by: "mac".into()
            })
        ));
        assert!(!newer(
            &Stamp {
                at: 1.0,
                by: "mac".into()
            },
            Some(&Stamp {
                at: 1.0,
                by: "mini".into()
            })
        ));
        assert!(newer(
            &Stamp {
                at: 1.0,
                by: "mac".into()
            },
            None
        ));
    }

    #[test]
    fn ts_merge_peer_tombstone_deletes_older_value_and_loses_to_newer() {
        let mut values = Entries::new();
        values.insert("note:x".into(), json!("kept"));
        values.insert("note:y".into(), json!("goes"));
        let (mut state, values) = backend(values, 100.0, "mini");
        state.entries.get_mut("note:x").unwrap().at = 300.0;
        let mut tombs = IndexMap::new();
        tombs.insert(
            "note:x".into(),
            Stamp {
                at: 200.0,
                by: "mac".into(),
            },
        );
        tombs.insert(
            "note:y".into(),
            Stamp {
                at: 200.0,
                by: "mac".into(),
            },
        );
        let result = merge(
            (&state, &values),
            &ready_doc("mac", IndexMap::new(), tombs),
            MergeOptions::default(),
        )
        .unwrap();
        assert_eq!(result.deleted, ["note:y"]);
        assert_eq!(result.values["note:x"], json!("kept"));
        assert_eq!(
            result.state.tombs["note:y"],
            (Stamp {
                at: 200.0,
                by: "mac".into()
            })
        );
        assert!(!result.state.tombs.contains_key("note:x"));
    }

    #[test]
    fn ts_merge_same_value_with_newer_stamp_only_restamps() {
        let mut values = Entries::new();
        values.insert("tag:ripe".into(), json!(["a"]));
        let (mini_state, mini_values) = backend(values.clone(), 100.0, "mini");
        let (mac_state, mac_values) = backend(values, 200.0, "mac");
        let result = merge(
            (&mini_state, &mini_values),
            &doc_of("mac", &mac_state, &mac_values),
            MergeOptions::default(),
        )
        .unwrap();
        assert!(result.taken.is_empty());
        assert_eq!(result.restamped, ["tag:ripe"]);
        assert_eq!(result.state.entries["tag:ripe"].at, 200.0);
        assert_eq!(result.state.entries["tag:ripe"].by, "mac");
    }

    #[test]
    fn ts_merge_busy_category_keeps_tombstone_back() {
        let mut values = Entries::new();
        values.insert("cat:web-apps".into(), json!({"label":"W"}));
        values.insert("cat:empty".into(), json!({"label":"E"}));
        let (state, values) = backend(values, 100.0, "mini");
        let mut tombs = IndexMap::new();
        tombs.insert(
            "cat:web-apps".into(),
            Stamp {
                at: 200.0,
                by: "mac".into(),
            },
        );
        tombs.insert(
            "cat:empty".into(),
            Stamp {
                at: 200.0,
                by: "mac".into(),
            },
        );
        let keep = |name: &str| name == "web-apps";
        let result = merge(
            (&state, &values),
            &ready_doc("mac", IndexMap::new(), tombs),
            MergeOptions {
                keep_category: Some(&keep),
                accept: false,
            },
        )
        .unwrap();
        assert_eq!(result.kept_categories, ["cat:web-apps"]);
        assert_eq!(result.deleted, ["cat:empty"]);
        assert_eq!(result.values["cat:web-apps"], json!({"label":"W"}));
        assert_eq!(result.state.entries["cat:web-apps"].at, 100.0);
    }

    #[test]
    fn ts_merge_mass_deletion_holds_whole_merge_until_accepted() {
        let mut values = Entries::new();
        for i in 0..30 {
            values.insert(format!("fav:p{i}"), json!(true));
        }
        let (state, values) = backend(values, 100.0, "mini");
        let mut tombs = IndexMap::new();
        for key in values.keys() {
            tombs.insert(
                key.clone(),
                Stamp {
                    at: 200.0,
                    by: "mac".into(),
                },
            );
        }
        let mut entries = IndexMap::new();
        entries.insert(
            "note:new".into(),
            DocEntry {
                v: json!("n"),
                at: 200.0,
                by: "mac".into(),
            },
        );
        let doc = ready_doc("mac", entries, tombs);
        let held = merge((&state, &values), &doc, MergeOptions::default()).unwrap();
        assert_eq!(held.held, Some("mac would delete 30 of 30 entries".into()));
        assert_eq!(held.values, values);
        assert_eq!(held.state, state);
        let accepted = merge(
            (&state, &values),
            &doc,
            MergeOptions {
                keep_category: None,
                accept: true,
            },
        )
        .unwrap();
        assert_eq!(accepted.held, None);
        assert_eq!(
            accepted.values,
            Entries::from_iter([(String::from("note:new"), json!("n"))])
        );
    }

    #[test]
    fn ts_mass_deletion_boundary_matches_the_fraction_rule() {
        assert!(mass_deletion(21, 10_000));
        assert!(!mass_deletion(20, 10_000));
        assert!(mass_deletion(5, 24));
        assert!(!mass_deletion(4, 10));
        assert!(!mass_deletion(5, 25));
    }

    #[test]
    fn ts_merge_unknown_file_keys_are_ignored_in_entries_and_tombs() {
        let (state, values) = backend(Entries::new(), 100.0, "mini");
        let mut entries = IndexMap::new();
        entries.insert(
            "place:x".into(),
            DocEntry {
                v: json!(1),
                at: 200.0,
                by: "mac".into(),
            },
        );
        let mut tombs = IndexMap::new();
        tombs.insert(
            "bogus".into(),
            Stamp {
                at: 1.0,
                by: "mac".into(),
            },
        );
        let result = merge(
            (&state, &values),
            &ready_doc("mac", entries, tombs),
            MergeOptions::default(),
        )
        .unwrap();
        assert!(result.values.is_empty());
        assert!(result.state.tombs.is_empty());
    }

    #[test]
    fn ts_doc_and_state_survive_wire_and_disk_round_trips() {
        let values = flatten(&fixture_files());
        let (state, values) = backend(values, 100.0, "mac");
        let doc = doc_of("mac", &state, &values);
        let doc_wire = serde_json::to_value(&doc).unwrap();
        let state_wire = serde_json::to_value(&state).unwrap();
        assert_eq!(parse_sync_doc(&doc_wire), Some(doc));
        assert_eq!(parse_sync_state(&state_wire), Some(state));
        assert_eq!(
            parse_sync_doc(&json!({"backend":"mac","ready":false})),
            Some(SyncDoc::NotReady {
                backend: "mac".into()
            })
        );
    }

    #[test]
    fn ts_invalid_state_and_doc_shapes_are_refused() {
        assert!(parse_sync_state(&Json::Null).is_none());
        assert!(
            parse_sync_state(
                &json!({"v":2,"joined":{"how":"seed","at":1},"entries":{},"tombs":{}})
            )
            .is_none()
        );
        assert!(parse_sync_state(&json!({"v":1,"joined":{"how":"guess","at":1}})).is_none());
        assert!(parse_sync_doc(&json!({"ready":true})).is_none());
        assert!(parse_sync_doc(&json!({"backend":"mac","ready":true,"entries":{}})).is_none());
    }

    #[test]
    fn ts_hashes_ignore_nested_object_key_order() {
        assert_eq!(
            hash_of(&json!({"a":1,"b":[1,{"c":2,"d":3}]})),
            hash_of(&json!({"b":[1,{"d":3,"c":2}],"a":1}))
        );
    }

    #[test]
    fn ts_clock_behind_stamps_after_the_replaced_value_and_tombstone() {
        let mut seeded_values = Entries::new();
        seeded_values.insert("tag:x".into(), json!(["a"]));
        seeded_values.insert("note:y".into(), json!("n"));
        let seeded = seed_state(
            &seeded_values,
            &[(LibFile::Tags, 9000.0), (LibFile::Categories, 9000.0)],
            "mac",
            9500.0,
        );
        let mut current = Entries::new();
        current.insert("tag:x".into(), json!(["a", "b"]));
        let result = stamp_pass(&seeded, &current, &all_scope(), 100.0, "mac");
        assert_eq!(result.state.entries["tag:x"].at, 9001.0);
        assert_eq!(
            result.state.tombs["note:y"],
            (Stamp {
                at: 9001.0,
                by: "mac".into()
            })
        );
    }

    #[test]
    fn flatten_and_unflatten_keep_the_js_shared_shape() {
        let base = files(
            json!({
                "host": "mine",
                "categories": { "z": 1, "a": 2 },
                "overrides": { "repo": { "x": true } },
                "favorites": ["old", "keep", "keep"],
                "stale_days": 30,
                "version": 7
            }),
            json!([{"id":"b","x":2},{"name":"no-id"},{"id":"a","x":1}]),
            json!({"z": true, "a": false}),
            json!({"pairs":[["b","a"],["same","same"],["a","b"]]}),
            json!({"/repo":["ok"]}),
        );
        let values = flatten(&base);
        assert_eq!(values.get("cat:z"), Some(&json!(1)));
        assert_eq!(values.get("fav:keep"), Some(&json!(true)));
        assert_eq!(values.get("rel:a|b"), Some(&json!(["a", "b"])));
        assert_eq!(values.get("ref:b"), Some(&json!({"id":"b","x":2})));
        assert!(!values.contains_key("ref:no-id"));

        let mut changed = values.clone();
        changed.insert("cat:a".into(), json!(9));
        changed.shift_remove("fav:keep");
        changed.insert("set:stale_days".into(), json!(14));
        let next = unflatten(&changed, &base);
        assert_eq!(
            next.categories.as_ref().and_then(|v| v.get("host")),
            Some(&json!("mine"))
        );
        assert_eq!(
            next.categories.as_ref().and_then(|v| v.get("stale_days")),
            Some(&json!(14))
        );
        assert_eq!(
            next.categories.as_ref().and_then(|v| v.get("favorites")),
            Some(&json!(["old"]))
        );
        assert_eq!(
            next.references
                .as_ref()
                .or(base.references.as_ref())
                .and_then(Json::as_array)
                .map(Vec::len),
            Some(3)
        );
        assert_eq!(next.relations, Some(json!({"pairs":[["a","b"]]})));
    }

    #[test]
    fn canonical_hash_and_file_validation_match_js() {
        assert_eq!(
            canonical(&json!({"b":1,"a":{"d":2,"c":3}})),
            r#"{"a":{"c":3,"d":2},"b":1}"#
        );
        assert_eq!(
            canonical(&json!({"whole":1.0,"big":12345678901234567890u64})),
            r#"{"big":12345678901234567000,"whole":1}"#
        );
        assert_eq!(
            hash_of(&json!({"b":1,"a":2})),
            hash_of(&json!({"a":2,"b":1}))
        );
        assert_eq!(file_of("cat:x"), Some(LibFile::Categories));
        assert_eq!(file_of("set:stale_days"), Some(LibFile::Categories));
        assert_eq!(file_of(":bad"), None);
        assert_eq!(file_of("unknown:x"), None);
    }

    #[test]
    fn json_key_order_is_the_same_for_value_and_index_maps() {
        let mut object = JsonMap::new();
        object.insert("b".into(), json!(1));
        object.insert("2".into(), json!(2));
        object.insert("a".into(), json!(3));
        object.insert("1".into(), json!(4));
        object.insert("01".into(), json!(5));
        let expected = ["1", "2", "b", "a", "01"];
        assert_eq!(
            crate::js::keys(Some(&Json::Object(object.clone())))
                .iter()
                .map(|k| k.as_str())
                .collect::<Vec<_>>(),
            expected
        );
        let index: IndexMap<String, Json> = object.into_iter().collect();
        assert_eq!(
            crate::js::key_order(index.keys())
                .iter()
                .map(|k| k.as_str())
                .collect::<Vec<_>>(),
            expected
        );
    }

    #[test]
    fn stamping_uses_scope_and_monotonic_times_for_edits_and_tombs() {
        let mut values = Entries::new();
        values.insert("tag:a".into(), json!(1));
        values.insert("health:r".into(), json!(true));
        let previous = state(&values, "old");
        let mut current = values.clone();
        current.insert("tag:a".into(), json!(2));
        current.shift_remove("health:r");
        current.insert("cat:x".into(), json!(true));
        let result = stamp_pass(
            &previous,
            &current,
            &[LibFile::Tags, LibFile::Categories],
            1.0,
            "me",
        );
        assert_eq!(result.changed, vec!["tag:a", "cat:x"]);
        assert_eq!(result.state.entries["tag:a"].at, 11.0);
        assert!(!result.state.tombs.contains_key("health:r"));
        assert_eq!(result.state.entries["cat:x"].at, 1.0);
    }

    #[test]
    fn merge_newer_tie_mass_hold_and_category_keep_are_independent() {
        let mut mine_values = Entries::new();
        mine_values.insert("cat:folder".into(), json!(true));
        for i in 0..5 {
            mine_values.insert(format!("tag:{i}"), json!(i));
        }
        let mine = state(&mine_values, "mine");
        let mut their_tombs = IndexMap::new();
        for key in mine_values.keys() {
            their_tombs.insert(
                key.clone(),
                Stamp {
                    at: 100.0,
                    by: "peer".into(),
                },
            );
        }
        let doc = SyncDoc::Ready {
            backend: "peer".into(),
            entries: IndexMap::new(),
            tombs: their_tombs,
        };
        let keep = |name: &str| name == "folder";
        let held = merge(
            (&mine, &mine_values),
            &doc,
            MergeOptions {
                keep_category: Some(&keep),
                accept: false,
            },
        )
        .unwrap();
        assert!(held.held.is_some());
        assert_eq!(held.kept_categories, vec!["cat:folder"]);
        assert!(held.values.contains_key("tag:0"));

        let accepted = merge(
            (&mine, &mine_values),
            &doc,
            MergeOptions {
                keep_category: Some(&keep),
                accept: true,
            },
        )
        .unwrap();
        assert!(accepted.held.is_none());
        assert!(!accepted.values.contains_key("tag:0"));
        assert!(accepted.values.contains_key("cat:folder"));
    }

    #[test]
    fn parsing_filters_bad_stamps_but_keeps_valid_unknown_keys() {
        let state = parse_sync_state(&json!({
            "v": 1,
            "joined": {"how":"seed","at":3},
            "entries": {
                "tag:ok": {"h":"abcd","at":2,"by":"a"},
                "tag:bad": {"h":4,"at":2,"by":"a"},
                "mystery:x": {"h":"h","at":1,"by":"b"}
            },
            "tombs": {"tag:gone":{"at":4,"by":"b"},"bad":{"at":"x","by":"b"}}
        }))
        .unwrap();
        assert!(state.entries.contains_key("tag:ok"));
        assert!(state.entries.contains_key("mystery:x"));
        assert!(!state.entries.contains_key("tag:bad"));
        assert!(state.tombs.contains_key("tag:gone"));
        assert!(!state.tombs.contains_key("bad"));
        assert!(parse_sync_state(&json!({"v":1,"joined":{"how":"wat","at":1}})).is_none());
    }

    #[test]
    fn sync_doc_round_trips_with_the_wire_shape() {
        let doc = SyncDoc::Ready {
            backend: "mac".into(),
            entries: [(
                "tag:x".into(),
                DocEntry {
                    v: json!(true),
                    at: 2.0,
                    by: "mac".into(),
                },
            )]
            .into_iter()
            .collect(),
            tombs: IndexMap::new(),
        };
        let wire = serde_json::to_value(&doc).unwrap();
        assert_eq!(wire["ready"], json!(true));
        assert_eq!(parse_sync_doc(&wire), Some(doc));
        assert_eq!(
            serde_json::to_value(SyncDoc::NotReady {
                backend: "mini".into()
            })
            .unwrap(),
            json!({"backend":"mini","ready":false})
        );
    }
}
