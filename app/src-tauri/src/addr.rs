//! The rules for an address someone types or pastes into the app.

use std::net::IpAddr;

use tauri::utils::url::UrlPattern;
use url::{Host, Url};

/// The characters a URL pattern reads as syntax inside a host. A host the rules accept holds
/// none of them but the colons of an IPv6 literal, and each one is escaped all the same.
const PATTERN_SYNTAX: &[char] = &['\\', '*', '(', ')', '{', '}', ':', '?', '+'];

/// Why an entered address was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddrError {
    Empty,
    NotUrl,
    Scheme,
    PlainHttp,
    InviteOnLoopback,
}

impl AddrError {
    /// The sentence the app shows for this error.
    pub fn words(&self) -> &'static str {
        match self {
            AddrError::Empty => "Type a backend's address or paste an invite link.",
            AddrError::NotUrl => "That is not an address canopy can open.",
            AddrError::Scheme => {
                "canopy opens https addresses, and http only on this machine or the tailnet."
            }
            AddrError::PlainHttp => {
                "Plain http is only allowed for this machine and tailnet addresses. Use the https address."
            }
            AddrError::InviteOnLoopback => {
                "This invite names the inviter's own machine. Ask for a link that uses the backend's public address."
            }
        }
    }
}

/// An accepted address: the backend's origin, and the whole link when it was an invite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entered {
    pub origin: String,
    pub invite: Option<String>,
}

/// Checks what someone typed. A bare loopback or tailnet host gets http in front of it, and
/// any other bare host https. An address that carries a user name or a password is refused,
/// and so is a host that is not letters, digits, `-`, `.` and `_`, an IPv4 address or a
/// bracketed IPv6 address.
pub fn parse_entered(input: &str) -> Result<Entered, AddrError> {
    let input = input.trim();
    if input.is_empty() {
        return Err(AddrError::Empty);
    }
    let url = if input.contains("://") {
        Url::parse(input).map_err(|_| AddrError::NotUrl)?
    } else {
        bare(input)?
    };
    if !url.username().is_empty() || url.password().is_some() {
        return Err(AddrError::NotUrl);
    }
    if !url.host().is_some_and(|host| host_ok(&host)) {
        return Err(AddrError::NotUrl);
    }
    let host = match url.scheme() {
        "https" | "http" => url.host_str().ok_or(AddrError::NotUrl)?,
        _ => return Err(AddrError::Scheme),
    };
    if url.scheme() == "http" && !is_loopback(host) && !is_tailnet(host) {
        return Err(AddrError::PlainHttp);
    }
    let is_invite = url.query_pairs().any(|(key, _)| key == "join");
    if is_invite && is_loopback(host) {
        return Err(AddrError::InviteOnLoopback);
    }
    Ok(Entered {
        origin: origin_of(&url),
        invite: is_invite.then(|| url.to_string()),
    })
}

/// A bare host with the scheme it gets: http for a loopback or tailnet host, else https.
fn bare(input: &str) -> Result<Url, AddrError> {
    let mut url = Url::parse(&format!("https://{input}")).map_err(|_| AddrError::NotUrl)?;
    let plain = url
        .host_str()
        .is_some_and(|host| is_loopback(host) || is_tailnet(host));
    if plain && url.set_scheme("http").is_err() {
        return Err(AddrError::NotUrl);
    }
    Ok(url)
}

/// True for a host a URL pattern can name as it is written: a name of ASCII letters, digits,
/// `-`, `.` and `_`, or an IP address.
fn host_ok(host: &Host<&str>) -> bool {
    match host {
        Host::Domain(name) => {
            !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
        }
        Host::Ipv4(_) | Host::Ipv6(_) => true,
    }
}

/// True for localhost and for loopback IP addresses. IPv6 hosts may keep their brackets.
pub fn is_loopback(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    ip_of(host).is_some_and(|ip| ip.is_loopback())
}

/// True for a host inside 100.64.0.0/10 or one that ends in .ts.net.
pub fn is_tailnet(host: &str) -> bool {
    if host.to_ascii_lowercase().ends_with(".ts.net") {
        return true;
    }
    match ip_of(host) {
        Some(IpAddr::V4(ip)) => {
            let [first, second, ..] = ip.octets();
            first == 100 && second & 0b1100_0000 == 64
        }
        _ => false,
    }
}

/// The scheme, host and port of a URL, with no trailing slash.
pub fn origin_of(url: &Url) -> String {
    url.origin().ascii_serialization()
}

/// The pattern that matches every page under an origin. Each character in the host that a
/// pattern reads as syntax is escaped, such as the colons of an IPv6 address.
pub fn remote_pattern(origin: &str) -> String {
    let Ok(url) = Url::parse(origin) else {
        return format!("{origin}/*");
    };
    let Some(host) = url.host_str() else {
        return format!("{origin}/*");
    };
    let mut escaped = String::with_capacity(host.len());
    for c in host.chars() {
        if PATTERN_SYNTAX.contains(&c) {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
    format!("{}://{escaped}{port}/*", url.scheme())
}

/// The origin's pattern, when it parses as Tauri parses it and matches the origin's own
/// pages. None means the origin must not be granted.
pub fn granted_pattern(origin: &str) -> Option<String> {
    let pattern = remote_pattern(origin);
    let parsed: UrlPattern = pattern.parse().ok()?;
    let own = Url::parse(origin).ok()?.join("/a/page?view=x").ok()?;
    parsed.test(&own).then_some(pattern)
}

fn ip_of(host: &str) -> Option<IpAddr> {
    let bare = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    bare.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_https_and_bare_hosts() {
        assert_eq!(
            parse_entered("canopy.example").unwrap().origin,
            "https://canopy.example"
        );
        assert_eq!(
            parse_entered(" https://canopy.example/some/path?view=x ")
                .unwrap()
                .origin,
            "https://canopy.example"
        );
    }

    #[test]
    fn a_bare_loopback_or_tailnet_host_gets_http() {
        for (bare, origin) in [
            ("127.0.0.1:7850", "http://127.0.0.1:7850"),
            ("localhost:7850", "http://localhost:7850"),
            ("[::1]:7850", "http://[::1]:7850"),
            ("100.64.0.1:7850", "http://100.64.0.1:7850"),
            (
                "box.tail1234.ts.net:7849",
                "http://box.tail1234.ts.net:7849",
            ),
            ("box.tail1234.ts.net", "http://box.tail1234.ts.net"),
        ] {
            assert_eq!(parse_entered(bare).unwrap().origin, origin, "{bare}");
        }
        assert_eq!(
            parse_entered("192.168.1.10:7850").unwrap().origin,
            "https://192.168.1.10:7850"
        );
        assert!(matches!(
            parse_entered("127.0.0.1:7850/?join=cnv_abc"),
            Err(AddrError::InviteOnLoopback)
        ));
    }

    #[test]
    fn a_host_a_pattern_would_read_as_syntax_is_refused() {
        for no in [
            "https://*.example.com",
            "*.example.com",
            "https://(.*)",
            "https://{x",
            "https://x}",
            "https://a+b.example",
            "https://(x",
        ] {
            assert!(matches!(parse_entered(no), Err(AddrError::NotUrl)), "{no}");
        }
        for ok in [
            "https://canopy_box.example",
            "https://xn--bcher-kva.example",
            "https://bücher.example",
        ] {
            assert!(parse_entered(ok).is_ok(), "{ok}");
        }
    }

    #[test]
    fn plain_http_only_for_loopback_and_tailnet() {
        for ok in [
            "http://127.0.0.1:7850",
            "http://localhost:7850/",
            "http://[::1]:7850",
            "http://100.64.0.1:7850",
            "http://box.tail1234.ts.net:7849",
        ] {
            assert!(parse_entered(ok).is_ok(), "{ok}");
        }
        assert_eq!(
            parse_entered("http://localhost:7850/").unwrap().origin,
            "http://localhost:7850"
        );
        for no in [
            "http://192.168.1.10:7850",
            "http://example.com",
            "http://100.63.255.255",
            "http://100.128.0.0",
        ] {
            assert!(
                matches!(parse_entered(no), Err(AddrError::PlainHttp)),
                "{no}"
            );
        }
    }

    #[test]
    fn other_schemes_and_junk() {
        assert!(matches!(parse_entered(""), Err(AddrError::Empty)));
        assert!(matches!(parse_entered("ftp://x"), Err(AddrError::Scheme)));
        assert!(matches!(
            parse_entered("canopy://open"),
            Err(AddrError::Scheme)
        ));
        assert!(matches!(parse_entered("https://"), Err(AddrError::NotUrl)));
    }

    #[test]
    fn refuses_user_names_and_passwords() {
        for no in [
            "https://user:pw@canopy.example/",
            "https://user@canopy.example",
            "https://:pw@canopy.example",
            "mailto:x@y",
        ] {
            assert!(matches!(parse_entered(no), Err(AddrError::NotUrl)), "{no}");
        }
    }

    #[test]
    fn invite_links() {
        let e = parse_entered("https://canopy.example/?join=cnv_abc").unwrap();
        assert_eq!(e.origin, "https://canopy.example");
        assert_eq!(
            e.invite.as_deref(),
            Some("https://canopy.example/?join=cnv_abc")
        );
        assert!(matches!(
            parse_entered("http://127.0.0.1:7850/?join=cnv_abc"),
            Err(AddrError::InviteOnLoopback)
        ));
    }

    #[test]
    fn patterns() {
        assert_eq!(
            remote_pattern("https://canopy.example"),
            "https://canopy.example/*"
        );
        assert_eq!(
            remote_pattern("http://[::1]:7850"),
            "http://[\\:\\:1]:7850/*"
        );
    }

    /// Every address the tests above accept, as entered.
    const ACCEPTED: &[&str] = &[
        "canopy.example",
        "https://canopy.example/some/path?view=x",
        "http://127.0.0.1:7850",
        "http://localhost:7850/",
        "http://[::1]:7850",
        "[::1]:7850",
        "http://[0:0:0:0:0:0:0:1]:7850",
        "http://100.64.0.1:7850",
        "http://box.tail1234.ts.net:7849",
        "127.0.0.1:7850",
        "box.tail1234.ts.net",
        "192.168.1.10:7850",
        "https://canopy.example/?join=cnv_abc",
        "https://canopy_box.example",
        "https://bücher.example",
        "https://canopy.example:8443",
    ];

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn every_accepted_address_makes_a_pattern_for_its_own_origin_alone() {
        for entered in ACCEPTED {
            let origin = parse_entered(entered).unwrap().origin;
            let pattern = granted_pattern(&origin)
                .unwrap_or_else(|| panic!("{entered}: {origin} gives no pattern"));
            let parsed: UrlPattern = pattern.parse().unwrap();
            let own = url(&origin);
            assert!(parsed.test(&own.join("/").unwrap()), "{pattern} {origin}");
            assert!(
                parsed.test(&own.join("/x/y?view=z").unwrap()),
                "{pattern} {origin}"
            );
            let port = own.port_or_known_default().unwrap();
            for other_port in [port + 1, port - 1] {
                let mut other = own.clone();
                other.set_port(Some(other_port)).unwrap();
                assert!(!parsed.test(&other.join("/").unwrap()), "{pattern} {other}");
            }
            let mut scheme = own.clone();
            let flip = if own.scheme() == "https" {
                "http"
            } else {
                "https"
            };
            scheme.set_scheme(flip).unwrap();
            assert!(
                !parsed.test(&scheme.join("/").unwrap()),
                "{pattern} {scheme}"
            );
            let host = own.host_str().unwrap();
            for other_host in [
                format!("x{host}"),
                format!("{host}x"),
                format!("evil.{host}"),
                "evil.example".to_string(),
                "127.0.0.2".to_string(),
                "[::2]".to_string(),
            ] {
                let mut other = own.clone();
                if other.set_host(Some(&other_host)).is_err() {
                    continue;
                }
                if other.host_str() == own.host_str() {
                    continue;
                }
                assert!(!parsed.test(&other.join("/").unwrap()), "{pattern} {other}");
            }
        }
    }

    #[test]
    fn a_hand_made_origin_gives_a_literal_pattern_or_none() {
        assert_eq!(granted_pattern("not an origin"), None);
        for odd in [
            "https://*.example.com",
            "https://(.*)",
            "https://a+b.example",
        ] {
            let Some(pattern) = granted_pattern(odd) else {
                continue;
            };
            let parsed: UrlPattern = pattern.parse().unwrap();
            assert!(
                !parsed.test(&url("https://evil.example.com/x")),
                "{pattern}"
            );
            assert!(!parsed.test(&url("https://anything.test/x")), "{pattern}");
        }
    }
}
