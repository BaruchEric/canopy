//! An HTTPS CONNECT proxy that only dials the exact Anthropic hosts in
//! crate::ALLOWED_HOSTS, after checking every resolved IPv4 address.

use std::collections::HashSet;
use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{Instant, Sleep, sleep, timeout};

use crate::{ConnectRefusal, is_public_v4_addr, parse_connect};

pub const EGRESS_PORT: u16 = 3128;
const MAX_HEAD: usize = 8 * 1024;
const MAX_LOGGED: usize = 1000;

type ResolveFuture = Pin<Box<dyn Future<Output = io::Result<Vec<Ipv4Addr>>> + Send>>;
type DialFuture = Pin<Box<dyn Future<Output = io::Result<TcpStream>> + Send>>;

pub type ResolveFn = Arc<dyn Fn(String) -> ResolveFuture + Send + Sync>;
pub type AllowAddressFn = Arc<dyn Fn(Ipv4Addr) -> bool + Send + Sync>;
pub type DialFn = Arc<dyn Fn(Ipv4Addr, u16) -> DialFuture + Send + Sync>;
pub type LogFn = Arc<dyn Fn(String) + Send + Sync>;

/// Runtime settings. The optional callbacks exist for the loopback-only test
/// harness; production defaults perform ordinary DNS and TCP operations.
pub struct EgressOptions {
    pub host: String,
    pub port: u16,
    pub resolve: Option<ResolveFn>,
    pub allow_address: Option<AllowAddressFn>,
    pub dial: Option<DialFn>,
    pub max_tunnels: usize,
    pub head_timeout: Duration,
    pub connect_timeout: Duration,
    pub idle: Duration,
    pub log: Option<LogFn>,
}

impl EgressOptions {
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
            resolve: None,
            allow_address: None,
            dial: None,
            max_tunnels: 64,
            head_timeout: Duration::from_secs(10),
            connect_timeout: Duration::from_secs(10),
            idle: Duration::from_secs(10 * 60),
            log: None,
        }
    }
}

struct Runtime {
    resolve: ResolveFn,
    allow_address: AllowAddressFn,
    dial: DialFn,
    head_timeout: Duration,
    connect_timeout: Duration,
    idle: Duration,
    log: Logger,
    tunnels: Arc<AtomicUsize>,
}

struct Logger {
    seen: Mutex<HashSet<String>>,
    log: LogFn,
}

impl Logger {
    fn once(&self, key: impl Into<String>, line: impl AsRef<str>) {
        let should_log = {
            let mut seen = self
                .seen
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let key = key.into();
            if seen.contains(&key) || seen.len() >= MAX_LOGGED {
                false
            } else {
                seen.insert(key);
                true
            }
        };
        if should_log {
            let safe = line
                .as_ref()
                .chars()
                .map(|ch| if (' '..='~').contains(&ch) { ch } else { '?' })
                .collect();
            (self.log)(safe);
        }
    }
}

pub struct EgressProxy {
    port: u16,
    tunnels: Arc<AtomicUsize>,
    stop: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
}

impl EgressProxy {
    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn tunnels(&self) -> usize {
        self.tunnels.load(Ordering::Acquire)
    }

    pub async fn stop(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for EgressProxy {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

pub async fn start_egress_proxy(opts: EgressOptions) -> io::Result<EgressProxy> {
    let listener = TcpListener::bind((opts.host.as_str(), opts.port)).await?;
    let port = listener.local_addr()?.port();
    let tunnels = Arc::new(AtomicUsize::new(0));
    let runtime = Arc::new(Runtime {
        resolve: opts.resolve.unwrap_or_else(default_resolve),
        allow_address: opts
            .allow_address
            .unwrap_or_else(|| Arc::new(is_public_v4_addr)),
        dial: opts.dial.unwrap_or_else(default_dial),
        head_timeout: opts.head_timeout,
        connect_timeout: opts.connect_timeout,
        idle: opts.idle,
        log: Logger {
            seen: Mutex::new(HashSet::new()),
            log: opts
                .log
                .unwrap_or_else(|| Arc::new(|line| println!("{line}"))),
        },
        tunnels: Arc::clone(&tunnels),
    });
    let max_tunnels = opts.max_tunnels;
    let semaphore = Arc::new(Semaphore::new(max_tunnels));
    let (stop, mut stopped) = oneshot::channel();
    let task = tokio::spawn(async move {
        let mut jobs = JoinSet::new();
        loop {
            tokio::select! {
                _ = &mut stopped => break,
                accepted = listener.accept() => {
                    let Ok((client, _peer)) = accepted else { break };
                    let permit = match Arc::clone(&semaphore).try_acquire_owned() {
                        Ok(permit) => permit,
                        Err(_) => {
                            let runtime = Arc::clone(&runtime);
                            jobs.spawn(async move {
                                runtime.log.once(
                                    "full",
                                    format!(
                                        "egress: {} connections open, refusing more until one closes",
                                        max_tunnels
                                    ),
                                );
                                reject(client, 503).await;
                            });
                            continue;
                        }
                    };
                    let runtime = Arc::clone(&runtime);
                    jobs.spawn(async move {
                        handle_client(client, permit, runtime).await;
                    });
                }
            }
        }
        jobs.abort_all();
        while jobs.join_next().await.is_some() {}
    });
    Ok(EgressProxy {
        port,
        tunnels,
        stop: Some(stop),
        task: Some(task),
    })
}

fn default_resolve() -> ResolveFn {
    Arc::new(|name| {
        Box::pin(async move {
            let addresses = tokio::net::lookup_host((name.as_str(), 443)).await?;
            Ok(addresses
                .filter_map(|address| match address.ip() {
                    IpAddr::V4(address) => Some(address),
                    IpAddr::V6(_) => None,
                })
                .collect())
        })
    })
}

fn default_dial() -> DialFn {
    Arc::new(|address, port| {
        Box::pin(
            async move { TcpStream::connect(SocketAddr::new(IpAddr::V4(address), port)).await },
        )
    })
}

async fn handle_client(
    mut client: TcpStream,
    _permit: OwnedSemaphorePermit,
    runtime: Arc<Runtime>,
) {
    let (head, rest) = match read_head(&mut client, runtime.head_timeout).await {
        Ok(value) => value,
        Err(HeadError::Timeout) => {
            reject(client, 408).await;
            return;
        }
        Err(HeadError::TooLarge) => {
            reject(client, 400).await;
            return;
        }
        Err(HeadError::Closed | HeadError::Io) => return,
    };
    let head = bytes_to_latin1(&head);
    let target = match parse_connect(&head) {
        Ok(target) => target,
        Err(refusal) => {
            log_refusal(&runtime.log, &refusal);
            reject(client, refusal.status).await;
            return;
        }
    };

    let addresses = match timeout(
        runtime.connect_timeout,
        (runtime.resolve)(target.host.clone()),
    )
    .await
    {
        Ok(Ok(addresses)) => addresses,
        Ok(Err(error)) => {
            runtime.log.once(
                format!("lookup {}", target.host),
                format!("egress: could not resolve {} ({})", target.host, error),
            );
            reject(client, 502).await;
            return;
        }
        Err(_) => {
            runtime.log.once(
                format!("lookup {}", target.host),
                format!(
                    "egress: could not resolve {} (no answer in {} ms)",
                    target.host,
                    runtime.connect_timeout.as_millis()
                ),
            );
            reject(client, 502).await;
            return;
        }
    };
    let Some(address) = addresses.first().copied() else {
        runtime.log.once(
            format!("lookup {}", target.host),
            format!("egress: {} has no v4 address", target.host),
        );
        reject(client, 502).await;
        return;
    };
    if let Some(bad) = addresses
        .iter()
        .copied()
        .find(|address| !(runtime.allow_address)(*address))
    {
        runtime.log.once(
            format!("private {}", target.host),
            format!(
                "egress: refused {}, which resolves to {}, not a public address",
                target.host, bad
            ),
        );
        reject(client, 403).await;
        return;
    }

    let upstream = match timeout(
        runtime.connect_timeout,
        (runtime.dial)(address, target.port),
    )
    .await
    {
        Ok(Ok(upstream)) => upstream,
        Ok(Err(error)) => {
            runtime.log.once(
                format!("dial {}", target.host),
                format!(
                    "egress: could not reach {} at {} ({})",
                    target.host, address, error
                ),
            );
            reject(client, 502).await;
            return;
        }
        Err(_) => {
            runtime.log.once(
                format!("dial {}", target.host),
                format!(
                    "egress: could not reach {} at {} (connect timed out)",
                    target.host, address
                ),
            );
            reject(client, 502).await;
            return;
        }
    };

    runtime.tunnels.fetch_add(1, Ordering::AcqRel);
    run_tunnel(client, upstream, rest, runtime.idle).await;
    runtime.tunnels.fetch_sub(1, Ordering::AcqRel);
}

fn log_refusal(logger: &Logger, refusal: &ConnectRefusal) {
    let key = refusal
        .host
        .clone()
        .unwrap_or_else(|| format!("status {}: {}", refusal.status, refusal.reason));
    logger.once(key, format!("egress: refused {}", refusal.reason));
}

enum HeadError {
    Timeout,
    TooLarge,
    Closed,
    Io,
}

async fn read_head(
    stream: &mut TcpStream,
    duration: Duration,
) -> Result<(Vec<u8>, Vec<u8>), HeadError> {
    match timeout(duration, read_head_inner(stream)).await {
        Ok(result) => result,
        Err(_) => Err(HeadError::Timeout),
    }
}

async fn read_head_inner(stream: &mut TcpStream) -> Result<(Vec<u8>, Vec<u8>), HeadError> {
    let mut bytes = Vec::with_capacity(4096);
    loop {
        let mut chunk = [0_u8; 4096];
        let count = stream.read(&mut chunk).await.map_err(|_| HeadError::Io)?;
        if count == 0 {
            return Err(HeadError::Closed);
        }
        bytes.extend_from_slice(&chunk[..count]);
        if let Some(end) = bytes
            .windows(b"\r\n\r\n".len())
            .position(|window| window == b"\r\n\r\n")
        {
            if end > MAX_HEAD {
                return Err(HeadError::TooLarge);
            }
            let rest = bytes.split_off(end + 4);
            bytes.truncate(end);
            return Ok((bytes, rest));
        }
        if bytes.len() > MAX_HEAD {
            return Err(HeadError::TooLarge);
        }
    }
}

async fn reject(mut client: TcpStream, status: u16) {
    let _ = client.write_all(answer(status).as_bytes()).await;
    let _ = client.shutdown().await;
    let _ = timeout(Duration::from_secs(2), async {
        let mut bytes = [0_u8; 4096];
        while client.read(&mut bytes).await.unwrap_or(0) != 0 {}
    })
    .await;
}

fn answer(status: u16) -> &'static str {
    match status {
        400 => "HTTP/1.1 400 Bad Request\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
        403 => "HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
        405 => "HTTP/1.1 405 Method Not Allowed\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
        408 => "HTTP/1.1 408 Request Timeout\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
        502 => "HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
        503 => "HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
        _ => "HTTP/1.1 500 Error\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
    }
}

async fn run_tunnel(mut client: TcpStream, upstream: TcpStream, rest: Vec<u8>, idle: Duration) {
    if client
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await
        .is_err()
    {
        return;
    }
    let (mut client_read, mut client_write) = client.into_split();
    let (mut upstream_read, mut upstream_write) = upstream.into_split();
    if !rest.is_empty()
        && timeout(idle, upstream_write.write_all(&rest))
            .await
            .is_err()
    {
        return;
    }

    // Node's two socket timers share the tunnel's activity: a write in one
    // direction keeps an otherwise quiet read in the other direction alive.
    // The two read branches also preserve half-close behavior: EOF in one
    // direction shuts down only the corresponding writer and lets the reverse
    // direction drain.
    let mut client_open = true;
    let mut upstream_open = true;
    let mut client_bytes = [0_u8; 16 * 1024];
    let mut upstream_bytes = [0_u8; 16 * 1024];
    let mut idle_timer = Box::pin(sleep(idle));
    while client_open || upstream_open {
        tokio::select! {
            _ = &mut idle_timer => break,
            result = client_read.read(&mut client_bytes), if client_open => {
                match result {
                    Ok(0) => {
                        client_open = false;
                        if upstream_write.shutdown().await.is_err() {
                            break;
                        }
                        reset_idle(&mut idle_timer, idle);
                    }
                    Ok(count) => {
                        if timeout(idle, upstream_write.write_all(&client_bytes[..count]))
                            .await
                            .is_err()
                        {
                            break;
                        }
                        reset_idle(&mut idle_timer, idle);
                    }
                    Err(_) => break,
                }
            },
            result = upstream_read.read(&mut upstream_bytes), if upstream_open => {
                match result {
                    Ok(0) => {
                        upstream_open = false;
                        if client_write.shutdown().await.is_err() {
                            break;
                        }
                        reset_idle(&mut idle_timer, idle);
                    }
                    Ok(count) => {
                        if timeout(idle, client_write.write_all(&upstream_bytes[..count]))
                            .await
                            .is_err()
                        {
                            break;
                        }
                        reset_idle(&mut idle_timer, idle);
                    }
                    Err(_) => break,
                }
            },
        }
    }
}

fn reset_idle(timer: &mut Pin<Box<Sleep>>, idle: Duration) {
    timer.as_mut().reset(
        Instant::now()
            .checked_add(idle)
            .unwrap_or_else(Instant::now),
    );
}

fn bytes_to_latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| char::from(*byte)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Echo {
        port: u16,
        seen: Arc<AtomicUsize>,
        task: JoinHandle<()>,
    }

    impl Drop for Echo {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    async fn echo() -> Echo {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(AtomicUsize::new(0));
        let task_seen = Arc::clone(&seen);
        let task = tokio::spawn(async move {
            let mut children = JoinSet::new();
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let seen = Arc::clone(&task_seen);
                children.spawn(async move {
                    seen.fetch_add(1, Ordering::AcqRel);
                    let mut bytes = [0_u8; 4096];
                    while let Ok(count) = stream.read(&mut bytes).await {
                        if count == 0 {
                            break;
                        }
                        if stream.write_all(&bytes[..count]).await.is_err() {
                            break;
                        }
                    }
                });
            }
            children.abort_all();
            while children.join_next().await.is_some() {}
        });
        Echo { port, seen, task }
    }

    struct PushServer {
        port: u16,
        task: JoinHandle<()>,
    }

    impl Drop for PushServer {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    async fn push_server(chunks: Vec<Vec<u8>>, interval: Duration) -> PushServer {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            for chunk in chunks {
                if stream.write_all(&chunk).await.is_err() {
                    return;
                }
                sleep(interval).await;
            }
            let _ = stream.shutdown().await;
        });
        PushServer { port, task }
    }

    async fn half_close_server() -> PushServer {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let mut bytes = Vec::new();
            if stream.read_to_end(&mut bytes).await.is_ok() {
                let _ = stream.write_all(b"after-half-close").await;
                let _ = stream.shutdown().await;
            }
        });
        PushServer { port, task }
    }

    fn resolver(addresses: &[&str]) -> ResolveFn {
        let addresses = addresses
            .iter()
            .map(|address| address.parse().unwrap())
            .collect::<Vec<Ipv4Addr>>();
        Arc::new(move |_| {
            let addresses = addresses.clone();
            Box::pin(async move { Ok(addresses) })
        })
    }

    fn dial_loopback(port: u16, dialed: Option<Arc<Mutex<Vec<String>>>>) -> DialFn {
        Arc::new(move |address, checked_port| {
            if let Some(dialed) = &dialed {
                dialed
                    .lock()
                    .unwrap()
                    .push(format!("{address}:{checked_port}"));
            }
            Box::pin(TcpStream::connect(("127.0.0.1", port)))
        })
    }

    fn logs() -> (LogFn, Arc<Mutex<Vec<String>>>) {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let copy = Arc::clone(&lines);
        (Arc::new(move |line| copy.lock().unwrap().push(line)), lines)
    }

    fn options() -> EgressOptions {
        EgressOptions::new("127.0.0.1", 0)
    }

    async fn read_until(stream: &mut TcpStream, needle: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let result = timeout(Duration::from_secs(3), async {
            let mut chunk = [0_u8; 4096];
            while !bytes.windows(needle.len()).any(|window| window == needle) {
                let count = stream.read(&mut chunk).await?;
                if count == 0 {
                    break;
                }
                bytes.extend_from_slice(&chunk[..count]);
            }
            Ok::<_, io::Error>(())
        })
        .await;
        result.unwrap().unwrap();
        bytes
    }

    async fn closed(mut stream: TcpStream) -> Vec<u8> {
        let mut bytes = Vec::new();
        let result = stream.read_to_end(&mut bytes).await;
        assert!(
            result.is_ok()
                || result
                    .as_ref()
                    .is_err_and(|error| error.kind() == io::ErrorKind::ConnectionReset)
        );
        bytes
    }

    #[tokio::test]
    async fn connects_and_forwards_head_and_late_bytes() {
        let echo = echo().await;
        let dialed = Arc::new(Mutex::new(Vec::new()));
        let mut opts = options();
        opts.resolve = Some(resolver(&["160.79.104.10"]));
        opts.dial = Some(dial_loopback(echo.port, Some(Arc::clone(&dialed))));
        let proxy = start_egress_proxy(opts).await.unwrap();
        let mut client = TcpStream::connect(("127.0.0.1", proxy.port()))
            .await
            .unwrap();
        client
            .write_all(
                b"CONNECT api.anthropic.com:443 HTTP/1.1\r\nHost: api.anthropic.com:443\r\n\r\nearly",
            )
            .await
            .unwrap();
        let mut got = read_until(&mut client, b"early").await;
        assert!(got.starts_with(b"HTTP/1.1 200 "));
        client.write_all(b" and late").await.unwrap();
        let late = read_until(&mut client, b" and late").await;
        got.extend(late);
        assert!(got.ends_with(b"early and late"));
        assert_eq!(
            *dialed.lock().unwrap(),
            vec!["160.79.104.10:443".to_string()]
        );
        assert_eq!(proxy.tunnels(), 1);
        client.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn rejects_non_connect() {
        let proxy = start_egress_proxy(options()).await.unwrap();
        let mut client = TcpStream::connect(("127.0.0.1", proxy.port()))
            .await
            .unwrap();
        client
            .write_all(b"GET http://example.com/ HTTP/1.1\r\nHost: example.com\r\n\r\n")
            .await
            .unwrap();
        let got = closed(client).await;
        assert!(got.starts_with(b"HTTP/1.1 405 "));
    }

    #[tokio::test]
    async fn logs_off_list_once_and_never_dials() {
        let echo = echo().await;
        let (log, lines) = logs();
        let mut opts = options();
        opts.resolve = Some(resolver(&["160.79.104.10"]));
        opts.dial = Some(dial_loopback(echo.port, None));
        opts.log = Some(log);
        let proxy = start_egress_proxy(opts).await.unwrap();
        for _ in 0..3 {
            let mut client = TcpStream::connect(("127.0.0.1", proxy.port()))
                .await
                .unwrap();
            client
                .write_all(b"CONNECT example.com:443 HTTP/1.1\r\n\r\n")
                .await
                .unwrap();
            assert!(closed(client).await.starts_with(b"HTTP/1.1 403 "));
        }
        assert_eq!(
            lines
                .lock()
                .unwrap()
                .iter()
                .filter(|line| line.contains("example.com"))
                .count(),
            1
        );
        assert_eq!(echo.seen.load(Ordering::Acquire), 0);
    }

    #[tokio::test]
    async fn refuses_private_or_empty_resolutions_without_dialing() {
        for addresses in [
            vec!["10.0.0.5"],
            vec!["127.0.0.1"],
            vec!["100.88.84.71"],
            vec!["160.79.104.10", "192.168.1.1"],
            vec![],
        ] {
            let dialed = Arc::new(Mutex::new(Vec::new()));
            let mut opts = options();
            opts.resolve = Some(resolver(&addresses));
            opts.dial = Some(dial_loopback(1, Some(Arc::clone(&dialed))));
            let proxy = start_egress_proxy(opts).await.unwrap();
            let mut client = TcpStream::connect(("127.0.0.1", proxy.port()))
                .await
                .unwrap();
            client
                .write_all(b"CONNECT api.anthropic.com:443 HTTP/1.1\r\n\r\n")
                .await
                .unwrap();
            let got = closed(client).await;
            assert!(got.starts_with(b"HTTP/1.1 403 ") || got.starts_with(b"HTTP/1.1 502 "));
            assert!(dialed.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn dials_the_address_that_was_checked_once() {
        let echo = echo().await;
        let lookups = Arc::new(AtomicUsize::new(0));
        let dialed = Arc::new(Mutex::new(Vec::new()));
        let mut opts = options();
        let lookup_count = Arc::clone(&lookups);
        opts.resolve = Some(Arc::new(move |_| {
            let lookup_count = Arc::clone(&lookup_count);
            Box::pin(async move {
                Ok(if lookup_count.fetch_add(1, Ordering::AcqRel) == 0 {
                    vec!["160.79.104.10".parse().unwrap()]
                } else {
                    vec!["127.0.0.1".parse().unwrap()]
                })
            })
        }));
        opts.dial = Some(dial_loopback(echo.port, Some(Arc::clone(&dialed))));
        let proxy = start_egress_proxy(opts).await.unwrap();
        let mut client = TcpStream::connect(("127.0.0.1", proxy.port()))
            .await
            .unwrap();
        client
            .write_all(b"CONNECT api.anthropic.com:443 HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        assert!(
            read_until(&mut client, b"HTTP/1.1 200 ")
                .await
                .starts_with(b"HTTP/1.1 200 ")
        );
        assert_eq!(lookups.load(Ordering::Acquire), 1);
        assert_eq!(
            *dialed.lock().unwrap(),
            vec!["160.79.104.10:443".to_string()]
        );
    }

    #[tokio::test]
    async fn lookup_and_dial_failures_are_502() {
        let mut opts = options();
        opts.resolve = Some(Arc::new(|_| {
            Box::pin(async { Err(io::Error::other("ENOTFOUND")) })
        }));
        let proxy = start_egress_proxy(opts).await.unwrap();
        let mut client = TcpStream::connect(("127.0.0.1", proxy.port()))
            .await
            .unwrap();
        client
            .write_all(b"CONNECT api.anthropic.com:443 HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        assert!(closed(client).await.starts_with(b"HTTP/1.1 502 "));

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let gone = listener.local_addr().unwrap().port();
        drop(listener);
        let mut opts = options();
        opts.resolve = Some(resolver(&["160.79.104.10"]));
        opts.dial = Some(Arc::new(move |_, _| {
            Box::pin(TcpStream::connect(("127.0.0.1", gone)))
        }));
        let proxy = start_egress_proxy(opts).await.unwrap();
        let mut client = TcpStream::connect(("127.0.0.1", proxy.port()))
            .await
            .unwrap();
        client
            .write_all(b"CONNECT api.anthropic.com:443 HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        assert!(closed(client).await.starts_with(b"HTTP/1.1 502 "));
    }

    #[tokio::test]
    async fn cap_rejects_new_connection_but_keeps_tunnel() {
        let echo = echo().await;
        let mut opts = options();
        opts.resolve = Some(resolver(&["160.79.104.10"]));
        opts.dial = Some(dial_loopback(echo.port, None));
        opts.max_tunnels = 1;
        let proxy = start_egress_proxy(opts).await.unwrap();
        let mut first = TcpStream::connect(("127.0.0.1", proxy.port()))
            .await
            .unwrap();
        first
            .write_all(b"CONNECT api.anthropic.com:443 HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        assert!(
            read_until(&mut first, b"HTTP/1.1 200 ")
                .await
                .starts_with(b"HTTP/1.1 200 ")
        );
        let mut second = TcpStream::connect(("127.0.0.1", proxy.port()))
            .await
            .unwrap();
        second
            .write_all(b"CONNECT api.anthropic.com:443 HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        assert!(closed(second).await.starts_with(b"HTTP/1.1 503 "));
        first.write_all(b"still here").await.unwrap();
        assert!(
            read_until(&mut first, b"still here")
                .await
                .ends_with(b"still here")
        );
    }

    #[tokio::test]
    async fn header_timeout_and_size_cap_match() {
        let mut opts = options();
        opts.head_timeout = Duration::from_millis(100);
        let proxy = start_egress_proxy(opts).await.unwrap();
        let mut client = TcpStream::connect(("127.0.0.1", proxy.port()))
            .await
            .unwrap();
        client
            .write_all(b"CONNECT api.anthropic.com:443 HTTP/1.1\r\n")
            .await
            .unwrap();
        assert!(closed(client).await.starts_with(b"HTTP/1.1 408 "));

        let proxy = start_egress_proxy(options()).await.unwrap();
        let mut client = TcpStream::connect(("127.0.0.1", proxy.port()))
            .await
            .unwrap();
        let mut request = b"CONNECT api.anthropic.com:443 HTTP/1.1\r\nX: ".to_vec();
        request.extend(std::iter::repeat_n(b'a', 20_000));
        client.write_all(&request).await.unwrap();
        assert!(closed(client).await.starts_with(b"HTTP/1.1 400 "));
    }

    #[tokio::test]
    async fn quiet_tunnel_closes_after_idle_limit() {
        let echo = echo().await;
        let mut opts = options();
        opts.resolve = Some(resolver(&["160.79.104.10"]));
        opts.dial = Some(dial_loopback(echo.port, None));
        opts.idle = Duration::from_millis(150);
        let proxy = start_egress_proxy(opts).await.unwrap();
        let mut client = TcpStream::connect(("127.0.0.1", proxy.port()))
            .await
            .unwrap();
        client
            .write_all(b"CONNECT api.anthropic.com:443 HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        assert!(
            read_until(&mut client, b"HTTP/1.1 200 ")
                .await
                .starts_with(b"HTTP/1.1 200 ")
        );
        let _ = timeout(Duration::from_secs(3), closed(client))
            .await
            .unwrap();
        assert_eq!(proxy.tunnels(), 0);
    }

    #[tokio::test]
    async fn upstream_activity_keeps_one_way_tunnel_alive_past_idle() {
        let upstream = push_server(
            [b"one".as_slice(), b"two", b"three", b"four", b"five"]
                .into_iter()
                .map(ToOwned::to_owned)
                .collect(),
            Duration::from_millis(40),
        )
        .await;
        let mut opts = options();
        opts.resolve = Some(resolver(&["160.79.104.10"]));
        opts.dial = Some(dial_loopback(upstream.port, None));
        opts.idle = Duration::from_millis(100);
        let proxy = start_egress_proxy(opts).await.unwrap();
        let mut client = TcpStream::connect(("127.0.0.1", proxy.port()))
            .await
            .unwrap();
        client
            .write_all(b"CONNECT api.anthropic.com:443 HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        let mut all = read_until(&mut client, b"HTTP/1.1 200 ").await;
        let mut body = Vec::new();
        timeout(Duration::from_secs(2), client.read_to_end(&mut body))
            .await
            .unwrap()
            .unwrap();
        all.append(&mut body);
        assert!(all.ends_with(b"onetwothreefourfive"));
    }

    #[tokio::test]
    async fn client_half_close_drains_reverse_direction() {
        let upstream = half_close_server().await;
        let mut opts = options();
        opts.resolve = Some(resolver(&["160.79.104.10"]));
        opts.dial = Some(dial_loopback(upstream.port, None));
        let proxy = start_egress_proxy(opts).await.unwrap();
        let mut client = TcpStream::connect(("127.0.0.1", proxy.port()))
            .await
            .unwrap();
        client
            .write_all(b"CONNECT api.anthropic.com:443 HTTP/1.1\r\n\r\nbody")
            .await
            .unwrap();
        let _ = read_until(&mut client, b"HTTP/1.1 200 ").await;
        client.shutdown().await.unwrap();
        let body = closed(client).await;
        assert!(body.ends_with(b"after-half-close"));
    }

    #[tokio::test]
    async fn log_lines_replace_non_printable_bytes() {
        let (log, lines) = logs();
        let mut opts = options();
        opts.log = Some(log);
        let proxy = start_egress_proxy(opts).await.unwrap();
        let mut client = TcpStream::connect(("127.0.0.1", proxy.port()))
            .await
            .unwrap();
        client
            .write_all(b"BOGUS\x01\x02 / HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        let _ = closed(client).await;
        assert!(
            lines
                .lock()
                .unwrap()
                .iter()
                .all(|line| !line.contains('\n'))
        );
    }
}
