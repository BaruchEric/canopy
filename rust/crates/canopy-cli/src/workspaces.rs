//! The local desktop commands from cli/index.ts.
use crate::render::Paint;
use canopy_core::desk::Desk;
use canopy_core::openers::{open_group, open_in};
use canopy_core::pathx::resolve;
use canopy_core::route::{Routing, resolve_agent};
use canopy_core::store::{load_config_at, workspaces};
use canopy_core::types::is_opener_id;
use serde_json::{Value, json};

fn app_option(args: &mut Vec<String>, default: &str) -> Result<String, String> {
    let app = crate::opt(args, "--app").unwrap_or_else(|| default.into());
    if !is_opener_id(&app) {
        return Err(format!(
            "unknown app: {app} (use kitty, terminal, code, finder, agent, or herdr)"
        ));
    }
    Ok(app)
}

async fn read(dir: String) -> Result<Value, String> {
    tokio::task::spawn_blocking(move || load_config_at(&dir).map_err(|e| e.to_string()))
        .await
        .map_err(|e| e.to_string())?
}

pub async fn open(desk: &dyn Desk, mut args: Vec<String>) -> Result<(), String> {
    let app = app_option(&mut args, "kitty")?;
    let path = resolve(args.first().ok_or("usage: canopy open <repo>")?);
    let cfg = read(desk.config_dir()).await?;
    let agent = resolve_agent(&Routing::from_config(&cfg), &path, "shell", None, None);
    open_in(desk, &app, &path, &agent.settings, false).await
}

pub async fn command(
    desk: &dyn Desk,
    args: Vec<String>,
    paint: Paint,
) -> Result<Vec<String>, String> {
    let mut args = args.into_iter();
    let sub = args.next().unwrap_or_default();
    let dir = desk.config_dir();
    match sub.as_str() {
        "" => {
            let cfg = read(dir).await?;
            let mut lines = Vec::new();
            for ws in cfg["workspaces"].as_array().unwrap() {
                let repos = ws["repos"].as_array().unwrap();
                lines.push(format!(
                    "{} {}",
                    paint.bold(ws["name"].as_str().unwrap()),
                    paint.dim(&format!("({})", repos.len()))
                ));
                for repo in repos {
                    lines.push(format!(
                        "  {} {}",
                        paint.lichen("▸"),
                        repo.as_str().unwrap()
                    ));
                }
            }
            if lines.is_empty() {
                lines.push(paint.dim("no workspaces yet — canopy ws create <name> <dirs...>"));
            }
            Ok(lines)
        }
        "add" | "create" => {
            let name = args
                .next()
                .ok_or_else(|| format!("usage: canopy ws {sub} <name> <dirs...>"))?;
            let paths: Vec<String> = args.map(|p| resolve(&p)).collect();
            if paths.is_empty() {
                return Err("list at least one repo dir".into());
            }
            let line = format!(
                "{} workspace {} updated",
                paint.moss("✓"),
                paint.bold(&name)
            );
            tokio::task::spawn_blocking(move || {
                workspaces::upsert(&dir, Some(&json!(name)), &paths)
            })
            .await
            .map_err(|e| e.to_string())??;
            Ok(vec![line])
        }
        "rm" => {
            let name = args.next().ok_or("usage: canopy ws rm <name> [dir]")?;
            let repo = args.next().filter(|p| !p.is_empty()).map(|p| resolve(&p));
            tokio::task::spawn_blocking(move || {
                workspaces::remove(&dir, Some(&json!(name)), repo.as_deref())
            })
            .await
            .map_err(|e| e.to_string())??;
            Ok(vec![format!("{} removed", paint.moss("✓"))])
        }
        "open" => {
            let mut rest = args.collect();
            let app = app_option(&mut rest, "code")?;
            let name = rest.first().ok_or("usage: canopy ws open <name>")?;
            let cfg = read(dir).await?;
            let ws = cfg["workspaces"]
                .as_array()
                .unwrap()
                .iter()
                .find(|w| w["name"] == name.as_str())
                .ok_or_else(|| format!("unknown workspace: {name}"))?;
            let paths = ws["repos"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_owned())
                .collect::<Vec<_>>();
            let routes = Routing::from_config(&cfg);
            open_group(
                desk,
                &app,
                name,
                &paths,
                &|p| resolve_agent(&routes, p, "shell", None, None).settings,
                workspaces::effective_primary(ws),
            )
            .await?;
            Ok(vec![])
        }
        other => Err(format!("unknown ws command: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use canopy_core::desk::Recorder;

    #[tokio::test]
    async fn opens_one_repo_and_a_workspace_through_the_chosen_app() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_str().unwrap();
        let desk = Recorder::new("linux", &["code"], dir);
        let args = |s: &[&str]| s.iter().map(|p| p.to_string()).collect();
        open(&desk, args(&["/a", "--app", "code"])).await.unwrap();
        command(
            &desk,
            args(&["create", "both", "/a", "/b"]),
            Paint::default(),
        )
        .await
        .unwrap();
        command(&desk, args(&["open", "both"]), Paint::default())
            .await
            .unwrap();
        let file = format!("{dir}/workspaces/both.code-workspace");
        assert_eq!(
            desk.seen(),
            vec![
                vec![String::from("code"), "/a".into()],
                vec![String::from("code"), file.clone()]
            ]
        );
        let stored: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        assert_eq!(stored["folders"], json!([{"path":"/a"},{"path":"/b"}]));
    }
}
