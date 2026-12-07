//! What JavaScript does to a value when the TypeScript prints it: a
//! template's `${x}`, `String(n)`, `Number(s)`, `n.toFixed(d)`,
//! `Object.keys()`, `JSON.stringify` of a number and of a whole value, and
//! the truthiness and `??` reads of a JSON field, `crypto.randomUUID()`
//! and `Date#toISOString()`. The CLI's lines are
//! compared byte for byte with the TypeScript's, so these follow the
//! language, not taste. One copy each: a verb that needs one of these
//! uses it from here.

use crate::pathx::js_trim;
use crate::store::js_number;
use serde_json::{Value, json};

/// ECMA-262 `encodeURIComponent`: leave `A-Za-z0-9-_.!~*'()` unescaped.
pub fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `${x}` for a JSON value, `undefined` for a missing one.
pub fn template(v: Option<&Value>) -> String {
    match v {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => n.as_f64().map(js_number).unwrap_or_default(),
        Some(Value::String(s)) => s.clone(),
        // Array.prototype.toString: each element, null and undefined empty
        Some(Value::Array(a)) => a
            .iter()
            .map(|x| match x {
                Value::Null => String::new(),
                other => template(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".into(),
    }
}

/// `list.join(sep)`: each element as a template prints it, null and
/// undefined as nothing.
pub fn join(list: &[Value], sep: &str) -> String {
    list.iter()
        .map(|x| match x {
            Value::Null => String::new(),
            other => template(Some(other)),
        })
        .collect::<Vec<_>>()
        .join(sep)
}

/// `${o.key}`.
pub fn field(o: &Value, key: &str) -> String {
    template(o.get(key))
}

/// `o.key` when it is a string, which is what `?? fallback` keeps for the
/// fields these lines read (a server never sends a wrong type there).
pub fn str_at<'a>(o: &'a Value, key: &str) -> Option<&'a str> {
    o.get(key).and_then(Value::as_str)
}

/// `o.key` when it is a number.
pub fn num_at(o: &Value, key: &str) -> Option<f64> {
    o.get(key).and_then(Value::as_f64)
}

/// `o.key ?? []` for a list.
pub fn list_at<'a>(o: &'a Value, key: &str) -> &'a [Value] {
    o.get(key)
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
}

/// JavaScript's truthiness.
pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// `o.key` is truthy.
pub fn truthy_at(o: &Value, key: &str) -> bool {
    truthy(o.get(key))
}

/// `x.toFixed(digits)`. Rust rounds an exact tie to even and JavaScript
/// rounds it away from zero (0.125 is "0.13" there), so a tie is found in
/// the exact decimal expansion and rounded up by hand.
pub fn to_fixed(x: f64, digits: usize) -> String {
    if !x.is_finite() {
        return js_number(x);
    }
    // Number.prototype.toFixed uses ordinary number formatting at 10^21.
    if x.abs() >= 1e21 {
        return number_string(x);
    }
    // -0 is not below zero there, so it prints unsigned
    let x = if x == 0.0 { 0.0 } else { x };
    let wide = format!("{:.*}", digits + 40, x.abs());
    let (whole, frac) = wide.split_once('.').unwrap_or((&wide, ""));
    let tail = &frac[digits.min(frac.len())..];
    let tie = tail.starts_with('5') && tail[1..].bytes().all(|b| b == b'0');
    if !tie {
        return format!("{:.*}", digits, x);
    }
    // the kept digits as one integer, plus one
    let kept = format!("{whole}{}", &frac[..digits.min(frac.len())]);
    let mut digits_up: Vec<u8> = kept.bytes().map(|b| b - b'0').collect();
    let mut i = digits_up.len();
    loop {
        if i == 0 {
            digits_up.insert(0, 1);
            break;
        }
        i -= 1;
        if digits_up[i] == 9 {
            digits_up[i] = 0;
        } else {
            digits_up[i] += 1;
            break;
        }
    }
    let s: String = digits_up.iter().map(|d| char::from(b'0' + d)).collect();
    let (w, f) = s.split_at(s.len() - digits);
    let body = if digits == 0 {
        w.to_string()
    } else {
        format!("{w}.{f}")
    };
    if x < 0.0 { format!("-{body}") } else { body }
}

/// `String(n)`: JavaScript's shortest form, a whole number with no point,
/// an exponent at 1e21 and above and under 1e-6, and NaN and Infinity by
/// name.
pub fn number_string(n: f64) -> String {
    if n.is_nan() {
        return "NaN".into();
    }
    if n.is_infinite() {
        return if n > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    if n != 0.0 && (n.abs() >= 1e21 || n.abs() < 1e-6) {
        let e = format!("{n:e}");
        return match e.split_once('e') {
            Some((m, x)) if !x.starts_with('-') => format!("{m}e+{x}"),
            Some((m, x)) => format!("{m}e{x}"),
            None => e,
        };
    }
    // Rust's Display is the shortest form too, with no exponent below 1e21
    // and no point on a whole number; only -0 needs saying as 0
    if n == 0.0 { "0".into() } else { format!("{n}") }
}

/// `Number(s)` for a string: JavaScript's whitespace trimmed, empty as 0,
/// the 0x, 0o and 0b forms, Infinity with a sign, a decimal with an
/// optional point and exponent; NaN for the rest.
pub fn number_of(s: &str) -> f64 {
    let t = js_trim(s);
    if t.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ] {
        if let Some(digits) = t.strip_prefix(prefix) {
            if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
                return f64::NAN;
            }
            return digits.chars().fold(0.0, |n, c| {
                n * f64::from(radix) + f64::from(c.to_digit(radix).unwrap_or(0))
            });
        }
    }
    let unsigned = t.strip_prefix(['+', '-']).unwrap_or(t);
    if unsigned == "Infinity" {
        return if t.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    // digits with an optional point, or a point and digits, then an optional exponent
    let (mantissa, exponent) = match unsigned.find(['e', 'E']) {
        Some(i) => (&unsigned[..i], Some(&unsigned[i + 1..])),
        None => (unsigned, None),
    };
    let (whole, frac) = match mantissa.split_once('.') {
        Some((w, f)) => (w, Some(f)),
        None => (mantissa, None),
    };
    let digits = |d: &str| d.chars().all(|c| c.is_ascii_digit());
    let mantissa_ok = digits(whole)
        && frac.is_none_or(digits)
        && !(whole.is_empty() && frac.is_none_or(str::is_empty));
    let exponent_ok = exponent.is_none_or(|e| {
        let e = e.strip_prefix(['+', '-']).unwrap_or(e);
        !e.is_empty() && digits(e)
    });
    if !mantissa_ok || !exponent_ok {
        return f64::NAN;
    }
    t.parse().unwrap_or(f64::NAN)
}

/// A number as `JSON.stringify` writes it: a whole one (in the range a
/// double holds exactly) with no point, NaN and Infinity as null.
pub fn num(n: f64) -> Value {
    if n.is_finite() && n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
        json!(n as i64)
    } else {
        serde_json::Number::from_f64(n).map_or(Value::Null, Value::Number)
    }
}

/// The wait `setTimeout` and `setInterval` keep for a delay of `ms`. Node's
/// rule, which Bun keeps: a delay past 2^31 - 1 ms (about 24.8 days), below
/// 1 or not a number becomes 1 ms, with a TimeoutOverflowWarning; any other
/// is cut to whole milliseconds.
pub fn timer_delay(ms: f64) -> std::time::Duration {
    let ms = if (1.0..=2_147_483_647.0).contains(&ms) {
        ms.trunc()
    } else {
        1.0
    };
    std::time::Duration::from_millis(ms as u64)
}

/// `Math.round()`: the nearer whole number, a half toward +∞.
pub fn round(x: f64) -> f64 {
    let f = x.floor();
    if x - f >= 0.5 { f + 1.0 } else { f }
}

/// `JSON.stringify(v, null, 2)`.
pub fn pretty<T: serde::Serialize + ?Sized>(v: &T) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

/// `JSON.stringify(v)`: compact, a whole number read as a double (`1.0`)
/// written with no point, as JavaScript writes it.
pub fn stringify(v: &Value) -> String {
    fn js(v: &Value) -> Value {
        match v {
            Value::Number(n) if n.is_f64() => num(n.as_f64().unwrap_or(f64::NAN)),
            Value::Array(a) => Value::Array(a.iter().map(js).collect()),
            Value::Object(o) => Value::Object(o.iter().map(|(k, x)| (k.clone(), js(x))).collect()),
            other => other.clone(),
        }
    }
    serde_json::to_string(&js(v)).unwrap_or_default()
}

/// `{ ...parsed }`'s own keys: an object's, an array's indexes, a string's
/// characters one UTF-16 unit each; nothing for the other values.
pub fn spread(parsed: &Value) -> Vec<(String, Value)> {
    match parsed {
        Value::Object(o) => o.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        Value::Array(a) => a
            .iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v.clone()))
            .collect(),
        Value::String(s) => s
            .encode_utf16()
            .enumerate()
            .map(|(i, u)| {
                let c = String::from_utf16(&[u]).unwrap_or_else(|_| "\u{fffd}".into());
                (i.to_string(), Value::String(c))
            })
            .collect(),
        _ => vec![],
    }
}

/// `Object.keys()`: the keys that read as array indexes first, by number,
/// then the rest in the order the JSON gave them. Anything but an object
/// has none.
pub fn keys(o: Option<&Value>) -> Vec<&String> {
    let Some(map) = o.and_then(Value::as_object) else {
        return vec![];
    };
    key_order(map.keys())
}

/// JavaScript's own-property key order for an insertion-ordered key source.
/// This is the shared primitive for `Object.keys()` and ports that hold their
/// records in `IndexMap` rather than in a `serde_json::Value` object.
pub fn key_order<'a, I>(keys: I) -> Vec<&'a String>
where
    I: IntoIterator<Item = &'a String>,
{
    let keys: Vec<&String> = keys.into_iter().collect();
    let index = |k: &str| -> Option<u32> {
        let n: u32 = k.parse().ok()?;
        (n < u32::MAX && n.to_string() == k).then_some(n)
    };
    let mut indexed: Vec<(u32, &String)> = keys
        .iter()
        .filter_map(|k| index(k).map(|n| (n, *k)))
        .collect();
    indexed.sort_by_key(|(n, _)| *n);
    let mut out: Vec<&String> = indexed.into_iter().map(|(_, k)| k).collect();
    out.extend(keys.into_iter().filter(|k| index(k).is_none()));
    out
}

/// What a JavaScript sort comparator's number means: below 0 first, above
/// 0 second, and 0 or NaN a tie, which a stable sort leaves in place.
pub fn sort_order(d: f64) -> std::cmp::Ordering {
    if d < 0.0 {
        std::cmp::Ordering::Less
    } else if d > 0.0 {
        std::cmp::Ordering::Greater
    } else {
        std::cmp::Ordering::Equal
    }
}

/// `crypto.randomUUID()`: a version 4 UUID from the system's random bytes.
pub fn random_uuid() -> String {
    use std::io::Read as _;
    let mut b = [0u8; 16];
    let read = std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b));
    if read.is_err() {
        // no /dev/urandom: the clock and the process, which still differ
        // between two sessions
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let mixed = t ^ (u128::from(std::process::id()) << 64);
        b = mixed.to_le_bytes();
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// `new Date(ms).toISOString()`: UTC to the millisecond with a `Z`, a year
/// before 0 or after 9999 as six digits with its sign. None where
/// JavaScript throws, for a time a Date cannot hold.
pub fn iso_string(ms: f64) -> Option<String> {
    // a Date keeps whole milliseconds, truncated toward zero, within ±8.64e15
    if !ms.is_finite() || ms.abs() > 8.64e15 {
        return None;
    }
    let ms = ms.trunc() as i64;
    let days = ms.div_euclid(86_400_000);
    let of_day = ms.rem_euclid(86_400_000);
    let (y, m, d) = civil_from_days(days);
    let year = if (0..=9999).contains(&y) {
        format!("{y:04}")
    } else {
        format!("{}{:06}", if y < 0 { '-' } else { '+' }, y.unsigned_abs())
    };
    Some(format!(
        "{year}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        of_day / 3_600_000,
        of_day / 60_000 % 60,
        of_day / 1000 % 60,
        of_day % 1000
    ))
}

/// The proleptic Gregorian date `days` after 1970-01-01.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

/// A literal for a regex with its letters matched in either case, ASCII
/// only, as a JavaScript `i` flag without `u` folds them: Rust's `(?i)`
/// would also take `ſ` for `s` and the Kelvin sign for `k`.
pub fn ascii_ci(word: &str) -> String {
    word.chars()
        .map(|c| {
            if c.is_ascii_alphabetic() {
                format!("[{}{}]", c.to_ascii_lowercase(), c.to_ascii_uppercase())
            } else {
                regex::escape(&c.to_string())
            }
        })
        .collect()
}

/// `s.slice(start, end)` in UTF-16 code units, both ends clamped to the
/// length, `end` None for the rest; half of a pair left at a cut prints as
/// U+FFFD, as Bun writes a lone surrogate.
pub fn slice_units(s: &str, start: usize, end: Option<usize>) -> String {
    let units: Vec<u16> = s.encode_utf16().collect();
    let end = end.unwrap_or(units.len()).min(units.len());
    let start = start.min(end);
    String::from_utf16_lossy(&units[start..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bun 1.4 ran `setInterval(f, 1e23)` 122 times in 200 ms, warning
    /// that the delay was set to 1.
    #[test]
    fn a_timer_past_its_range_waits_one_millisecond() {
        let ms = |n: f64| timer_delay(n).as_millis();
        assert_eq!(ms(30_000.0), 30_000);
        assert_eq!(ms(2_147_483_647.0), 2_147_483_647);
        assert_eq!(ms(2_147_483_648.0), 1);
        assert_eq!(ms(1e23), 1);
        assert_eq!(ms(0.5), 1);
        assert_eq!(ms(-5.0), 1);
        assert_eq!(ms(f64::NAN), 1);
        assert_eq!(ms(f64::INFINITY), 1);
        assert_eq!(ms(1500.9), 1500);
    }

    #[test]
    fn string_of_a_number_is_javascripts() {
        assert_eq!(number_string(3.0), "3");
        assert_eq!(number_string(-0.0), "0");
        assert_eq!(number_string(0.5), "0.5");
        assert_eq!(number_string(1e21), "1e+21");
        assert_eq!(number_string(1e20), "100000000000000000000");
        assert_eq!(
            number_string(12345678901234567890.0),
            "12345678901234567000"
        );
        assert_eq!(number_string(-2.5e15), "-2500000000000000");
        assert_eq!(number_string(1.5e-7), "1.5e-7");
        assert_eq!(number_string(f64::NAN), "NaN");
        assert_eq!(number_string(f64::NEG_INFINITY), "-Infinity");
        assert_eq!(js_number(f64::INFINITY), "Infinity");
    }

    #[test]
    fn number_of_a_string_is_javascripts() {
        assert_eq!(number_of(" 12 "), 12.0);
        assert_eq!(number_of(""), 0.0);
        assert_eq!(number_of("0x1f"), 31.0);
        assert_eq!(number_of("0b101"), 5.0);
        assert_eq!(number_of("-Infinity"), f64::NEG_INFINITY);
        assert_eq!(number_of("1."), 1.0);
        assert_eq!(number_of(".5"), 0.5);
        assert_eq!(number_of("2e3"), 2000.0);
        for nan in [".", "1e", "-0x10", "abc", "1,000", "inf", "0x"] {
            assert!(number_of(nan).is_nan(), "{nan}");
        }
    }

    #[test]
    fn a_json_number_drops_a_whole_ones_point() {
        assert_eq!(num(3.0).to_string(), "3");
        assert_eq!(num(0.25).to_string(), "0.25");
        assert_eq!(num(f64::NAN), Value::Null);
        assert_eq!(num(f64::INFINITY), Value::Null);
    }

    #[test]
    fn math_round_takes_a_half_up() {
        assert_eq!(round(2.5), 3.0);
        assert_eq!(round(-2.5), -2.0);
        assert_eq!(round(0.49999999999999994), 0.0);
        assert_eq!(round(-0.6), -1.0);
    }

    #[test]
    fn keys_come_in_object_keys_order() {
        let o: Value = serde_json::from_str(r#"{"b":1,"2":1,"a":1,"1":1,"01":1}"#).unwrap();
        let k: Vec<&str> = keys(Some(&o)).into_iter().map(String::as_str).collect();
        assert_eq!(k, ["1", "2", "b", "a", "01"]);
        assert!(keys(Some(&json!([1]))).is_empty());
    }

    #[test]
    fn a_template_prints_what_javascript_prints() {
        let o = json!({"s": "x", "n": 3, "f": 0.5, "z": null, "a": [1, null, "b"], "o": {}});
        assert_eq!(field(&o, "s"), "x");
        assert_eq!(field(&o, "n"), "3");
        assert_eq!(field(&o, "f"), "0.5");
        assert_eq!(field(&o, "z"), "null");
        assert_eq!(field(&o, "a"), "1,,b");
        assert_eq!(field(&o, "o"), "[object Object]");
        assert_eq!(field(&o, "gone"), "undefined");
    }

    #[test]
    fn to_fixed_rounds_a_tie_away_from_zero() {
        assert_eq!(to_fixed(1e21, 1), "1e+21");
        assert_eq!(to_fixed(-1e22, 1), "-1e+22");
        assert_eq!(to_fixed(1.0 / 3.0, 2), "0.33");
        assert_eq!(to_fixed(0.125, 2), "0.13");
        assert_eq!(to_fixed(0.625, 2), "0.63");
        assert_eq!(to_fixed(-0.125, 2), "-0.13");
        assert_eq!(to_fixed(0.995, 2), "0.99");
        assert_eq!(to_fixed(9.995, 2), "9.99");
        assert_eq!(to_fixed(99.5, 0), "100");
        assert_eq!(to_fixed(2.5, 0), "3");
        assert_eq!(to_fixed(1.0, 2), "1.00");
        assert_eq!(to_fixed(0.45, 2), "0.45");
        assert_eq!(to_fixed(-0.001, 2), "-0.00");
        assert_eq!(to_fixed(-0.0, 2), "0.00");
    }

    #[test]
    fn truthiness_follows_javascript() {
        assert!(!truthy(Some(&json!(0))));
        assert!(!truthy(Some(&json!(""))));
        assert!(truthy(Some(&json!([]))));
        assert!(!truthy(None));
    }
}
