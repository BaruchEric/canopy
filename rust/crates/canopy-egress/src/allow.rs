//! The coordinator egress proxy's deliberately small allowlist.

use std::net::{Ipv4Addr, Ipv6Addr};

pub const ALLOWED_HOSTS: &[&str] = &[
    "api.anthropic.com",
    "console.anthropic.com",
    "statsig.anthropic.com",
    "claude.ai",
    "platform.claude.com",
];

pub fn allowed_host(host: &str) -> bool {
    ALLOWED_HOSTS.contains(&host)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectTarget {
    pub host: String,
    pub port: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectRefusal {
    pub status: u16,
    pub reason: String,
    pub host: Option<String>,
}

/// Parse the request head's first line. A successful result is necessarily a
/// CONNECT to one of the exact names above on port 443.
pub fn parse_connect(head: &str) -> Result<ConnectTarget, ConnectRefusal> {
    let line = head.split("\r\n").next().unwrap_or("");
    let parts: Vec<&str> = line.split(' ').collect();
    let method = parts.first().copied().unwrap_or("");
    if method != "CONNECT" {
        return Err(ConnectRefusal {
            status: 405,
            reason: format!(
                "{} is not CONNECT",
                if method.is_empty() {
                    "an empty line".to_string()
                } else {
                    take_chars(method, 16)
                }
            ),
            host: None,
        });
    }
    if parts.len() != 3 {
        return Err(ConnectRefusal {
            status: 400,
            reason: "the request line is not CONNECT <host>:<port> HTTP/1.x".into(),
            host: None,
        });
    }

    let target = parts[1];
    let version = parts[2];
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(ConnectRefusal {
            status: 400,
            reason: format!("{} is not HTTP/1.x", take_chars(version, 16)),
            host: None,
        });
    }
    if target.starts_with('[') {
        return Err(ConnectRefusal {
            status: 403,
            reason: "the target is an address, not a name".into(),
            host: None,
        });
    }

    let colon = target.rfind(':');
    let (raw_host, port) = match colon {
        Some(index) => (&target[..index], &target[index + 1..]),
        None => (target, ""),
    };
    if port != "443" {
        return Err(ConnectRefusal {
            status: 403,
            reason: format!(
                "port {} is not 443",
                if port.is_empty() {
                    "(none)".to_string()
                } else {
                    take_chars(port, 8)
                }
            ),
            host: None,
        });
    }
    if raw_host.parse::<Ipv4Addr>().is_ok() || raw_host.parse::<Ipv6Addr>().is_ok() {
        return Err(ConnectRefusal {
            status: 403,
            reason: "the target is an address, not a name".into(),
            host: None,
        });
    }

    let lower = raw_host.to_ascii_lowercase();
    let host = lower.strip_suffix('.').unwrap_or(&lower).to_string();
    if host.is_empty() || host.len() > 253 || !host.split('.').all(valid_label) {
        return Err(ConnectRefusal {
            status: 400,
            reason: "the target is not a host name".into(),
            host: None,
        });
    }
    if !allowed_host(&host) {
        return Err(ConnectRefusal {
            status: 403,
            reason: format!("{host} is not on the egress list"),
            host: Some(host),
        });
    }
    Ok(ConnectTarget { host, port: 443 })
}

fn valid_label(label: &str) -> bool {
    let bytes = label.as_bytes();
    if bytes.is_empty() || bytes.len() > 63 || !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    if !bytes.last().is_some_and(u8::is_ascii_alphanumeric) {
        return false;
    }
    bytes
        .iter()
        .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
}

fn take_chars(value: &str, count: usize) -> String {
    value.chars().take(count).collect()
}

/// Whether a dotted quad is outside private, loopback, link-local, CGNAT,
/// benchmark, documentation, multicast and reserved ranges.
pub fn is_public_v4(addr: &str) -> bool {
    let mut octets = [0_u8; 4];
    let parts: Vec<&str> = addr.split('.').collect();
    if parts.len() != 4 {
        return false;
    }
    for (slot, part) in octets.iter_mut().zip(parts) {
        if part.is_empty()
            || part.len() > 3
            || (part.len() > 1 && part.starts_with('0'))
            || !part.bytes().all(|byte| byte.is_ascii_digit())
        {
            return false;
        }
        let Ok(value) = part.parse::<u16>() else {
            return false;
        };
        if value > 255 {
            return false;
        }
        *slot = value as u8;
    }
    is_public_v4_addr(Ipv4Addr::from(octets))
}

pub fn is_public_v4_addr(addr: Ipv4Addr) -> bool {
    let [a, b, c, _] = addr.octets();
    if a == 0 || a == 10 || a == 127 || a >= 224 {
        return false;
    }
    if matches!(
        (a, b),
        (100, 64..=127) | (169, 254) | (172, 16..=31) | (192, 168) | (198, 18..=19)
    ) {
        return false;
    }
    !matches!((a, b, c), (192, 0, 0 | 2) | (198, 51, 100) | (203, 0, 113))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anthropic_names_are_exactly_allowed() {
        for host in [
            "api.anthropic.com",
            "console.anthropic.com",
            "statsig.anthropic.com",
            "claude.ai",
            "platform.claude.com",
        ] {
            assert!(ALLOWED_HOSTS.contains(&host));
            assert!(allowed_host(host));
        }
        for host in [
            "anthropic.com",
            "evil.api.anthropic.com",
            "x.claude.ai",
            "evilanthropic.com",
            "api.anthropic.com.evil.com",
            "api-anthropic.com",
            "claude.ai.evil",
            "example.com",
            "",
        ] {
            assert!(!allowed_host(host));
        }
    }

    #[test]
    fn parses_and_normalizes_allowed_connect() {
        assert_eq!(
            parse_connect("CONNECT api.anthropic.com:443 HTTP/1.1\r\nHost: x\r\n\r\n"),
            Ok(ConnectTarget {
                host: "api.anthropic.com".into(),
                port: 443,
            })
        );
        assert_eq!(
            parse_connect("CONNECT API.Anthropic.COM.:443 HTTP/1.0\r\nHost: x\r\n\r\n"),
            Ok(ConnectTarget {
                host: "api.anthropic.com".into(),
                port: 443,
            })
        );
    }

    #[test]
    fn rejects_methods_ports_addresses_and_off_list_names() {
        for line in [
            "GET http://example.com/ HTTP/1.1",
            "POST / HTTP/1.1",
            "connect api.anthropic.com:443 HTTP/1.1",
        ] {
            assert_eq!(parse_connect(line).unwrap_err().status, 405);
        }
        for port in ["80", "8443", "0443", "", "443a"] {
            assert_eq!(
                parse_connect(&format!("CONNECT api.anthropic.com:{port} HTTP/1.1"))
                    .unwrap_err()
                    .status,
                403
            );
        }
        for target in [
            "160.79.104.10:443",
            "[2607:6bc0::10]:443",
            "[::1]:443",
            "127.0.0.1:443",
        ] {
            let refusal = parse_connect(&format!("CONNECT {target} HTTP/1.1")).unwrap_err();
            assert_eq!(refusal.status, 403);
            assert!(refusal.reason.contains("address"));
        }
        let refusal = parse_connect("CONNECT example.com:443 HTTP/1.1").unwrap_err();
        assert_eq!(refusal.status, 403);
        assert_eq!(refusal.host.as_deref(), Some("example.com"));
    }

    #[test]
    fn rejects_malformed_lines_and_names() {
        for line in [
            "CONNECT",
            "CONNECT api.anthropic.com:443",
            "CONNECT api.anthropic.com:443 HTTP/2",
            "CONNECT api..anthropic.com:443 HTTP/1.1",
            "CONNECT api.anthropic.com:443 HTTP/1.1 extra",
            "CONNECT ap i.anthropic.com:443 HTTP/1.1",
            "CONNECT :443 HTTP/1.1",
            "CONNECT api.anthropic.com..:443 HTTP/1.1",
            "CONNECT user@api.anthropic.com:443 HTTP/1.1",
        ] {
            assert_eq!(parse_connect(line).unwrap_err().status, 400, "{line}");
        }
    }

    #[test]
    fn public_v4_edges_match_the_fence() {
        for addr in ["160.79.104.10", "1.1.1.1", "8.8.8.8", "34.36.57.103"] {
            assert!(is_public_v4(addr));
        }
        for addr in [
            "0.0.0.0",
            "10.0.0.1",
            "10.250.14.1",
            "100.64.0.1",
            "100.88.84.71",
            "127.0.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.0.0.1",
            "192.0.2.1",
            "192.168.1.1",
            "192.168.48.1",
            "198.18.0.1",
            "198.51.100.1",
            "203.0.113.1",
            "224.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
            "::1",
            "2607:6bc0::10",
            "::ffff:10.0.0.1",
            "1.2.3",
            "1.2.3.256",
            "01.2.3.4",
            "1.2.3.4 ",
            "",
            "x.y.z.w",
        ] {
            assert!(!is_public_v4(addr), "{addr}");
        }
        for addr in [
            "172.15.255.255",
            "172.32.0.0",
            "100.63.255.255",
            "100.128.0.0",
            "11.0.0.0",
            "9.255.255.255",
        ] {
            assert!(is_public_v4(addr), "{addr}");
        }
    }
}
