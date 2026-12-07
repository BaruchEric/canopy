//! Canopy's outbound HTTP client: what stands in for Bun's `fetch`
//! behind `shipper::FetchFn` (the Vercel API and the smoke GET in
//! `shipper.rs`, the memory gateway in `vault.rs`) and behind
//! `transcribe::SpeechFetch` (a voice memo's multipart POST). canopy-core
//! also uses this client to scan Forgejo repository sources.
//!
//! One reqwest client on rustls with ring, shared by every call. https
//! checks a certificate against the platform's trust store, where Bun
//! carries its own roots. As Bun does, it goes through `HTTP_PROXY` and
//! `HTTPS_PROXY` when the environment names them. What it does was
//! measured against Bun 1.4.5's `fetch` on local listeners:
//!
//! - `timeout_ms` is `AbortSignal.timeout(ms)`: it covers the redirects and
//!   the body read as well as the head, and 0 times out at once. No caller
//!   passes 0.
//! - `Follow` follows 301, 302, 303, 307 and 308 by hand, 126 times at
//!   most, as Bun does. A 303, or a 301 or 302 answering a POST, goes on as
//!   a GET with no body and no content-type; 307 and 308 send the request
//!   again as it was. A redirect to another origin drops `authorization`
//!   and `cookie`. A redirect with no `location` is the answer. `Manual`
//!   answers the redirect itself.
//! - The answer's header names are in lower case, a name that came twice is
//!   one value joined with ", ", and a value's bytes are read as Latin-1,
//!   which is what `res.headers.get()` gives. The body is `res.text()`:
//!   UTF-8 read lossily, one leading byte order mark dropped.
//! - A request carries `user-agent` and `accept: */*`. Bun also offers
//!   `accept-encoding: gzip, deflate, br, zstd`; this client offers none
//!   and reads the body as sent.
//!
//! A failure is `err.message` as Bun words it. Measured: nothing listening
//! (`REFUSED`); the timeout before the head and inside the body
//! (`TIMED_OUT`); a socket closed or reset before the head, inside it, and
//! inside a body with a length or in chunks (`CLOSED`); an answer that is
//! not HTTP (`Malformed_HTTP_Response`); https to a port that speaks plain
//! HTTP (`NOT_TLS`); a url that is none or has another scheme; a header
//! value fetch will not send; a redirect past the limit, to a `location`
//! that is no url and to one with another scheme; and a name with no
//! address (`getaddrinfo ENOTFOUND <host>`). Not measured, and so in
//! reqwest's own words (the innermost cause): a certificate the platform
//! does not trust, where Bun says "self signed certificate" of one that
//! signs itself; a host or network that cannot be reached; a broken pipe;
//! and any other failure. `EAI_AGAIN` for a resolver that cannot answer now
//! is as canopy-cli's `ask.rs` words it.
//!
//! `fetch()` and `speech_fetch()` differ in one thing. Bun's `fetch`
//! resolves when the head arrives, and a body that then fails (the timeout,
//! a closed socket) rejects `res.text()` or `res.json()`. Every read in
//! `shipper.ts` and `vault.ts` catches that and goes on with an empty
//! body, so `fetch()` answers the status and the headers with an empty
//! body. `transcribe.ts` awaits `res.text()` bare, so `speech_fetch()`
//! answers the failure's words.

use crate::shipper::{BoxFuture, FetchFn, HttpRequest, HttpResponse, RedirectMode};
use crate::transcribe::{SpeechFetch, SpeechRequest, multipart_body};
use reqwest::header::{
    AUTHORIZATION, CONTENT_ENCODING, CONTENT_LANGUAGE, CONTENT_LOCATION, CONTENT_TYPE, COOKIE,
    HeaderMap, HeaderName, HeaderValue, LOCATION, PROXY_AUTHORIZATION,
};
use reqwest::{Method, Url};
use std::error::Error as _;
use std::io::ErrorKind;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// Bun names its runtime (`Bun/1.4.5`) and nothing of canopy, so a service
/// called out to learns no more from this server: the client library's name.
const USER_AGENT: &str = "reqwest";

/// Bun sends 127 requests for a redirect that never ends, then gives up.
const MAX_REDIRECTS: usize = 126;

const VERBOSE: &str =
    "For more information, pass `verbose: true` in the second argument to fetch()";
const TIMED_OUT: &str = "The operation timed out.";
const REFUSED: &str = "ECONNREFUSED: Unable to connect. Is the computer able to access the url?";
const CLOSED: &str = "ECONNRESET: The socket connection was closed unexpectedly. For more information, pass `verbose: true` in the second argument to fetch()";
const NOT_TLS: &str = "EPROTO: The TLS handshake failed. Does the server speak TLS on this port?";
const URL_INVALID: &str = "fetch() URL is invalid";
const URL_SCHEME: &str = "protocol must be http:, https: or s3:";
const TOO_MANY_REDIRECTS: &str = "TooManyRedirects: The response redirected too many times. For more information, pass `verbose: true` in the second argument to fetch()";
const REDIRECT_INVALID: &str = "RedirectURLInvalid: Redirect URL in Location header is invalid.";

/// hyper's words for a connection that ended before the head was whole;
/// that error carries no io::Error to tell it by
const HYPER_CLOSED: &str = "connection closed before message completed";
/// how hyper's words start for a head it cannot parse
const HYPER_UNPARSED: &str = "invalid HTTP";

/// the server's one outbound HTTP client, as Bun's `fetch` behaves for these calls
#[allow(dead_code)] // the incubator keeper is its caller
pub fn fetch() -> FetchFn {
    Arc::new(
        |req: HttpRequest| -> BoxFuture<Result<HttpResponse, String>> {
            Box::pin(async move {
                let sent = request(req).await;
                match sent {
                    Ok(res) => Ok(res),
                    Err(Failed::Head(why)) => Err(why),
                    // `res.text().catch(() => "")`, `res.json().catch(() => null)`
                    Err(Failed::Body {
                        status, headers, ..
                    }) => Ok(HttpResponse {
                        status,
                        headers,
                        body: String::new(),
                    }),
                }
            })
        },
    )
}

/// `fetch()` for a voice memo: the form `multipart_body` writes, under a
/// boundary shaped like Bun's, with the request's headers beside it.
#[allow(dead_code)] // the incubator keeper is its caller
pub fn speech_fetch() -> SpeechFetch {
    Arc::new(
        |req: SpeechRequest| -> BoxFuture<Result<HttpResponse, String>> {
            Box::pin(async move {
                let boundary = format!("----WebKitFormBoundary{:032x}", rand::random::<u128>());
                let (content_type, body) = multipart_body(&req, &boundary);
                let mut headers = req.headers;
                headers.push(("content-type".into(), content_type));
                let sent = send(Outbound {
                    url: req.url,
                    method: "POST".into(),
                    headers,
                    body: Some(body),
                    redirect: RedirectMode::Follow,
                    timeout_ms: req.timeout_ms,
                })
                .await;
                sent.map_err(|failed| match failed {
                    Failed::Head(why) | Failed::Body { why, .. } => why,
                })
            })
        },
    )
}

/// One request, as either caller hands it over.
struct Outbound {
    url: String,
    method: String,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
    redirect: RedirectMode,
    timeout_ms: u64,
}

/// Fetch the whole body, preserving the distinction between a connection
/// failure and a body that stopped arriving after the headers.
pub async fn request(req: HttpRequest) -> Result<HttpResponse, Failed> {
    send(Outbound {
        url: req.url,
        method: req.method,
        headers: req.headers,
        body: req.body.map(String::into_bytes),
        redirect: req.redirect,
        timeout_ms: req.timeout_ms,
    })
    .await
}

/// Why no whole answer came.
pub enum Failed {
    /// no head arrived: `fetch()` itself rejected
    Head(String),
    /// the head arrived and the body did not: `res.text()` rejected
    Body {
        status: u16,
        headers: Vec<(String, String)>,
        why: String,
    },
}

/// rustls with ring, once per process (a second install is a no-op), and no
/// redirect followed by reqwest: `open` follows them.
fn client() -> Result<&'static reqwest::Client, String> {
    static CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            let _ = rustls::crypto::ring::default_provider().install_default();
            reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .user_agent(USER_AGENT)
                .build()
                .map_err(|e| format!("no HTTP client: {e}"))
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// The whole exchange under the request's one timeout.
async fn send(req: Outbound) -> Result<HttpResponse, Failed> {
    // `AbortSignal.timeout(0)` is over before any answer. A timer of no
    // length is not: a listener on this machine can answer before it fires.
    if req.timeout_ms == 0 {
        return Err(Failed::Head(TIMED_OUT.into()));
    }
    let wait = Duration::from_millis(req.timeout_ms);
    // the head, once it is here, for a timeout that comes after it
    let mut head: Option<(u16, Vec<(String, String)>)> = None;
    let whole = async {
        let res = open(req).await.map_err(Failed::Head)?;
        let (status, headers) = (res.status().as_u16(), headers_of(res.headers()));
        head = Some((status, headers.clone()));
        let at = res.url().clone();
        match res.bytes().await {
            Ok(bytes) => Ok(HttpResponse {
                status,
                headers,
                body: text_of(&bytes),
            }),
            Err(e) => Err(Failed::Body {
                status,
                headers,
                why: words(&e, &at, &at),
            }),
        }
    };
    match tokio::time::timeout(wait, whole).await {
        Ok(done) => done,
        Err(_) => Err(match head {
            Some((status, headers)) => Failed::Body {
                status,
                headers,
                why: TIMED_OUT.into(),
            },
            None => Failed::Head(TIMED_OUT.into()),
        }),
    }
}

/// Sends the request and answers the response whose body is the answer's:
/// the first one under `Manual`, the one a chain of redirects ends on
/// under `Follow`.
async fn open(req: Outbound) -> Result<reqwest::Response, String> {
    let client = client()?;
    // fetch sends `patch` as PATCH
    let method = Method::from_bytes(req.method.to_ascii_uppercase().as_bytes())
        .map_err(|_| format!("{} is not an HTTP method", req.method))?;
    let start = url_of(&req.url)?;
    let mut ask = client
        .request(method, start.clone())
        .headers(header_map(&req.headers)?);
    if let Some(body) = req.body {
        ask = ask.body(body);
    }
    let mut request = ask.build().map_err(|e| e.to_string())?;
    let mut followed = 0;
    loop {
        // the request to send on, kept only where a redirect is followed
        let again = match req.redirect {
            RedirectMode::Follow | RedirectMode::SameOrigin => request.try_clone(),
            RedirectMode::Manual => None,
        };
        let at = request.url().clone();
        let res = client
            .execute(request)
            .await
            .map_err(|e| words(&e, &start, &at))?;
        let status = res.status().as_u16();
        let Some(mut next) = again.filter(|_| matches!(status, 301 | 302 | 303 | 307 | 308)) else {
            return Ok(res);
        };
        let Some(location) = res.headers().get(LOCATION).filter(|l| !l.is_empty()) else {
            return Ok(res);
        };
        let to = at
            .join(&String::from_utf8_lossy(location.as_bytes()))
            .map_err(|_| REDIRECT_INVALID.to_string())?;
        if req.redirect == RedirectMode::SameOrigin && to.origin() != start.origin() {
            return Ok(res);
        }
        if !matches!(to.scheme(), "http" | "https") {
            return Err(format!(
                "UnsupportedRedirectProtocol fetching \"{start}\". {VERBOSE}"
            ));
        }
        if followed == MAX_REDIRECTS {
            return Err(TOO_MANY_REDIRECTS.into());
        }
        followed += 1;
        let to_get = match status {
            303 => next.method() != Method::GET && next.method() != Method::HEAD,
            301 | 302 => next.method() == Method::POST,
            _ => false,
        };
        if to_get {
            *next.method_mut() = Method::GET;
            *next.body_mut() = None;
            for name in [
                CONTENT_TYPE,
                CONTENT_ENCODING,
                CONTENT_LANGUAGE,
                CONTENT_LOCATION,
            ] {
                next.headers_mut().remove(name);
            }
        }
        if to.origin() != at.origin() {
            for name in [AUTHORIZATION, COOKIE, PROXY_AUTHORIZATION] {
                next.headers_mut().remove(name);
            }
        }
        *next.url_mut() = to;
        request = next;
    }
}

/// The url as Bun's fetch takes it: http or https, and a url with no `//`
/// after its scheme (`localhost:9000/v1`) read as http to that host.
fn url_of(url: &str) -> Result<Url, String> {
    let parsed = Url::parse(url).map_err(|_| URL_INVALID.to_string())?;
    if matches!(parsed.scheme(), "http" | "https") {
        return Ok(parsed);
    }
    if parsed.as_str().contains("://") {
        return Err(URL_SCHEME.into());
    }
    Url::parse(&format!("http://{parsed}")).map_err(|_| URL_INVALID.to_string())
}

/// The request's headers as fetch sends them: a value's outer blanks and
/// line breaks dropped, its characters as Latin-1 bytes.
fn header_map(pairs: &[(String, String)]) -> Result<HeaderMap, String> {
    let mut map = HeaderMap::new();
    for (name, value) in pairs {
        let key = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| format!("Invalid header name: '{name}'"))?;
        let bytes: Option<Vec<u8>> = value
            .trim_matches([' ', '\t', '\r', '\n'])
            .chars()
            .map(|c| u8::try_from(c).ok())
            .collect();
        let value = bytes
            .and_then(|b| HeaderValue::from_bytes(&b).ok())
            .ok_or_else(|| {
                // Bun names the two headers these callers send in its own case
                let shown = match name.to_ascii_lowercase().as_str() {
                    "authorization" => "Authorization",
                    "content-type" => "Content-Type",
                    _ => name,
                };
                format!("Header '{shown}' has invalid value")
            })?;
        map.append(key, value);
    }
    Ok(map)
}

/// An answer's headers as `res.headers.get()` reads them: names in lower
/// case, a name that came twice joined with ", ", bytes as Latin-1.
fn headers_of(map: &HeaderMap) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::with_capacity(map.keys_len());
    for (name, value) in map {
        let value: String = value.as_bytes().iter().copied().map(char::from).collect();
        match out.iter_mut().find(|(k, _)| k == name.as_str()) {
            Some((_, had)) => {
                had.push_str(", ");
                had.push_str(&value);
            }
            None => out.push((name.as_str().to_string(), value)),
        }
    }
    out
}

/// `res.text()`: UTF-8 read lossily, without one leading byte order mark.
fn text_of(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    String::from_utf8_lossy(bytes).into_owned()
}

/// Bun's `err.message` for a request reqwest could not finish, and
/// reqwest's own words (the innermost cause) for a failure Bun's words were
/// not measured for. `fetched` is the url the caller asked for, which Bun
/// names whatever redirect the failure came after, and `at` the one that
/// failed.
fn words(e: &reqwest::Error, fetched: &Url, at: &Url) -> String {
    let mut chain: Vec<String> = Vec::new();
    let mut src = e.source();
    while let Some(s) = src {
        match s.downcast_ref::<std::io::Error>().map(std::io::Error::kind) {
            Some(ErrorKind::ConnectionRefused) => return REFUSED.into(),
            // a reset, and a body that ends before its length or its last chunk
            Some(ErrorKind::ConnectionReset | ErrorKind::UnexpectedEof) => return CLOSED.into(),
            _ => {}
        }
        if tls_error(s).is_some_and(|r| {
            matches!(
                r,
                rustls::Error::InvalidMessage(_) | rustls::Error::InappropriateMessage { .. }
            )
        }) {
            return NOT_TLS.into();
        }
        chain.push(s.to_string());
        src = s.source();
    }
    let host = at.host_str().unwrap_or_default();
    chain_words(&chain, e.is_dns(), fetched, host).unwrap_or_else(|| e.to_string())
}

/// `words` for the failures told by hyper's and the resolver's own words,
/// else the innermost cause.
fn chain_words(chain: &[String], dns: bool, fetched: &Url, host: &str) -> Option<String> {
    if chain.iter().any(|c| c == HYPER_CLOSED) {
        return Some(CLOSED.into());
    }
    if chain.iter().any(|c| c.starts_with(HYPER_UNPARSED)) {
        return Some(format!(
            "Malformed_HTTP_Response fetching \"{fetched}\". {VERBOSE}"
        ));
    }
    if dns || chain.iter().any(|c| c == "dns error") {
        // glibc's and macOS's words for a resolver that could not answer now
        let again = chain.iter().any(|c| {
            c.to_ascii_lowercase()
                .contains("temporary failure in name resolution")
        });
        let code = if again { "EAI_AGAIN" } else { "ENOTFOUND" };
        return Some(format!("getaddrinfo {code} {host}"));
    }
    chain.last().cloned()
}

/// rustls's error, through the io::Errors hyper-util and tokio-rustls wrap
/// it in. An io::Error's source() skips its own inner error, so each layer
/// is opened with get_ref().
fn tls_error<'a>(mut e: &'a (dyn std::error::Error + 'static)) -> Option<&'a rustls::Error> {
    loop {
        if let Some(r) = e.downcast_ref::<rustls::Error>() {
            return Some(r);
        }
        e = e.downcast_ref::<std::io::Error>()?.get_ref()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::{TcpListener, TcpStream};

    /// one request as a stand-in server read it
    #[derive(Debug, Clone)]
    struct Seen {
        line: String,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    impl Seen {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.as_str())
        }

        fn path(&self) -> &str {
            self.line.split(' ').nth(1).unwrap_or("")
        }
    }

    /// what a stand-in server does once it has read a request
    enum Reply {
        /// writes the bytes and closes the socket
        Close(Vec<u8>),
        /// writes the bytes and keeps the socket open, saying no more
        Hold(Vec<u8>),
    }

    struct Stand {
        port: u16,
        seen: Arc<Mutex<Vec<Seen>>>,
    }

    impl Stand {
        fn url(&self, path: &str) -> String {
            format!("http://127.0.0.1:{}{path}", self.port)
        }

        fn seen(&self) -> Vec<Seen> {
            self.seen.lock().unwrap().clone()
        }
    }

    fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
        hay.windows(needle.len()).position(|w| w == needle)
    }

    /// a request's head, then as many body bytes as its content-length says
    async fn read_request(sock: &mut TcpStream) -> Option<Seen> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let mut more = async |buf: &mut Vec<u8>| -> Option<()> {
            let n = sock.read(&mut chunk).await.ok().filter(|n| *n > 0)?;
            buf.extend_from_slice(&chunk[..n]);
            Some(())
        };
        let end = loop {
            match find(&buf, b"\r\n\r\n") {
                Some(at) => break at + 4,
                None => more(&mut buf).await?,
            }
        };
        let head = String::from_utf8_lossy(&buf[..end - 4]).into_owned();
        let mut lines = head.split("\r\n");
        let line = lines.next()?.to_string();
        let headers: Vec<(String, String)> = lines
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k.to_ascii_lowercase(), v.trim().to_string()))
            .collect();
        let len = headers
            .iter()
            .find(|(k, _)| k == "content-length")
            .and_then(|(_, v)| v.parse::<usize>().ok())
            .unwrap_or(0);
        while buf.len() < end + len {
            more(&mut buf).await?;
        }
        Some(Seen {
            line,
            headers,
            body: buf[end..end + len].to_vec(),
        })
    }

    /// A listener on a free local port that asks `script` what to do with
    /// each request it reads; the second argument counts them from 0.
    async fn stand(script: impl Fn(&Seen, usize) -> Reply + Send + Sync + 'static) -> Stand {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen: Arc<Mutex<Vec<Seen>>> = Arc::new(Mutex::new(Vec::new()));
        let script = Arc::new(script);
        tokio::spawn({
            let seen = Arc::clone(&seen);
            async move {
                while let Ok((mut sock, _)) = listener.accept().await {
                    let (seen, script) = (Arc::clone(&seen), Arc::clone(&script));
                    tokio::spawn(async move {
                        let Some(req) = read_request(&mut sock).await else {
                            return;
                        };
                        let n = {
                            let mut all = seen.lock().unwrap();
                            all.push(req.clone());
                            all.len() - 1
                        };
                        match script(&req, n) {
                            Reply::Close(bytes) => {
                                let _ = sock.write_all(&bytes).await;
                                let _ = sock.shutdown().await;
                            }
                            Reply::Hold(bytes) => {
                                let _ = sock.write_all(&bytes).await;
                                std::future::pending::<()>().await;
                            }
                        }
                    });
                }
            }
        });
        Stand { port, seen }
    }

    /// a whole HTTP/1.1 answer, its length said
    fn answer(status: u16, headers: &[&str], body: impl AsRef<[u8]>) -> Vec<u8> {
        let body = body.as_ref();
        let mut out = format!(
            "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n",
            body.len()
        );
        for h in headers {
            out.push_str(h);
            out.push_str("\r\n");
        }
        out.push_str("\r\n");
        let mut out = out.into_bytes();
        out.extend_from_slice(body);
        out
    }

    /// the head of an answer that promises 100 bytes, and four of them
    fn half() -> Vec<u8> {
        b"HTTP/1.1 200 OK\r\nx-vault-rev: abc\r\ncontent-length: 100\r\n\r\nhalf".to_vec()
    }

    fn get(url: &str) -> HttpRequest {
        HttpRequest {
            url: url.into(),
            method: "GET".into(),
            headers: Vec::new(),
            body: None,
            redirect: RedirectMode::Follow,
            // room for 127 redirects on a machine busy with the rest of the
            // suite; a test of the timeout sets its own
            timeout_ms: 60_000,
        }
    }

    fn post(url: &str) -> HttpRequest {
        HttpRequest {
            method: "POST".into(),
            headers: vec![
                ("authorization".into(), "Bearer t".into()),
                ("content-type".into(), "application/json".into()),
            ],
            body: Some(r#"{"a":1}"#.into()),
            ..get(url)
        }
    }

    fn memo(url: &str) -> SpeechRequest {
        SpeechRequest {
            url: url.into(),
            headers: vec![("authorization".into(), "Bearer k".into())],
            file_name: "voice.webm".into(),
            file_type: "audio/webm".into(),
            data: vec![0, 1, 2, 255, b'\r', b'\n', b'-', b'-'],
            model: "transcribe".into(),
            response_format: "verbose_json".into(),
            timeout_ms: 5_000,
        }
    }

    /// A multipart body's parts, each as its head and its content.
    fn parts(body: &[u8], boundary: &str) -> Vec<(String, Vec<u8>)> {
        let mark = format!("--{boundary}").into_bytes();
        let mut out = Vec::new();
        let mut rest = &body[find(body, &mark).unwrap() + mark.len()..];
        while let Some(next) = find(rest, &mark) {
            // between two marks: CRLF, the head, a blank line, the content, CRLF
            let part = &rest[2..next - 2];
            let split = find(part, b"\r\n\r\n").unwrap();
            out.push((
                String::from_utf8(part[..split].to_vec()).unwrap(),
                part[split + 4..].to_vec(),
            ));
            rest = &rest[next + mark.len()..];
        }
        assert_eq!(rest, b"--\r\n");
        out
    }

    #[tokio::test]
    async fn a_get_answers_the_status_the_head_and_the_body() {
        let server = stand(|_, _| {
            Reply::Close(answer(
                200,
                &[
                    "Content-Type: text/plain",
                    "X-Vault-Rev: abc",
                    "x-a: 1",
                    "X-A: 2",
                ],
                "hello",
            ))
        })
        .await;
        let res = fetch()(get(&server.url("/file?path=a%20b"))).await.unwrap();
        assert_eq!((res.status, res.body.as_str()), (200, "hello"));
        assert_eq!(res.header("x-vault-rev"), Some("abc"));
        assert_eq!(res.header("x-a"), Some("1, 2"));
        assert!(
            res.headers
                .contains(&("content-type".into(), "text/plain".into()))
        );
        assert!(
            res.headers
                .iter()
                .all(|(k, _)| *k == k.to_ascii_lowercase())
        );
        let sent = &server.seen()[0];
        assert_eq!(sent.line, "GET /file?path=a%20b HTTP/1.1");
        assert_eq!(sent.header("user-agent"), Some(USER_AGENT));
        assert_eq!(sent.header("accept"), Some("*/*"));
        assert_eq!(sent.header("content-length"), None);
    }

    #[tokio::test]
    async fn an_error_status_keeps_its_body_and_odd_bytes_are_read_as_text_reads_them() {
        let server = stand(|_, _| {
            Reply::Close(answer(
                500,
                &["x-latin: caf\u{e9}"],
                b"\xEF\xBB\xBF{\"error\":\"a\xFFb\"}",
            ))
        })
        .await;
        let res = fetch()(get(&server.url("/x"))).await.unwrap();
        assert_eq!(res.status, 500);
        assert!(!res.ok());
        assert_eq!(res.body, "{\"error\":\"a\u{fffd}b\"}");
        // the stand-in wrote the header as UTF-8, and each byte reads as one Latin-1 character
        assert_eq!(res.header("x-latin"), Some("caf\u{c3}\u{a9}"));
    }

    #[tokio::test]
    async fn a_post_arrives_with_its_body_and_headers() {
        let server = stand(|_, _| Reply::Close(answer(200, &[], r#"{"rev":"r2"}"#))).await;
        let res = fetch()(post(&server.url("/write"))).await.unwrap();
        assert_eq!(res.json(), Some(serde_json::json!({ "rev": "r2" })));
        let seen = server.seen();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].line, "POST /write HTTP/1.1");
        assert_eq!(seen[0].header("authorization"), Some("Bearer t"));
        assert_eq!(seen[0].header("content-type"), Some("application/json"));
        assert_eq!(seen[0].header("content-length"), Some("7"));
        assert_eq!(seen[0].body, br#"{"a":1}"#);
    }

    #[tokio::test]
    async fn manual_leaves_a_redirect_alone_and_follow_follows_it() {
        let server = stand(|req, _| {
            Reply::Close(match req.path() {
                "/start" => answer(302, &["Location: /next"], "moved"),
                _ => answer(200, &[], "landed"),
            })
        })
        .await;
        let manual = fetch()(HttpRequest {
            redirect: RedirectMode::Manual,
            ..get(&server.url("/start"))
        })
        .await
        .unwrap();
        assert_eq!((manual.status, manual.body.as_str()), (302, "moved"));
        assert_eq!(manual.header("location"), Some("/next"));
        assert_eq!(server.seen().len(), 1);

        let followed = fetch()(get(&server.url("/start"))).await.unwrap();
        assert_eq!((followed.status, followed.body.as_str()), (200, "landed"));
        let lines: Vec<String> = server.seen().into_iter().map(|s| s.line).collect();
        assert_eq!(
            lines[1..],
            ["GET /start HTTP/1.1", "GET /next HTTP/1.1"].map(String::from)
        );
    }

    #[tokio::test]
    async fn a_credential_form_follows_a_local_redirect_and_stops_at_another_origin() {
        let far = stand(|_, _| Reply::Close(answer(200, &[], "far"))).await;
        let destination = format!("location: {}", far.url("/grant"));
        let origin = stand(move |seen, _| {
            let location = if seen.line.contains("/start ") {
                "location: /next"
            } else {
                &destination
            };
            Reply::Close(answer(307, &[location], "moved"))
        })
        .await;
        let response = fetch()(HttpRequest {
            redirect: RedirectMode::SameOrigin,
            ..post(&origin.url("/start"))
        })
        .await
        .unwrap();
        assert_eq!(response.status, 307);
        assert_eq!(origin.seen().len(), 2);
        assert!(far.seen().is_empty());
    }

    #[tokio::test]
    async fn a_followed_post_goes_on_as_fetch_sends_it() {
        let far = stand(|_, _| Reply::Close(answer(200, &[], "far"))).await;
        let away = format!("Location: {}", far.url("/far"));
        let near = stand(move |req, _| {
            Reply::Close(match req.path() {
                "/302" => answer(302, &["Location: /next"], ""),
                "/307" => answer(307, &["Location: /next"], ""),
                "/away" => answer(307, &[away.as_str()], ""),
                _ => answer(200, &[], "near"),
            })
        })
        .await;

        // a 302 turns a POST into a GET with no body
        assert_eq!(fetch()(post(&near.url("/302"))).await.unwrap().body, "near");
        let got = near.seen().pop().unwrap();
        assert_eq!(got.line, "GET /next HTTP/1.1");
        assert_eq!(got.header("authorization"), Some("Bearer t"));
        assert_eq!(got.header("content-type"), None);
        assert_eq!(got.header("content-length"), None);
        assert!(got.body.is_empty());

        // a 307 sends it again as it was
        assert_eq!(fetch()(post(&near.url("/307"))).await.unwrap().body, "near");
        let got = near.seen().pop().unwrap();
        assert_eq!(got.line, "POST /next HTTP/1.1");
        assert_eq!(got.header("authorization"), Some("Bearer t"));
        assert_eq!(got.header("content-type"), Some("application/json"));
        assert_eq!(got.body, br#"{"a":1}"#);

        // another origin does not get the authorization
        assert_eq!(fetch()(post(&near.url("/away"))).await.unwrap().body, "far");
        let got = far.seen().pop().unwrap();
        assert_eq!(got.line, "POST /far HTTP/1.1");
        assert_eq!(got.header("authorization"), None);
        assert_eq!(got.header("content-type"), Some("application/json"));
        assert_eq!(got.body, br#"{"a":1}"#);
    }

    #[tokio::test]
    async fn a_redirect_with_nowhere_to_go_ends_as_bun_ends_it() {
        // no location: the redirect is the answer
        let bare = stand(|_, _| Reply::Close(answer(302, &[], "stay"))).await;
        let res = fetch()(get(&bare.url("/x"))).await.unwrap();
        assert_eq!((res.status, res.body.as_str()), (302, "stay"));

        // a location fetch cannot go to names the url that was asked for
        let odd = stand(|req, _| {
            Reply::Close(match req.path() {
                "/start" => answer(302, &["Location: /mid"], ""),
                _ => answer(302, &["Location: ftp://127.0.0.1/x"], ""),
            })
        })
        .await;
        assert_eq!(
            fetch()(get(&odd.url("/start"))).await,
            Err(format!(
                "UnsupportedRedirectProtocol fetching \"{}\". {VERBOSE}",
                odd.url("/start")
            ))
        );

        // one that never ends stops after 127 requests
        let round = stand(|_, n| {
            let to = format!("Location: /hop{}", n + 1);
            Reply::Close(answer(302, &[to.as_str()], ""))
        })
        .await;
        assert_eq!(
            fetch()(get(&round.url("/hop0"))).await,
            Err(TOO_MANY_REDIRECTS.into())
        );
        assert_eq!(round.seen().len(), 127);
    }

    #[tokio::test]
    async fn no_answer_in_time_is_the_timed_out_words() {
        let server = stand(|_, _| Reply::Hold(Vec::new())).await;
        let res = fetch()(HttpRequest {
            timeout_ms: 200,
            ..get(&server.url("/x"))
        })
        .await;
        assert_eq!(res, Err("The operation timed out.".into()));
        let res = speech_fetch()(SpeechRequest {
            timeout_ms: 200,
            ..memo(&server.url("/v1/audio/transcriptions"))
        })
        .await;
        assert_eq!(res, Err("The operation timed out.".into()));
        // `AbortSignal.timeout(0)` is over before any answer
        let quick = stand(|_, _| Reply::Close(answer(200, &[], "ok"))).await;
        let res = fetch()(HttpRequest {
            timeout_ms: 0,
            ..get(&quick.url("/x"))
        })
        .await;
        assert_eq!(res, Err("The operation timed out.".into()));
    }

    #[tokio::test]
    async fn nothing_listening_is_the_cannot_connect_words() {
        // port 1 is below the ports a test can take, so no other test's listener is on it
        let url = "http://127.0.0.1:1/x";
        let words = "ECONNREFUSED: Unable to connect. Is the computer able to access the url?";
        assert_eq!(fetch()(get(url)).await, Err(words.into()));
        assert_eq!(fetch()(post(url)).await, Err(words.into()));
        assert_eq!(speech_fetch()(memo(url)).await, Err(words.into()));
    }

    #[tokio::test]
    async fn a_socket_closed_before_the_head_is_whole_is_the_closed_words() {
        let words = "ECONNRESET: The socket connection was closed unexpectedly. For more information, pass `verbose: true` in the second argument to fetch()";
        let silent = stand(|_, _| Reply::Close(Vec::new())).await;
        assert_eq!(fetch()(get(&silent.url("/x"))).await, Err(words.into()));
        let cut = stand(|_, _| Reply::Close(b"HTTP/1.1 200 OK\r\ncontent-ty".to_vec())).await;
        assert_eq!(fetch()(get(&cut.url("/x"))).await, Err(words.into()));
        assert_eq!(
            speech_fetch()(memo(&cut.url("/x"))).await,
            Err(words.into())
        );
    }

    #[tokio::test]
    async fn a_body_that_fails_is_empty_to_fetch_and_the_failure_to_speech_fetch() {
        // the socket closes inside the body
        let cut = stand(|_, _| Reply::Close(half())).await;
        let res = fetch()(get(&cut.url("/x"))).await.unwrap();
        assert_eq!((res.status, res.body.as_str()), (200, ""));
        assert_eq!(res.header("x-vault-rev"), Some("abc"));
        assert_eq!(
            speech_fetch()(memo(&cut.url("/x"))).await,
            Err(CLOSED.into())
        );
        let chunks = stand(|_, _| {
            Reply::Close(
                b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n4\r\nhalf\r\n".to_vec(),
            )
        })
        .await;
        assert_eq!(fetch()(get(&chunks.url("/x"))).await.unwrap().body, "");
        assert_eq!(
            speech_fetch()(memo(&chunks.url("/x"))).await,
            Err(CLOSED.into())
        );

        // the timeout passes inside the body
        let stalled = stand(|_, _| Reply::Hold(half())).await;
        let res = fetch()(HttpRequest {
            timeout_ms: 300,
            ..get(&stalled.url("/x"))
        })
        .await
        .unwrap();
        assert_eq!((res.status, res.body.as_str()), (200, ""));
        assert_eq!(res.header("x-vault-rev"), Some("abc"));
        let res = speech_fetch()(SpeechRequest {
            timeout_ms: 300,
            ..memo(&stalled.url("/x"))
        })
        .await;
        assert_eq!(res, Err(TIMED_OUT.into()));

        // a body with no length ends where the socket closes, and is whole
        let open = stand(|_, _| Reply::Close(b"HTTP/1.1 200 OK\r\n\r\nto the end".to_vec())).await;
        assert_eq!(
            fetch()(get(&open.url("/x"))).await.unwrap().body,
            "to the end"
        );
    }

    #[tokio::test]
    async fn an_answer_that_is_not_http_names_the_url() {
        let server = stand(|_, _| Reply::Close(b"this is not http\r\n\r\n".to_vec())).await;
        assert_eq!(
            fetch()(get(&server.url("/x"))).await,
            Err(format!(
                "Malformed_HTTP_Response fetching \"{}\". {VERBOSE}",
                server.url("/x")
            ))
        );
    }

    #[tokio::test]
    async fn https_to_a_plain_port_is_the_handshake_words() {
        // answers whatever arrives, a TLS hello included, in plain HTTP
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut hello = [0u8; 1024];
                let _ = sock.read(&mut hello).await;
                let _ = sock.write_all(&answer(400, &[], "")).await;
                let _ = sock.shutdown().await;
            }
        });
        assert_eq!(
            fetch()(get(&format!("https://127.0.0.1:{port}/x"))).await,
            Err("EPROTO: The TLS handshake failed. Does the server speak TLS on this port?".into())
        );
    }

    #[tokio::test]
    async fn speech_fetch_posts_the_form_with_the_requests_headers() {
        let server = stand(|_, _| Reply::Close(answer(200, &[], r#"{"text":"hello"}"#))).await;
        let sent = memo(&server.url("/v1/audio/transcriptions"));
        let res = speech_fetch()(sent.clone()).await.unwrap();
        assert_eq!(
            (res.status, res.body.as_str()),
            (200, r#"{"text":"hello"}"#)
        );

        let seen = server.seen();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].line, "POST /v1/audio/transcriptions HTTP/1.1");
        assert_eq!(seen[0].header("authorization"), Some("Bearer k"));
        let boundary = seen[0]
            .header("content-type")
            .and_then(|t| t.strip_prefix("multipart/form-data; boundary="))
            .unwrap();
        let random = boundary.strip_prefix("----WebKitFormBoundary").unwrap();
        assert_eq!(random.len(), 32);
        assert!(random.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(
            parts(&seen[0].body, boundary),
            [
                (
                    "Content-Disposition: form-data; name=\"file\"; filename=\"voice.webm\"\r\nContent-Type: audio/webm".to_string(),
                    sent.data.clone()
                ),
                (
                    "Content-Disposition: form-data; name=\"model\"".to_string(),
                    b"transcribe".to_vec()
                ),
                (
                    "Content-Disposition: form-data; name=\"response_format\"".to_string(),
                    b"verbose_json".to_vec()
                ),
            ]
        );
    }

    #[tokio::test]
    async fn a_url_or_a_header_fetch_will_not_send_fails_before_any_request() {
        assert_eq!(
            fetch()(get("not a url")).await,
            Err("fetch() URL is invalid".into())
        );
        assert_eq!(
            fetch()(get("127.0.0.1:9000/v1")).await,
            Err("fetch() URL is invalid".into())
        );
        assert_eq!(
            fetch()(get("ftp://127.0.0.1/x")).await,
            Err("protocol must be http:, https: or s3:".into())
        );
        // a host and a port with no scheme is http, as Bun reads it
        assert_eq!(
            url_of("localhost:9000/v1").map(String::from),
            Ok("http://localhost:9000/v1".into())
        );
        let token = |value: &str| HttpRequest {
            headers: vec![("authorization".into(), value.into())],
            ..get("http://127.0.0.1:9/x")
        };
        assert_eq!(
            fetch()(token("Bearer a\nb")).await,
            Err("Header 'Authorization' has invalid value".into())
        );
        assert_eq!(
            fetch()(token("Bearer \u{2603}")).await,
            Err("Header 'Authorization' has invalid value".into())
        );
        // outer blanks and line breaks go, and a Latin-1 letter is one byte
        let sent = header_map(&[("authorization".into(), "  Bearer caf\u{e9} \r\n".into())]);
        assert_eq!(sent.unwrap()["authorization"].as_bytes(), b"Bearer caf\xE9");
    }

    #[test]
    fn a_failure_hyper_or_the_resolver_words_reads_as_bun_words_it() {
        let url = Url::parse("https://api.example/v9/projects").unwrap();
        let chain =
            |words: &[&str]| -> Vec<String> { words.iter().copied().map(String::from).collect() };
        let lookup = |why: &str| {
            let chain = chain(&["client error (Connect)", "dns error", why]);
            chain_words(&chain, false, &url, "api.example")
        };
        assert_eq!(
            lookup(
                "failed to lookup address information: nodename nor servname provided, or not known"
            ),
            Some("getaddrinfo ENOTFOUND api.example".into())
        );
        assert_eq!(
            lookup("failed to lookup address information: Name or service not known"),
            Some("getaddrinfo ENOTFOUND api.example".into())
        );
        assert_eq!(
            lookup("failed to lookup address information: Temporary failure in name resolution"),
            Some("getaddrinfo EAI_AGAIN api.example".into())
        );
        assert_eq!(
            chain_words(
                &chain(&["client error (Connect)"]),
                true,
                &url,
                "api.example"
            ),
            Some("getaddrinfo ENOTFOUND api.example".into())
        );
        // a failure with no words of Bun's keeps its innermost cause
        assert_eq!(
            chain_words(
                &chain(&[
                    "client error (Connect)",
                    "invalid peer certificate: UnknownIssuer"
                ]),
                false,
                &url,
                "api.example"
            ),
            Some("invalid peer certificate: UnknownIssuer".into())
        );
        assert_eq!(chain_words(&[], false, &url, "api.example"), None);
    }
}
