//! The secrets service's end-to-end leak check (`src/secrets/leak.test.ts`):
//! a secret value leaves the service only through a reveal.
//!
//! The service runs in this process on a scratch socket with fresh keys and
//! a generated passkey. The relay and the kit hub run on a scratch AppState
//! and are driven through their routes, as the Bun test drove `SecretsHub`
//! and `KitHub`. claude is canopy-core's `kitfake`, reached through
//! `KIT_CLAUDE` on a PATH that holds no real claude, under a scratch HOME.
//! Every byte that leaves (HTTP answers with their headers, event frames,
//! the service's log, its audit, applied and proposal files, kit answers,
//! the fake claude's argv and both config files) is searched for each value,
//! its sha256 hex and its base64.

#[allow(dead_code)]
#[path = "../../canopy-secrets/tests/fixtures/webauthn.rs"]
mod fixture;

use crate::app::{AppState, Setup, about};
use crate::gated::Gates;
use crate::kit::{KitDeps, KitHub};
use crate::people::People;
use crate::secret_writer::Relay;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use base64::Engine as _;
use canopy_core::kit::{KitMcpDef, mcp_hash};
use canopy_core::secretcrypt::{ProposalRef, seal_proposal};
use canopy_core::secretfile::SecretStack;
use canopy_core::store::CanopyConfig;
use canopy_secrets::config::{DEFAULT_BREAKGLASS, ServiceEnv};
use canopy_secrets::service::Service;
use canopy_secrets::stacks::{Answer, Container, Restart, StackRunner};
use canopy_secrets::store::store_paths;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::net::UnixListener;
use tokio::sync::{broadcast, oneshot};
use tokio::task::JoinHandle;
use tower::util::ServiceExt;

const GATE: &str = fixture::ORIGIN;
const V: &str = "fixture-value-0x5eed";
const V2: &str = "fixture-drift-0x77aa";
const V3: &str = "fixture-proposed-0x31c4";
const V4: &str = "fixture-broken-0x9e02";
const VALUES: [&str; 4] = [V, V2, V3, V4];
/// the system folders alone, so no real claude is found
const PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";

fn sha(v: &str) -> String {
    Sha256::digest(v.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn b64(v: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(v)
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
}

fn lossy(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// the text around a hit, for the failure message
fn around(text: &str, hit: &str) -> String {
    let at = text.find(hit).unwrap_or(0);
    let start = text.floor_char_boundary(at.saturating_sub(200));
    let end = text.ceil_char_boundary((at + hit.len() + 200).min(text.len()));
    text[start..end].to_string()
}

/// every form a value could take on its way out: itself, its sha256 and its base64
fn expect_none(text: &str, values: &[&str]) {
    for v in values {
        for (form, s) in [
            ("value", v.to_string()),
            ("sha256", sha(v)),
            ("base64", b64(v)),
        ] {
            assert!(
                !text.contains(&s),
                "the {form} of {v} left the service: …{}…",
                around(text, &s)
            );
        }
    }
}

/// the kit-managed github entry in a written config must be the wrapper alone: no env, no value
fn expect_wrapper_entry(entry: &Value) {
    assert!(entry.is_object(), "the kit-managed github entry is missing");
    assert!(
        entry["command"]
            .as_str()
            .is_some_and(|c| c.ends_with("/canopy-mcp-env")),
        "{entry}"
    );
    assert_eq!(
        entry["args"]
            .as_array()
            .map(|a| a.iter().take(2).cloned().collect::<Vec<_>>()),
        Some(vec![json!("github"), json!("--")]),
        "{entry}"
    );
    assert!(
        !entry.to_string().contains("GITHUB_PERSONAL_ACCESS_TOKEN"),
        "{entry}"
    );
    assert!(entry.get("env").is_none(), "{entry}");
}

fn find<'a>(list: &'a Value, field: &str, want: &str) -> &'a Value {
    list.as_array()
        .and_then(|l| l.iter().find(|x| x[field] == want))
        .unwrap_or_else(|| panic!("no {field} {want} in {list}"))
}

fn has_frame(events: &[String], kind: &str) -> bool {
    events
        .iter()
        .any(|e| serde_json::from_str::<Value>(e).is_ok_and(|v| v["type"] == kind))
}

/// the host's answer as the restart key's script gives it: names and states only
struct Host;

impl StackRunner for Host {
    fn list(&self) -> Answer<'_, Vec<SecretStack>> {
        Box::pin(async {
            Ok(vec![SecretStack {
                name: "dns-prod".into(),
                files: vec!["/opt/stacks/dns/compose.yml".into()],
            }])
        })
    }

    fn restart<'a>(&'a self, _project: &'a str) -> Answer<'a, Restart> {
        Box::pin(async {
            Ok(Restart {
                code: 0,
                containers: vec![Container {
                    service: "dns".into(),
                    state: "running".into(),
                    health: "healthy".into(),
                }],
            })
        })
    }
}

struct Reply {
    status: StatusCode,
    text: String,
    headers: Vec<(String, String)>,
}

struct Rig {
    /// held so the scratch folder outlives the rig
    _dir: tempfile::TempDir,
    stacks: PathBuf,
    home: PathBuf,
    data: PathBuf,
    argv_log: PathBuf,
    state: Arc<AppState>,
    app: Router,
    rx: broadcast::Receiver<String>,
    service: Arc<Service>,
    stop: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<std::io::Result<()>>>,
    logs: Arc<Mutex<Vec<String>>>,
    /// every answer and its headers, but the reveal's
    seen: Vec<String>,
    events: Vec<String>,
    token: String,
    recipient: String,
}

impl Rig {
    async fn new() -> Rig {
        // a short path, since a socket's path is capped near 104 bytes
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let p = dir.path().to_path_buf();
        let stacks = p.join("stacks");
        let home = p.join("home");
        let data = p.join("data");
        for d in [
            stacks.join("dns"),
            stacks.join("broken"),
            home.join(".claude/mcp-env"),
            p.join("import"),
            p.join("root"),
            p.join("config"),
        ] {
            std::fs::create_dir_all(d).unwrap();
        }
        // this machine's import source beside its stacks
        let import = p.join("import/canopy.env");
        write(&import, &format!("OPENAI_API_KEY={V3}\n"));
        let paths = store_paths(&data);
        std::fs::create_dir_all(&paths.keys).unwrap();
        write(&paths.passkeys, &format!("{}\n", fixture::persisted(0)));

        let logs = Arc::new(Mutex::new(Vec::new()));
        let sink = logs.clone();
        let socket = p.join("writer.sock");
        let env = ServiceEnv {
            socket: socket.clone(),
            caller_gid: 1,
            data: data.clone(),
            remote: None,
            origin: GATE.into(),
            rp_id: fixture::RP_ID.into(),
            gate_url: format!("{GATE}/?view=secrets"),
            breakglass: DEFAULT_BREAKGLASS.into(),
            sink_roots: vec![lossy(&stacks), lossy(&home.join(".claude/mcp-env"))],
            stacks: stacks.clone(),
            extra: vec![lossy(&import)],
            restart_dir: p.join("restart"),
            restart_host: "127.0.0.1".into(),
            restart_user: "scratch".into(),
        };
        let service = Service::open_with(
            env,
            Arc::new(move |line: &str| sink.lock().unwrap().push(line.to_string())),
            Some(Box::new(Host)),
        )
        .await
        .unwrap();
        let listener = UnixListener::bind(&socket).unwrap();
        let (stop, wait) = oneshot::channel::<()>();
        let task = tokio::spawn(service.clone().serve(listener, async move {
            let _ = wait.await;
        }));
        let file: Value = serde_json::from_str(&read(&paths.file)).unwrap();
        let recipient = file["keys"]["mini"].as_str().unwrap().to_string();

        let config = lossy(&p.join("config"));
        let mut state = AppState::start(Setup {
            root: lossy(&p.join("root")),
            config_dir: config.clone(),
            about: about("/r"),
            config: Box::new(|| Ok(CanopyConfig::default())),
            harnesses: Box::new(|| vec!["claude"]),
            people: Arc::new(People::new(&config)),
            gates: Gates {
                tmux: false,
                chan: false,
                voice: false,
                evaluator: false,
            },
        })
        .await
        .unwrap();
        let argv_log = p.join("argv.log");
        let fake = canopy_core::kitfake::fake_claude(&p);
        state.secret_writer = Some(Relay::new(socket, GATE.into(), "mini", Some(lossy(&home))));
        // commands run here and the store is the relay's, as in production
        state.kit = Arc::new(KitHub::with_deps(
            "mini".into(),
            lossy(&home.join("dev")),
            KitDeps {
                env: vec![
                    ("HOME".into(), lossy(&home)),
                    ("KIT_CLAUDE".into(), fake),
                    ("FAKE_CLAUDE_LOG".into(), lossy(&argv_log)),
                    ("PATH".into(), PATH.into()),
                ],
                host_home: Some(lossy(&home)),
                proc_env: Some(BTreeMap::new()),
                ..KitDeps::default()
            },
        ));
        *state.runs.kit.lock().unwrap() = lossy(&home.join(".claude/kit.json"));
        let state = Arc::new(state);
        let rx = state.events.subscribe();
        let app = crate::secret_writer::routes()
            .merge(crate::kit::routes())
            .with_state(state.clone());
        let mut rig = Rig {
            _dir: dir,
            stacks,
            home,
            data,
            argv_log,
            state,
            app,
            rx,
            service,
            stop: Some(stop),
            task: Some(task),
            logs,
            seen: Vec::new(),
            events: Vec::new(),
            token: String::new(),
            recipient,
        };
        rig.login().await;
        rig
    }

    /// a passkey login through the relay's gate routes; the session is the cookie it sets
    async fn login(&mut self) {
        let begin = self
            .send(
                "POST",
                "/api/secrets/gate/begin",
                Some(json!({"kind":"login"})),
                GATE,
                true,
            )
            .await;
        assert_eq!(begin.status, StatusCode::OK, "{}", begin.text);
        let begun: Value = serde_json::from_str(&begin.text).unwrap();
        let challenge = begun["challenge"].as_str().unwrap().to_string();
        let finish = self
            .send(
                "POST",
                "/api/secrets/gate/finish",
                Some(json!({
                    "kind":"login",
                    "response":fixture::authentication(&challenge, 1),
                    "label":""
                })),
                GATE,
                true,
            )
            .await;
        assert_eq!(finish.status, StatusCode::OK, "{}", finish.text);
        let cookie = finish
            .headers
            .iter()
            .find(|(k, _)| k == "set-cookie")
            .map(|(_, v)| v.clone())
            .unwrap();
        let token = cookie
            .strip_prefix("canopy_secrets=")
            .and_then(|rest| rest.split(';').next())
            .unwrap();
        assert_eq!(token.len(), 43, "{cookie}");
        self.token = token.to_string();
    }

    fn drain(&mut self) {
        loop {
            match self.rx.try_recv() {
                Ok(frame) => self.events.push(frame),
                Err(broadcast::error::TryRecvError::Lagged(n)) => {
                    panic!("{n} event frames went by before the scan read them")
                }
                Err(_) => return,
            }
        }
    }

    fn logs(&self) -> String {
        self.logs.lock().unwrap().join("\n")
    }

    async fn request(&mut self, req: Request<Body>, keep: bool) -> Reply {
        let res = self.app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let headers: Vec<(String, String)> = res
            .headers()
            .iter()
            .map(|(k, v)| {
                (
                    k.to_string(),
                    String::from_utf8_lossy(v.as_bytes()).into_owned(),
                )
            })
            .collect();
        let bytes = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if keep {
            self.seen.push(text.clone());
            self.seen.push(
                headers
                    .iter()
                    .map(|(k, v)| format!("{k}: {v}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }
        self.drain();
        Reply {
            status,
            text,
            headers,
        }
    }

    /// one request through the relay, its body and headers kept for the
    /// scan unless it is the reveal
    async fn send(
        &mut self,
        method: &str,
        path: &str,
        body: Option<Value>,
        origin: &str,
        keep: bool,
    ) -> Reply {
        let site = if origin == GATE {
            "same-origin"
        } else {
            "cross-site"
        };
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ORIGIN, origin)
            .header("sec-fetch-site", site)
            .header(header::COOKIE, format!("canopy_secrets={}", self.token))
            .body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
            .unwrap();
        self.request(req, keep).await
    }

    async fn act(&mut self, a: Value) -> String {
        let r = self
            .send(
                "POST",
                "/api/secrets/act",
                Some(json!({"act":a.clone()})),
                GATE,
                true,
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{a}: {}", r.text);
        r.text
    }

    async fn info(&mut self) -> Value {
        let r = self.send("GET", "/api/secrets", None, GATE, true).await;
        serde_json::from_str(&r.text).unwrap()
    }

    async fn kit_send(&mut self, method: &str, path: &str, body: Option<Value>) -> Reply {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
            .unwrap();
        self.request(req, true).await
    }

    /// a scratch home with a git-ignored dotclaude, a hand-made github
    /// holding a literal token and a hand-made hooky with a token in its
    /// url, a kit manifest with github's secret allowed, and the kit hub
    /// on the fake claude
    async fn kit_rig(&mut self) -> KitRig {
        let h = self.home.clone();
        let claude_dir = h.join(".claude");
        git(&h, &["init", "-q", "-b", "main", &lossy(&claude_dir)]);
        write(
            &claude_dir.join(".gitignore"),
            "mcp-env/\n.canopy-kit-mcp.json\n",
        );
        std::fs::create_dir_all(claude_dir.join("skills")).unwrap();
        std::fs::create_dir_all(claude_dir.join("bin")).unwrap();
        let wrapper = claude_dir.join("bin/canopy-mcp-env");
        std::fs::copy(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../../scripts/canopy-mcp-env"
            ),
            &wrapper,
        )
        .unwrap();
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::create_dir_all(h.join(".codex/skills")).unwrap();
        write(&h.join(".codex/config.toml"), "");
        write(
            &h.join(".claude.json"),
            &json!({"mcpServers":{
                "github":{"type":"stdio","command":"bunx","args":["-y","@modelcontextprotocol/server-github"],"env":{"GITHUB_PERSONAL_ACCESS_TOKEN":V2}},
                "hooky":{"type":"http","url":format!("https://h.example/mcp?token={V3}")}
            }})
            .to_string(),
        );
        write(
            &claude_dir.join("kit.json"),
            &json!({
                "version":1,
                "machines":{"mini":{"backend":"mini"}},
                "targets":[
                    {"agent":"claude","skills":"~/.claude/skills","mode":"store","mcp":{"file":"~/.claude.json","format":"claude-json"}},
                    {"agent":"codex","skills":"~/.codex/skills","mode":"link","mcp":{"file":"~/.codex/config.toml","format":"codex-toml"}}
                ],
                "mcp":{"github":{"command":"bunx","args":["-y","@modelcontextprotocol/server-github"],"env":{"GITHUB_PERSONAL_ACCESS_TOKEN":"${secret:gh_token}"}}}
            })
            .to_string(),
        );

        self.act(json!({"a":"add","name":"gh_token","value":V,"description":"","tags":[]}))
            .await;
        let def = json!({"command":"bunx","args":["-y","@modelcontextprotocol/server-github"],"url":null,"env":["GITHUB_PERSONAL_ACCESS_TOKEN"],"headers":[]});
        let hash = mcp_hash(&serde_json::from_value::<KitMcpDef>(def.clone()).unwrap());
        self.act(json!({
            "a":"mcp-allow","server":"github","hash":hash,"def":def,
            "env":{"GITHUB_PERSONAL_ACCESS_TOKEN":"gh_token"},"headers":{},"homes":{"mini":lossy(&h)}
        }))
        .await;

        let scanned = self.state.kit.scan(&self.state).await;
        self.seen.push(scanned.to_string());
        self.drain();
        // the scan ran under the scratch home, so nothing below reaches the real one
        let machine = &scanned["machines"][0];
        assert_eq!(machine["seen"]["home"], json!(lossy(&h)), "{scanned}");
        assert_eq!(machine["home"], json!(lossy(&h)), "{scanned}");
        KitRig { h, claude_dir }
    }

    async fn close(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(task) = self.task.take() {
            task.await.unwrap().unwrap();
        }
    }
}

struct KitRig {
    h: PathBuf,
    claude_dir: PathBuf,
}

/// git under the scratch home, clear of the real one's settings
fn git(home: &Path, args: &[&str]) -> std::process::ExitStatus {
    std::process::Command::new("git")
        .args(args)
        .env("HOME", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn no_value_its_sha256_or_its_base64_leaves_the_service_but_through_a_reveal() {
    let mut r = Rig::new().await;
    let env = r.stacks.join("dns/.env");
    let env_path = lossy(&env);
    r.act(json!({"a":"add","name":"cf_token","value":V,"description":"DNS","tags":["dns"]}))
        .await;
    r.act(json!({"a":"sink-set","id":"dns","machine":"mini","path":env_path,"format":"dotenv","keys":{"CF_API_TOKEN":"cf_token"}}))
        .await;
    // the sink file is the one place outside the store a value belongs
    assert!(read(&env).contains(V));

    // drift, put back from the store
    write(&env, &format!("CF_API_TOKEN={V2}\n"));
    r.service.sync_sinks().await.unwrap();
    let drifted = r.info().await;
    assert_eq!(
        find(&drifted["sinks"], "id", "dns")["state"]["CF_API_TOKEN"],
        "drift"
    );
    r.act(json!({"a":"sink-write","id":"dns","key":"CF_API_TOKEN"}))
        .await;
    // drift again, taken into the store
    write(&env, &format!("CF_API_TOKEN={V2}\n"));
    r.service.sync_sinks().await.unwrap();
    r.act(json!({"a":"take","id":"dns","key":"CF_API_TOKEN"}))
        .await;

    // a sink file that does not parse, with a value-like line in it
    let broken_file = r.stacks.join("broken/.env");
    write(&broken_file, &format!("{V4}\n"));
    let broken = r
        .send(
            "POST",
            "/api/secrets/act",
            Some(json!({"act":{"a":"sink-set","id":"broken","machine":"mini","path":lossy(&broken_file),"format":"dotenv","keys":{"A":"cf_token"}}})),
            GATE,
            true,
        )
        .await;
    r.service.sync_sinks().await.unwrap();
    let after = r.info().await;
    let err = after["sinks"]
        .as_array()
        .and_then(|l| l.iter().find(|s| s["id"] == "broken"))
        .and_then(|s| s["error"].as_str().map(str::to_string))
        .or_else(|| (broken.status != StatusCode::OK).then(|| broken.text.clone()));
    assert!(err.is_some_and(|e| !e.is_empty()), "{after}");

    // an import scan on the mini, and an approval
    r.act(json!({"a":"import-scan"})).await;
    let scanned = r.info().await;
    let p = find(&scanned["proposals"], "key", "OPENAI_API_KEY").clone();
    assert!(p["same"].is_null(), "{p}");
    r.act(json!({"a":"approve","proposal":p["id"],"name":"openai_key","description":"","tags":[],"value":null,"sink":null}))
        .await;

    // a proposal from the Mac's page, sealed to the mini
    let from = ProposalRef {
        from: "mac".into(),
        source: "/Users/eric/dev/x/.env".into(),
        key: "OTHER_KEY".into(),
    };
    let sealed = seal_proposal(&from, V3, &r.recipient).unwrap();
    let proposed = r
        .send(
            "POST",
            "/api/secrets/proposals",
            Some(json!({"items":[{"from":from.from,"source":from.source,"key":from.key,"sealed":sealed,"merges":null}]})),
            "http://mac.tail:7850",
            true,
        )
        .await;
    assert_eq!(proposed.status, StatusCode::OK, "{}", proposed.text);
    let matched = r.info().await;
    assert_eq!(
        find(&matched["proposals"], "key", "OTHER_KEY")["same"],
        "openai_key"
    );

    // the sink restarts a project: a refused restart while it waits, then one that runs
    r.act(json!({"a":"sink-set","id":"dns","machine":"mini","path":env_path,"format":"dotenv","keys":{"CF_API_TOKEN":"cf_token"},"restart":"dns-prod"}))
        .await;
    r.act(json!({"a":"stack-restart","project":"dns-prod"}))
        .await;
    r.send(
        "POST",
        "/api/secrets/act",
        Some(json!({"act":{"a":"stack-restart","project":"nope"}})),
        GATE,
        true,
    )
    .await;

    // a refused act and an audit read
    r.send(
        "POST",
        "/api/secrets/act",
        Some(json!({"act":{"a":"delete","name":"cf_token"}})),
        GATE,
        true,
    )
    .await;
    r.send("GET", "/api/secrets/audit", None, GATE, true).await;
    // without the cookie: an info read, and a reveal that answers 401 and no value
    let saved = std::mem::take(&mut r.token);
    r.info().await;
    let shut = r
        .send(
            "POST",
            "/api/secrets/act",
            Some(json!({"act":{"a":"reveal","name":"cf_token"}})),
            GATE,
            true,
        )
        .await;
    assert_eq!(shut.status, StatusCode::UNAUTHORIZED, "{}", shut.text);
    r.token = saved;

    let paths = store_paths(&r.data);
    let audit = read(&paths.audit);
    // what waits for an approval is on disk for the next start, sealed as it came
    let waiting = read(&paths.proposals);
    assert!(waiting.contains("OTHER_KEY"));
    // the sinks' applied stamps, which the Bun test kept in memory
    let applied = read(&paths.applied);
    r.drain();
    assert!(has_frame(&r.events, "secrets"));
    assert!(audit.contains("sink-write"));
    assert!(audit.contains("stack-restart"));
    let everything = [
        r.seen.join("\n"),
        r.events.join("\n"),
        r.logs(),
        audit,
        after["sinks"].to_string(),
        waiting,
        applied,
    ]
    .join("\n");
    expect_none(&everything, &VALUES);
    r.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reveal_answers_the_value_and_only_the_reveal() {
    let mut r = Rig::new().await;
    r.act(json!({"a":"add","name":"cf_token","value":V,"description":"","tags":[]}))
        .await;
    let revealed = r
        .send(
            "POST",
            "/api/secrets/act",
            Some(json!({"act":{"a":"reveal","name":"cf_token"}})),
            GATE,
            false,
        )
        .await;
    assert_eq!(revealed.status, StatusCode::OK, "{}", revealed.text);
    assert_eq!(
        serde_json::from_str::<Value>(&revealed.text).unwrap(),
        json!({"value":V,"hideAfterMs":20000})
    );
    let audit = read(&store_paths(&r.data).audit);
    assert!(audit.contains("reveal"));
    r.drain();
    let rest = [r.seen.join("\n"), r.events.join("\n"), r.logs(), audit].join("\n");
    expect_none(&rest, &[V]);
    r.close().await;
}

// KitHub has no log of its own, so the log covers the secrets service only.
#[tokio::test(flavor = "multi_thread")]
async fn no_value_reaches_a_kit_route_a_kit_event_an_apply_result_claudes_argv_or_either_config_file()
 {
    let mut r = Rig::new().await;
    let KitRig { h, claude_dir } = r.kit_rig().await;
    r.kit_send("GET", "/api/kit", None).await;
    let preview = r
        .kit_send(
            "GET",
            "/api/kit/preview?machine=mini&agent=claude&name=github",
            None,
        )
        .await;
    assert_eq!(preview.status, StatusCode::OK, "{}", preview.text);
    let adopted = r
        .kit_send(
            "POST",
            "/api/kit/adopt",
            Some(json!({"machine":"mini","agent":"claude","names":["github"]})),
        )
        .await;
    assert_eq!(adopted.status, StatusCode::OK, "{}", adopted.text);
    let applied = r
        .kit_send("POST", "/api/kit/apply", Some(json!({"machine":"mini"})))
        .await;
    assert_eq!(applied.status, StatusCode::OK, "{}", applied.text);
    assert!(!applied.text.is_empty());

    // the server starts with the value, which reaches it through the wrapper alone
    let started = std::process::Command::new("sh")
        .arg(claude_dir.join("bin/canopy-mcp-env"))
        .args(["github", "--", "printenv", "GITHUB_PERSONAL_ACCESS_TOKEN"])
        .env("HOME", &h)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&started.stdout),
        format!("{V}\n"),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );

    let claude_json = read(&h.join(".claude.json"));
    let toml_text = read(&h.join(".codex/config.toml"));
    let owned_file = claude_dir.join(".canopy-kit-mcp.json");
    let owned = read(&owned_file);
    // the hand-made entry adopt replaced is kept for put back, in a 0600 file git ignores
    assert!(owned.contains(V2));
    assert_eq!(
        std::fs::metadata(&owned_file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(
        git(
            &h,
            &[
                "-C",
                &lossy(&claude_dir),
                "check-ignore",
                "-q",
                ".canopy-kit-mcp.json"
            ]
        )
        .success()
    );

    // the kit-managed entries hold only the wrapper: no secret-named key, no value
    let parsed_json: Value = serde_json::from_str(&claude_json).unwrap();
    expect_wrapper_entry(&parsed_json["mcpServers"]["github"]);
    let parsed_toml: toml::Value = toml::from_str(&toml_text).unwrap();
    let parsed_toml = serde_json::to_value(parsed_toml).unwrap();
    expect_wrapper_entry(&parsed_toml["mcp_servers"]["github"]);
    // hooky is hand-made and stays as it was
    assert_eq!(
        parsed_json["mcpServers"]["hooky"]["url"],
        json!(format!("https://h.example/mcp?token={V3}"))
    );

    // the captures the absent checks read are not empty
    let argv = read(&r.argv_log);
    assert!(argv.contains("add-json"));
    assert!(!r.seen.is_empty());
    r.drain();
    assert!(has_frame(&r.events, "kit"));

    // hooky's url holds V3 by design, in ~/.claude.json only
    let outside = [r.seen.join("\n"), r.events.join("\n"), r.logs(), argv].join("\n");
    expect_none(&outside, &VALUES);
    for text in [&claude_json, &toml_text] {
        assert!(!text.contains(V), "{text}");
        assert!(!text.contains(V2), "{text}");
    }
    assert!(!owned.contains(V));
    r.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_foreign_entrys_literal_is_masked_before_adopt_and_put_back_is_the_one_place_it_reaches_claudes_argv()
 {
    let mut r = Rig::new().await;
    let KitRig { h, claude_dir } = r.kit_rig().await;
    // before adoption: the preview, KitInfo and the kit event mask the hand-made literal
    let preview = r
        .kit_send(
            "GET",
            "/api/kit/preview?machine=mini&agent=claude&name=github",
            None,
        )
        .await;
    assert_eq!(preview.status, StatusCode::OK, "{}", preview.text);
    let body: Value = serde_json::from_str(&preview.text).unwrap();
    assert_eq!(
        body["have"]["env"]
            .as_object()
            .map(|env| env.keys().cloned().collect::<Vec<_>>()),
        Some(vec!["GITHUB_PERSONAL_ACCESS_TOKEN".to_string()]),
        "{body}"
    );
    assert_eq!(body["have"]["env"]["GITHUB_PERSONAL_ACCESS_TOKEN"], "•••");
    let info = r.kit_send("GET", "/api/kit", None).await;
    assert_eq!(info.status, StatusCode::OK, "{}", info.text);
    assert!(info.text.contains("hooky"));
    assert!(!preview.text.contains(V2));
    assert!(!info.text.contains(V2));
    assert!(!info.text.contains(V3));
    r.drain();
    assert!(has_frame(&r.events, "kit"));
    assert!(!r.events.join("\n").contains(V2));

    let adopted = r
        .kit_send(
            "POST",
            "/api/kit/adopt",
            Some(json!({"machine":"mini","agent":"claude","names":["github"]})),
        )
        .await;
    assert_eq!(adopted.status, StatusCode::OK, "{}", adopted.text);
    assert!(!adopted.text.is_empty());
    assert!(!adopted.text.contains(V2));
    // after adoption the literal lives only in the 0600 ownership file
    let owned_file = claude_dir.join(".canopy-kit-mcp.json");
    assert!(read(&owned_file).contains(V2));
    assert_eq!(
        std::fs::metadata(&owned_file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!read(&h.join(".claude.json")).contains(V2));

    let restored = r
        .kit_send(
            "POST",
            "/api/kit/restore",
            Some(json!({"machine":"mini","agent":"claude","name":"github"})),
        )
        .await;
    assert_eq!(restored.status, StatusCode::OK, "{}", restored.text);
    // policy: put back restores the hand-made entry, so ~/.claude.json holds V2 again. It was there before
    // canopy touched it, and claude mcp add-json takes the entry as argv, the one accepted exception.
    let argv = read(&r.argv_log);
    assert!(argv.contains("add-json"));
    assert!(argv.contains(V2));
    assert!(read(&h.join(".claude.json")).contains(V2));
    assert!(!read(&h.join(".codex/config.toml")).contains(V2));
    assert!(!r.seen.is_empty());
    r.drain();
    let outside = [r.seen.join("\n"), r.events.join("\n"), r.logs()].join("\n");
    expect_none(&outside, &VALUES);
    assert!(!read(&owned_file).contains(V));
    r.close().await;
}
