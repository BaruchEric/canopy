//! Local launcher commands from cli/index.ts.
use crate::{flag, opt, render::Paint};
use canopy_core::{
    js::{self, template},
    launcher,
    pathx::resolve,
    store::{config_dir, launch_for},
};
use serde_json::{Map, Value, json};

#[derive(Debug, PartialEq, Eq)]
pub struct LaunchArgs {
    pub repo: Option<String>,
    pub lines: Map<String, Value>,
    pub action: Action,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    List,
    Here,
    Pr(String),
    Remove(String),
    Release(String),
}

/// Parse options before the repo and tag, in the same order as the Bun CLI.
pub fn parse(mut rest: Vec<String>) -> LaunchArgs {
    let pr = opt(&mut rest, "--pr");
    let here = flag(&mut rest, "--here");
    let remove = opt(&mut rest, "--rm");
    let mut lines = Map::new();
    for (option, field) in [
        ("--build", "build"),
        ("--run", "run"),
        ("--asset", "asset"),
        ("--open", "launch"),
    ] {
        if let Some(value) = opt(&mut rest, option) {
            lines.insert(field.into(), json!(value));
        }
    }
    let action = if let Some(key) = remove {
        Action::Remove(key)
    } else if let Some(number) = pr {
        Action::Pr(number)
    } else if here {
        Action::Here
    } else if let Some(tag) = rest.get(1) {
        Action::Release(tag.clone())
    } else {
        Action::List
    };
    LaunchArgs {
        repo: rest.into_iter().next(),
        lines,
        action,
    }
}

pub async fn command(args: LaunchArgs, paint: Paint) -> Result<Vec<String>, String> {
    let path = resolve(
        args.repo
            .as_deref()
            .ok_or("usage: canopy launch <repo> [tag] [--pr N] [--here] [--rm build]")?,
    );
    let dir = config_dir();
    if !args.lines.is_empty() {
        canopy_core::store::patch_launch_at(&dir, &path, args.lines)?;
        let saved = format!("{} launch settings saved", paint.moss("✓"));
        if args.action == Action::List {
            return Ok(vec![saved]);
        }
        println!("{saved}");
    }
    let config = canopy_core::store::load_config_at(&dir).map_err(|e| e.to_string())?;
    let settings = launch_for(&config, &path);
    let name = path.rsplit('/').next().unwrap_or(&path);
    let repo = launcher::LaunchRepo {
        id: &path,
        path: &path,
        name,
        host: None,
    };
    if args.action != Action::List {
        return run_action(&dir, repo, args.action, &settings, paint).await;
    }
    let builds = launcher::builds(&dir, &path, false, &settings, |_| false).await;
    let mut out = vec![paint.bold("builds here")];
    if builds.is_empty() {
        out.push(paint.dim("  none — canopy launch <repo> <tag>, --pr N, or --here"));
    }
    for build in builds {
        let mut meta = Vec::new();
        if js::truthy_at(&build, "launches") {
            meta.push(format!("{}×", template(build.get("launches"))));
        }
        if js::truthy_at(&build, "running") {
            meta.push(paint.sky("running"));
        }
        out.push(format!(
            "  {} {} {} {}",
            paint.lichen("▸"),
            paint.bold(&template(build.get("label"))),
            paint.dim(build["what"].as_str().unwrap_or("nothing launchable")),
            meta.join(" ")
        ));
    }
    let (releases, pulls) = tokio::join!(
        launcher::releases(name, &path, &settings),
        launcher::pulls(name, &path)
    );
    out.push(paint.bold("releases"));
    append_listing(&mut out, releases, paint, |row| {
        let pre = if js::truthy_at(&row, "prerelease") {
            paint.dim(" pre")
        } else {
            String::new()
        };
        format!(
            "  {} {}{} {}",
            paint.lichen("▸"),
            paint.bold(&template(row.get("tag"))),
            pre,
            paint.dim(row["pick"].as_str().unwrap_or("no asset for this machine"))
        )
    });
    out.push(paint.bold("open pull requests"));
    append_listing(&mut out, pulls, paint, |pull| {
        format!(
            "  {} {} {} {}",
            paint.lichen("▸"),
            paint.bold(&format!("#{}", pull.number)),
            pull.title,
            paint.dim(&pull.author)
        )
    });
    Ok(out)
}

fn append_listing<T>(
    out: &mut Vec<String>,
    result: Result<Vec<T>, launcher::LauncherError>,
    paint: Paint,
    format_row: impl Fn(T) -> String,
) {
    match result {
        Err(error) => out.push(paint.dim(&format!("  {}", error.message))),
        Ok(rows) if rows.is_empty() => out.push(paint.dim("  none")),
        Ok(rows) => out.extend(rows.into_iter().take(10).map(format_row)),
    }
}

async fn run_action(
    dir: &str,
    repo: launcher::LaunchRepo<'_>,
    action: Action,
    settings: &Value,
    paint: Paint,
) -> Result<Vec<String>, String> {
    use canopy_core::launch::{BuildRef, build_key};
    let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let service = launcher::Launcher::new(move |frame| {
        if frame["type"] == "job" {
            let _ = tx.send(frame);
        }
    });
    let reference = match action {
        Action::Release(tag) => {
            if !canopy_core::launch::is_safe_tag(&tag) {
                return Err(format!("not a tag: {tag}"));
            }
            BuildRef::Release { tag }
        }
        Action::Remove(key) => {
            service
                .remove(dir, repo, &key)
                .await
                .map_err(|e| e.message)?;
            return Ok(vec![format!("{} removed {key}", paint.moss("✓"))]);
        }
        Action::Here => BuildRef::Local,
        Action::Pr(word) => {
            if word.is_empty() || !word.bytes().all(|b| b.is_ascii_digit()) {
                return Err(format!("not a pull request number: {word}"));
            }
            BuildRef::Pr {
                number: js::number_of(&word),
            }
        }
        Action::List => unreachable!(),
    };
    let key = build_key(&reference);
    let accepted = if let BuildRef::Release { tag } = &reference {
        if service
            .builds(dir, repo, settings)
            .await
            .iter()
            .any(|b| b["key"] == key)
        {
            return launch(&service, dir, repo, &key, settings, paint).await;
        }
        service.install(dir, repo, tag, None, settings).await
    } else {
        service.build(dir, repo, &reference, settings).await
    }
    .map_err(|e| e.message)?;
    let mut seen = 0;
    while let Some(frame) = events.recv().await {
        let job = &frame["job"];
        if job["id"] != accepted["id"] {
            continue;
        }
        if let Some(lines) = job["lines"].as_array() {
            for line in lines.iter().skip(seen).filter_map(Value::as_str) {
                println!("{}", paint.dim(line));
            }
            seen = lines.len();
        }
        let status = job["status"].as_str().unwrap_or_default();
        if status == "working" {
            continue;
        }
        let title = job["title"].as_str().unwrap_or_default();
        if status != "done" {
            let error = job["error"]
                .as_str()
                .map(|err| format!(": {err}"))
                .unwrap_or_default();
            return Err(format!("{title} {status}{error}"));
        }
        println!("{} {title}", paint.moss("✓"));
        if !matches!(reference, BuildRef::Release { .. }) && !js::truthy_at(settings, "run") {
            return Ok(if matches!(reference, BuildRef::Pr { .. }) {
                vec![paint.dim("no run line set; the worktree is built but not launched")]
            } else {
                vec![]
            });
        }
        return launch(&service, dir, repo, &key, settings, paint).await;
    }
    Err("launcher stopped before the build finished".into())
}

async fn launch(
    service: &launcher::Launcher,
    dir: &str,
    repo: launcher::LaunchRepo<'_>,
    key: &str,
    settings: &Value,
    paint: Paint,
) -> Result<Vec<String>, String> {
    let build = service
        .launch(dir, repo, key, settings)
        .await
        .map_err(|e| e.message)?;
    Ok(vec![format!(
        "{} {} {} {}",
        paint.moss("▶"),
        paint.bold(&template(build.get("label"))),
        paint.dim(build["what"].as_str().unwrap_or_default()),
        paint.dim(&format!("({}× so far)", template(build.get("launches"))))
    )])
}
