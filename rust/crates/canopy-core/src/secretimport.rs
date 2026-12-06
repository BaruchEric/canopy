//! Read the places where secrets live today for a later import
//! (src/core/secretimport.ts). Readers return names and values only; they
//! never log a value or touch a configured store.

use crate::secretfile::SECRET_NAME;
use crate::sinks::loose_dotenv;
use crate::{
    js::number_string,
    pathx::{join, js_cmp},
};
use serde_json::Value as JsonValue;
use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};
use yaml_rust2::{
    Event, Yaml, YamlLoader,
    parser::{EventReceiver, Parser, Tag},
    scanner::TScalarStyle,
};

/// One value found in an import source. A partial value came from a dotenv
/// file that also had lines the reader could not understand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub source: String,
    pub key: String,
    pub value: Option<String>,
    pub partial: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedLines {
    pub path: String,
    /// One-based line numbers.
    pub lines: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportKind {
    Dotenv,
    Credentials,
    Claude,
    Codex,
    Sops,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportSource {
    pub path: String,
    pub kind: ImportKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadDotenv {
    pub found: Vec<Found>,
    pub skipped: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ScanResult {
    pub found: Vec<Found>,
    pub missing: Vec<String>,
    pub skipped: Vec<SkippedLines>,
}

fn is_reference(value: &str) -> bool {
    let Some(after_dollar) = value.strip_prefix('$') else {
        return false;
    };
    let Some(inner) = after_dollar
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
    else {
        return false;
    };
    let mut chars = inner.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first == '_' || first.is_ascii_alphabetic()) {
        return false;
    }
    chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
}

fn found_value(source: &str, key: String, value: String, partial: bool) -> Option<Found> {
    (!value.is_empty() && !is_reference(&value)).then(|| Found {
        source: source.to_string(),
        key,
        value: Some(value),
        partial,
    })
}

/// Read every dotenv pair, retaining the last value for duplicate keys in the
/// insertion position of the first occurrence, like JavaScript Map.
pub fn read_dotenv(source: &str, text: &str) -> ReadDotenv {
    let lf = text.replace("\r\n", "\n");
    let (pairs, skipped) = loose_dotenv(&lf);
    let partial = !skipped.is_empty() || lf != text;
    let mut last: Vec<(String, String)> = Vec::new();
    for (key, value) in pairs {
        if let Some(existing) = last.iter_mut().find(|(name, _)| name == &key) {
            existing.1 = value;
        } else {
            last.push((key, value));
        }
    }
    let found = last
        .into_iter()
        .filter_map(|(key, value)| found_value(source, key, value, partial))
        .collect();
    ReadDotenv { found, skipped }
}

pub fn from_dotenv(source: &str, text: &str) -> Vec<Found> {
    read_dotenv(source, text).found
}

fn json_leaves(source: &str, value: Option<&JsonValue>, path: &[String]) -> Vec<Found> {
    let Some(value) = value else {
        return Vec::new();
    };
    match value {
        JsonValue::String(value) => found_value(source, path.join("."), value.clone(), false)
            .into_iter()
            .collect(),
        JsonValue::Object(object) => crate::js::key_order(object.keys())
            .into_iter()
            .flat_map(|key| {
                let value = object.get(key).expect("key_order key exists");
                let mut next = path.to_vec();
                next.push(key.clone());
                json_leaves(source, Some(value), &next)
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn parsed_json(text: &str) -> Option<JsonValue> {
    serde_json::from_str(text).ok()
}

pub fn from_credentials(source: &str, text: &str) -> Vec<Found> {
    let value = parsed_json(text);
    json_leaves(source, value.as_ref(), &[])
}

fn json_mcp(source: &str, servers: Option<&JsonValue>, prefix: &[String]) -> Vec<Found> {
    let Some(JsonValue::Object(servers)) = servers else {
        return Vec::new();
    };
    crate::js::key_order(servers.keys())
        .into_iter()
        .flat_map(|name| {
            let server = servers.get(name).expect("key_order key exists");
            let JsonValue::Object(server) = server else {
                return Vec::new();
            };
            let mut env = prefix.to_vec();
            env.extend([name.clone(), "env".to_string()]);
            let mut headers = prefix.to_vec();
            headers.extend([name.clone(), "headers".to_string()]);
            let mut found = json_leaves(source, server.get("env"), &env);
            found.extend(json_leaves(source, server.get("headers"), &headers));
            found
        })
        .collect()
}

pub fn from_claude_json(source: &str, text: &str) -> Vec<Found> {
    let Some(JsonValue::Object(object)) = parsed_json(text) else {
        return Vec::new();
    };
    let mut found = json_mcp(
        source,
        object.get("mcpServers"),
        &["mcpServers".to_string()],
    );
    if let Some(JsonValue::Object(projects)) = object.get("projects") {
        for project in crate::js::key_order(projects.keys()) {
            let config = projects.get(project).expect("key_order key exists");
            let JsonValue::Object(config) = config else {
                continue;
            };
            found.extend(json_mcp(
                source,
                config.get("mcpServers"),
                &[
                    "projects".to_string(),
                    project.clone(),
                    "mcpServers".to_string(),
                ],
            ));
        }
    }
    found
}

fn toml_leaves(source: &str, value: Option<&toml::Value>, path: &[String]) -> Vec<Found> {
    let Some(value) = value else {
        return Vec::new();
    };
    match value {
        toml::Value::String(value) => found_value(source, path.join("."), value.clone(), false)
            .into_iter()
            .collect(),
        toml::Value::Table(table) => crate::js::key_order(table.keys())
            .into_iter()
            .flat_map(|key| {
                let value = table.get(key).expect("key_order key exists");
                let mut next = path.to_vec();
                next.push(key.clone());
                toml_leaves(source, Some(value), &next)
            })
            .collect(),
        _ => Vec::new(),
    }
}

pub fn from_codex_toml(source: &str, text: &str) -> Vec<Found> {
    let Ok(value) = text.parse::<toml::Value>() else {
        return Vec::new();
    };
    let toml::Value::Table(table) = value else {
        return Vec::new();
    };
    let Some(toml::Value::Table(servers)) = table.get("mcp_servers") else {
        return Vec::new();
    };
    crate::js::key_order(servers.keys())
        .into_iter()
        .flat_map(|name| {
            let server = servers.get(name).expect("key_order key exists");
            let toml::Value::Table(server) = server else {
                return Vec::new();
            };
            let path = vec!["mcp_servers".to_string(), name.clone(), "env".to_string()];
            toml_leaves(source, server.get("env"), &path)
        })
        .collect()
}

pub fn sops_names(source: &str, text: &str) -> Vec<Found> {
    let Some(document) = yaml_top_mapping(text) else {
        return Vec::new();
    };
    let YamlNode::Mapping(entries) = document.root.as_ref() else {
        return Vec::new();
    };
    let mut names = indexmap::IndexSet::new();
    let mut formatter = YamlKeys {
        anchors: &document.anchors,
        sequences: HashSet::new(),
        // Normal keys fit in the input. Allow an additional wire frame for aliases.
        remaining: text.len().saturating_add(crate::secretwire::MAX_LINE),
    };
    for (key, _) in entries {
        let mut name = String::new();
        if formatter.write(key, &mut name, false, 0).is_none() {
            return Vec::new();
        }
        if name != "sops" {
            names.insert(name);
        }
    }
    crate::js::key_order(names.iter())
        .into_iter()
        .cloned()
        .map(|key| Found {
            source: source.to_string(),
            key,
            value: None,
            partial: false,
        })
        .collect()
}

enum YamlNode {
    Scalar {
        value: String,
        style: TScalarStyle,
        tag: Option<Tag>,
    },
    Sequence(Vec<Rc<YamlNode>>),
    Mapping(Vec<(Rc<YamlNode>, Rc<YamlNode>)>),
    Alias(usize),
}

struct YamlDocument {
    root: Rc<YamlNode>,
    anchors: HashMap<usize, Rc<YamlNode>>,
}

#[derive(Default)]
struct YamlEvents {
    events: Vec<Event>,
}

impl EventReceiver for YamlEvents {
    fn on_event(&mut self, event: Event) {
        self.events.push(event);
    }
}

struct EventCursor {
    events: Vec<Event>,
    index: usize,
    anchors: HashMap<usize, Rc<YamlNode>>,
    declared_anchors: HashSet<usize>,
}

impl EventCursor {
    fn new(events: Vec<Event>) -> Self {
        Self {
            events,
            index: 0,
            anchors: HashMap::new(),
            declared_anchors: HashSet::new(),
        }
    }

    fn peek(&self) -> Option<&Event> {
        self.events.get(self.index)
    }

    fn next(&mut self) -> Option<Event> {
        let event = self.events.get(self.index).cloned();
        self.index += usize::from(event.is_some());
        event
    }
}

fn parse_yaml_node(cursor: &mut EventCursor, depth: usize) -> Option<Rc<YamlNode>> {
    if depth > 256 {
        return None;
    }
    match cursor.next()? {
        Event::Scalar(value, style, anchor, tag) => {
            if anchor != 0 {
                cursor.declared_anchors.insert(anchor);
            }
            let node = Rc::new(YamlNode::Scalar { value, style, tag });
            if anchor != 0 {
                cursor.anchors.insert(anchor, Rc::clone(&node));
            }
            Some(node)
        }
        Event::Alias(alias) => cursor
            .declared_anchors
            .contains(&alias)
            .then(|| Rc::new(YamlNode::Alias(alias))),
        Event::SequenceStart(anchor, _) => {
            if anchor != 0 {
                cursor.declared_anchors.insert(anchor);
            }
            let mut values = Vec::new();
            while !matches!(cursor.peek(), Some(Event::SequenceEnd)) {
                values.push(parse_yaml_node(cursor, depth + 1)?);
            }
            cursor.next();
            let node = Rc::new(YamlNode::Sequence(values));
            if anchor != 0 {
                cursor.anchors.insert(anchor, Rc::clone(&node));
            }
            Some(node)
        }
        Event::MappingStart(anchor, _) => {
            if anchor != 0 {
                cursor.declared_anchors.insert(anchor);
            }
            let mut entries = Vec::new();
            while !matches!(cursor.peek(), Some(Event::MappingEnd)) {
                if matches!(cursor.peek(), Some(Event::Alias(_))) {
                    return None;
                }
                let key = parse_yaml_node(cursor, depth + 1)?;
                let value = parse_yaml_node(cursor, depth + 1)?;
                entries.push((key, value));
            }
            cursor.next();
            let node = Rc::new(YamlNode::Mapping(entries));
            if anchor != 0 {
                cursor.anchors.insert(anchor, Rc::clone(&node));
            }
            Some(node)
        }
        _ => None,
    }
}

fn yaml_top_mapping(text: &str) -> Option<YamlDocument> {
    let mut sink = YamlEvents::default();
    let mut parser = Parser::new_from_str(text);
    parser.load(&mut sink, true).ok()?;
    let mut cursor = EventCursor::new(sink.events);
    let mut roots = Vec::new();
    while let Some(event) = cursor.peek() {
        match event {
            Event::StreamStart | Event::StreamEnd | Event::DocumentStart | Event::DocumentEnd => {
                cursor.next();
            }
            _ => {
                roots.push(parse_yaml_node(&mut cursor, 0)?);
            }
        }
    }
    let [root] = roots.as_slice() else {
        return None;
    };
    matches!(root.as_ref(), YamlNode::Mapping(_)).then(|| YamlDocument {
        root: Rc::clone(root),
        anchors: cursor.anchors,
    })
}

fn yaml_string_tag(tag: &Tag) -> bool {
    tag.suffix == "str" || tag.suffix.ends_with(":str")
}

fn yaml_scalar_property(
    value: &str,
    style: TScalarStyle,
    tag: Option<&Tag>,
    array_item: bool,
) -> String {
    if style != TScalarStyle::Plain || tag.is_some_and(yaml_string_tag) {
        return value.to_string();
    }
    // yaml-rust represents an omitted mapping key as an empty plain scalar,
    // while Bun's YAML parser exposes that implicit null key as "null".
    if matches!(value, "" | "~" | "null" | "Null" | "NULL") {
        return if array_item {
            String::new()
        } else {
            "null".into()
        };
    }
    let Ok(documents) = YamlLoader::load_from_str(value) else {
        return value.to_string();
    };
    documents
        .first()
        .map(yaml_ast_property)
        .unwrap_or_else(|| value.to_string())
}

/// Stream a property name into one buffer. Aliases share their target and a cyclic
/// array contributes an empty string, as in JavaScript's Array#join.
struct YamlKeys<'a> {
    anchors: &'a HashMap<usize, Rc<YamlNode>>,
    sequences: HashSet<*const YamlNode>,
    remaining: usize,
}

impl YamlKeys<'_> {
    fn write(
        &mut self,
        node: &Rc<YamlNode>,
        out: &mut String,
        array_item: bool,
        depth: usize,
    ) -> Option<()> {
        if depth > 128 {
            return None;
        }
        self.remaining = self.remaining.checked_sub(1)?;
        match node.as_ref() {
            YamlNode::Alias(id) => {
                let target = self.anchors.get(id)?;
                self.write(target, out, array_item, depth + 1)
            }
            YamlNode::Sequence(items) => {
                let id = Rc::as_ptr(node);
                if self.sequences.insert(id) {
                    for (i, item) in items.iter().enumerate() {
                        if i != 0 {
                            out.push(',');
                        }
                        self.write(item, out, true, depth + 1)?;
                    }
                    self.sequences.remove(&id);
                }
                Some(())
            }
            YamlNode::Scalar { value, style, tag } => {
                let key = yaml_scalar_property(value, *style, tag.as_ref(), array_item);
                self.remaining = self.remaining.checked_sub(key.len())?;
                out.push_str(&key);
                Some(())
            }
            YamlNode::Mapping(_) => {
                out.push_str("[object Object]");
                Some(())
            }
        }
    }
}

fn yaml_ast_property(value: &Yaml) -> String {
    match value {
        Yaml::Null => "null".to_string(),
        Yaml::Boolean(value) => value.to_string(),
        Yaml::Integer(value) => number_string(*value as f64),
        Yaml::Real(value) => match value.as_str() {
            ".inf" | "+.inf" => "Infinity".to_string(),
            "-.inf" => "-Infinity".to_string(),
            ".nan" => "NaN".to_string(),
            value => value
                .parse::<f64>()
                .map(number_string)
                .unwrap_or_else(|_| value.to_string()),
        },
        Yaml::String(value) => value.clone(),
        Yaml::Array(values) => values
            .iter()
            .map(|value| {
                if matches!(value, Yaml::Null) {
                    String::new()
                } else {
                    yaml_ast_property(value)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Yaml::Hash(_) => "[object Object]".to_string(),
        Yaml::Alias(_) => "undefined".to_string(),
        Yaml::BadValue => "undefined".to_string(),
    }
}

fn stack_name(source: &str) -> Option<&str> {
    let rest = source.strip_prefix("/opt/stacks/")?;
    let (stack, _) = rest.split_once('/')?;
    (!stack.is_empty()).then_some(stack)
}

fn sanitize_name(raw: &str) -> String {
    let mut out = String::new();
    let mut bad = false;
    for c in raw.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | '-') {
            out.push(c);
            bad = false;
        } else if !bad {
            out.push('_');
            bad = true;
        }
    }
    out.chars().take(100).collect()
}

/// Suggest the store name belonging to a source path and dotted import key.
pub fn suggest_name(source: &str, key: &str) -> String {
    let parts: Vec<&str> = key.split('.').collect();
    let server = match parts.first().copied() {
        Some("mcpServers" | "mcp_servers" | "projects") => parts
            .len()
            .checked_sub(3)
            .and_then(|index| parts.get(index).copied()),
        _ => None,
    };
    let last = if parts.len() > 1 && server.is_none() {
        parts.join("_")
    } else {
        parts.last().copied().unwrap_or(key).to_string()
    };
    let words: Vec<String> = [stack_name(source), server, Some(last.as_str())]
        .into_iter()
        .flatten()
        .filter(|word| !word.is_empty())
        .map(|word| word.to_lowercase())
        .collect();
    let kept: Vec<String> = words
        .iter()
        .enumerate()
        .filter(|(index, word)| {
            !words[*index + 1..]
                .iter()
                .any(|later| later.starts_with(&format!("{word}_")))
        })
        .map(|(_, word)| word.clone())
        .collect();
    let raw = sanitize_name(&kept.join("_"));
    if SECRET_NAME.is_match(&raw) {
        raw
    } else {
        format!("s_{raw}").chars().take(100).collect()
    }
}

pub async fn scan_files(list: &[ImportSource]) -> ScanResult {
    let mut result = ScanResult::default();
    for source in list {
        let bytes = match tokio::fs::read(&source.path).await {
            Ok(bytes) => bytes,
            Err(_) => {
                result.missing.push(source.path.clone());
                continue;
            }
        };
        let text = String::from_utf8_lossy(&bytes);
        if source.kind == ImportKind::Dotenv {
            let read = read_dotenv(&source.path, &text);
            result.found.extend(read.found);
            if !read.skipped.is_empty() {
                result.skipped.push(SkippedLines {
                    path: source.path.clone(),
                    lines: read.skipped,
                });
            }
            continue;
        }
        result.found.extend(match source.kind {
            ImportKind::Dotenv => unreachable!(),
            ImportKind::Credentials => from_credentials(&source.path, &text),
            ImportKind::Claude => from_claude_json(&source.path, &text),
            ImportKind::Codex => from_codex_toml(&source.path, &text),
            ImportKind::Sops => sops_names(&source.path, &text),
        });
    }
    result
}

pub fn mac_sources(home: &str, dev: &str) -> Vec<ImportSource> {
    vec![
        ImportSource {
            path: join(home, ".claude/credentials/.credentials.json"),
            kind: ImportKind::Credentials,
        },
        ImportSource {
            path: join(dev, ".env"),
            kind: ImportKind::Dotenv,
        },
        ImportSource {
            path: join(home, ".claude.json"),
            kind: ImportKind::Claude,
        },
        ImportSource {
            path: join(home, ".codex/config.toml"),
            kind: ImportKind::Codex,
        },
    ]
}

pub async fn mini_sources(stacks: &str, extra: &[String]) -> Vec<ImportSource> {
    let mut dirs = Vec::new();
    if let Ok(mut entries) = tokio::fs::read_dir(stacks).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            if entry.file_type().await.is_ok_and(|kind| kind.is_dir()) {
                dirs.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
    }
    dirs.sort_by(|a, b| js_cmp(a, b));
    let mut sources = dirs
        .into_iter()
        .map(|dir| ImportSource {
            path: join(stacks, &format!("{dir}/.env")),
            kind: ImportKind::Dotenv,
        })
        .collect::<Vec<_>>();
    sources.push(ImportSource {
        path: join(stacks, "memory/env.sops.yaml"),
        kind: ImportKind::Sops,
    });
    sources.push(ImportSource {
        path: join(stacks, "executor/env.sops.yaml"),
        kind: ImportKind::Sops,
    });
    sources.extend(extra.iter().cloned().map(|path| ImportSource {
        path,
        kind: ImportKind::Dotenv,
    }));
    sources
}

#[cfg(test)]
mod tests;
