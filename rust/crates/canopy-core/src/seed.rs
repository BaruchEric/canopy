//! Bounded plain-file reads inside a seed (`src/core/seed.ts`).

use crate::fserr::bun_message;
use rustix::fs::{self, AtFlags, FileType, Mode, OFlags, Stat};
use rustix::io::Errno;
use std::fs::File;
use std::io::{ErrorKind, Read, Write};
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

fn check_plain_file(rel: &str, stat: &Stat) -> Result<(), String> {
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
    Ok(())
}

fn check_file(rel: &str, stat: &Stat) -> Result<(), String> {
    check_plain_file(rel, stat)?;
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

/// Write a plain file inside a seed (`writeSeed` in `src/core/seed.ts`):
/// walks from a pinned directory descriptor without following links, creates
/// missing parent folders one at a time, refuses symlinks and hard links
/// both before and after opening, truncates and writes UTF-8 text.
pub fn write_seed(seed: &Path, rel: &str, text: &str) -> Result<(), String> {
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
            return Err(format!("{} is not a seed", seed.display()));
        }
        Err(e) => return Err(bun_message(&e, "lstat", &seed.to_string_lossy())),
    };
    if root.is_symlink() {
        return Err(link_error(rel));
    }
    if !root.is_dir() {
        return Err(format!("{} is not a folder", seed.display()));
    }
    let dir_flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::DIRECTORY;
    let mut fd = fs::open(seed, dir_flags, Mode::empty()).map_err(|e| open_error(e, seed, rel))?;
    let mut path = seed.to_owned();
    for part in &parts[..parts.len() - 1] {
        path.push(part);
        let stat = match fs::statat(&fd, *part, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(Errno::NOENT) => {
                if let Err(e) = fs::mkdirat(&fd, *part, Mode::from_raw_mode(0o777))
                    && e != Errno::EXIST
                {
                    return Err(bun_message(&e.into(), "mkdir", &path.to_string_lossy()));
                }
                fs::statat(&fd, *part, AtFlags::SYMLINK_NOFOLLOW)
                    .map_err(|e| bun_message(&e.into(), "lstat", &path.to_string_lossy()))?
            }
            Err(e) => return Err(bun_message(&e.into(), "lstat", &path.to_string_lossy())),
        };
        let kind = FileType::from_raw_mode(stat.st_mode);
        if kind.is_symlink() {
            return Err(link_error(rel));
        }
        if !kind.is_dir() {
            return Err(format!("{rel} is not under a folder"));
        }
        fd = fs::openat(&fd, *part, dir_flags, Mode::empty())
            .map_err(|e| open_error(e, &path, rel))?;
    }

    let name = parts[parts.len() - 1];
    path.push(name);
    match fs::statat(&fd, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => check_plain_file(rel, &stat)?,
        Err(Errno::NOENT) => {}
        Err(e) => return Err(bun_message(&e.into(), "lstat", &path.to_string_lossy())),
    }
    let file_flags =
        OFlags::WRONLY | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file_fd = fs::openat(&fd, name, file_flags, Mode::from_raw_mode(0o644))
        .map_err(|e| open_error(e, &path, rel))?;
    let stat = fs::fstat(&file_fd).map_err(|e| bun_message(&e.into(), "fstat", ""))?;
    check_plain_file(rel, &stat)?;
    fs::ftruncate(&file_fd, 0).map_err(|e| bun_message(&e.into(), "ftruncate", ""))?;
    File::from(file_fd)
        .write_all(text.as_bytes())
        .map_err(|e| bun_message(&e, "write", ""))?;
    Ok(())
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

    #[test]
    fn write_seed_creates_parents_overwrites_and_refuses_links_and_escapes() {
        let temp = seed();
        write_seed(temp.path(), "sub/dir/note.md", "hello\n").unwrap();
        assert_eq!(
            read_seed(temp.path(), "sub/dir/note.md").unwrap(),
            Some("hello\n".into())
        );
        write_seed(temp.path(), "sub/dir/note.md", "hi\n").unwrap();
        assert_eq!(
            read_seed(temp.path(), "sub/dir/note.md").unwrap(),
            Some("hi\n".into())
        );

        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("secret");
        write(&target, "keep\n").unwrap();
        symlink(&target, temp.path().join("link.md")).unwrap();
        assert!(
            write_seed(temp.path(), "link.md", "boom")
                .unwrap_err()
                .contains("symlink")
        );
        hard_link(&target, temp.path().join("hard.md")).unwrap();
        assert!(
            write_seed(temp.path(), "hard.md", "boom")
                .unwrap_err()
                .contains("hard link")
        );
        assert!(
            write_seed(temp.path(), "../escape", "boom")
                .unwrap_err()
                .contains("not a path inside the seed")
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep\n");
    }
}
