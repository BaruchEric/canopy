//! `startenv::scrub` in a process of its own: what a server's child sees
//! after it, and what the server's own readers still find. One test, so no
//! other test thread reads the environment while it changes.

#[test]
#[allow(unsafe_code)]
fn a_child_started_after_the_scrub_sees_none_of_the_servers_secrets() {
    // SAFETY: the only test in this binary, before anything reads the env
    unsafe {
        std::env::set_var("CANOPY_VAULT_TOKEN", "vault-secret");
        std::env::set_var("VERCEL_TOKEN", "vercel-secret");
        std::env::set_var("CANOPY_VOICE_KEY", "voice-secret");
        std::env::set_var("CANOPY_TRIGGER_SENTRY_SECRET", "trigger-secret");
        std::env::set_var("CANOPY_TOKEN", "outer-shell-token");
        std::env::set_var("CANOPY_VAULT_URL", "https://vault.example");
    }
    canopy_core::startenv::scrub();
    // a second call keeps what the first one kept
    canopy_core::startenv::scrub();

    let out = std::process::Command::new("env")
        .output()
        .expect("env runs");
    let child = String::from_utf8_lossy(&out.stdout);
    for secret in [
        "vault-secret",
        "vercel-secret",
        "voice-secret",
        "trigger-secret",
        "outer-shell-token",
    ] {
        assert!(!child.contains(secret), "{secret} reached the child");
    }
    assert!(child.contains("CANOPY_VAULT_URL=https://vault.example"));

    use canopy_core::startenv::{var, vars};
    assert_eq!(var("CANOPY_VAULT_TOKEN").as_deref(), Some("vault-secret"));
    assert_eq!(var("CANOPY_VOICE_KEY").as_deref(), Some("voice-secret"));
    let triggers = canopy_core::term::trigger_secrets(vars());
    assert_eq!(
        triggers
            .get("CANOPY_TRIGGER_SENTRY_SECRET")
            .map(String::as_str),
        Some("trigger-secret")
    );
}
