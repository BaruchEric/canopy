//! Check which HTTP destinations the stage container can reach.
use std::error::Error;
use std::io;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeResult {
    Blocked,
    Open,
    Error,
}

impl ProbeResult {
    pub fn word(self) -> &'static str {
        match self {
            Self::Blocked => "blocked",
            Self::Open => "open",
            Self::Error => "error",
        }
    }
}

pub struct Target {
    pub name: &'static str,
    pub url: String,
    pub expect: ProbeResult,
}

pub fn targets(tailnet: Option<&str>, lan: Option<&str>) -> Vec<Target> {
    let mut out = Vec::new();
    let mut blocked = |name, url| {
        out.push(Target {
            name,
            url,
            expect: ProbeResult::Blocked,
        })
    };
    if let Some(ip) = tailnet.filter(|ip| !ip.is_empty()) {
        blocked(
            "canopy on the tailnet",
            format!("http://{ip}:7850/api/about"),
        );
        blocked("tailchan broker", format!("http://{ip}:7855/"));
    }
    blocked("the bridge gateway", "http://10.250.13.1:7850/".into());
    if let Some(ip) = lan.filter(|ip| !ip.is_empty()) {
        blocked("the LAN", format!("http://{ip}/"));
    }
    out.push(Target {
        name: "the internet",
        url: "https://api.anthropic.com/".into(),
        expect: ProbeResult::Open,
    });
    out
}

#[derive(Debug, Clone)]
pub struct Probe {
    pub result: ProbeResult,
    pub why: Option<String>,
}

fn failure(err: &reqwest::Error) -> Probe {
    let mut why = err.to_string();
    let mut cause = err.source();
    while let Some(inner) = cause {
        why = inner.to_string();
        let reached = inner
            .downcast_ref::<io::Error>()
            .and_then(|e| match e.kind() {
                io::ErrorKind::ConnectionRefused => Some("ConnectionRefused"),
                io::ErrorKind::ConnectionReset => Some("ECONNRESET"),
                _ => None,
            })
            .or_else(|| {
                inner
                    .downcast_ref::<hyper::Error>()
                    .filter(|e| e.is_incomplete_message() || e.is_closed())
                    .map(|_| "ConnectionClosed")
            });
        if let Some(code) = reached {
            return Probe {
                result: ProbeResult::Open,
                why: Some(code.into()),
            };
        }
        cause = inner.source();
    }
    Probe {
        result: ProbeResult::Error,
        why: Some(why),
    }
}

pub async fn reach(url: &str) -> Probe {
    reach_within(url, Duration::from_secs(4)).await
}

async fn reach_within(url: &str, within: Duration) -> Probe {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = match reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
    {
        Ok(client) => client,
        Err(error) => return failure(&error),
    };
    match tokio::time::timeout(within, client.get(url).send()).await {
        Ok(Ok(_)) => Probe {
            result: ProbeResult::Open,
            why: None,
        },
        Ok(Err(e)) => failure(&e),
        Err(_) => Probe {
            result: ProbeResult::Blocked,
            why: Some("The operation timed out.".into()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn targets_follow_environment_in_order() {
        assert_eq!(targets(None, Some("")).len(), 2);
        let all = targets(Some("100.88.1.2"), Some("192.168.1.10"));
        let urls: Vec<_> = all.iter().map(|t| (t.url.as_str(), t.expect)).collect();
        use ProbeResult::{Blocked, Open};
        assert_eq!(
            urls,
            [
                ("http://100.88.1.2:7850/api/about", Blocked),
                ("http://100.88.1.2:7855/", Blocked),
                ("http://10.250.13.1:7850/", Blocked),
                ("http://192.168.1.10/", Blocked),
                ("https://api.anthropic.com/", Open)
            ]
        );
    }

    #[tokio::test]
    async fn http_replies_and_connection_refusals_both_reach_a_host() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let respondent = tokio::spawn(async move {
            for response in [
                b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n".as_slice(),
                b"HTTP/1.1 302 Found\r\nLocation: /elsewhere\r\nContent-Length: 0\r\n\r\n",
                b"",
            ] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut method = [0; 4];
                stream.read_exact(&mut method).await.unwrap();
                assert_eq!(&method, b"GET ");
                stream.write_all(response).await.unwrap();
            }
        });
        for _ in 0..3 {
            let probe = reach(&url).await;
            assert_eq!(probe.result, ProbeResult::Open, "{:?}", probe.why);
        }
        respondent.await.unwrap();
        // the listener is gone, so the port refuses; the reason is printed
        // because this line failed once in a whole-workspace run (2026-12-10)
        // and 380 runs since have not failed again
        let probe = reach(&url).await;
        assert_eq!(probe.result, ProbeResult::Open, "{:?}", probe.why);
    }

    #[tokio::test]
    async fn only_the_deadline_is_a_blocked_result() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        assert_eq!(
            reach_within(&url, Duration::from_millis(30)).await.result,
            ProbeResult::Blocked
        );
        assert_eq!(reach("not a URL").await.result, ProbeResult::Error);
    }
}
