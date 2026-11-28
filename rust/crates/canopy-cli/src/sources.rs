//! `canopy source` and `canopy sources` (the `case "source"` arm of
//! src/cli/index.ts): the extra folders the config names, one line each,
//! as `loadConfig` reads them; `source add` (a local folder, a folder on
//! an ssh host, or a Forgejo forge) and `source rm`, which write
//! config.json through canopy-core's `add_source_at` and
//! `remove_source_at`, byte for byte as `addSource` and `removeSource`
//! write it. `--token` stays in the arguments here, as index.ts leaves it
//! for `source add --forgejo --token`, which names a Forgejo token's file.

use crate::render::Paint;
use canopy_core::host::is_ssh_host;
use canopy_core::pathx::resolve;
use canopy_core::store::{SourceInput, add_source_at, remove_source_at};
use canopy_core::types::{Source, SourcePlace};

/// The listing's lines: a source's label, its id, and where it is.
pub fn source_lines(sources: &[Source], paint: Paint) -> Vec<String> {
    if sources.is_empty() {
        return vec![paint.dim("no extra folders — canopy source add <dir> [--host h]")];
    }
    sources
        .iter()
        .map(|s| {
            let at = match &s.place {
                SourcePlace::Forgejo { url, .. } => format!("{}{url}", paint.sky("forgejo ")),
                SourcePlace::Ssh { host, path } => {
                    format!("{}{path}", paint.sky(&format!("{host}:")))
                }
                SourcePlace::Local { path } => path.clone(),
            };
            format!(
                "{} {}  {at}",
                paint.bold(&s.label),
                paint.dim(&format!("({})", s.id))
            )
        })
        .collect()
}

/// `canopy source [add|rm]` on the config in `config_dir`, paths resolved
/// against this process's folder: the lines it prints, or its failure.
pub fn source_cmd(
    mut args: Vec<String>,
    config_dir: &str,
    paint: Paint,
) -> Result<Vec<String>, String> {
    let sub = if args.is_empty() {
        String::new()
    } else {
        args.remove(0)
    };
    match sub.as_str() {
        // args.shift() of nothing, or of "", is no sub-command
        "" => {
            let cfg = canopy_core::store::load_config_at(config_dir).map_err(|e| e.to_string())?;
            Ok(source_lines(
                &canopy_core::store::stored_sources(&cfg),
                paint,
            ))
        }
        "add" => {
            let host = crate::opt(&mut args, "--host");
            let label = crate::opt(&mut args, "--label").filter(|l| !l.is_empty());
            let forgejo = crate::opt(&mut args, "--forgejo");
            let token = crate::opt(&mut args, "--token");
            if let Some(url) = forgejo {
                let stored = add_source_at(
                    config_dir,
                    &SourceInput::Forgejo {
                        url,
                        token_file: token.filter(|t| !t.is_empty()),
                        label,
                    },
                )?;
                return Ok(vec![added("listing", &stored, paint)]);
            }
            if args.is_empty() {
                return Err("usage: canopy source add <dir> [--host h] [--label l]".into());
            }
            let dir = args.remove(0);
            let input = match host {
                Some(host) if !is_ssh_host(&host) => {
                    return Err(format!("not an ssh host alias: {host}"));
                }
                Some(host) => SourceInput::Ssh {
                    host,
                    path: dir,
                    label,
                },
                // stored as given: the UI resolves and checks a path when it
                // adds one, and shows a scan error on the folder if this one
                // is wrong
                None => SourceInput::Local {
                    path: resolve(&dir),
                    label,
                },
            };
            let stored = add_source_at(config_dir, &input)?;
            Ok(vec![added("scanning", &stored, paint)])
        }
        "rm" => {
            if args.is_empty() {
                return Err("usage: canopy source rm <id>".into());
            }
            let left = remove_source_at(config_dir, &args.remove(0))?;
            Ok(vec![format!(
                "{} removed {}",
                paint.moss("✓"),
                paint.dim(&format!("({} left)", left.len()))
            )])
        }
        other => Err(format!("unknown source command: {other}")),
    }
}

/// "✓ scanning <label> (<id>) from the next canopy ui"
fn added(verb: &str, stored: &serde_json::Value, paint: Paint) -> String {
    let field = |k: &str| canopy_core::js::field(stored, k);
    format!(
        "{} {verb} {} {} from the next canopy ui",
        paint.moss("✓"),
        paint.bold(&field("label")),
        paint.dim(&format!("({})", field("id")))
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn words(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn one_line_per_folder_and_a_hint_when_there_are_none() {
        let plain = Paint::default();
        assert_eq!(
            source_lines(&[], plain),
            ["no extra folders — canopy source add <dir> [--host h]"]
        );
        let raw = json!({"sources": [
            {"id": "work", "label": "Work", "kind": "local", "path": "/w"},
            {"id": "mini", "label": "mini dev", "kind": "ssh", "host": "mini", "path": "/home/e/dev"},
            {"id": "forge", "label": "Forge", "kind": "forgejo", "url": "https://git.example", "tokenFile": "/t"},
            {"id": "bad", "label": "no path", "kind": "local"}
        ]});
        assert_eq!(
            source_lines(&canopy_core::store::stored_sources(&raw), plain),
            [
                "Work (work)  /w",
                "mini dev (mini)  mini:/home/e/dev",
                "Forge (forge)  forgejo https://git.example",
            ]
        );
        let painted = source_lines(
            &canopy_core::store::stored_sources(&json!({"sources": [raw["sources"][1].clone()]})),
            Paint { color: true },
        );
        assert_eq!(
            painted[0],
            format!(
                "{} {}  {}/home/e/dev",
                Paint { color: true }.bold("mini dev"),
                Paint { color: true }.dim("(mini)"),
                Paint { color: true }.sky("mini:")
            )
        );
    }

    #[test]
    fn add_and_rm_write_the_config_and_say_what_they_did() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().to_string_lossy().into_owned();
        let plain = Paint::default();
        assert_eq!(
            source_cmd(
                words(&["add", "/srv/work/", "--label", "Work Stuff"]),
                &d,
                plain
            ),
            Ok(vec![
                "✓ scanning Work Stuff (work-stuff) from the next canopy ui".to_string()
            ])
        );
        assert_eq!(
            source_cmd(words(&["add", "/home/x/dev", "--host", "mini"]), &d, plain),
            Ok(vec![
                "✓ scanning mini:dev (mini-dev) from the next canopy ui".to_string()
            ])
        );
        assert_eq!(
            source_cmd(
                words(&["add", "--forgejo", "https://git.example", "--token", "~/t"]),
                &d,
                plain
            ),
            Ok(vec![
                "✓ listing git.example (git-example) from the next canopy ui".to_string()
            ])
        );
        assert_eq!(
            source_cmd(words(&["add", "/x", "--host", "bad host"]), &d, plain),
            Err("not an ssh host alias: bad host".into())
        );
        assert_eq!(
            source_cmd(
                words(&["add", "--forgejo", "https://git.example"]),
                &d,
                plain
            ),
            Err("already added as git.example".into())
        );
        assert_eq!(
            source_cmd(words(&["add"]), &d, plain),
            Err("usage: canopy source add <dir> [--host h] [--label l]".into())
        );
        let cfg = canopy_core::store::load_config_at(&d).unwrap();
        assert_eq!(
            cfg["sources"],
            json!([
                {"id": "work-stuff", "label": "Work Stuff", "kind": "local", "path": "/srv/work"},
                {"id": "mini-dev", "label": "mini:dev", "kind": "ssh", "host": "mini", "path": "/home/x/dev"},
                {"id": "git-example", "label": "git.example", "kind": "forgejo", "url": "https://git.example", "tokenFile": "~/t"}
            ])
        );
        assert_eq!(
            source_cmd(words(&["rm", "mini-dev"]), &d, plain),
            Ok(vec!["✓ removed (2 left)".to_string()])
        );
        assert_eq!(
            source_cmd(words(&["rm", "nosuch"]), &d, plain),
            Ok(vec!["✓ removed (2 left)".to_string()])
        );
        assert_eq!(
            source_cmd(words(&["rm"]), &d, plain),
            Err("usage: canopy source rm <id>".into())
        );
        assert_eq!(
            source_cmd(words(&["frob"]), &d, plain),
            Err("unknown source command: frob".into())
        );
        assert_eq!(
            source_cmd(words(&["--token", "t"]), &d, plain),
            Err("unknown source command: --token".into())
        );
    }

    #[test]
    fn a_flag_with_nothing_after_it_stays_and_is_read_as_the_folder() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().to_string_lossy().into_owned();
        let out = source_cmd(words(&["add", "--host"]), &d, Paint::default()).unwrap();
        assert_eq!(out, ["✓ scanning --host (host) from the next canopy ui"]);
        let cfg = canopy_core::store::load_config_at(&d).unwrap();
        assert_eq!(cfg["sources"][0]["path"], json!(resolve("--host")));
    }
}
