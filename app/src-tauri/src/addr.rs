//! The rules for an address someone types or pastes into the app.

use std::net::IpAddr;

use url::Url;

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

/// Checks what someone typed. A bare host gets https in front of it.
/// An address that carries a user name or a password is refused.
pub fn parse_entered(input: &str) -> Result<Entered, AddrError> {
    let input = input.trim();
    if input.is_empty() {
        return Err(AddrError::Empty);
    }
    let full = if input.contains("://") {
        input.to_string()
    } else {
        format!("https://{input}")
    };
    let url = Url::parse(&full).map_err(|_| AddrError::NotUrl)?;
    if !url.username().is_empty() || url.password().is_some() {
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

/// The pattern that matches every page under an origin.
pub fn remote_pattern(origin: &str) -> String {
    format!("{origin}/*")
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
    }
}
