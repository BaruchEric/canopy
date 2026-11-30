//! Closing what sits idle (FR-018, `src/core/sweep.ts`). This is the pure
//! settings, planner and comment logic; the server owns the actual closes.

use crate::cron::{is_cron, parse_cron, CRON_MAX};
use crate::js::{num, num_at, str_at, template, truthy, truthy_at};
use crate::pathx::{js_len, js_trim};
use crate::remote::{is_github, parse_remote};
use crate::shellname::is_shell_command;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// `SWEEP_KINDS` in `core/types.ts`, in the order the sheet lists them.
pub const SWEEP_KINDS: &[&str] = &["shell", "chat", "run", "transcript", "pr", "outside"];

const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;

/// `RUNS_KEEP`: how long a transcript is kept by default, in ms.
pub const RUNS_KEEP: i64 = 30 * DAY;

/// The shortest span accepted by a settings patch. Hand-edited config keeps
/// shorter positive spans when `normalize_sweep` reads it.
pub const SPAN_FLOOR: f64 = 10.0 * 60_000.0;

/// `SWEEP_COMMENT_PREFIX`: the lead of a sweep close comment on a PR.
pub const SWEEP_COMMENT_PREFIX: &str = "Closed by canopy's sweep after";

/// `mayClose()`: closable, and not one only a tick in the sheet closes.
pub fn may_close(item: &Value) -> bool {
    truthy_at(item, "closable") && !truthy_at(item, "handOnly")
}

/// `DEFAULT_SWEEP`, a fresh copy each call, keys in the TypeScript's order.
pub fn default_sweep() -> Value {
    json!({
        "on": false,
        "cron": "0 4 * * *",
        "spans": {
            "shell": 24 * HOUR, "chat": 12 * HOUR, "run": 3 * DAY,
            "transcript": RUNS_KEEP, "pr": 14 * DAY, "outside": 24 * HOUR
        },
        "auto": ["shell", "chat", "run", "transcript"],
        "prs": false
    })
}

/// `normalizeSweep()`: the stored settings field by field; anything that
/// does not read falls back to its default rather than failing the config.
/// A stored cron that does not read turns the schedule off.
pub fn normalize_sweep(raw: Option<&Value>) -> Value {
    let mut out = default_sweep();
    let Some(r) = raw.and_then(Value::as_object) else {
        return out;
    };
    out["on"] = json!(r.get("on") == Some(&Value::Bool(true)));
    if let Some(cron) = r.get("cron") {
        if is_cron(cron) {
            out["cron"] = cron.clone();
        } else {
            out["on"] = json!(false);
        }
    }
    let spans: Option<&Map<String, Value>> = r.get("spans").and_then(Value::as_object);
    if let Some(spans) = spans {
        for k in SWEEP_KINDS {
            if let Some(v) = spans
                .get(*k)
                .filter(|v| v.as_f64().is_some_and(|n| n.is_finite() && n > 0.0))
            {
                out["spans"][*k] = v.clone();
            }
        }
    }
    if let Some(auto) = r.get("auto").and_then(Value::as_array) {
        let mut kinds: Vec<Value> = SWEEP_KINDS
            .iter()
            .filter(|k| auto.iter().any(|a| a.as_str() == Some(**k)))
            .map(|k| json!(k))
            .collect();
        let transcript_given = spans.is_some_and(|s| s.contains_key("transcript"));
        if !transcript_given && !kinds.iter().any(|k| k == "transcript") {
            kinds.push(json!("transcript"));
        }
        out["auto"] = Value::Array(kinds);
    }
    out["prs"] = json!(r.get("prs") == Some(&Value::Bool(true)));
    out
}

fn is_kind(v: &Value) -> bool {
    v.as_str().is_some_and(|kind| SWEEP_KINDS.contains(&kind))
}

fn is_span(v: &Value) -> bool {
    v.as_f64()
        .is_some_and(|span| span.is_finite() && span > 0.0)
}

fn kinds_of(values: &[Value]) -> Vec<Value> {
    SWEEP_KINDS
        .iter()
        .filter(|kind| values.iter().any(|value| value.as_str() == Some(**kind)))
        .map(|kind| json!(kind))
        .collect()
}

/// `patchSweep()`: apply a settings patch over `current`, or return the same
/// refusal the settings route gives for a bad field.
pub fn patch_sweep(current: &Value, patch: &Value) -> Result<Value, String> {
    let Some(patch) = patch.as_object() else {
        return Err("send the settings as an object".into());
    };
    let Some(current) = current.as_object() else {
        return Err("send the settings as an object".into());
    };
    let mut out = current.clone();
    let spans = current
        .get("spans")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    out.insert("spans".into(), Value::Object(spans));
    let auto = current
        .get("auto")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    out.insert("auto".into(), Value::Array(auto));

    if let Some(on) = patch.get("on") {
        if !on.is_boolean() {
            return Err("on is true or false".into());
        }
        out.insert("on".into(), on.clone());
    }
    if let Some(cron) = patch.get("cron") {
        let Some(cron) = cron.as_str() else {
            return Err(format!(
                "cron is a cron line of at most {CRON_MAX} characters"
            ));
        };
        if js_len(cron) > CRON_MAX {
            return Err(format!(
                "cron is a cron line of at most {CRON_MAX} characters"
            ));
        }
        parse_cron(cron)?;
        out.insert("cron".into(), Value::String(cron.into()));
    }
    if let Some(spans) = patch.get("spans") {
        let Some(spans) = spans.as_object() else {
            return Err("spans is an object of milliseconds by kind".into());
        };
        for (kind, value) in spans {
            if !SWEEP_KINDS.contains(&kind.as_str()) {
                return Err(format!("{kind} is not a kind of thing the sweep closes"));
            }
            if !is_span(value) {
                return Err(format!(
                    "the {kind} span is a positive number of milliseconds"
                ));
            }
            if value.as_f64().is_some_and(|span| span < SPAN_FLOOR) {
                return Err("a span is at least 10 minutes".into());
            }
            out["spans"][kind] = value.clone();
        }
    }
    if let Some(auto) = patch.get("auto") {
        let Some(auto) = auto.as_array() else {
            return Err(format!(
                "auto is a list of kinds: {}",
                SWEEP_KINDS.join(", ")
            ));
        };
        if !auto.iter().all(is_kind) {
            return Err(format!(
                "auto is a list of kinds: {}",
                SWEEP_KINDS.join(", ")
            ));
        }
        out.insert("auto".into(), Value::Array(kinds_of(auto)));
    }
    if let Some(prs) = patch.get("prs") {
        if !prs.is_boolean() {
            return Err("prs is true or false".into());
        }
        out.insert("prs".into(), prs.clone());
    }
    Ok(Value::Object(out))
}

/// The comment a PR gets when the sweep closes it. Whole days are used from a
/// day up, whole hours from an hour, and whole minutes otherwise.
pub fn sweep_comment(span: f64) -> String {
    let (n, unit) = if span >= DAY as f64 {
        ((span / DAY as f64).floor().max(1.0), "day")
    } else if span >= HOUR as f64 {
        ((span / HOUR as f64).floor().max(1.0), "hour")
    } else {
        ((span / 60_000.0).floor().max(1.0), "minute")
    };
    let n = n as i64;
    format!(
        "{SWEEP_COMMENT_PREFIX} {n} {unit}{} with no activity. Reopen it to pick it back up.",
        if n == 1 { "" } else { "s" }
    )
}

fn ago(ms: f64) -> String {
    let hours = (ms / HOUR as f64).floor();
    if hours < 1.0 {
        format!("{}m", (ms / 60_000.0).floor().max(1.0) as i64)
    } else if hours < 48.0 {
        format!("{}h", hours as i64)
    } else {
        format!("{}d", (hours / 24.0).floor() as i64)
    }
}

fn span_for(settings: &Value, kind: &str) -> f64 {
    settings
        .get("spans")
        .and_then(Value::as_object)
        .and_then(|spans| spans.get(kind))
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
}

fn auto_for(settings: &Value, kind: &str) -> bool {
    crate::js::list_at(settings, "auto")
        .iter()
        .any(|value| value.as_str() == Some(kind))
}

fn set_has(set: Option<&Value>, key: &str) -> bool {
    match set {
        Some(Value::Array(values)) => values.iter().any(|value| value.as_str() == Some(key)),
        Some(Value::Object(values)) => values.contains_key(key),
        _ => false,
    }
}

struct ItemPlan<F> {
    kind: &'static str,
    id: String,
    repo_id: Option<String>,
    where_: String,
    title: String,
    idle_since: f64,
    why: F,
    closable: bool,
    hand_only: bool,
}

fn add_item<F>(items: &mut Vec<Value>, settings: &Value, now: f64, plan: ItemPlan<F>)
where
    F: FnOnce(f64) -> String,
{
    let idle = now - plan.idle_since;
    if idle < span_for(settings, plan.kind) {
        return;
    }
    let mut item = Map::new();
    item.insert("key".into(), json!(format!("{}:{}", plan.kind, plan.id)));
    item.insert("kind".into(), json!(plan.kind));
    item.insert("id".into(), json!(plan.id));
    item.insert(
        "repoId".into(),
        plan.repo_id.map_or(Value::Null, |repo| json!(repo)),
    );
    item.insert("where".into(), json!(plan.where_));
    item.insert("title".into(), json!(plan.title));
    item.insert("idleSince".into(), num(plan.idle_since));
    item.insert("why".into(), json!((plan.why)(idle)));
    item.insert("closable".into(), json!(plan.closable));
    item.insert(
        "checked".into(),
        json!(plan.closable && plan.kind != "pr" && !plan.hand_only),
    );
    item.insert("handOnly".into(), json!(plan.hand_only));
    item.insert(
        "auto".into(),
        json!(auto_for(settings, plan.kind) && !plan.hand_only),
    );
    items.push(Value::Object(item));
}

fn github_slug(url: &str) -> Option<String> {
    let remote = parse_remote(url)?;
    is_github(&remote.host).then(|| format!("{}/{}", remote.owner, remote.name).to_lowercase())
}

/// The pure sweep planner. Inputs are the JSON shapes already held by the
/// server; no process, git, GitHub or other service is touched here.
pub fn plan_sweep(inputs: &Value, settings: &Value, now: f64) -> Vec<Value> {
    let server_start = num_at(inputs, "serverStart").unwrap_or(0.0);
    let held_runs = inputs.get("heldRuns");
    let mut items = Vec::new();

    for shell in crate::js::list_at(inputs, "shells") {
        if truthy_at(shell, "label")
            || truthy_at(shell, "task")
            || truthy_at(shell, "ranger")
            || truthy_at(shell, "moving")
        {
            continue;
        }
        let agent = shell.get("agent").filter(|value| !value.is_null());
        if agent.is_some_and(|value| str_at(value, "state") != Some("idle")) {
            continue;
        }
        let started_at = num_at(shell, "startedAt").unwrap_or(0.0);
        let last_output = num_at(shell, "lastOutput").unwrap_or(started_at);
        let last_input = num_at(shell, "lastInput").unwrap_or(0.0);
        let idle_since = server_start.max(last_output).max(last_input);
        let running = if agent.is_none() && shell.get("command").is_some() {
            shell
                .get("command")
                .and_then(Value::as_str)
                .filter(|command| !is_shell_command(command))
                .map(js_trim)
        } else {
            None
        };
        let title = if agent.is_some() {
            "shell with an idle agent"
        } else {
            "shell"
        };
        let repo_id = template(shell.get("repoId"));
        let running_for_why = running;
        let hand_only = running.is_some();
        add_item(
            &mut items,
            settings,
            now,
            ItemPlan {
                kind: "shell",
                id: template(shell.get("id")),
                repo_id: Some(repo_id.clone()),
                where_: repo_id,
                title: title.into(),
                idle_since,
                why: move |idle| {
                    format!(
                        "{}no input or output for {}",
                        running_for_why
                            .map(|program| format!("running {program}, "))
                            .unwrap_or_default(),
                        ago(idle)
                    )
                },
                closable: true,
                hand_only,
            },
        );
    }

    for run in crate::js::list_at(inputs, "runs") {
        let repo_id = template(run.get("repoId"));
        let run_id = template(run.get("id"));
        let verb = template(run.get("verb"));
        if truthy_at(run, "chat") && str_at(run, "status") == Some("idle") {
            let idle_since = crate::js::list_at(run, "steps")
                .last()
                .and_then(|step| num_at(step, "at"))
                .or_else(|| num_at(run, "startedAt"))
                .unwrap_or(0.0);
            let title = run
                .get("name")
                .filter(|value| !value.is_null())
                .and_then(Value::as_str)
                .map_or_else(|| verb.clone(), str::to_string);
            let closable = str_at(run, "harness") == Some("claude") && truthy(run.get("session"));
            add_item(
                &mut items,
                settings,
                now,
                ItemPlan {
                    kind: "chat",
                    id: run_id,
                    repo_id: Some(repo_id.clone()),
                    where_: repo_id,
                    title,
                    idle_since,
                    why: |idle| format!("chat quiet for {}", ago(idle)),
                    closable,
                    hand_only: false,
                },
            );
        } else if matches!(
            str_at(run, "status"),
            Some("done" | "failed" | "limited" | "stopped")
        ) && run.get("endedAt").is_some()
            && !set_has(held_runs, &run_id)
        {
            let idle_since = num_at(run, "endedAt").unwrap_or(0.0);
            let title = if truthy(run.get("name")) {
                format!("{}: {}", verb, template(run.get("name")))
            } else {
                verb
            };
            add_item(
                &mut items,
                settings,
                now,
                ItemPlan {
                    kind: "run",
                    id: run_id,
                    repo_id: Some(repo_id.clone()),
                    where_: repo_id,
                    title,
                    idle_since,
                    why: |idle| format!("finished {} ago", ago(idle)),
                    closable: true,
                    hand_only: false,
                },
            );
        }
    }

    for kept in crate::js::list_at(inputs, "kept") {
        let id = template(kept.get("id"));
        let origin = kept.get("origin").and_then(Value::as_str);
        if set_has(held_runs, &id)
            || origin.is_some_and(|origin| {
                set_has(held_runs, origin) || set_has(inputs.get("livePrs"), origin)
            })
        {
            continue;
        }
        let repo_id = template(kept.get("repo"));
        let verb = template(kept.get("verb"));
        let title = if truthy(kept.get("name")) {
            format!("{}: {}", verb, template(kept.get("name")))
        } else {
            verb
        };
        add_item(
            &mut items,
            settings,
            now,
            ItemPlan {
                kind: "transcript",
                id,
                repo_id: Some(repo_id.clone()),
                where_: repo_id,
                title,
                idle_since: num_at(kept, "ended").unwrap_or(0.0),
                why: |idle| format!("kept {}", ago(idle)),
                closable: true,
                hand_only: false,
            },
        );
    }

    for card in crate::js::list_at(inputs, "outside") {
        let canopy = card.get("where").and_then(|where_| where_.get("canopy"));
        if canopy != Some(&Value::Null) || !matches!(str_at(card, "state"), Some("idle" | "lost")) {
            continue;
        }
        let state = template(card.get("state"));
        add_item(
            &mut items,
            settings,
            now,
            ItemPlan {
                kind: "outside",
                id: template(card.get("id")),
                repo_id: None,
                where_: format!(
                    "{}:{}",
                    template(card.get("node")),
                    template(card.get("cwd"))
                ),
                title: format!("{} agent", template(card.get("harness"))),
                idle_since: num_at(card, "idleSince").unwrap_or(0.0),
                why: move |idle| format!("{state} for {}, not started by canopy", ago(idle)),
                closable: false,
                hand_only: false,
            },
        );
    }

    let prs = crate::js::list_at(inputs, "prs");
    if !prs.is_empty() {
        let mut by_slug: HashMap<String, (String, bool)> = HashMap::new();
        for repo in crate::js::list_at(inputs, "repos") {
            if truthy(repo.get("forge")) {
                continue;
            }
            let repo_id = template(repo.get("id"));
            let local = !truthy(repo.get("host"));
            for remote in crate::js::list_at(repo, "remotes") {
                let Some(slug) = remote.as_str().and_then(github_slug) else {
                    continue;
                };
                let replace = by_slug
                    .get(&slug)
                    .is_none_or(|(_, was_local)| local && !was_local);
                if replace {
                    by_slug.insert(slug, (repo_id.clone(), local));
                }
            }
        }
        for pr in prs {
            let slug = template(pr.get("slug"));
            let number = template(pr.get("number"));
            let id = format!("{slug}#{number}");
            if truthy_at(pr, "archived")
                || truthy_at(pr, "autoMerge")
                || truthy_at(pr, "queued")
                || set_has(inputs.get("fixing"), &id)
            {
                continue;
            }
            let repo_id = by_slug.get(&slug).map(|(repo, _)| repo.clone());
            let draft = truthy_at(pr, "draft");
            add_item(
                &mut items,
                settings,
                now,
                ItemPlan {
                    kind: "pr",
                    id,
                    repo_id: repo_id.clone(),
                    where_: repo_id.unwrap_or_else(|| slug.clone()),
                    title: format!("#{number} {}", template(pr.get("title"))),
                    idle_since: num_at(pr, "updatedAt").unwrap_or(0.0),
                    why: move |idle| {
                        format!(
                            "{}no activity for {}",
                            if draft { "draft, " } else { "" },
                            ago(idle)
                        )
                    },
                    closable: true,
                    hand_only: draft,
                },
            );
        }
    }

    items.sort_by(|a, b| {
        let kind = |item: &Value| {
            SWEEP_KINDS
                .iter()
                .position(|candidate| item.get("kind").and_then(Value::as_str) == Some(*candidate))
                .unwrap_or(SWEEP_KINDS.len())
        };
        kind(a).cmp(&kind(b)).then_with(|| {
            num_at(a, "idleSince")
                .unwrap_or(0.0)
                .total_cmp(&num_at(b, "idleSince").unwrap_or(0.0))
        })
    });
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hand_only_item_is_never_closed_unticked() {
        assert!(may_close(&json!({"closable": true})));
        assert!(!may_close(&json!({"closable": true, "handOnly": true})));
        assert!(!may_close(&json!({"closable": false})));
    }

    #[test]
    fn normalize_sweep_drops_a_negative_span_and_an_unknown_auto_kind_to_defaults() {
        let s = normalize_sweep(Some(
            &json!({ "spans": { "shell": -1 }, "auto": ["shell", "nope"] }),
        ));
        assert_eq!(s["spans"]["shell"], json!(24 * HOUR));
        assert_eq!(s["auto"], json!(["shell", "transcript"]));
    }

    #[test]
    fn normalize_sweep_keeps_a_short_span_a_config_was_given_by_hand() {
        let s = normalize_sweep(Some(&json!({ "spans": { "shell": 1_000 } })));
        assert_eq!(s["spans"]["shell"], json!(1_000));
    }

    #[test]
    fn normalize_sweep_turns_the_schedule_off_for_a_cron_that_does_not_read() {
        let s = normalize_sweep(Some(&json!({ "on": true, "cron": "nope" })));
        assert_eq!((&s["on"], &s["cron"]), (&json!(false), &json!("0 4 * * *")));
        let s = normalize_sweep(Some(&json!({ "on": true, "cron": "0 5 * * *" })));
        assert_eq!((&s["on"], &s["cron"]), (&json!(true), &json!("0 5 * * *")));
    }

    #[test]
    fn the_defaults_come_back_whole_and_in_order() {
        let d = default_sweep();
        let keys: Vec<&String> = d.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["on", "cron", "spans", "auto", "prs"]);
        assert_eq!(normalize_sweep(None), default_sweep());
        assert_eq!(normalize_sweep(Some(&default_sweep())), default_sweep());
        let given = json!({ "spans": { "transcript": 5 }, "auto": [] });
        assert_eq!(normalize_sweep(Some(&given))["auto"], json!([]));
    }

    const NOW: f64 = 1_800_000_000_000.0;

    fn merge(mut base: Value, over: Value) -> Value {
        for (key, value) in over.as_object().unwrap() {
            base[key] = value.clone();
        }
        base
    }

    fn base() -> Value {
        json!({
            "serverStart": NOW - 72.0 * HOUR as f64,
            "shells": [],
            "runs": [],
            "kept": [],
            "heldRuns": [],
            "outside": [],
            "prs": [],
            "fixing": [],
            "repos": []
        })
    }

    fn shell(over: Value) -> Value {
        merge(
            json!({
                "id": "t1", "repoId": "dev-tools/canopy", "startedAt": NOW - 48.0 * HOUR as f64,
                "lastOutput": NOW - 30.0 * HOUR as f64, "agent": null
            }),
            over,
        )
    }

    fn run(over: Value) -> Value {
        merge(
            json!({
                "id": "r1", "repoId": "dev-tools/canopy", "action": "chat", "verb": "Chat",
                "progress": "", "expectsChange": false, "chat": false, "harness": "claude",
                "note": "", "status": "done", "startedAt": NOW - 100.0 * HOUR as f64,
                "steps": [], "prompt": null
            }),
            over,
        )
    }

    fn outside(over: Value) -> Value {
        merge(
            json!({
                "id": "claude:s1", "node": "mac", "harness": "claude", "cwd": "/x",
                "state": "idle", "idleSince": NOW - 25.0 * HOUR as f64,
                "where": { "canopy": null }
            }),
            over,
        )
    }

    fn authored(over: Value) -> Value {
        merge(
            json!({
                "slug": "barucheric/canopy", "number": 12, "url": "https://github.com/BaruchEric/canopy/pull/12",
                "title": "Fix the tree", "branch": "run/fix", "draft": false,
                "updatedAt": NOW - 15.0 * 24.0 * HOUR as f64, "autoMerge": false,
                "queued": false, "archived": false
            }),
            over,
        )
    }

    #[test]
    fn a_shell_quiet_past_its_span_is_offered_checked_and_aged() {
        let mut input = base();
        input["shells"] = json!([shell(json!({}))]);
        assert_eq!(
            plan_sweep(&input, &default_sweep(), NOW),
            vec![json!({
                "key": "shell:t1", "kind": "shell", "id": "t1", "repoId": "dev-tools/canopy",
                "where": "dev-tools/canopy", "title": "shell", "idleSince": num(NOW - 30.0 * HOUR as f64),
                "why": "no input or output for 30h", "closable": true, "checked": true,
                "handOnly": false, "auto": true
            })]
        );
    }

    #[test]
    fn a_span_under_an_hour_reads_in_minutes_and_never_zero_hours() {
        let mut settings = default_sweep();
        settings["spans"]["shell"] = json!(60_000);
        for (age, why) in [
            (45.0 * 60_000.0, "no input or output for 45m"),
            (90_000.0, "no input or output for 1m"),
            (3.0 * HOUR as f64, "no input or output for 3h"),
        ] {
            let mut input = base();
            input["shells"] = json!([shell(json!({ "lastOutput": NOW - age }))]);
            assert_eq!(plan_sweep(&input, &settings, NOW)[0]["why"], json!(why));
        }
    }

    #[test]
    fn a_keystroke_inside_the_span_keeps_a_shell() {
        let mut input = base();
        input["shells"] = json!([shell(json!({ "lastInput": NOW - HOUR as f64 }))]);
        assert!(plan_sweep(&input, &default_sweep(), NOW).is_empty());
    }

    #[test]
    fn after_a_restart_idle_counts_from_the_start_not_old_output() {
        let mut input = base();
        input["serverStart"] = json!(NOW - 2.0 * HOUR as f64);
        input["shells"] = json!([shell(json!({}))]);
        assert!(plan_sweep(&input, &default_sweep(), NOW).is_empty());
    }

    #[test]
    fn tmux_not_answering_offers_no_shells() {
        let mut input = base();
        input["shells"] = Value::Null;
        assert!(plan_sweep(&input, &default_sweep(), NOW).is_empty());
    }

    #[test]
    fn labelled_task_ranger_moving_and_non_idle_agent_shells_are_never_offered() {
        for over in [
            json!({ "label": "deploy" }),
            json!({ "task": true }),
            json!({ "ranger": true }),
            json!({ "moving": true }),
            json!({ "agent": { "state": "working", "session": "s" } }),
            json!({ "agent": { "state": "waiting", "session": "s" } }),
        ] {
            let mut input = base();
            input["shells"] = json!([shell(over)]);
            assert!(plan_sweep(&input, &default_sweep(), NOW).is_empty());
        }
    }

    #[test]
    fn a_shell_running_a_quiet_program_is_unticked_and_hand_only() {
        let mut input = base();
        input["shells"] = json!([shell(json!({ "command": "vim" }))]);
        let item = &plan_sweep(&input, &default_sweep(), NOW)[0];
        assert_eq!(
            item,
            &json!({
                "key": "shell:t1", "kind": "shell", "id": "t1", "repoId": "dev-tools/canopy",
                "where": "dev-tools/canopy", "title": "shell", "idleSince": num(NOW - 30.0 * HOUR as f64),
                "why": "running vim, no input or output for 30h", "closable": true, "checked": false,
                "handOnly": true, "auto": false
            })
        );
    }

    #[test]
    fn a_shell_at_each_known_prompt_is_still_ticked() {
        for command in [
            "zsh", "-zsh", "bash", "-bash", "sh", "fish", "dash", "ksh", "tcsh", "nu",
        ] {
            let mut input = base();
            input["shells"] = json!([shell(json!({ "command": command }))]);
            let item = &plan_sweep(&input, &default_sweep(), NOW)[0];
            assert_eq!(item["checked"], json!(true), "{command}");
            assert_eq!(item["handOnly"], json!(false), "{command}");
            assert_eq!(item["auto"], json!(true), "{command}");
            assert_eq!(
                item["why"],
                json!("no input or output for 30h"),
                "{command}"
            );
        }
    }

    #[test]
    fn an_idle_agent_at_its_prompt_goes_with_its_shell() {
        let mut input = base();
        input["shells"] = json!([shell(
            json!({ "agent": { "state": "idle", "session": "s" } })
        )]);
        assert_eq!(plan_sweep(&input, &default_sweep(), NOW).len(), 1);
    }

    #[test]
    fn idle_claude_and_codex_chats_are_both_listed_but_only_claude_is_closable() {
        let at = NOW - 13.0 * HOUR as f64;
        let step = json!({ "id": "1", "at": at, "kind": "text" });
        let mut input = base();
        input["runs"] = json!([
            run(
                json!({ "id": "c1", "chat": true, "status": "idle", "session": "sess", "steps": [step] })
            ),
            run(
                json!({ "id": "c2", "chat": true, "status": "idle", "harness": "codex", "session": "th", "steps": [step] })
            )
        ]);
        let out = plan_sweep(&input, &default_sweep(), NOW);
        assert_eq!(
            out.iter()
                .map(|v| v["key"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["chat:c1", "chat:c2"]
        );
        assert_eq!(out[0]["idleSince"], num(at));
        assert_eq!(out[0]["why"], json!("chat quiet for 13h"));
        assert_eq!(out[0]["closable"], json!(true));
        assert_eq!(out[1]["closable"], json!(false));
        assert_eq!(out[1]["checked"], json!(false));
    }

    #[test]
    fn finished_runs_past_three_days_are_offered_unless_held_and_limited_is_finished() {
        for status in ["done", "limited"] {
            let mut input = base();
            input["runs"] = json!([run(json!({
                "id": "d1", "status": status, "endedAt": NOW - 4.0 * 24.0 * HOUR as f64
            }))]);
            let item = &plan_sweep(&input, &default_sweep(), NOW)[0];
            assert_eq!(item["key"], json!("run:d1"));
            assert_eq!(item["why"], json!("finished 4d ago"));
        }
        let mut held = base();
        held["runs"] = json!([run(
            json!({ "id": "d1", "endedAt": NOW - 4.0 * 24.0 * HOUR as f64 })
        )]);
        held["heldRuns"] = json!(["d1"]);
        assert!(plan_sweep(&held, &default_sweep(), NOW).is_empty());
    }

    #[test]
    fn outside_agents_are_listed_never_closable_and_heartbeats_do_not_reset_idle() {
        let mut input = base();
        input["outside"] = json!([outside(json!({}))]);
        let item = &plan_sweep(&input, &default_sweep(), NOW)[0];
        assert_eq!(item["key"], json!("outside:claude:s1"));
        assert_eq!(item["why"], json!("idle for 25h, not started by canopy"));
        assert_eq!(item["closable"], json!(false));
        assert_eq!(item["checked"], json!(false));
        input["outside"] = json!([outside(json!({
            "seenAt": NOW,
            "idleSince": NOW - 25.0 * HOUR as f64
        }))]);
        assert_eq!(plan_sweep(&input, &default_sweep(), NOW).len(), 1);
        input["outside"] = json!([outside(json!({
            "where": { "canopy": { "backend": "mini" } }
        }))]);
        assert!(plan_sweep(&input, &default_sweep(), NOW).is_empty());
    }

    #[test]
    fn patch_sweep_refuses_bad_cron_and_short_spans_but_accepts_the_floor() {
        let settings = default_sweep();
        assert!(patch_sweep(&settings, &json!({ "cron": "every day" })).is_err());
        assert_eq!(
            patch_sweep(&settings, &json!({ "spans": { "shell": 60_000 } })),
            Err("a span is at least 10 minutes".into())
        );
        assert_eq!(
            patch_sweep(&settings, &json!({ "spans": { "chat": 10 * 60_000 - 1 } })),
            Err("a span is at least 10 minutes".into())
        );
        let patched = patch_sweep(&settings, &json!({ "spans": { "run": 10 * 60_000 } })).unwrap();
        assert_eq!(patched["spans"]["run"], json!(10 * 60_000));
    }

    #[test]
    fn may_close_ignores_the_sheet_default_tick_but_rejects_hand_only_and_unclosable() {
        assert!(may_close(&json!({ "closable": true })));
        assert!(may_close(&json!({ "closable": true, "checked": false })));
        assert!(!may_close(&json!({ "closable": true, "handOnly": true })));
        assert!(!may_close(&json!({ "closable": false, "checked": true })));
    }

    #[test]
    fn authored_prs_are_eligible_by_age_and_draft_is_hand_only() {
        let checkout = json!({ "id": "dev-tools/canopy", "remotes": ["git@github.com:BaruchEric/canopy.git"] });
        let mut input = base();
        input["prs"] = json!([authored(json!({}))]);
        input["repos"] = json!([checkout]);
        let item = &plan_sweep(&input, &default_sweep(), NOW)[0];
        assert_eq!(item["key"], json!("pr:barucheric/canopy#12"));
        assert_eq!(item["repoId"], json!("dev-tools/canopy"));
        assert_eq!(item["title"], json!("#12 Fix the tree"));
        assert_eq!(item["why"], json!("no activity for 15d"));
        assert_eq!(item["checked"], json!(false));
        assert!(may_close(item));
        input["prs"] = json!([authored(
            json!({ "updatedAt": NOW - 13.0 * 24.0 * HOUR as f64 })
        )]);
        assert!(plan_sweep(&input, &default_sweep(), NOW).is_empty());
        input["prs"] = json!([authored(json!({ "draft": true }))]);
        let mut auto_pr = default_sweep();
        auto_pr["auto"] = json!(["pr"]);
        let draft = &plan_sweep(&input, &auto_pr, NOW)[0];
        assert_eq!(draft["handOnly"], json!(true));
        assert_eq!(draft["auto"], json!(false));
        assert!(!may_close(draft));
    }

    #[test]
    fn archived_auto_merge_queued_and_fixing_prs_are_never_offered() {
        let mut input = base();
        input["prs"] = json!([
            authored(json!({ "number": 1, "archived": true })),
            authored(json!({ "number": 2, "autoMerge": true })),
            authored(json!({ "number": 3, "queued": true })),
            authored(json!({ "number": 4 }))
        ]);
        input["fixing"] = json!(["barucheric/canopy#4"]);
        assert!(plan_sweep(&input, &default_sweep(), NOW).is_empty());
    }

    #[test]
    fn a_pr_without_a_checkout_is_listed_by_slug_and_local_beats_ssh() {
        let elsewhere = json!({
            "id": "web-apps/other",
            "remotes": ["git@github.com:BaruchEric/other.git", "ssh://git@192.168.1.76:2222/eric/canopy.git"]
        });
        let mut input = base();
        input["prs"] = json!([authored(json!({}))]);
        input["repos"] = json!([elsewhere, { "id": "bare" }]);
        let item = &plan_sweep(&input, &default_sweep(), NOW)[0];
        assert_eq!(item["repoId"], Value::Null);
        assert_eq!(item["where"], json!("barucheric/canopy"));

        let remote = json!({ "id": "mini:dev-tools/canopy", "host": "mini", "remotes": ["git@github.com:BaruchEric/canopy.git"] });
        let local = json!({ "id": "dev-tools/canopy", "remotes": ["git@github.com:BaruchEric/canopy.git"] });
        for repos in [
            json!([remote.clone(), local.clone()]),
            json!([local.clone(), remote.clone()]),
        ] {
            input["repos"] = repos;
            assert_eq!(
                plan_sweep(&input, &default_sweep(), NOW)[0]["repoId"],
                json!("dev-tools/canopy")
            );
        }
        input["repos"] = json!([remote.clone(), { "id": "nas:canopy", "host": "nas", "remotes": ["git@github.com:BaruchEric/canopy.git"] }]);
        assert_eq!(
            plan_sweep(&input, &default_sweep(), NOW)[0]["repoId"],
            json!("mini:dev-tools/canopy")
        );
    }

    #[test]
    fn a_forge_listing_is_not_a_checkout() {
        let listing = json!({
            "id": "forge:eric/canopy", "remotes": ["git@github.com:BaruchEric/canopy.git"],
            "forge": { "kind": "forgejo", "slug": "eric/canopy" }
        });
        let checkout = json!({ "id": "dev-tools/canopy", "remotes": ["git@github.com:BaruchEric/canopy.git"] });
        let mut input = base();
        input["prs"] = json!([authored(json!({}))]);
        input["repos"] = json!([listing.clone(), checkout]);
        assert_eq!(
            plan_sweep(&input, &default_sweep(), NOW)[0]["repoId"],
            json!("dev-tools/canopy")
        );
        input["repos"] = json!([listing]);
        assert_eq!(
            plan_sweep(&input, &default_sweep(), NOW)[0]["repoId"],
            Value::Null
        );
    }

    #[test]
    fn items_sort_by_kind_then_oldest_first() {
        let mut input = base();
        input["prs"] = json!([
            authored(json!({ "number": 1, "updatedAt": NOW - 15.0 * 24.0 * HOUR as f64 })),
            authored(json!({ "number": 2, "updatedAt": NOW - 20.0 * 24.0 * HOUR as f64 }))
        ]);
        input["runs"] = json!([run(
            json!({ "id": "d1", "status": "done", "endedAt": NOW - 4.0 * 24.0 * HOUR as f64 })
        )]);
        input["outside"] = json!([outside(json!({}))]);
        let planned = plan_sweep(&input, &default_sweep(), NOW);
        let keys: Vec<&str> = planned.iter().map(|v| v["key"].as_str().unwrap()).collect();
        assert_eq!(
            keys,
            [
                "run:d1",
                "pr:barucheric/canopy#2",
                "pr:barucheric/canopy#1",
                "outside:claude:s1"
            ]
        );
    }

    #[test]
    fn sweep_comment_uses_whole_days_hours_or_minutes_and_at_least_one() {
        assert_eq!(
            sweep_comment(14.0 * 24.0 * HOUR as f64),
            "Closed by canopy's sweep after 14 days with no activity. Reopen it to pick it back up."
        );
        assert_eq!(
            sweep_comment(36.0 * HOUR as f64),
            "Closed by canopy's sweep after 1 day with no activity. Reopen it to pick it back up."
        );
        assert_eq!(sweep_comment(5.0 * HOUR as f64), "Closed by canopy's sweep after 5 hours with no activity. Reopen it to pick it back up.");
        assert_eq!(
            sweep_comment(HOUR as f64),
            "Closed by canopy's sweep after 1 hour with no activity. Reopen it to pick it back up."
        );
        assert_eq!(sweep_comment(15.0 * 60_000.0), "Closed by canopy's sweep after 15 minutes with no activity. Reopen it to pick it back up.");
        assert_eq!(sweep_comment(1_000.0), "Closed by canopy's sweep after 1 minute with no activity. Reopen it to pick it back up.");
    }

    #[test]
    fn prs_are_off_by_default_read_only_as_true_and_patched_only_as_boolean() {
        assert_eq!(default_sweep()["prs"], json!(false));
        assert_eq!(
            normalize_sweep(Some(&json!({ "prs": "yes" })))["prs"],
            json!(false)
        );
        assert_eq!(
            normalize_sweep(Some(&json!({ "prs": true })))["prs"],
            json!(true)
        );
        assert_eq!(
            patch_sweep(&default_sweep(), &json!({ "prs": 1 })),
            Err("prs is true or false".into())
        );
        let patched = patch_sweep(&default_sweep(), &json!({ "prs": true })).unwrap();
        assert_eq!(patched["prs"], json!(true));
        assert_eq!(patched["auto"], default_sweep()["auto"]);
    }

    #[test]
    fn kept_transcripts_expire_at_thirty_days_and_protect_held_ids_and_origins() {
        let head = |id: &str, origin: Option<&str>, ended: f64| {
            let mut value = json!({
                "id": id, "repo": "dev-tools/canopy", "action": "build", "verb": "Build",
                "harness": "claude", "status": "done", "started": NOW - 32.0 * 24.0 * HOUR as f64,
                "ended": ended, "cost": null
            });
            if let Some(origin) = origin {
                value["origin"] = json!(origin);
            }
            value
        };
        let mut input = base();
        input["kept"] = json!([head("k1", None, NOW - 31.0 * 24.0 * HOUR as f64)]);
        let item = &plan_sweep(&input, &default_sweep(), NOW)[0];
        assert_eq!(item["key"], json!("transcript:k1"));
        assert_eq!(item["why"], json!("kept 31d"));
        input["heldRuns"] = json!(["k1"]);
        assert!(plan_sweep(&input, &default_sweep(), NOW).is_empty());
        input["heldRuns"] = json!(["br"]);
        input["kept"] = json!([head("k2", Some("br"), NOW - 31.0 * 24.0 * HOUR as f64)]);
        assert!(plan_sweep(&input, &default_sweep(), NOW).is_empty());
        input["heldRuns"] = json!([]);
        input["livePrs"] = json!(["br"]);
        input["kept"] = json!([head("k3", Some("br"), NOW - 31.0 * 24.0 * HOUR as f64)]);
        assert!(plan_sweep(&input, &default_sweep(), NOW).is_empty());
        input["livePrs"] = json!([]);
        input["kept"] = json!([head("k4", None, NOW - 2.0 * 24.0 * HOUR as f64)]);
        assert!(plan_sweep(&input, &default_sweep(), NOW).is_empty());
        assert_eq!(default_sweep()["spans"]["transcript"], json!(RUNS_KEEP));
        assert_eq!(RUNS_KEEP, 30 * DAY);
    }

    #[test]
    fn old_settings_adopt_transcript_auto_unless_transcript_was_explicit() {
        assert_eq!(
            normalize_sweep(Some(&json!({ "auto": ["shell"] })))["auto"],
            json!(["shell", "transcript"])
        );
        assert_eq!(
            normalize_sweep(Some(
                &json!({ "spans": { "transcript": 5 * 24 * HOUR }, "auto": ["shell"] })
            ))["auto"],
            json!(["shell"])
        );
        assert_eq!(
            normalize_sweep(Some(
                &json!({ "spans": { "transcript": 5 * 24 * HOUR }, "auto": [] })
            ))["spans"]["transcript"],
            json!(5 * 24 * HOUR)
        );
    }
}
