//! Addresses and slot assignment for the in-app browser.

use crate::pathx::js_trim;
use indexmap::IndexMap;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::LazyLock;

pub const PREVIEW_PORTS_DEFAULT: &str = "7860-7869";

/// Read the configured slot range in declaration order, capped at 64 ports.
pub fn parse_port_range(spec: Option<&str>) -> Vec<u16> {
    let mut ports = Vec::new();
    for part in spec.unwrap_or(PREVIEW_PORTS_DEFAULT).split(',') {
        let (left, right) = part.split_once('-').unwrap_or((part, part));
        let endpoint = |s: &str| {
            let text = js_trim(s);
            (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())).then(|| {
                text.bytes().fold(0_u32, |n, digit| {
                    n.saturating_mul(10).saturating_add(u32::from(digit - b'0'))
                })
            })
        };
        let (Some(a), Some(b)) = (endpoint(left), endpoint(right)) else {
            continue;
        };
        for port in a.min(b).max(1)..=a.max(b).min(u16::MAX.into()) {
            let port = port as u16;
            if !ports.contains(&port) {
                ports.push(port);
            }
            if ports.len() == 64 {
                return ports;
            }
        }
    }
    ports
}

/// A TLS origin with exactly one slot placeholder in its host.
pub fn parse_preview_public(raw: Option<&str>) -> Option<&str> {
    static PATTERN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?-u:(?i:https://[a-z0-9.-]*\{slot\}[a-z0-9.-]*))$").unwrap()
    });
    let text = js_trim(raw?);
    let text = text.strip_suffix('/').unwrap_or(text);
    PATTERN.is_match(text).then_some(text)
}

pub fn public_preview_origin(template: &str, slot: u16) -> String {
    template.replacen("{slot}", &slot.to_string(), 1)
}

pub fn parse_preview_host(raw: Option<&str>) -> Option<&str> {
    static PATTERN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:[0-9]{1,3}(?:\.[0-9]{1,3}){3}|\[[0-9a-fA-F:]+\])$").unwrap()
    });
    let text = js_trim(raw?);
    (PATTERN.is_match(text)
        && !text.starts_with("127.")
        && !matches!(text, "0.0.0.0" | "[::1]" | "[::]"))
    .then_some(text)
}

fn port_number(value: &Value) -> Option<u16> {
    let n = value.as_f64()?;
    (n.fract() == 0.0 && (1.0..=65535.0).contains(&n)).then_some(n as u16)
}

pub fn previewable(value: &Value, reserved: &[u16]) -> Option<u16> {
    port_number(value).filter(|p| !reserved.contains(p))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotPair {
    pub slot: u16,
    pub port: u16,
}

pub fn saved_slots(raw: &str, slots: &[u16], reserved: &[u16]) -> Vec<SlotPair> {
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let mut pairs: Vec<SlotPair> = Vec::new();
    for pair in value["previews"].as_array().into_iter().flatten() {
        let Some(slot) = port_number(&pair["slot"]).filter(|p| slots.contains(p)) else {
            continue;
        };
        let Some(port) = previewable(&pair["port"], reserved) else {
            continue;
        };
        if !pairs.iter().any(|p| p.slot == slot || p.port == port) {
            pairs.push(SlotPair { slot, port });
        }
    }
    pairs
}

pub fn pick_slot(
    map: &mut IndexMap<u16, u16>,
    used: &mut Vec<u16>,
    slots: &[u16],
    port: u16,
) -> Option<u16> {
    let first = slots.first()?;
    let slot = map
        .iter()
        .find_map(|(slot, p)| (*p == port).then_some(slot))
        .or_else(|| slots.iter().find(|slot| !map.contains_key(*slot)))
        .or_else(|| used.iter().find(|slot| slots.contains(slot)))
        .unwrap_or(first)
        .to_owned();
    map.insert(slot, port);
    used.retain(|s| *s != slot);
    used.push(slot);
    Some(slot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn public_origin_and_host_follow_the_browser_configuration() {
        let tpl = "https://canopy-p{slot}.example";
        assert_eq!(
            parse_preview_public(Some(&format!("\u{feff}{tpl}/ "))),
            Some(tpl)
        );
        assert_eq!(
            public_preview_origin(tpl, 7861),
            "https://canopy-p7861.example"
        );
        assert_eq!(parse_preview_public(None), None);
        for bad in [
            "",
            "http://p{slot}.example",
            "https://preview.example",
            "https://p.example/{slot}",
            "https://p{slot}:443",
            "https://p{slot}//",
            "https://p{slot}{slot}",
        ] {
            assert_eq!(parse_preview_public(Some(bad)), None);
        }
        for good in ["100.68.139.95", "[fd7a:115c::1]"] {
            assert_eq!(parse_preview_host(Some(&format!(" {good} "))), Some(good));
        }
        for bad in [
            "127.0.0.1",
            "0.0.0.0",
            "[::1]",
            "[::]",
            "canopy.ts.net",
            "100.68.139.95:7860",
        ] {
            assert_eq!(parse_preview_host(Some(bad)), None);
        }
    }

    #[test]
    fn ranges_keep_unique_valid_ports_in_order() {
        assert_eq!(parse_port_range(None), (7860..=7869).collect::<Vec<_>>());
        assert_eq!(
            parse_port_range(Some("4-2,3, +5,\u{feff}8, 999999999999999999999-65535")),
            vec![2, 3, 4, 8, 65535]
        );
        for spec in ["", "off", "0", "70000-9999999999", "a-b"] {
            assert!(parse_port_range(Some(spec)).is_empty());
        }
        assert_eq!(parse_port_range(Some("0-10000")).len(), 64);
    }

    #[test]
    fn restored_slots_filter_duplicates_and_used_slots_rotate() {
        let slots = [7860, 7861];
        let reserved = [7850, 7860, 7861];
        for bad in [
            json!(0),
            json!(7860),
            json!(3.5),
            json!("8080"),
            json!(65536),
        ] {
            assert_eq!(previewable(&bad, &reserved), None);
        }
        let pairs = saved_slots(
            r#"{"previews":[{"slot":7861,"port":8081},{"slot":7860,"port":8081},{"slot":7861,"port":8082},{"slot":7860,"port":7850},{"slot":7860,"port":8080.0}]}"#,
            &slots,
            &reserved,
        );
        assert_eq!(
            pairs,
            [
                SlotPair {
                    slot: 7861,
                    port: 8081
                },
                SlotPair {
                    slot: 7860,
                    port: 8080
                }
            ]
        );
        let mut map = IndexMap::new();
        let mut used = Vec::new();
        for (p, slot) in [(1000, 7860), (1001, 7861), (1000, 7860), (1002, 7861)] {
            assert_eq!(pick_slot(&mut map, &mut used, &slots, p), Some(slot));
        }
        assert_eq!(pick_slot(&mut map, &mut used, &[], 1000), None);
    }
}
