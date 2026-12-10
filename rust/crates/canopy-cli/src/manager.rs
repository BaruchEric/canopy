//! `canopy manager`: the standing managers on a backend (FR-089,
//! docs/superpowers/specs/2026-12-09-standing-manager-design.md), their
//! status digests, their memories and the lines they proposed. Each call
//! goes to the home backend, or to the one `--on` or `--backend` names,
//! through `ask`. A manager is named by its id or by its name in any case,
//! and every command finds it in `GET /api/managers` first, so a name works
//! wherever an id does. The answers are read as JSON values, as
//! `coordinator.rs` reads its runs, so a field the server adds later
//! changes nothing here.

use crate::api::Caller;
use crate::ask::{
    Ask, AskError, Target, backend_targets, did_not_answer, encode_component, has, shift, take,
};
use crate::out::Out;
use canopy_core::js::{list_at, num_at, pretty, str_at};
use canopy_core::pathx::{js_len, js_trim, pad_end};
use canopy_core::standing::{append_line, memory_lines};
use serde_json::{Map, Value, json};

/// `MANAGER_USAGE`, a hand copy of the manager lines in src/core/help.ts.
pub const MANAGER_USAGE: &str = "usage: canopy manager [--json] [--backend URL | --on NAME]
       canopy manager add <name> --repo <id>...
       canopy manager edit <manager> [--name N] [--repo <id>...]
       canopy manager rm <manager>
       canopy manager status <manager> [--json]
       canopy manager memory <manager> [--json]
       canopy manager memory <manager> set <file|->
       canopy manager memory <manager> add <line>
       canopy manager memory <manager> undo
       canopy manager memory <manager> versions [--json]
       canopy manager memory <manager> restore <n>
       canopy manager proposed <manager> [--json]
       canopy manager keep <manager> <proposal>
       canopy manager drop <manager> <proposal>";

/// What a refused save adds to the server's words: the memory moved on
/// since it was read.
pub const SAVE_HINT: &str = "read it again and retry";

/// What the command reads outside the backend: stdin for `memory set -`,
/// and a time in the local zone for the versions list.
pub(crate) struct ManagerEnv<'a> {
    pub stdin: &'a dyn Fn() -> Result<String, String>,
    pub when: &'a dyn Fn(f64) -> String,
}

/// "1 line", "3 lines".
fn count(n: usize, one: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {one}s")
    }
}

fn text_at<'a>(o: &'a Value, key: &str) -> &'a str {
    str_at(o, key).unwrap_or("")
}

fn whole_at(o: &Value, key: &str) -> u64 {
    num_at(o, key).map_or(0, |n| n.max(0.0) as u64)
}

/// A goal with no `endedAt` is going.
fn is_live(goal: &Value) -> bool {
    goal.get("endedAt").is_none_or(Value::is_null)
}

/// A text as one printed block: a trailing newline is the line's own, so
/// it is not printed twice.
fn block(text: &str) -> &str {
    text.strip_suffix('\n').unwrap_or(text)
}

fn repos_words(m: &Value) -> String {
    list_at(m, "repos")
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

/// `managerLines()`: one line per manager, columns two spaces apart: id,
/// name, repos, its goals (and the one going), how many lines it
/// remembers (and how many wait to be kept).
pub fn manager_lines(managers: &[Value]) -> Vec<String> {
    managers
        .iter()
        .map(|m| {
            let goals = list_at(m, "goals");
            let mut goal_words = if goals.is_empty() {
                "no goals".to_string()
            } else {
                count(goals.len(), "goal")
            };
            if let Some(live) = goals.iter().find(|g| is_live(g)) {
                goal_words.push_str(&format!(", goal going {}", text_at(live, "run")));
            }
            let lines = m.get("memory").map_or(0, |mem| whole_at(mem, "lines")) as usize;
            let mut memory_words = if lines == 0 {
                "nothing remembered".to_string()
            } else {
                count(lines, "line")
            };
            let waiting = list_at(m, "proposed").len();
            if waiting > 0 {
                memory_words.push_str(&format!(", {waiting} proposed"));
            }
            [
                text_at(m, "id").to_string(),
                text_at(m, "name").to_string(),
                repos_words(m),
                goal_words,
                memory_words,
            ]
            .join("  ")
        })
        .collect()
}

/// `findManager()`: the manager a word names, its id exactly, else its
/// name without regard to case.
pub fn find_manager<'a>(managers: &'a [Value], word: &str) -> Option<&'a Value> {
    let word = js_trim(word);
    if word.is_empty() {
        return None;
    }
    let want = word.to_lowercase();
    managers
        .iter()
        .find(|m| str_at(m, "id") == Some(word))
        .or_else(|| {
            managers
                .iter()
                .find(|m| js_trim(text_at(m, "name")).to_lowercase() == want)
        })
}

/// The manager a word names on this backend, from `GET /api/managers`, or
/// "no standing manager <words>". `coordinator new --manager` reads it too.
pub(crate) async fn resolve_manager(
    ask: &impl Ask,
    target: &Target,
    word: &str,
) -> Result<Value, String> {
    let answer = ask
        .ask(target, "GET", "/api/managers", None)
        .await
        .map_err(|e| did_not_answer(&target.name, &e))?;
    find_manager(list_at(&answer, "managers"), word)
        .cloned()
        .ok_or_else(|| format!("no standing manager {word}"))
}

/// `versionLines()`: a memory's versions, newest first as the server sends
/// them, columns padded: number, local time, by (and the version it
/// brought back), size, first line.
pub fn version_lines(versions: &[Value], when: &dyn Fn(f64) -> String) -> Vec<String> {
    let rows: Vec<[String; 4]> = versions
        .iter()
        .map(|v| {
            let by = text_at(v, "by");
            let by = match num_at(v, "from") {
                Some(_) => format!("{by} (from {})", whole_at(v, "from")),
                None => by.to_string(),
            };
            [
                whole_at(v, "n").to_string(),
                num_at(v, "at").map_or_else(String::new, when),
                by,
                format!("{} chars", whole_at(v, "chars")),
            ]
        })
        .collect();
    let widths: Vec<usize> = (0..4)
        .map(|col| rows.iter().map(|r| js_len(&r[col])).max().unwrap_or(0))
        .collect();
    versions
        .iter()
        .zip(&rows)
        .map(|(v, row)| {
            let mut cells: Vec<String> = row
                .iter()
                .enumerate()
                .map(|(col, cell)| pad_end(cell, widths[col]))
                .collect();
            cells.push(text_at(v, "first").to_string());
            cells.join("  ").trim_end().to_string()
        })
        .collect()
}

/// `proposedLines()`: the lines a manager wants kept, id and text.
pub fn proposed_lines(manager: &Value) -> Vec<String> {
    list_at(manager, "proposed")
        .iter()
        .map(|p| format!("{}  {}", text_at(p, "id"), text_at(p, "text")))
        .collect()
}

/// The memory with `line` as a new last line, `- ` in front unless the
/// line already starts with it, as a kept proposal is added.
pub fn memory_with(memory: &str, line: &str) -> String {
    append_line(memory, line.strip_prefix("- ").unwrap_or(line))
}

/// What a save answered, in words. A text equal to the newest version
/// changes nothing, and the server answers the version it was read at.
pub fn saved_line(answer: &Value, base: u64) -> String {
    let n = whole_at(answer, "version");
    let lines = count(memory_lines(text_at(answer, "text")), "line");
    if n == base {
        format!("no change: still version {n}, {lines}")
    } else {
        format!("saved version {n}, {lines}")
    }
}

/// What an undo or a restore answered: the version whose text came back
/// and the version it now is.
pub fn back_line(from: Option<u64>, answer: &Value) -> String {
    let n = whole_at(answer, "version");
    match from {
        Some(from) => format!("back to version {from}'s text, as version {n}"),
        None => format!("back to an earlier text, as version {n}"),
    }
}

/// A refused save in words: the server's, and on a 409 (the memory moved
/// since it was read) what to do about it.
pub fn save_refusal(name: &str, e: &AskError) -> String {
    match e {
        AskError::Refused {
            status: 409,
            message,
        } => format!("{message}\n{SAVE_HINT}"),
        other => did_not_answer(name, other),
    }
}

/// Every `--flag value` pulled out of args, in order. A flag with no value
/// after it, or an empty one, is refused.
fn take_values(args: &mut Vec<String>, flag: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    while let Some(i) = args.iter().position(|a| a == flag) {
        args.remove(i);
        match args.get(i) {
            Some(v) if !v.is_empty() => out.push(args.remove(i)),
            _ => return Err(format!("{flag} needs a value")),
        }
    }
    Ok(out)
}

/// The words left once the flags are out: a word that looks like a flag
/// is one this command does not take.
fn words_only(args: Vec<String>) -> Result<Vec<String>, String> {
    match args.iter().find(|a| a.starts_with("--")) {
        Some(flag) => Err(format!("unknown flag {flag}")),
        None => Ok(args),
    }
}

fn manager_query(path: &str, id: &str) -> String {
    format!("{path}?id={}", encode_component(id))
}

/// A file's text, or stdin's for `-`.
fn read_text(path: &str, env: &ManagerEnv<'_>) -> Result<String, String> {
    if path == "-" {
        return (env.stdin)();
    }
    match std::fs::metadata(path) {
        Ok(m) if m.is_file() => std::fs::read_to_string(path).map_err(|e| e.to_string()),
        _ => Err(format!("no such file: {path}")),
    }
}

/// `managerCommand()`.
pub(crate) async fn manager_cmd(
    mut args: Vec<String>,
    caller: &Caller,
    ask: &impl Ask,
    out: &mut Out,
    env: &ManagerEnv<'_>,
) -> Result<(), String> {
    let backend_flag = args.iter().any(|a| a == "--backend");
    let given = take(&mut args, "--backend");
    let on_flag = args.iter().any(|a| a == "--on");
    let on = take(&mut args, "--on");
    if backend_flag && given.is_none() {
        return Err("--backend needs a value".into());
    }
    if on_flag && on.is_none() {
        return Err("--on needs a value".into());
    }
    if backend_flag && on_flag {
        return Err("use either --backend URL or --on NAME".into());
    }
    let as_json = has(&mut args, "--json");
    let home = caller.api_base(given.as_deref());
    let named = match &on {
        Some(name) => backend_targets(ask, &home, given.is_some(), Some(name))
            .await?
            .into_iter()
            .next(),
        None => None,
    };
    let target = named.unwrap_or_else(|| Target::home(&home));
    let failed = |e: AskError| did_not_answer(&target.name, &e);

    let sub = shift(&mut args);
    match sub.as_deref() {
        None => {
            let answer = ask
                .ask(&target, "GET", "/api/managers", None)
                .await
                .map_err(failed)?;
            let managers = list_at(&answer, "managers");
            if as_json {
                out.line(pretty(managers));
            } else if managers.is_empty() {
                out.line("no standing managers");
            } else {
                out.lines(manager_lines(managers));
            }
            Ok(())
        }
        Some("add") => {
            let repos = take_values(&mut args, "--repo")?;
            let words = words_only(args)?;
            let name = js_trim(&words.join(" ")).to_string();
            if name.is_empty() || repos.is_empty() {
                return Err(MANAGER_USAGE.into());
            }
            let body = json!({ "name": name, "repos": repos });
            let answer = ask
                .ask(&target, "POST", "/api/managers", Some(&body))
                .await
                .map_err(failed)?;
            let made = answer.get("manager").unwrap_or(&Value::Null);
            out.line(format!(
                "{}  {}",
                text_at(made, "id"),
                text_at(made, "name")
            ));
            Ok(())
        }
        Some("edit") => {
            let names = take_values(&mut args, "--name")?;
            let repos = take_values(&mut args, "--repo")?;
            let words = words_only(args)?;
            let ([word], false) = (words.as_slice(), names.is_empty() && repos.is_empty()) else {
                return Err(MANAGER_USAGE.into());
            };
            let m = resolve_manager(ask, &target, word).await?;
            let mut body = Map::new();
            body.insert("id".into(), json!(text_at(&m, "id")));
            if let Some(name) = names.last() {
                body.insert("name".into(), json!(name));
            }
            if !repos.is_empty() {
                // --repo given at all names the whole set
                body.insert("repos".into(), json!(repos));
            }
            let answer = ask
                .ask(
                    &target,
                    "PATCH",
                    "/api/managers",
                    Some(&Value::Object(body)),
                )
                .await
                .map_err(failed)?;
            let edited = answer.get("manager").unwrap_or(&Value::Null);
            out.line(format!(
                "{}  {}  {}",
                text_at(edited, "id"),
                text_at(edited, "name"),
                repos_words(edited)
            ));
            Ok(())
        }
        Some(verb @ ("rm" | "status" | "proposed")) => {
            let words = words_only(args)?;
            let [word] = words.as_slice() else {
                return Err(MANAGER_USAGE.into());
            };
            let m = resolve_manager(ask, &target, word).await?;
            let id = text_at(&m, "id");
            match verb {
                "rm" => {
                    ask.ask(&target, "DELETE", &manager_query("/api/managers", id), None)
                        .await
                        .map_err(failed)?;
                    out.line(format!(
                        "{} removed; its folder is kept under managers/.removed",
                        text_at(&m, "name")
                    ));
                }
                "status" => {
                    let answer = ask
                        .ask(
                            &target,
                            "GET",
                            &manager_query("/api/managers/status", id),
                            None,
                        )
                        .await
                        .map_err(failed)?;
                    if as_json {
                        out.line(pretty(&answer));
                    } else {
                        out.line(block(text_at(&answer, "text")));
                    }
                }
                _ => {
                    let lines = proposed_lines(&m);
                    if as_json {
                        out.line(pretty(list_at(&m, "proposed")));
                    } else if lines.is_empty() {
                        out.line("no proposed lines");
                    } else {
                        out.lines(lines);
                    }
                }
            }
            Ok(())
        }
        Some(verb @ ("keep" | "drop")) => {
            let words = words_only(args)?;
            let [word, proposal] = words.as_slice() else {
                return Err(MANAGER_USAGE.into());
            };
            let m = resolve_manager(ask, &target, word).await?;
            let Some(p) = list_at(&m, "proposed")
                .iter()
                .find(|p| str_at(p, "id") == Some(proposal.as_str()))
            else {
                return Err(format!("no proposed line {proposal}"));
            };
            let keep = verb == "keep";
            let body = json!({ "id": text_at(&m, "id"), "proposal": proposal, "keep": keep });
            ask.ask(&target, "POST", "/api/managers/proposed", Some(&body))
                .await
                .map_err(failed)?;
            out.line(format!(
                "{} {proposal}: {}",
                if keep { "kept" } else { "dropped" },
                text_at(p, "text")
            ));
            Ok(())
        }
        Some("memory") => memory_cmd(args, ask, &target, as_json, out, env).await,
        _ => Err(MANAGER_USAGE.into()),
    }
}

/// `canopy manager memory <manager> [set|add|undo|versions|restore]`.
async fn memory_cmd(
    args: Vec<String>,
    ask: &impl Ask,
    target: &Target,
    as_json: bool,
    out: &mut Out,
    env: &ManagerEnv<'_>,
) -> Result<(), String> {
    let failed = |e: AskError| did_not_answer(&target.name, &e);
    let words = words_only(args)?;
    let Some((word, rest)) = words.split_first() else {
        return Err(MANAGER_USAGE.into());
    };
    let action = rest.first().map(String::as_str);
    // what each action takes after it, checked before anything is asked
    let fits = match action {
        None | Some("undo" | "versions") => rest.len() <= 1,
        Some("set" | "restore") => rest.len() == 2,
        Some("add") => !js_trim(&rest[1..].join(" ")).is_empty(),
        Some(_) => false,
    };
    if !fits {
        return Err(MANAGER_USAGE.into());
    }
    let version = match action {
        Some("restore") => match rest[1].parse::<u64>() {
            Ok(n) if n > 0 => Some(n),
            _ => return Err(format!("not a version number: {}", rest[1])),
        },
        _ => None,
    };
    let text = match action {
        Some("set") => Some(read_text(&rest[1], env)?),
        _ => None,
    };

    let m = resolve_manager(ask, target, word).await?;
    let id = text_at(&m, "id").to_string();
    let read = || async {
        ask.ask(
            target,
            "GET",
            &manager_query("/api/managers/memory", &id),
            None,
        )
        .await
        .map_err(failed)
    };
    let save = |text: String, base: u64| {
        let body = json!({ "id": id, "text": text, "base": base });
        async move {
            ask.ask(target, "PUT", "/api/managers/memory", Some(&body))
                .await
                .map_err(|e| save_refusal(&target.name, &e))
        }
    };

    match action {
        None => {
            let memory = read().await?;
            let text = text_at(&memory, "text");
            if as_json {
                out.line(pretty(&memory));
            } else if js_trim(text).is_empty() {
                out.line("nothing remembered yet");
            } else {
                out.line(block(text));
            }
        }
        Some("set") => {
            let base = whole_at(&read().await?, "version");
            let answer = save(text.unwrap_or_default(), base).await?;
            out.line(saved_line(&answer, base));
        }
        Some("add") => {
            let line = js_trim(&rest[1..].join(" ")).to_string();
            let memory = read().await?;
            let base = whole_at(&memory, "version");
            let answer = save(memory_with(text_at(&memory, "text"), &line), base).await?;
            out.line(saved_line(&answer, base));
        }
        Some("undo") => {
            let body = json!({ "id": id });
            let answer = ask
                .ask(target, "POST", "/api/managers/memory/undo", Some(&body))
                .await
                .map_err(failed)?;
            // the newest version is the one the undo made, and names what it brought back
            let from = list_at(&answer, "versions")
                .first()
                .and_then(|v| num_at(v, "from"))
                .map(|n| n.max(0.0) as u64);
            out.line(back_line(from, &answer));
        }
        Some("versions") => {
            let memory = read().await?;
            let versions = list_at(&memory, "versions");
            if as_json {
                out.line(pretty(versions));
            } else if versions.is_empty() {
                out.line("no versions yet");
            } else {
                out.lines(version_lines(versions, env.when));
            }
        }
        _ => {
            let n = version.unwrap_or_default();
            let body = json!({ "id": id, "version": n });
            let answer = ask
                .ask(target, "POST", "/api/managers/memory/restore", Some(&body))
                .await
                .map_err(failed)?;
            out.line(back_line(Some(n), &answer));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
