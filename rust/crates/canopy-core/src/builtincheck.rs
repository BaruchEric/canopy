//! Workflow checks evaluated by canopy over plain files (`src/core/builtincheck.ts`).

use std::path::Path;

use crate::flow::CheckResult;
use crate::retro::parse_advice;
use crate::seed::read_seed;
use crate::sprout::{Pick, parse_pick, parse_questions, phase_refusal, pick_refusal};

pub fn is_builtin_check(command: &str) -> bool {
    command.starts_with('@')
}

/// Read errors name the check. A missing file instead tells the agent what to write.
async fn required(
    seed: &Path,
    command: &str,
    rel: &'static str,
    hint: &str,
) -> Result<String, String> {
    let seed = seed.to_owned();
    tokio::task::spawn_blocking(move || read_seed(&seed, rel))
        .await
        .map_err(|err| format!("{command}: {err}"))?
        .map_err(|err| format!("{command}: {err}"))?
        .ok_or_else(|| format!("{rel} is missing: {hint}"))
}

async fn pick_check<F: Future<Output = Result<Option<String>, String>>>(
    seed: &Path,
    would_refuse: impl FnOnce(Pick) -> F,
) -> Result<String, String> {
    let rel = ".canopy/pick.json";
    let text = required(seed, "@pick-check", rel, "research ends by writing it").await?;
    let pick = parse_pick(&text).map_err(|err| format!("{rel}: {err}"))?;
    if let Some(why) = pick_refusal(&pick).or_else(|| phase_refusal(&pick)) {
        return Err(format!("{rel}: {why}"));
    }
    required(
        seed,
        "@pick-check",
        ".canopy/research.md",
        "research writes it before the pick",
    )
    .await?;
    let ok = format!("pick ok: {} on {}", pick.kind, pick.host);
    if let Some(why) = would_refuse(pick)
        .await
        .map_err(|e| format!("@pick-check: {e}"))?
        .filter(|s| !s.is_empty())
    {
        return Err(format!("{rel}: {why}"));
    }
    Ok(ok)
}

async fn questions_check(seed: &Path) -> Result<String, String> {
    required(
        seed,
        "@questions",
        ".canopy/intent.md",
        "clarify writes it before its questions",
    )
    .await?;
    let rel = ".canopy/questions.json";
    let text = required(
        seed,
        "@questions",
        rel,
        "write [] when nothing needs asking",
    )
    .await?;
    let questions = parse_questions(&text).map_err(|err| format!("{rel}: {err}"))?;
    Ok(format!("{} questions", questions.len()))
}

async fn advice_check(seed: &Path) -> Result<String, String> {
    required(
        seed,
        "@advice",
        ".canopy/retro.md",
        "the retro writes it before its advice",
    )
    .await?;
    let rel = ".canopy/advice.json";
    let text = required(seed, "@advice", rel, "write [] when there is no advice").await?;
    let advice = parse_advice(&text).map_err(|err| format!("{rel}: {err}"))?;
    Ok(match advice.len() {
        0 => "no advice".into(),
        1 => "1 piece of advice".into(),
        n => format!("{n} pieces of advice"),
    })
}

/// `would_refuse` asks the keeper about a pick after its files pass. A seed
/// outside its projects has no additional refusal.
pub async fn builtin_check<F: Future<Output = Result<Option<String>, String>>>(
    command: &str,
    seed: &Path,
    would_refuse: impl FnOnce(Pick) -> F,
) -> CheckResult {
    let result = match command {
        "@pick-check" => pick_check(seed, would_refuse).await,
        "@questions" => questions_check(seed).await,
        "@advice" => advice_check(seed).await,
        _ => {
            return CheckResult {
                exit: 2,
                output: format!("no built-in check {command}"),
                away: false,
            };
        }
    };
    match result {
        Ok(output) => CheckResult {
            exit: 0,
            output,
            away: false,
        },
        Err(output) => CheckResult {
            exit: 1,
            output,
            away: false,
        },
    }
}

#[cfg(test)]
mod tests;
