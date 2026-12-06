//! Pure secret-value transformations used by the secrets writer.
//!
//! The service keeps these operations separate from signing and committing:
//! `with_value` creates or rotates one entry, while `reseal` reapplies the
//! recipient set when sinks or machine keys change. Both return a new file
//! and leave their inputs untouched. The timestamp is supplied by the caller
//! so the service and its tests can use the same clock.

use canopy_core::secretcrypt::{reseal_value, seal_value};
use canopy_core::secretfile::{
    Obj, SecretEntry, SecretFile, get, now_stamp, recipient_keys, recipients_for,
};

fn number_at(bytes: &[u8], start: usize, len: usize) -> Option<i64> {
    let end = start.checked_add(len)?;
    let digits = bytes.get(start..end)?;
    digits.iter().all(u8::is_ascii_digit).then(|| {
        digits
            .iter()
            .fold(0_i64, |n, b| n * 10 + i64::from(b - b'0'))
    })
}

/// The millisecond value of a secret-file stamp, or NaN for a malformed one.
/// Secret-file stamps are UTC and have exactly the shape checked by the core
/// parser. The day is allowed to overflow its month as JavaScript Date.parse
/// does; this matters only for a malformed historical record.
fn stamp_ms(stamp: &str) -> f64 {
    let bytes = stamp.as_bytes();
    let fraction = match bytes.len() {
        20 => 0,
        24 if bytes.get(19) == Some(&b'.') => 3,
        _ => return f64::NAN,
    };
    let separators = [
        (4, b'-'),
        (7, b'-'),
        (10, b'T'),
        (13, b':'),
        (16, b':'),
        (19, b'.'),
    ];
    for (index, expected) in separators {
        if index == 19 && fraction == 0 {
            continue;
        }
        if bytes.get(index) != Some(&expected) {
            return f64::NAN;
        }
    }
    if bytes.last() != Some(&b'Z') {
        return f64::NAN;
    }
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) = (
        number_at(bytes, 0, 4),
        number_at(bytes, 5, 2),
        number_at(bytes, 8, 2),
        number_at(bytes, 11, 2),
        number_at(bytes, 14, 2),
        number_at(bytes, 17, 2),
    ) else {
        return f64::NAN;
    };
    let millis = if fraction == 0 {
        0
    } else {
        number_at(bytes, 20, 3).unwrap_or(-1)
    };
    if millis < 0 {
        return f64::NAN;
    }
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 24
        || minute > 59
        || second > 59
        || (hour == 24 && (minute != 0 || second != 0 || millis != 0))
    {
        return f64::NAN;
    }
    let year = year - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month_of_year = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * month_of_year + 2) / 5 + day - 1 + i64::from(hour == 24);
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    (days * 86_400_000 + (hour % 24) * 3_600_000 + minute * 60_000 + second * 1_000 + millis) as f64
}

fn next_stamp(old: Option<&SecretEntry>, now_ms: i64) -> Result<String, String> {
    let floor = old.map_or(0.0, |entry| stamp_ms(&entry.rotated) + 1.0);
    let at = if floor.is_nan() {
        f64::NAN
    } else {
        (now_ms as f64).max(floor)
    };
    now_stamp(Some(at)).map_err(str::to_string)
}

fn put_entry(secrets: &mut Obj<SecretEntry>, name: &str, entry: SecretEntry) {
    if let Some((_, existing)) = secrets.iter_mut().find(|(key, _)| key == name) {
        *existing = entry;
    } else {
        secrets.push((name.to_string(), entry));
    }
}

/// The Rust equivalent of the service's `withValue`.
pub fn with_value(
    file: &SecretFile,
    name: &str,
    value: &str,
    meta: Option<(&str, &[String])>,
    now_ms: i64,
) -> Result<SecretFile, String> {
    let old = get(&file.secrets, name);
    let stamp = next_stamp(old, now_ms)?;
    let to = recipients_for(file, name);
    let keyed = recipient_keys(file, &to).map_err(|missing| {
        format!(
            "{name} needs the {} key in the file first",
            missing.join(", ")
        )
    })?;
    let entry = SecretEntry {
        description: meta
            .map(|(description, _)| description.to_string())
            .or_else(|| old.map(|entry| entry.description.clone()))
            .unwrap_or_default(),
        tags: meta
            .map(|(_, tags)| tags.to_vec())
            .or_else(|| old.map(|entry| entry.tags.clone()))
            .unwrap_or_default(),
        created: old
            .map(|entry| entry.created.clone())
            .unwrap_or_else(|| stamp.clone()),
        rotated: stamp.clone(),
        to,
        allow: old.map(|entry| entry.allow.clone()).unwrap_or_default(),
        value: seal_value(name, value, &stamp, &keyed)?,
    };
    let mut next = file.clone();
    put_entry(&mut next.secrets, name, entry);
    Ok(next)
}

/// The Rust equivalent of the service's `reseal` pass.
pub fn reseal(
    before: &SecretFile,
    next: &SecretFile,
    identity: &str,
) -> Result<SecretFile, String> {
    let mut out = next.clone();
    for (index, (name, entry)) in next.secrets.iter().enumerate() {
        let want = recipients_for(next, name);
        let keyed = recipient_keys(next, &want).map_err(|missing| {
            format!(
                "{name} would be sealed to {}, which has no key in the file yet",
                missing.join(", ")
            )
        })?;
        let mut have = entry.to.clone();
        have.sort_by(|a, b| canopy_core::pathx::js_cmp(a, b));
        let same = want == have
            && want
                .iter()
                .all(|machine| get(&before.keys, machine) == get(&next.keys, machine));
        if same {
            continue;
        }
        let value = reseal_value(&entry.value, identity, name, &entry.rotated, &keyed)?;
        out.secrets[index].1 = SecretEntry {
            to: want,
            value,
            ..entry.clone()
        };
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use canopy_core::secretcrypt::{new_identity, open_value};
    use canopy_core::secretfile::{SinkDef, empty_file};

    fn base() -> (SecretFile, String) {
        let (identity, recipient) = new_identity();
        let (_, breakglass) = new_identity();
        (
            empty_file(&[("mini", &recipient), ("breakglass", &breakglass)]),
            identity,
        )
    }

    fn mac_sink() -> SinkDef {
        SinkDef {
            machine: "mac".into(),
            path: "/Users/e/.env".into(),
            format: "dotenv".into(),
            keys: vec![("API_KEY".into(), "api_key".into())],
            restart: None,
        }
    }

    #[test]
    fn with_value_adds_metadata_and_seals_at_the_injected_time() {
        let (file, identity) = base();
        let tags = vec!["test".into()];
        let next = with_value(&file, "api_key", "secret", Some(("fixture", &tags)), 0).unwrap();
        let entry = get(&next.secrets, "api_key").unwrap();
        assert_eq!(entry.description, "fixture");
        assert_eq!(entry.tags, ["test"]);
        assert_eq!(entry.created, "1970-01-01T00:00:00.000Z");
        assert_eq!(entry.rotated, entry.created);
        assert_eq!(entry.to, ["breakglass", "mini"]);
        assert!(entry.allow.is_empty());
        assert_eq!(
            open_value(&entry.value, &identity, "api_key", &entry.rotated).unwrap(),
            "secret"
        );
        assert!(file.secrets.is_empty());
    }

    #[test]
    fn with_value_rotation_preserves_metadata_and_moves_past_old_stamp() {
        let (mut file, identity) = base();
        let tags = vec!["one".into()];
        file = with_value(&file, "api_key", "first", Some(("fixture", &tags)), 0).unwrap();
        let old = get(&file.secrets, "api_key").unwrap().clone();
        file.secrets[0].1.allow = vec!["sink:local".into()];
        let next = with_value(&file, "api_key", "second", None, 0).unwrap();
        let entry = get(&next.secrets, "api_key").unwrap();
        assert_eq!(entry.description, old.description);
        assert_eq!(entry.tags, old.tags);
        assert_eq!(entry.created, old.created);
        assert_eq!(entry.rotated, "1970-01-01T00:00:00.001Z");
        assert_eq!(entry.allow, ["sink:local"]);
        assert_eq!(
            open_value(&entry.value, &identity, "api_key", &entry.rotated).unwrap(),
            "second"
        );
    }

    #[test]
    fn with_value_reports_missing_recipient_key() {
        let (mut file, _) = base();
        file.sinks.push(("local".into(), mac_sink()));
        assert_eq!(
            with_value(&file, "api_key", "secret", None, 0).unwrap_err(),
            "api_key needs the mac key in the file first"
        );
    }

    #[test]
    fn reseal_is_a_noop_until_a_recipient_or_key_changes() {
        let (mut before, identity) = base();
        let (_, mac_recipient) = new_identity();
        before.keys.push(("mac".into(), mac_recipient));
        before.sinks.push(("local".into(), mac_sink()));
        before = with_value(&before, "api_key", "secret", None, 0).unwrap();
        assert_eq!(reseal(&before, &before, &identity).unwrap(), before);

        let (_, replacement) = new_identity();
        let mut changed = before.clone();
        changed
            .keys
            .iter_mut()
            .find(|(key, _)| key == "mac")
            .unwrap()
            .1 = replacement;
        let resealed = reseal(&before, &changed, &identity).unwrap();
        let entry = get(&resealed.secrets, "api_key").unwrap();
        assert_eq!(entry.to, ["breakglass", "mac", "mini"]);
        assert_eq!(
            open_value(&entry.value, &identity, "api_key", &entry.rotated).unwrap(),
            "secret"
        );
    }

    #[test]
    fn reseal_reports_missing_keys_and_bad_ciphertexts() {
        let (file, identity) = base();
        let tags = Vec::new();
        let made = with_value(&file, "api_key", "secret", Some(("", &tags)), 0).unwrap();
        let mut next = file.clone();
        next.secrets = made.secrets.clone();
        next.sinks.push(("local".into(), mac_sink()));
        assert_eq!(
            reseal(&made, &next, &identity).unwrap_err(),
            "api_key would be sealed to mac, which has no key in the file yet"
        );

        let mut broken = made.clone();
        broken.secrets[0].1.value = "not age".into();
        broken.keys.push(("mac".into(), new_identity().1));
        broken.sinks.push(("local".into(), mac_sink()));
        let error = reseal(&made, &broken, &identity).unwrap_err();
        assert!(error.contains("api_key"));
    }
}
