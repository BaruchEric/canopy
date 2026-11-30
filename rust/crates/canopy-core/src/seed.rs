//! Bounded plain-file reads inside a seed (`src/core/seed.ts`).

use crate::fserr::bun_message;
use rustix::fs::{self, AtFlags, FileType, Mode, OFlags, Stat};
use rustix::io::Errno;
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::path::Path;

pub const SEED_READ_MAX: usize = 256 * 1024;

fn link_error(rel: &str) -> String {
    format!("{rel} goes through a symlink; canopy uses only plain files in the seed")
}

fn open_error(error: Errno, path: &Path, rel: &str) -> String {
    if error == Errno::LOOP {
        link_error(rel)
    } else {
        bun_message(&error.into(), "open", &path.to_string_lossy())
    }
}

fn check_file(rel: &str, stat: &Stat) -> Result<(), String> {
    let kind = FileType::from_raw_mode(stat.st_mode);
    if kind.is_symlink() {
        return Err(link_error(rel));
    }
    if !kind.is_file() {
        return Err(format!("{rel} is not a file"));
    }
    if stat.st_nlink > 1 {
        return Err(format!(
            "{rel} has another hard link; canopy uses only plain files in the seed"
        ));
    }
    if stat.st_size > SEED_READ_MAX as i64 {
        return Err(format!("{rel} is over 256 KB"));
    }
    Ok(())
}

/// Walk from a pinned directory descriptor and open each component without
/// following links. Validate the final entry both before and after opening,
/// then bound the read itself in case the file grows.
pub fn read_seed(seed: &Path, rel: &str) -> Result<Option<String>, String> {
    let parts: Vec<_> = rel
        .split(['/', '\\'])
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    if Path::new(rel).is_absolute() || parts.is_empty() || parts.contains(&"..") {
        let name = if rel.is_empty() { "(empty)" } else { rel };
        return Err(format!("{name} is not a path inside the seed"));
    }
    let root = match std::fs::symlink_metadata(seed) {
        Ok(root) => root,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(e) => return Err(bun_message(&e, "lstat", &seed.to_string_lossy())),
    };
    if root.is_symlink() {
        return Err(link_error(rel));
    }
    if !root.is_dir() {
        return Err(format!("{} is not a folder", seed.display()));
    }
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let mut fd = fs::open(seed, flags | OFlags::DIRECTORY, Mode::empty())
        .map_err(|e| open_error(e, seed, rel))?;
    let mut path = seed.to_owned();
    for (i, name) in parts.iter().enumerate() {
        path.push(name);
        let stat = match fs::statat(&fd, *name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(Errno::NOENT) => return Ok(None),
            Err(e) => return Err(bun_message(&e.into(), "lstat", &path.to_string_lossy())),
        };
        let open_flags = if i + 1 == parts.len() {
            check_file(rel, &stat)?;
            flags
        } else {
            let kind = FileType::from_raw_mode(stat.st_mode);
            if kind.is_symlink() {
                return Err(link_error(rel));
            }
            if !kind.is_dir() {
                return Err(format!("{rel} is not under a folder"));
            }
            flags | OFlags::DIRECTORY
        };
        fd = fs::openat(&fd, *name, open_flags, Mode::empty())
            .map_err(|e| open_error(e, &path, rel))?;
    }

    let stat = fs::fstat(&fd).map_err(|e| bun_message(&e.into(), "fstat", ""))?;
    check_file(rel, &stat)?;
    let mut bytes = Vec::with_capacity(stat.st_size as usize);
    File::from(fd)
        .take((SEED_READ_MAX + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| bun_message(&e, "read", ""))?;
    if bytes.len() > SEED_READ_MAX {
        return Err(format!("{rel} is over 256 KB"));
    }
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{create_dir_all, hard_link, write};
    use std::os::unix::fs::symlink;

    fn seed() -> tempfile::TempDir {
        let temp = tempfile::tempdir().unwrap();
        create_dir_all(temp.path().join(".canopy")).unwrap();
        write(temp.path().join(".canopy/intent.md"), "want\n").unwrap();
        temp
    }

    #[test]
    fn a_plain_file_reads_and_missing_files_are_none() {
        let temp = seed();
        assert_eq!(
            read_seed(temp.path(), ".canopy/intent.md").unwrap(),
            Some("want\n".into())
        );
        assert_eq!(read_seed(temp.path(), ".canopy/nothing.md").unwrap(), None);
        assert_eq!(read_seed(temp.path(), "nowhere/nothing.md").unwrap(), None);
    }

    #[test]
    fn invalid_utf8_is_replaced_and_the_bound_is_enforced() {
        let temp = seed();
        write(temp.path().join(".canopy/bad"), [0xff, 0xfe, b'x']).unwrap();
        assert_eq!(
            read_seed(temp.path(), ".canopy/bad").unwrap(),
            Some("��x".into())
        );
        let exact = "x".repeat(SEED_READ_MAX);
        write(temp.path().join(".canopy/big.md"), &exact).unwrap();
        assert_eq!(read_seed(temp.path(), ".canopy/big.md"), Ok(Some(exact)));
        write(
            temp.path().join(".canopy/big.md"),
            vec![b'x'; SEED_READ_MAX + 1],
        )
        .unwrap();
        assert_eq!(
            read_seed(temp.path(), ".canopy/big.md"),
            Err(".canopy/big.md is over 256 KB".into())
        );
    }

    #[test]
    fn symlinks_are_refused_at_the_file_seed_and_intermediate_directory() {
        let temp = seed();
        let outside = tempfile::tempdir().unwrap();
        write(outside.path().join("secret"), "private\n").unwrap();
        symlink(
            outside.path().join("secret"),
            temp.path().join(".canopy/questions.json"),
        )
        .unwrap();
        assert!(
            read_seed(temp.path(), ".canopy/questions.json")
                .unwrap_err()
                .contains("symlink")
        );

        symlink(outside.path(), temp.path().join(".canopy/deep")).unwrap();
        assert!(
            read_seed(temp.path(), ".canopy/deep/x.md")
                .unwrap_err()
                .contains("symlink")
        );

        let linked_seed = outside.path().join("seed-link");
        symlink(temp.path(), &linked_seed).unwrap();
        assert!(
            read_seed(&linked_seed, ".canopy/intent.md")
                .unwrap_err()
                .contains("symlink")
        );
    }

    #[test]
    fn paths_outside_the_seed_are_refused() {
        let temp = seed();
        for rel in ["../outside", "/etc/hosts", ""] {
            assert_eq!(
                read_seed(temp.path(), rel),
                Err(format!(
                    "{} is not a path inside the seed",
                    if rel.is_empty() { "(empty)" } else { rel }
                ))
            );
        }
    }

    #[test]
    fn hard_links_are_refused() {
        let temp = seed();
        let other = tempfile::tempdir().unwrap();
        let outside = other.path().join("hard-secret");
        write(&outside, "key\n").unwrap();
        hard_link(&outside, temp.path().join(".canopy/linked.md")).unwrap();
        assert_eq!(
            read_seed(temp.path(), ".canopy/linked.md"),
            Err(
                ".canopy/linked.md has another hard link; canopy uses only plain files in the seed"
                    .into()
            )
        );
        assert_eq!(std::fs::read_to_string(outside).unwrap(), "key\n");
    }

    #[test]
    fn non_directory_component_is_not_a_folder() {
        let temp = seed();
        write(temp.path().join(".canopy/file"), "x").unwrap();
        assert_eq!(
            read_seed(temp.path(), ".canopy/file/deep.md"),
            Err(".canopy/file/deep.md is not under a folder".into())
        );
    }
}
