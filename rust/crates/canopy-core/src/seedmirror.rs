//! canopy's bare mirror of a seed, which the peer gate serves in place of
//! the seed itself (`src/core/seedmirror.ts`, spec amendment 4, ruling 7).
//! What the gate needs is here: where a mirror lives, which seed names can
//! name one, and why a mirror must not be served. The bundles and the
//! mirror sync (`SeedMirrors`) wait on the incubator.

use crate::pathx::join;
use crate::peers::NO_SUCH_SEED;
use crate::scan::SEEDS_DIR;

/// where canopy keeps its seed mirrors, under the launch root. A dot
/// folder, so the scan, the watcher's repo list and the gate's list pass
/// over it.
pub const MIRRORS_DIR: &str = ".canopy-mirrors";

/// `mirrorSlug()`: a seed's folder name, when it can name a mirror: one
/// plain segment, `/^[a-z0-9][a-z0-9._-]*$/i`, not ending in `.git`.
pub fn mirror_slug(name: &str) -> Option<&str> {
    let b = name.as_bytes();
    let ok = b.first().is_some_and(u8::is_ascii_alphanumeric)
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(c))
        && !name.ends_with(".git");
    ok.then_some(name)
}

/// `mirrorPath()`: canopy's bare mirror of the seed `slug`. Named `.git`
/// so a sync that leaves repos alone (the Mac's sync to the mini) leaves
/// it alone too.
pub fn mirror_path(root: &str, slug: &str) -> String {
    join(&join(&join(root, MIRRORS_DIR), slug), ".git")
}

/// `isMirror()`: whether `path` is a whole bare repo canopy made: a real
/// folder, no link, with a HEAD file.
fn is_mirror(path: &str) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
        && std::fs::symlink_metadata(join(path, "HEAD")).is_ok_and(|m| m.is_file())
}

fn real(p: &str) -> Option<String> {
    std::fs::canonicalize(p)
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
}

/// `mirrorRefusal()`: why the gate must not serve canopy's mirror of the
/// seed `slug` under `root`, or None: the seed itself is gone (its mirror
/// stays), there is no mirror yet, or what is there is not the folder
/// canopy keeps (a link along the way), or not a whole repo.
pub fn mirror_refusal(root: &str, slug: &str) -> Option<String> {
    let seed = join(&join(root, SEEDS_DIR), slug);
    if !std::fs::symlink_metadata(seed).is_ok_and(|m| m.is_dir()) {
        return Some(NO_SUCH_SEED.into());
    }
    let Some(real_path) = real(&mirror_path(root, slug)) else {
        return Some("canopy has no mirror of this seed yet".into());
    };
    match real(root) {
        Some(r) if real_path == mirror_path(&r, slug) => {}
        _ => return Some("canopy's mirror of this seed is not where canopy keeps it".into()),
    }
    if !is_mirror(&real_path) {
        return Some("canopy's mirror of this seed is not a whole repository".into());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slug_is_one_plain_segment_that_is_not_a_git_name() {
        assert_eq!(mirror_slug("coin"), Some("coin"));
        assert_eq!(mirror_slug("Coin.v2_x-y"), Some("Coin.v2_x-y"));
        for bad in ["", ".dot", "-x", "a/b", "coin.git", "a b"] {
            assert_eq!(mirror_slug(bad), None, "{bad}");
        }
        assert_eq!(
            mirror_path("/home/eric/dev", "coin"),
            "/home/eric/dev/.canopy-mirrors/coin/.git"
        );
    }

    #[test]
    fn a_mirror_is_served_only_while_its_seed_is_there_and_it_is_whole() {
        let ws = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(ws.path())
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert_eq!(mirror_refusal(&root, "coin").as_deref(), Some(NO_SUCH_SEED));
        std::fs::create_dir_all(join(&root, "_incubator/coin")).unwrap();
        assert_eq!(
            mirror_refusal(&root, "coin").as_deref(),
            Some("canopy has no mirror of this seed yet")
        );
        let mirror = mirror_path(&root, "coin");
        std::fs::create_dir_all(&mirror).unwrap();
        assert_eq!(
            mirror_refusal(&root, "coin").as_deref(),
            Some("canopy's mirror of this seed is not a whole repository")
        );
        std::fs::write(join(&mirror, "HEAD"), "ref: refs/heads/main\n").unwrap();
        assert_eq!(mirror_refusal(&root, "coin"), None);
    }
}
