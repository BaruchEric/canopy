//! `canopy spec` (the `case "spec"` arm of src/cli/index.ts): where each
//! local checkout under a folder stands against canopy's shared repo spec
//! (`status`, the default), writing the spec into a repo (`sync`, with
//! `--visual` or `--doc`), one repo's state as an exit code (`check`), and
//! `drift`, the converge reports a backend keeps (drift.rs). The spec
//! itself is canopy-core's `spec.rs`; the scan reads each repo's state.

use crate::api::Caller;
use crate::ask::{Ask, shift};
use crate::out::Out;
use canopy_core::pathx::resolve;
use canopy_core::scan::{ScanOptions, scan};
use canopy_core::spec::{SpecHalf, load_spec, repo_spec_state, spec_dir, sync_repo};
use canopy_core::treelines::{Line, spec_lines, spec_word};
use canopy_core::types::SpecState;

/// The usage `canopy spec` prints for a word it does not know.
pub const SPEC_USAGE: &str = "usage: canopy spec status [dir] | sync <repo> [--visual | --doc] | check [repo] | drift [repo] [--all]";

/// `canopy spec ...`. `scan_opts` is the config's scan settings, read only
/// by `status`; `paint` lays a line out for the terminal.
pub(crate) async fn spec_cmd(
    mut args: Vec<String>,
    scan_opts: impl FnOnce() -> Result<ScanOptions, String>,
    caller: &Caller,
    ask: &impl Ask,
    out: &mut Out,
    now: f64,
    paint: &dyn Fn(&Line) -> String,
) -> Result<(), String> {
    let sub = shift(&mut args).unwrap_or_else(|| "status".into());
    match sub.as_str() {
        "status" => {
            let root = resolve(args.first().map_or(".", String::as_str));
            let result = scan(&root, &scan_opts()?).await?;
            let spec = load_spec(&spec_dir()).map_err(|e| e.to_string())?;
            for line in spec_lines(Some(&spec.version), &result.repos) {
                out.line(paint(&line));
            }
            Ok(())
        }
        "sync" => {
            let visual = crate::ask::has(&mut args, "--visual");
            let doc = crate::ask::has(&mut args, "--doc");
            if visual && doc {
                return Err("pass --visual or --doc, not both".into());
            }
            let Some(repo) = args.first() else {
                return Err("usage: canopy spec sync <repo> [--visual | --doc]".into());
            };
            let halves = if visual {
                Some(vec![SpecHalf::Doc, SpecHalf::Visual])
            } else if doc {
                Some(vec![SpecHalf::Doc])
            } else {
                None
            };
            let synced = sync_repo(&resolve(repo), halves, None)?;
            let did: Vec<String> = [
                (!synced.written.is_empty())
                    .then(|| format!("wrote {}", synced.written.join(", "))),
                (!synced.removed.is_empty())
                    .then(|| format!("removed {}", synced.removed.join(", "))),
            ]
            .into_iter()
            .flatten()
            .collect();
            let did = if did.is_empty() {
                "already in sync".to_string()
            } else {
                did.join("; ")
            };
            out.line(format!(
                "spec v{} ({}): {did}",
                synced.record.version,
                canopy_core::js::join(&synced.record.halves, " + ")
            ));
            Ok(())
        }
        "check" => {
            let repo = resolve(args.first().map_or(".", String::as_str));
            match repo_spec_state(&repo, None) {
                Some(SpecState::InSync) => {
                    out.line(spec_word(SpecState::InSync));
                    Ok(())
                }
                Some(s) => Err(spec_word(s).into()),
                None => Err("could not read the repo's spec record".into()),
            }
        }
        "drift" => crate::drift::drift_cmd(args, caller, ask, out, now, paint).await,
        _ => Err(SPEC_USAGE.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ask::tests::Fake;
    use crate::ask::{AskError, Target};
    use canopy_core::treelines::line_text;
    use serde_json::Value;

    fn words(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    fn plain(line: &Line) -> String {
        line_text(line)
    }

    async fn run(args: &[&str]) -> (Vec<String>, Result<(), String>) {
        let fake = Fake(|_: &Target, _: &str, _: &str, _: Option<&Value>| {
            Err(AskError::Unreachable("refused".into()))
        });
        let mut out = Out::default();
        let r = spec_cmd(
            words(args),
            || Ok(ScanOptions::default()),
            &Caller::default(),
            &fake,
            &mut out,
            0.0,
            &plain,
        )
        .await;
        (out.printed().iter().map(|s| s.to_string()).collect(), r)
    }

    #[tokio::test]
    async fn sync_writes_the_spec_check_reads_it_and_status_lists_it() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().to_string_lossy().into_owned();
        let repo = format!("{root}/app");
        std::fs::create_dir_all(&repo).unwrap();
        let made = std::process::Command::new("git")
            .args(["init", "-q", &repo])
            .status()
            .unwrap();
        assert!(made.success());
        assert_eq!(
            run(&["check", &repo]).await,
            (vec![], Err("not adopted".into()))
        );
        let spec = load_spec(&spec_dir()).unwrap();
        let (lines, r) = run(&["sync", &repo]).await;
        r.unwrap();
        assert_eq!(
            lines,
            [format!(
                "spec v{} (doc): wrote SPEC.md, AGENTS.md",
                spec.version
            )]
        );
        assert_eq!(
            run(&["sync", &repo]).await.0,
            [format!("spec v{} (doc): already in sync", spec.version)]
        );
        assert_eq!(
            run(&["check", &repo]).await,
            (vec!["spec text in sync".to_string()], Ok(()))
        );
        let (lines, r) = run(&["sync", &repo, "--visual"]).await;
        r.unwrap();
        assert_eq!(
            lines,
            [format!(
                "spec v{} (doc + visual): wrote DESIGN.md",
                spec.version
            )]
        );
        assert_eq!(
            run(&["sync", &repo, "--doc"]).await.0,
            [format!("spec v{} (doc): removed DESIGN.md", spec.version)]
        );
        std::fs::write(format!("{repo}/AGENTS.md"), "hand made\n").unwrap();
        assert_eq!(run(&["check", &repo]).await.1, Err("drifted".into()));
        let (lines, r) = run(&["status", &root]).await;
        r.unwrap();
        assert_eq!(
            lines,
            [
                format!("shared repo spec v{}", spec.version),
                format!("{} app", canopy_core::pathx::pad_end("drifted", 18)),
            ]
        );
    }

    #[tokio::test]
    async fn the_refusals() {
        assert_eq!(
            run(&["sync", "x", "--visual", "--doc"]).await.1,
            Err("pass --visual or --doc, not both".into())
        );
        assert_eq!(
            run(&["sync"]).await.1,
            Err("usage: canopy spec sync <repo> [--visual | --doc]".into())
        );
        assert_eq!(run(&["frob"]).await.1, Err(SPEC_USAGE.into()));
        assert_eq!(run(&[""]).await.1, Err(SPEC_USAGE.into()));
        assert_eq!(
            run(&["drift"]).await,
            (
                vec![
                    "home: did not answer: refused".to_string(),
                    "no spec drift found; a schedule rule running spec-converge writes one per repo"
                        .to_string()
                ],
                Ok(())
            )
        );
    }
}
