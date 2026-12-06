use std::env;
use std::io;
use std::time::Duration;

use canopy_egress::{ALLOWED_HOSTS, EGRESS_PORT, EgressOptions, start_egress_proxy};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

#[tokio::main]
async fn main() -> io::Result<()> {
    let raw = env::var("CANOPY_EGRESS_PORT").unwrap_or_default();
    let port = if raw.is_empty() {
        EGRESS_PORT
    } else {
        match configured_port(&raw) {
            Some(port) => port,
            None => {
                eprintln!("canopy-egress: CANOPY_EGRESS_PORT must be a port, not {raw}");
                std::process::exit(2);
            }
        }
    };

    if env::args().any(|arg| arg == "--health") {
        std::process::exit(if health(port).await { 0 } else { 1 });
    }

    let proxy = start_egress_proxy(EgressOptions::new("0.0.0.0", port)).await?;
    println!(
        "canopy-egress on :{}, CONNECT to {} on 443 and nothing else",
        proxy.port(),
        ALLOWED_HOSTS.join(", ")
    );

    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => { result?; }
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await?;

    proxy.stop().await;
    Ok(())
}

fn configured_port(raw: &str) -> Option<u16> {
    let value = raw.trim();
    let number = if let Some(hex) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16).ok().map(|value| value as f64)
    } else if let Some(binary) = value
        .strip_prefix("0b")
        .or_else(|| value.strip_prefix("0B"))
    {
        u64::from_str_radix(binary, 2)
            .ok()
            .map(|value| value as f64)
    } else if let Some(octal) = value
        .strip_prefix("0o")
        .or_else(|| value.strip_prefix("0O"))
    {
        u64::from_str_radix(octal, 8).ok().map(|value| value as f64)
    } else if value.is_empty() {
        Some(0.0)
    } else {
        value.parse::<f64>().ok()
    }?;
    if !number.is_finite() || number.fract() != 0.0 || !(1.0..=65_535.0).contains(&number) {
        return None;
    }
    Some(number as u16)
}

async fn health(port: u16) -> bool {
    let result = tokio::time::timeout(Duration::from_secs(2), async {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await?;
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: health\r\n\r\n")
            .await?;
        let mut bytes = Vec::new();
        let mut chunk = [0_u8; 256];
        loop {
            let count = stream.read(&mut chunk).await?;
            if count == 0 {
                break;
            }
            bytes.extend_from_slice(&chunk[..count]);
            if bytes.windows(2).any(|window| window == b"\r\n") {
                break;
            }
        }
        Ok::<_, io::Error>(bytes.starts_with(b"HTTP/1.1 405 "))
    })
    .await;
    matches!(result, Ok(Ok(true)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_port_matches_number_for_ordinary_values() {
        assert_eq!(configured_port("3128"), Some(3128));
        assert_eq!(configured_port(" 3128.0 "), Some(3128));
        assert_eq!(configured_port("0xC38"), Some(3128));
        assert_eq!(configured_port("1e3"), Some(1000));
        for value in ["", "0", "65536", "NaN", "Infinity", "abc", "1.5"] {
            assert_eq!(configured_port(value), None, "{value}");
        }
    }
}
