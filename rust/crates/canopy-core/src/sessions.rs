//! Claude Code's and Codex's sessions (`src/core/sessions.ts`). Only the
//! id check is here so far: a move's reset names its kept refs by one.

/// `isSessionId()`: a lowercase uuid, as both harnesses name a session
/// (`/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/`).
pub fn is_session_id(v: &str) -> bool {
    let groups: Vec<&str> = v.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(g, n)| g.len() == n && g.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_id_is_a_lowercase_uuid() {
        assert!(is_session_id("0f5e2c1a-1111-4222-8333-444455556666"));
        for bad in [
            "",
            "../x",
            "0F5E2C1A-1111-4222-8333-444455556666",
            "0f5e2c1a-1111-4222-8333-44445555666",
            "0f5e2c1a11114222833344445555666600000",
            "0f5e2c1a-1111-4222-8333-444455556666-0",
        ] {
            assert!(!is_session_id(bad), "{bad}");
        }
    }
}
