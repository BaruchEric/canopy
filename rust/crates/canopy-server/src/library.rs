//! The workspace Library's HTTP adapter (the `Library` in
//! `src/core/library.ts`).  The dashboard and its API live in the Python
//! adapter shipped under `lib/devhub`; canopy owns one worker per server and
//! proxies requests to it only after the normal caller/origin gate has run.
//!
//! The worker is deliberately lazy.  Starting canopy must not scan a large
//! workspace just because the page loaded; the first Library request starts
//! Python, waits for its `CANOPY_LIBRARY_READY` line, and then forwards the
//! request with the worker-only token.

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, HOST, HeaderValue};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use canopy_auth::{OriginPolicy, Req, library_origin_allowed};
use canopy_core::library::{NO_PYTHON, adapter_path, library_args};
use rand::Rng as _;
use serde_json::{Value, json};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{Mutex, watch};

// Bun caps requests at its largest route limit plus one MiB. Incubator
// intake permits one MiB of multipart overhead above the input files.
const REQUEST_MAX: usize = crate::intake::BODY_MAX + 1024 * 1024;
const WORKER_TIMEOUT: Duration = Duration::from_secs(180);

struct Worker {
    port: u16,
    token: String,
    child: Child,
}

#[derive(Default)]
struct Inner {
    worker: Option<Worker>,
}

/// One lazy, authenticated Library worker for the server's launch root.
pub struct Library {
    root: String,
    config_dir: String,
    canopy_dir: String,
    token: String,
    policy: OriginPolicy,
    inner: Mutex<Inner>,
    stopped: watch::Sender<bool>,
    client: reqwest::Client,
}

impl Library {
    /// Construct a worker owner.  `root` is canonical in the server's normal
    /// startup path, just as the Bun server's `libraryArgs` receives it.
    pub fn new(
        root: impl Into<String>,
        config_dir: impl Into<String>,
        canopy_dir: impl Into<String>,
        policy: OriginPolicy,
    ) -> Library {
        let root = root.into();
        let mut bytes = [0_u8; 32];
        rand::rng().fill_bytes(&mut bytes);
        let token = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(WORKER_TIMEOUT)
            .build()
            .expect("loopback Library HTTP client");
        Library {
            root,
            config_dir: config_dir.into(),
            canopy_dir: canopy_dir.into(),
            token,
            policy,
            inner: Mutex::new(Inner::default()),
            stopped: watch::channel(false).0,
            client,
        }
    }

    /// Stop the worker, if the server had started it.
    pub async fn stop(&self) {
        self.stopped.send_replace(true);
        let worker = self.inner.lock().await.worker.take();
        if let Some(mut worker) = worker {
            let _ = worker.child.kill().await;
            let _ = worker.child.wait().await;
        }
    }

    /// Ask a running worker to rebuild its manifest.  A worker which has not
    /// been started is left alone; its first request performs the build.
    pub async fn refresh(&self) -> Result<(), String> {
        let Some((port, token)) = self.worker_info().await? else {
            return Ok(());
        };
        self.client
            .post(format!("http://127.0.0.1:{port}/refresh"))
            .header("X-Canopy-Library", token)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Check the request origin before starting or contacting the worker.
    pub async fn handle(&self, req: Request) -> Response {
        if !self.origin_allowed(&req) {
            return json_response(StatusCode::FORBIDDEN, json!({ "error": "Foreign origin" }));
        }
        if req.method() != Method::GET && req.method() != Method::POST {
            return json_response(
                StatusCode::METHOD_NOT_ALLOWED,
                json!({"error":"Method not allowed"}),
            );
        }
        let path = req.uri().path().to_string();
        let query = req.uri().query().map(str::to_string);
        let is_ready = path == "/api/library";
        let method = req.method().clone();
        let content_type = req
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let (port, token) = match self.ensure_worker().await {
            Ok(worker) => worker,
            Err(error) => {
                return json_response(StatusCode::SERVICE_UNAVAILABLE, json!({ "error": error }));
            }
        };
        if is_ready {
            return json_response(StatusCode::OK, json!({ "ready": true, "root": self.root }));
        }
        let body = if method == Method::POST {
            let (parts, body) = req.into_parts();
            let Some(bytes) = crate::body::body_up_to(&parts.headers, body, REQUEST_MAX).await
            else {
                return json_response(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    json!({"error":"that body is too large"}),
                );
            };
            bytes
        } else {
            Vec::new()
        };
        let worker_path = path
            .strip_prefix("/library")
            .filter(|rest| rest.is_empty() || rest.starts_with('/'))
            .unwrap_or(path.as_str());
        let worker_path = if worker_path.is_empty() {
            "/"
        } else {
            worker_path
        };
        let target = match query {
            Some(query) => format!("{worker_path}?{query}"),
            None => worker_path.to_string(),
        };
        let url = format!("http://127.0.0.1:{port}{target}");
        let mut outgoing = self
            .client
            .request(
                reqwest::Method::from_bytes(method.as_str().as_bytes())
                    .unwrap_or(reqwest::Method::GET),
                url,
            )
            .header("X-Canopy-Library", token);
        // Only Content-Type crosses the adapter boundary, matching the Bun
        // proxy.  The worker's token is never copied from the browser.
        if let Some(content_type) = content_type {
            outgoing = outgoing.header(CONTENT_TYPE.as_str(), content_type);
        }
        if !body.is_empty() {
            outgoing = outgoing.body(body);
        }
        match outgoing.send().await {
            Ok(response) => proxy_response(response),
            Err(error) => json_response(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({ "error": error.to_string() }),
            ),
        }
    }

    fn origin_allowed(&self, req: &Request) -> bool {
        let host = req
            .headers()
            .get(HOST)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("localhost");
        let target = req
            .uri()
            .path_and_query()
            .map_or("/", |value| value.as_str());
        let Ok(mut judged) = Req::from_target(req.method().as_str(), host, target) else {
            return false;
        };
        for (name, value) in req.headers() {
            let Ok(value) = value.to_str() else { continue };
            judged = judged.with_header(name.as_str(), value);
        }
        library_origin_allowed(&judged, &self.policy)
    }

    async fn worker_info(&self) -> Result<Option<(u16, String)>, String> {
        let mut inner = self.inner.lock().await;
        if *self.stopped.borrow() {
            return Err("Library stopped".into());
        }
        if let Some(worker) = inner.worker.as_mut() {
            match worker.child.try_wait() {
                Ok(None) => return Ok(Some((worker.port, worker.token.clone()))),
                Ok(Some(_)) => inner.worker = None,
                Err(error) => {
                    inner.worker = None;
                    return Err(error.to_string());
                }
            }
        }
        Ok(None)
    }

    async fn ensure_worker(&self) -> Result<(u16, String), String> {
        let mut inner = self.inner.lock().await;
        if *self.stopped.borrow() {
            return Err("Library stopped".into());
        }
        if let Some(worker) = inner.worker.as_mut() {
            match worker.child.try_wait() {
                Ok(None) => return Ok((worker.port, worker.token.clone())),
                Ok(Some(_)) => inner.worker = None,
                Err(error) => {
                    inner.worker = None;
                    return Err(error.to_string());
                }
            }
        }
        let mut stop = self.stopped.subscribe();
        let worker = tokio::select! {
            _ = stop.wait_for(|stopped| *stopped) => return Err("Library stopped".into()),
            worker = self.launch() => worker?,
        };
        let answer = (worker.port, worker.token.clone());
        inner.worker = Some(worker);
        Ok(answer)
    }

    async fn launch(&self) -> Result<Worker, String> {
        let adapter = adapter_path(&self.canopy_dir);
        let canonical = tokio::fs::canonicalize(&self.root)
            .await
            .map_err(|e| canopy_core::fserr::bun_message(&e, "realpath", &self.root))?
            .to_string_lossy()
            .into_owned();
        let mut args = library_args(&adapter, &self.config_dir, &canonical);
        args.push("__serve".into());
        let mut command = Command::new("python3");
        command
            .arg("-u")
            .args(args)
            .env("CANOPY_LIBRARY_TOKEN", &self.token)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = command.spawn().map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                NO_PYTHON.into()
            } else {
                error.to_string()
            }
        })?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Library worker has no stdout".to_string())?;
        let mut stderr = child.stderr.take().ok_or("Library worker has no stderr")?;
        let stderr_task = tokio::spawn(async move {
            let mut tail = std::collections::VecDeque::with_capacity(4000);
            let mut buf = [0u8; 4096];
            while let Ok(n @ 1..) = stderr.read(&mut buf).await {
                tail.extend(&buf[..n]);
                tail.drain(..tail.len().saturating_sub(4000));
            }
            String::from_utf8_lossy(tail.make_contiguous()).into_owned()
        });
        let mut stdout = BufReader::new(stdout);
        let ready = tokio::time::timeout(WORKER_TIMEOUT, async {
            let mut line = String::new();
            while stdout
                .read_line(&mut line)
                .await
                .map_err(|error| error.to_string())?
                != 0
            {
                if let Some(port) = line.trim_end().strip_prefix("CANOPY_LIBRARY_READY ")
                    && let Ok(port) = port.parse::<u16>()
                    && port != 0
                {
                    return Ok(port);
                }
                line.clear();
            }
            Err::<u16, String>("Library exited before it was ready".into())
        })
        .await;
        let port = match ready {
            Ok(Ok(port)) => port,
            Ok(Err(error)) => {
                let _ = child.kill().await;
                let status = child.wait().await.ok();
                let stderr = stderr_task.await.unwrap_or_default();
                let detail = if stderr.trim().is_empty() {
                    status
                        .and_then(|status| status.code())
                        .map_or(error, |code| format!("Library exited ({code})"))
                } else {
                    stderr.trim().to_string()
                };
                return Err(detail);
            }
            Err(_) => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                let _ = stderr_task.await;
                return Err(
                    "Library scan timed out. Retry or use a smaller workspace folder.".into(),
                );
            }
        };
        // Keep draining stderr for the life of the child.  Python's adapter
        // writes diagnostics there and must never block on a full pipe.
        tokio::spawn(async move {
            let _ = tokio::io::copy(&mut stdout, &mut tokio::io::sink()).await;
        });
        Ok(Worker {
            port,
            token: self.token.clone(),
            child,
        })
    }
}

/// The app router's handler for `/api/library` and `/library...`.
pub async fn route(State(state): State<Arc<crate::app::AppState>>, req: Request) -> Response {
    let Some(library) = state.library.get() else {
        return json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "error": "Library is not ready" }),
        );
    };
    library.handle(req).await
}

fn json_response(status: StatusCode, body: Value) -> Response {
    crate::routes::bun_json(status, body)
}

fn proxy_response(response: reqwest::Response) -> Response {
    let status = StatusCode::from_u16(response.status().as_u16())
        .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let content_type = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("application/json")
        .to_string();
    let stream = futures_util::stream::try_unfold(response, |mut response| async move {
        Ok::<_, reqwest::Error>(response.chunk().await?.map(|bytes| (bytes, response)))
    });
    let mut output = Response::new(Body::from_stream(stream));
    *output.status_mut() = status;
    if let Ok(value) = HeaderValue::from_str(&content_type) {
        output.headers_mut().insert(CONTENT_TYPE, value);
    }
    output
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    output
        .headers_mut()
        .insert("x-frame-options", HeaderValue::from_static("SAMEORIGIN"));
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use canopy_core::version::canopy_dir;
    use std::fs;

    fn request(method: Method, path: &str, body: Option<&str>) -> Request {
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header(HOST, "127.0.0.1:7850");
        if body.is_some() {
            builder = builder.header(CONTENT_TYPE, "application/json");
        }
        builder
            .body(body.map_or_else(Body::empty, |text| Body::from(text.to_string())))
            .unwrap()
    }

    #[tokio::test]
    async fn lazy_worker_serves_ready_manifest_state_and_refresh() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("workspace");
        fs::create_dir_all(root.join("_devhub")).unwrap();
        let original = json!({"categories":{"apps":{"label":"Apps","keywords":["app"]}},
            "ignore":["_devhub"],"overrides":{},"links":{},"notes":{"alpha":"Migrated note"},
            "host_root":"/old/root","trusted_origins":["https://old.example"],"helper_port":7333});
        fs::write(root.join("_devhub/categories.json"), original.to_string()).unwrap();
        fs::write(root.join("_devhub/tags.json"), r#"{"alpha":["imported"]}"#).unwrap();
        for (name, description) in [
            ("alpha", "Fixture"),
            ("beta", "&nbsp; A fixture &amp; project."),
        ] {
            let project = root.join("apps").join(name);
            fs::create_dir_all(&project).unwrap();
            fs::write(
                project.join("README.md"),
                format!("# {name}\n\n{description}\n"),
            )
            .unwrap();
            fs::write(
                project.join("package.json"),
                json!({"name":name,"scripts":{"dev":"vite"},"devDependencies":{"vite":"*"}})
                    .to_string(),
            )
            .unwrap();
            assert!(
                Command::new("git")
                    .args(["init", "--quiet"])
                    .arg(&project)
                    .status()
                    .await
                    .unwrap()
                    .success()
            );
        }
        let root = fs::canonicalize(root).unwrap();
        let config = base.path().join("config");
        let library = Library::new(
            root.to_str().unwrap(),
            config.to_str().unwrap(),
            canopy_dir(),
            OriginPolicy::default(),
        );

        let manifest_first = library
            .handle(request(Method::GET, "/library/manifest", None))
            .await;
        assert_eq!(manifest_first.status(), StatusCode::OK);

        let ready = library
            .handle(request(Method::GET, "/api/library", None))
            .await;
        assert_eq!(ready.status(), StatusCode::OK);
        let ready_body = to_bytes(ready.into_body(), 1 << 20).await.unwrap();
        let ready: Value = serde_json::from_slice(&ready_body).unwrap();
        assert_eq!(ready["ready"], true);
        assert_eq!(ready["root"], root.to_string_lossy().as_ref());

        let manifest = library
            .handle(request(Method::GET, "/library/manifest", None))
            .await;
        assert_eq!(manifest.status(), StatusCode::OK);
        assert_eq!(manifest.headers().get(CACHE_CONTROL).unwrap(), "no-store");
        assert_eq!(
            manifest.headers().get("x-frame-options").unwrap(),
            "SAMEORIGIN"
        );
        let manifest_body = to_bytes(manifest.into_body(), 8 << 20).await.unwrap();
        let manifest: Value = serde_json::from_slice(&manifest_body).unwrap();
        assert_eq!(
            manifest["categories"]["apps"]["projects"][0]["name"],
            "alpha"
        );

        let state = library
            .handle(request(Method::GET, "/library/api/dev/state", None))
            .await;
        assert_eq!(state.status(), StatusCode::OK);
        let state: Value =
            serde_json::from_slice(&to_bytes(state.into_body(), 1 << 20).await.unwrap()).unwrap();
        assert_eq!(state, json!({"ok": true, "running": {}}));

        let dir = std::path::PathBuf::from(canopy_core::library::library_state_dir(
            config.to_str().unwrap(),
            root.to_str().unwrap(),
        ));
        let read = |path: &std::path::Path| -> Value {
            serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
        };
        let migrated = read(&dir.join("categories.json"));
        assert_eq!(migrated["notes"]["alpha"], "Migrated note");
        assert_eq!(migrated["host_root"], root.to_str().unwrap());
        assert_eq!(migrated["trusted_origins"], json!([]));
        assert_eq!(
            manifest["categories"]["apps"]["projects"][1]["description"],
            "A fixture & project."
        );
        let dashboard = library
            .handle(request(Method::GET, "/library/", None))
            .await;
        assert_eq!(dashboard.status(), StatusCode::OK);
        let dashboard = String::from_utf8(
            to_bytes(dashboard.into_body(), 8 << 20)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(dashboard.contains("Canopy · Library"));
        assert!(dashboard.contains("Git cockpit →"));
        assert!(dashboard.contains("Search the library…"));
        assert!(!dashboard.contains("http://127.0.0.1:${DATA.helper_port}"));
        assert!(dashboard.matches("<script").count() >= 2);
        for (path, payload, status) in [
            (
                "cards/tag",
                json!({"project":"alpha","add":["new-tag"]}),
                StatusCode::OK,
            ),
            (
                "cards/note",
                json!({"project":"alpha","text":"Updated in Canopy"}),
                StatusCode::OK,
            ),
            (
                "ports/set",
                json!({"project":"alpha","dev_port":16410}),
                StatusCode::OK,
            ),
            (
                "ports/set",
                json!({"project":"beta","dev_port":16410}),
                StatusCode::CONFLICT,
            ),
        ] {
            let response = library
                .handle(request(
                    Method::POST,
                    &format!("/library/api/{path}"),
                    Some(&payload.to_string()),
                ))
                .await;
            assert_eq!(response.status(), status, "{path}");
        }
        assert_eq!(
            read(&dir.join("tags.json"))["alpha"],
            json!(["imported", "new-tag"])
        );
        assert_eq!(read(&root.join("_devhub/categories.json")), original);
        assert_eq!(
            read(&root.join("_devhub/tags.json")),
            json!({"alpha":["imported"]})
        );
        let ports = library
            .handle(request(Method::GET, "/library/api/ports/state", None))
            .await;
        assert_eq!(ports.status(), StatusCode::OK);
        let ports: Value =
            serde_json::from_slice(&to_bytes(ports.into_body(), 1 << 20).await.unwrap()).unwrap();
        assert_eq!(
            ports["rows"][0]["path"],
            root.join("apps/alpha").to_string_lossy().as_ref()
        );
        let devstatus = library
            .handle(request(
                Method::GET,
                &format!(
                    "/library/open?action=devstatus&path={}",
                    root.join("apps/alpha").to_string_lossy()
                ),
                None,
            ))
            .await;
        assert_eq!(devstatus.status(), StatusCode::OK);
        let devstatus: Value =
            serde_json::from_slice(&to_bytes(devstatus.into_body(), 1 << 20).await.unwrap())
                .unwrap();
        assert_eq!(devstatus["port"], 16410);
        let ports_page = library
            .handle(request(Method::GET, "/library/ports", None))
            .await;
        assert_eq!(ports_page.status(), StatusCode::OK);
        let ports_page = String::from_utf8(
            to_bytes(ports_page.into_body(), 8 << 20)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(ports_page.contains("data-path=\"${esc(r.path)}\""));
        let forbidden = library
            .handle(request(
                Method::GET,
                "/library/open?action=devstatus&path=/etc",
                None,
            ))
            .await;
        assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);
        let worker = read(&dir.join(".worker.json"));
        let ping = library
            .client
            .get(format!("http://127.0.0.1:{}/ping", worker["port"]))
            .send()
            .await
            .unwrap();
        assert_eq!(ping.status(), StatusCode::FORBIDDEN);
        let announce = Command::new("python3")
            .args(library_args(
                &adapter_path(&canopy_dir()),
                config.to_str().unwrap(),
                root.to_str().unwrap(),
            ))
            .args(["announce", "--project", "alpha", "--port", "16410"])
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .output()
            .await
            .unwrap();
        assert!(
            announce.status.success(),
            "{}",
            String::from_utf8_lossy(&announce.stderr)
        );
        assert!(String::from_utf8_lossy(&announce.stdout).contains("announced alpha :16410"));
        for args in [
            vec!["tag", "beta", "cli-tag"],
            vec!["relate", "alpha", "beta"],
            vec![
                "import",
                "https://example.org/docs",
                "--title",
                "Fixture docs",
                "--category",
                "apps",
            ],
        ] {
            let result = Command::new("python3")
                .args(library_args(
                    &adapter_path(&canopy_dir()),
                    config.to_str().unwrap(),
                    root.to_str().unwrap(),
                ))
                .args(args)
                .env("PYTHONDONTWRITEBYTECODE", "1")
                .output()
                .await
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
        library.refresh().await.unwrap();
        let refreshed = library
            .handle(request(Method::POST, "/library/refresh", Some("{}")))
            .await;
        assert_eq!(refreshed.status(), StatusCode::OK);
        let refreshed = library
            .handle(request(Method::GET, "/library/manifest", None))
            .await;
        let refreshed: Value =
            serde_json::from_slice(&to_bytes(refreshed.into_body(), 8 << 20).await.unwrap())
                .unwrap();
        assert!(
            refreshed["categories"]["apps"]["projects"][1]["tags"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tag| tag == "cli-tag")
        );
        assert_eq!(refreshed["references"][0]["title"], "Fixture docs");
        library.stop().await;
    }

    #[tokio::test]
    async fn sync_and_bulk_fetch_report_each_scratch_repos_result() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("workspace");
        fs::create_dir_all(root.join("_devhub")).unwrap();
        fs::write(
            root.join("_devhub/categories.json"),
            r#"{"categories":{"apps":{"label":"Apps","keywords":["app"]}},"ignore":["_devhub"],"overrides":{},"links":{},"notes":{}}"#,
        )
        .unwrap();
        for name in ["alpha", "beta"] {
            let project = root.join("apps").join(name);
            fs::create_dir_all(&project).unwrap();
            fs::write(project.join("README.md"), format!("# {name}\n\nFixture\n")).unwrap();
            fs::write(
                project.join("package.json"),
                r#"{"scripts":{"dev":"vite"}}"#,
            )
            .unwrap();
            assert!(
                Command::new("git")
                    .args(["init", "--quiet"])
                    .arg(&project)
                    .status()
                    .await
                    .unwrap()
                    .success()
            );
        }
        let root = fs::canonicalize(root).unwrap();
        let config = base.path().join("config");
        let library = Library::new(
            root.to_str().unwrap(),
            config.to_str().unwrap(),
            canopy_dir(),
            OriginPolicy::default(),
        );
        assert_eq!(
            library
                .handle(request(Method::GET, "/api/library", None))
                .await
                .status(),
            StatusCode::OK
        );
        let alpha = root.join("apps/alpha");
        let missing = base.path().join("missing-remote.git");
        assert!(
            Command::new("git")
                .args(["-C", alpha.to_str().unwrap(), "remote", "add", "origin"])
                .arg(&missing)
                .status()
                .await
                .unwrap()
                .success()
        );
        let sync_body = json!({"project":"alpha","action":"sync"}).to_string();
        let response = library
            .handle(request(Method::POST, "/library/api/git", Some(&sync_body)))
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        let result: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 1 << 20).await.unwrap())
                .unwrap();
        assert_eq!(result["git"]["dirty"], true);
        assert_eq!(result["ok"], false);
        assert_eq!(result["status"], "failed");
        assert!(
            !result["message"]
                .as_str()
                .unwrap_or_default()
                .contains("fetched")
        );

        for action in ["fetch", "sync"] {
            let body = json!({"action":action,"all":true}).to_string();
            let response = library
                .handle(request(Method::POST, "/library/api/git", Some(&body)))
                .await;
            assert_eq!(response.status(), StatusCode::OK, "{action}");
            let result: Value =
                serde_json::from_slice(&to_bytes(response.into_body(), 1 << 20).await.unwrap())
                    .unwrap();
            let rows = result["results"].as_array().unwrap();
            let alpha = rows.iter().find(|row| row["project"] == "alpha").unwrap();
            let beta = rows.iter().find(|row| row["project"] == "beta").unwrap();
            assert_eq!(alpha["ok"], false, "{action}: alpha");
            assert_eq!(alpha["status"], "failed", "{action}: alpha");
            assert_eq!(beta["ok"], true, "{action}: beta");
        }
        library.stop().await;
    }

    #[tokio::test]
    async fn stopping_during_startup_releases_all_waiting_requests() {
        let base = tempfile::tempdir().unwrap();
        let adapter_dir = base.path().join("lib/devhub");
        fs::create_dir_all(&adapter_dir).unwrap();
        fs::write(
            adapter_dir.join("canopy.py"),
            r#"
import pathlib, sys, time
root = pathlib.Path(sys.argv[sys.argv.index("--root") + 1])
(root / "started").touch()
time.sleep(60)
"#,
        )
        .unwrap();
        let dir = base.path().to_string_lossy().into_owned();
        let library = Arc::new(Library::new(&dir, &dir, &dir, OriginPolicy::default()));
        let request_ready = || {
            let library = library.clone();
            tokio::spawn(async move {
                library
                    .handle(request(Method::GET, "/api/library", None))
                    .await
            })
        };
        let first = request_ready();
        let second = request_ready();
        tokio::time::timeout(Duration::from_secs(5), async {
            while !base.path().join("started").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            library.stop().await;
            for response in [first.await.unwrap(), second.await.unwrap()] {
                assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
                let body = to_bytes(response.into_body(), 1024).await.unwrap();
                assert_eq!(
                    serde_json::from_slice::<Value>(&body).unwrap(),
                    json!({"error":"Library stopped"})
                );
            }
        })
        .await
        .expect("stopping must interrupt the pending worker launch");
    }

    #[tokio::test]
    async fn foreign_origin_and_method_are_rejected_before_worker_start() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("workspace");
        fs::create_dir_all(&root).unwrap();
        let config = base.path().join("config");
        let library = Library::new(
            root.to_str().unwrap(),
            config.to_str().unwrap(),
            canopy_dir(),
            OriginPolicy::default(),
        );
        let foreign = Request::builder()
            .method(Method::GET)
            .uri("/library/")
            .header(HOST, "evil.example")
            .header("origin", "https://evil.example")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            library.handle(foreign).await.status(),
            StatusCode::FORBIDDEN
        );
        assert!(!config.exists());

        let delete = request(Method::DELETE, "/library/", None);
        assert_eq!(
            library.handle(delete).await.status(),
            StatusCode::METHOD_NOT_ALLOWED
        );
        assert!(!config.exists());
        library.stop().await;
    }
}
