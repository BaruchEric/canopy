//! Remembered permission rules (`src/core/remember.ts`).
//!
//! The pure matching and scope rules live here with the config-side
//! `remembered.json` store. Runner and session wiring are intentionally left
//! to the integration port.

use crate::codexrun::{auto_answer, within};
use crate::driver::{ApprovalFacts, prompt_facts};
use crate::explain::{ExplainFlag, explain_command, guarded_path};
use crate::js::slice_units;
use crate::jsjson;
use crate::pathx::{basename, dirname, join, resolve, resolve_from};
use crate::runtypes::{FlowStepName, PermissionAsk, PromptInput};
use crate::shellwords::{
    EDIT_TOOLS, ToolRule, command_words, parse_rule, rememberable, runs_other,
    scope_words as shell_scope_words, unwrap_shell,
};
use crate::store::config_dir;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// What a run contributes to a remembered rule's scope.
#[derive(Debug, Clone, PartialEq)]
pub struct RunScope {
    pub path: String,
    pub flow_step: Option<FlowStepName>,
}

/// Where a remembered rule applies: one shared workflow step, a whole shared
/// workflow, or every run in one repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum RememberScope {
    Step {
        workflow: String,
        step: String,
        source: String,
    },
    Workflow {
        workflow: String,
        source: String,
    },
    Repo {
        path: String,
    },
}

/// An allow that is kept for later prompts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RememberedRule {
    pub id: String,
    pub rule: String,
    pub scope: RememberScope,
    #[serde(serialize_with = "serialize_js_at")]
    pub at: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub keyed: bool,
}

impl RememberedRule {
    /// A test and integration convenience for a rule already read off disk.
    pub fn new(id: &str, rule: &str, scope: RememberScope, at: f64) -> Self {
        Self {
            id: id.into(),
            rule: rule.into(),
            scope,
            at,
            by: None,
            from: None,
            keyed: false,
        }
    }
}

/// Optional metadata supplied when a prompt is remembered.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RememberExtra {
    pub by: Option<String>,
    pub from: Option<String>,
    pub keyed: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn serialize_js_at<S: serde::Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
    if value.is_finite()
        && value.fract() == 0.0
        && *value >= -(1i64 << 53) as f64
        && *value <= (1i64 << 53) as f64
    {
        serializer.serialize_i64(*value as i64)
    } else {
        serializer.serialize_f64(*value)
    }
}

/// The facts a permission prompt gives the matcher.
pub fn facts_of(prompt: &PermissionAsk) -> ApprovalFacts {
    prompt_facts(&PromptInput::Permission(prompt.clone()))
}

/// Whether one remembered rule covers a permission prompt in `cwd`.
pub fn rule_covers(rule: &str, prompt: &PermissionAsk, facts: &ApprovalFacts, cwd: &str) -> bool {
    if prompt
        .no_rule
        .as_deref()
        .is_some_and(|reason| !reason.is_empty())
    {
        return false;
    }
    let Some(parsed) = parse_rule(rule) else {
        return false;
    };
    let (is_bash, prefix) = match &parsed {
        ToolRule::Bash { prefix, .. } => (true, *prefix),
        ToolRule::Tool { name } if name == "Bash" => (true, false),
        _ => (false, false),
    };
    if is_bash {
        if prompt.tool != "Bash" {
            return false;
        }
        let ApprovalFacts::Command {
            command: Some(command),
            cwd: command_cwd,
        } = facts
        else {
            return false;
        };
        let command_for_read = prompt
            .command
            .clone()
            .unwrap_or_else(|| unwrap_shell(command));
        let read = explain_command(&command_for_read, Some(cwd), command_cwd.as_deref());
        if read.flags.contains(&ExplainFlag::Outside) || read.guarded {
            return false;
        }
        if prefix {
            let Some(words) = command_words(command) else {
                return false;
            };
            return !read.opaque
                && !runs_other(&words)
                && auto_answer(&[rule.to_string()], facts, cwd);
        }
        if matches!(&parsed, ToolRule::Bash { .. }) {
            return auto_answer(&[rule.to_string()], facts, cwd);
        }
        if read.opaque {
            return false;
        }
        return command_cwd.as_deref().is_none_or(|at| within(at, cwd));
    }

    let ToolRule::Tool { name } = parsed else {
        return false;
    };
    if !rememberable(&name) || prompt.tool != name {
        return false;
    }
    if EDIT_TOOLS.contains(&name.as_str()) {
        let mut changed = prompt.paths.clone().unwrap_or_default();
        if let ApprovalFacts::FileChange {
            paths: Some(paths), ..
        } = facts
        {
            changed.extend(paths.iter().cloned());
        }
        if changed
            .iter()
            .any(|path| guarded_path(path, Some(cwd), None))
        {
            return false;
        }
        return matches!(facts, ApprovalFacts::FileChange { .. })
            && auto_answer(&[rule.to_string()], facts, cwd);
    }
    if !matches!(facts, ApprovalFacts::Other) {
        return false;
    }
    prompt
        .paths
        .as_ref()
        .is_some_and(|paths| !paths.is_empty() && paths.iter().all(|path| within(path, cwd)))
}

/// Whether every path is inside `root` on disk. Missing path segments are
/// judged from their nearest existing parent, and a guarded edit also rejects
/// places where executable project configuration lives.
pub async fn paths_inside(paths: &[String], root: &str, guard: bool) -> bool {
    let paths = paths.to_vec();
    let root = root.to_owned();
    tokio::task::spawn_blocking(move || paths_inside_blocking(&paths, &root, guard))
        .await
        .unwrap_or(false)
}

fn paths_inside_blocking(paths: &[String], root: &str, guard: bool) -> bool {
    let real_root = std::fs::canonicalize(resolve(root))
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|_| resolve(root));
    for path in paths {
        let at = real_path(root, path);
        if !within(&at, &real_root) {
            return false;
        }
        if guard && guarded_path(&at, Some(&real_root), None) {
            return false;
        }
    }
    true
}

/// `realpath` for an existing prefix plus the missing suffix, as the TS
/// implementation uses for paths that have not been created yet.
fn real_path(root: &str, path: &str) -> String {
    let absolute = resolve_from(root, path);
    let mut dir = absolute.clone();
    let mut rest: Option<String> = None;
    loop {
        if let Ok(real) = std::fs::canonicalize(&dir) {
            let real = real.to_string_lossy().into_owned();
            return rest.map_or(real.clone(), |suffix| join(&real, &suffix));
        }
        let up = dirname(&dir);
        if up == dir {
            return absolute;
        }
        let name = basename(&dir);
        rest = Some(rest.map_or(name.clone(), |suffix| join(&name, &suffix)));
        dir = up;
    }
}

/// Whether a remembered rule's scope holds for a run.
pub fn scope_holds(scope: &RememberScope, run: &RunScope) -> bool {
    match scope {
        RememberScope::Repo { path } => path == &run.path,
        RememberScope::Step {
            workflow,
            step,
            source,
        } => {
            let Some(flow) = run.flow_step.as_ref() else {
                return false;
            };
            if flow.source == "repo" || flow.workflow != *workflow || flow.source != *source {
                return false;
            }
            flow.step == *step
        }
        RememberScope::Workflow { workflow, source } => {
            let Some(flow) = run.flow_step.as_ref() else {
                return false;
            };
            flow.source != "repo" && flow.workflow == *workflow && flow.source == *source
        }
    }
}

/// The scope a run can offer for a remembered rule, if any.
pub fn scope_of(kind: &str, run: &RunScope) -> Option<RememberScope> {
    if kind == "repo" {
        return Some(RememberScope::Repo {
            path: run.path.clone(),
        });
    }
    let flow = run.flow_step.as_ref()?;
    if flow.source == "repo" {
        return None;
    }
    match kind {
        "workflow" => Some(RememberScope::Workflow {
            workflow: flow.workflow.clone(),
            source: flow.source.clone(),
        }),
        "step" => Some(RememberScope::Step {
            workflow: flow.workflow.clone(),
            step: flow.step.clone(),
            source: flow.source.clone(),
        }),
        _ => None,
    }
}

/// The display words for a remembered scope, shared with shellwords.
pub fn scope_words(scope: &RememberScope) -> String {
    shell_scope_words(&serde_json::to_value(scope).unwrap_or(Value::Null))
}

/// The first remembered rule whose scope and prompt both match.
pub fn remembered_for(
    rules: &[RememberedRule],
    run: &RunScope,
    prompt: &PermissionAsk,
    facts: &ApprovalFacts,
    cwd: &str,
) -> Option<RememberedRule> {
    rules
        .iter()
        .find(|rule| scope_holds(&rule.scope, run) && rule_covers(&rule.rule, prompt, facts, cwd))
        .cloned()
}

fn is_record(value: &Value) -> bool {
    value.is_object()
}

fn text(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn scope_from(value: Option<&Value>) -> Option<RememberScope> {
    let object = value?.as_object()?;
    if object.get("kind").and_then(Value::as_str) == Some("repo") {
        return Some(RememberScope::Repo {
            path: text(object.get("path"))?,
        });
    }
    let source = text(object.get("source"))?;
    if source != "bundled" && source != "user" {
        return None;
    }
    match object.get("kind").and_then(Value::as_str) {
        Some("workflow") => Some(RememberScope::Workflow {
            workflow: text(object.get("workflow"))?,
            source,
        }),
        Some("step") => Some(RememberScope::Step {
            workflow: text(object.get("workflow"))?,
            step: text(object.get("step"))?,
            source,
        }),
        _ => None,
    }
}

/// Whether a rule is one canopy may remember.
pub fn applicable(rule: &str) -> bool {
    match parse_rule(rule) {
        Some(ToolRule::Bash { .. }) => true,
        Some(ToolRule::Tool { name }) => rememberable(&name),
        None => false,
    }
}

/// Read and validate all remembered rules from the file text.
pub fn parse_remembered(raw: &str) -> Vec<RememberedRule> {
    let Ok(Some(value)) = jsjson::parse(raw) else {
        return vec![];
    };
    let Some(list) = value.get("rules").and_then(Value::as_array) else {
        return vec![];
    };
    list.iter()
        .filter_map(|value| {
            if !is_record(value) {
                return None;
            }
            let object = value.as_object()?;
            let id = text(object.get("id"))?;
            let rule = text(object.get("rule"))?;
            if !applicable(&rule) {
                return None;
            }
            let scope = scope_from(object.get("scope"))?;
            let from = text(object.get("from")).map(|value| slice_units(&value, 0, Some(200)));
            Some(RememberedRule {
                id,
                rule,
                scope,
                at: object.get("at").and_then(Value::as_f64).unwrap_or(0.0),
                by: text(object.get("by")),
                from,
                keyed: object.get("keyed") == Some(&Value::Bool(true)),
            })
        })
        .collect()
}

/// The in-memory remembered rules and their serialized config file.
pub struct RememberedRules {
    file: String,
    rules: Mutex<Vec<RememberedRule>>,
    serial: tokio::sync::Mutex<()>,
}

impl RememberedRules {
    /// Open a remembered-rules file. A missing or unreadable file starts empty.
    pub fn new(file: &str) -> Self {
        Self::with_log(file, Arc::new(|line| eprintln!("remembered: {line}")))
    }

    /// Open a file with a caller-supplied warning sink.
    pub fn with_log(file: &str, log: Arc<dyn Fn(&str) + Send + Sync>) -> Self {
        let raw = jsjson::read_text(file).ok();
        let rules = raw.as_deref().map(parse_remembered).unwrap_or_default();
        if let Some(raw) = raw.as_deref()
            && !raw.trim().is_empty()
            && !explicitly_empty_rules(raw)
            && rules.is_empty()
        {
            log(&format!(
                "{file} holds no rule canopy can read; it is read as empty and written over at the next change"
            ));
        }
        Self {
            file: file.into(),
            rules: Mutex::new(rules),
            serial: tokio::sync::Mutex::new(()),
        }
    }

    /// The default config-side remembered-rules file.
    pub fn default_file() -> String {
        join(&config_dir(), "remembered.json")
    }

    /// The rules currently held in memory, in file order.
    pub fn list(&self) -> Vec<RememberedRule> {
        self.rules
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Keep one rule for one scope. A keyed keep upgrades an existing unkeyed
    /// rule; duplicate unkeyed or keyed keeps do not write the file again.
    pub async fn add(
        &self,
        rule: &str,
        scope: RememberScope,
        extra: RememberExtra,
    ) -> Result<RememberedRule, String> {
        if !applicable(rule) {
            return Err(format!("{rule} is not a rule canopy can remember"));
        }
        let _serial = self.serial.lock().await;
        let (next, out) = {
            let rules = self
                .rules
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let held = rules
                .iter()
                .find(|held| held.rule == rule && held.scope == scope);
            if let Some(held) = held {
                if extra.keyed && !held.keyed {
                    let keyed = RememberedRule {
                        keyed: true,
                        ..held.clone()
                    };
                    let next = rules
                        .iter()
                        .map(|item| {
                            if item == held {
                                keyed.clone()
                            } else {
                                item.clone()
                            }
                        })
                        .collect();
                    (Some(next), keyed)
                } else {
                    (None, held.clone())
                }
            } else {
                let by = extra.by.filter(|value| !value.is_empty());
                let from = extra
                    .from
                    .filter(|value| !value.is_empty())
                    .map(|value| slice_units(&value, 0, Some(200)));
                let entry = RememberedRule {
                    id: crate::js::random_uuid().chars().take(8).collect(),
                    rule: rule.into(),
                    scope,
                    at: crate::types::now_ms() as f64,
                    by,
                    from,
                    keyed: extra.keyed,
                };
                let mut next = rules.clone();
                next.push(entry.clone());
                (Some(next), entry)
            }
        };
        let Some(next) = next else {
            return Ok(out);
        };
        let file = self.file.clone();
        let write_next = next.clone();
        let write = tokio::task::spawn_blocking(move || write_rules(&file, &write_next))
            .await
            .map_err(|error| error.to_string())?;
        write?;
        *self
            .rules
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = next;
        Ok(out)
    }

    /// Drop a rule by id. A missing id is a no-op and does not write.
    pub async fn forget(&self, id: &str) -> Result<bool, String> {
        let _serial = self.serial.lock().await;
        let (next, found) = {
            let rules = self
                .rules
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !rules.iter().any(|rule| rule.id == id) {
                (None, false)
            } else {
                (
                    Some(
                        rules
                            .iter()
                            .filter(|rule| rule.id != id)
                            .cloned()
                            .collect::<Vec<_>>(),
                    ),
                    true,
                )
            }
        };
        let Some(next) = next else {
            return Ok(found);
        };
        let file = self.file.clone();
        let write_next = next.clone();
        let write = tokio::task::spawn_blocking(move || write_rules(&file, &write_next))
            .await
            .map_err(|error| error.to_string())?;
        write?;
        *self
            .rules
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = next;
        Ok(found)
    }
}

impl Default for RememberedRules {
    fn default() -> Self {
        let file = Self::default_file();
        Self::new(&file)
    }
}

fn explicitly_empty_rules(raw: &str) -> bool {
    matches!(
        jsjson::parse(raw),
        Ok(Some(Value::Object(object)))
            if matches!(object.get("rules"), Some(Value::Array(rules)) if rules.is_empty())
    )
}

static WRITES: AtomicU64 = AtomicU64::new(0);

fn write_rules(file: &str, rules: &[RememberedRule]) -> Result<(), String> {
    use crate::fserr::{bun_message, bun_rename_message};
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

    let dir = dirname(file);
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(|error| bun_message(&error, "mkdir", &dir))?;
    let count = WRITES.fetch_add(1, Ordering::SeqCst) + 1;
    let temporary = join(
        &dir,
        &format!(".{}.{}.{count}.tmp", basename(file), std::process::id()),
    );
    let value = json!({ "rules": rules });
    let text = format!("{}\n", jsjson::stringify_pretty(&value));
    let result = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&temporary)
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .map_err(|error| bun_message(&error, "open", &temporary))
        .and_then(|()| {
            std::fs::rename(&temporary, file)
                .map_err(|error| bun_rename_message(&error, &temporary, file))
        });
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

#[cfg(test)]
mod tests;
