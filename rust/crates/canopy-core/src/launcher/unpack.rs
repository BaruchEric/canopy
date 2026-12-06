//! Unpack a downloaded launcher asset in its staging directory.
//!
//! Archives are first extracted into a private child of the staging directory.
//! We validate archive names before invoking the system extractor and inspect
//! every symlink afterwards, so an archive cannot make us write or flatten
//! outside the directory that owns the download.  Only a successful unpack
//! moves the staged entries beside the original asset.

use crate::exec::{AbortSignal, ExecOptions, ExecResult, exec};
use crate::launch::{
    LaunchTarget, LaunchTargetKind, is_safe_asset_name, launch_target, unpack_kind,
};
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use tokio::fs;

const EXTRACT_TIMEOUT_MS: u64 = 600_000;
#[cfg(target_os = "macos")]
const DETACH_TIMEOUT_MS: u64 = 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArchiveKind {
    Directory,
    File,
    Symlink,
    Hardlink,
    Other,
}

#[derive(Debug, Clone)]
struct ArchiveEntry {
    name: String,
    kind: ArchiveKind,
    link: Option<String>,
}

/// Unpack one downloaded asset, returning the target a later launch should
/// use.  `dir` is the disposable build staging directory and `asset` is the
/// downloaded file's single path component within it.
pub(super) async fn unpack(
    dir: &str,
    asset: &str,
    say: impl Fn(&str),
    signal: &AbortSignal,
) -> Result<Option<LaunchTarget>, String> {
    let root = Path::new(dir);
    if !is_safe_asset_name(asset) {
        return Err("asset must be a single file name".into());
    }
    if signal.aborted() {
        return Err("stopped".into());
    }
    let metadata = fs::symlink_metadata(root.join(asset))
        .await
        .map_err(|e| format!("could not read {asset}: {e}"))?;
    if !metadata.file_type().is_file() {
        return Err(format!("{asset} is not a regular file"));
    }

    match unpack_kind(asset) {
        crate::launch::UnpackKind::Dmg => unpack_dmg(root, asset, say, signal).await,
        crate::launch::UnpackKind::Zip | crate::launch::UnpackKind::Tar => {
            unpack_archive(root, asset, say, signal).await
        }
        crate::launch::UnpackKind::Exec | crate::launch::UnpackKind::Keep => {
            flatten_one(root).await?;
            finish(root, asset).await
        }
    }
}

async fn unpack_archive(
    root: &Path,
    asset: &str,
    say: impl Fn(&str),
    signal: &AbortSignal,
) -> Result<Option<LaunchTarget>, String> {
    let file = root.join(asset);
    let kind = unpack_kind(asset);
    let entries = archive_entries(&file, kind, signal).await?;
    if entries.is_empty() {
        return Err(format!("{} contains no files", file.display()));
    }

    let stage = staging_dir(root).await?;
    let result = async {
        match kind {
            crate::launch::UnpackKind::Zip => {
                say("unzipping");
                let command = if cfg!(target_os = "macos") {
                    vec![
                        "ditto".into(),
                        "-x".into(),
                        "-k".into(),
                        file.to_string_lossy().into_owned(),
                        stage.to_string_lossy().into_owned(),
                    ]
                } else {
                    vec![
                        "unzip".into(),
                        "-q".into(),
                        "-o".into(),
                        file.to_string_lossy().into_owned(),
                        "-d".into(),
                        stage.to_string_lossy().into_owned(),
                    ]
                };
                run(&command, "unzip", signal, EXTRACT_TIMEOUT_MS).await?;
            }
            crate::launch::UnpackKind::Tar => {
                say("extracting");
                let command = vec![
                    "tar".into(),
                    "-xf".into(),
                    file.to_string_lossy().into_owned(),
                    "-C".into(),
                    stage.to_string_lossy().into_owned(),
                ];
                run(&command, "tar", signal, EXTRACT_TIMEOUT_MS).await?;
            }
            _ => unreachable!("archive kind was checked before staging"),
        }
        remove_path(&stage.join("__MACOSX")).await?;
        validate_tree(&stage).await?;
        flatten_one(&stage).await?;
        validate_tree(&stage).await?;
        let target = finish(&stage, asset).await?;
        commit(&stage, root, asset, signal).await?;
        Ok(target)
    }
    .await;
    let _ = remove_path(&stage).await;
    result
}

#[cfg(target_os = "macos")]
async fn unpack_dmg(
    root: &Path,
    asset: &str,
    say: impl Fn(&str),
    signal: &AbortSignal,
) -> Result<Option<LaunchTarget>, String> {
    let file = root.join(asset);
    let stage = staging_dir(root).await?;
    let image = root.join(format!(
        ".canopy-image-{}-{}",
        std::process::id(),
        &crate::js::random_uuid()[..8]
    ));
    let mount = root.join(format!(
        ".canopy-mount-{}-{}",
        std::process::id(),
        &crate::js::random_uuid()[..8]
    ));
    let result = async {
        say("mounting the disk image");
        if fs::hard_link(&file, &image).await.is_err() {
            fs::copy(&file, &image)
                .await
                .map_err(|e| format!("could not stage the disk image: {e}"))?;
        }
        fs::create_dir(&mount)
            .await
            .map_err(|e| format!("could not make the disk-image mount point: {e}"))?;

        let attach = |extra: &[&str]| {
            let mut command = vec![
                "hdiutil".to_string(),
                "attach".into(),
                "-nobrowse".into(),
                "-readonly".into(),
                "-noverify".into(),
                "-noautoopen".into(),
            ];
            command.extend(extra.iter().map(|s| (*s).to_string()));
            command.extend([
                "-mountpoint".into(),
                mount.to_string_lossy().into_owned(),
                image.to_string_lossy().into_owned(),
            ]);
            command
        };
        let first = run(&attach(&[]), "hdiutil attach", signal, EXTRACT_TIMEOUT_MS).await;
        if let Err(error) = first {
            if !error.to_ascii_lowercase().contains("not recognized") {
                return Err(error);
            }
            run(
                &attach(&["-imagekey", "diskimage-class=CRawDiskImage"]),
                "hdiutil attach",
                signal,
                EXTRACT_TIMEOUT_MS,
            )
            .await?;
        }

        validate_tree(&mount).await?;
        let mut candidates = Vec::new();
        let mut entries = fs::read_dir(&mount)
            .await
            .map_err(|e| format!("could not read the disk image: {e}"))?;
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(|e| format!("could not read the disk image: {e}"))?
        {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.to_ascii_lowercase().ends_with(".app")
                || name.to_ascii_lowercase().ends_with(".pkg")
            {
                candidates.push(name);
            }
        }
        if candidates.is_empty() {
            return Err("the disk image holds no .app or .pkg".into());
        }
        candidates.sort();
        for name in candidates {
            let line = format!("copying {name}");
            say(&line);
            let source = mount.join(&name);
            let destination = stage.join(&name);
            let command = vec![
                "cp".into(),
                "-R".into(),
                source.to_string_lossy().into_owned(),
                destination.to_string_lossy().into_owned(),
            ];
            run(&command, "copy", signal, EXTRACT_TIMEOUT_MS).await?;
        }
        validate_tree(&stage).await?;
        flatten_one(&stage).await?;
        let target = finish(&stage, asset).await?;
        commit(&stage, root, asset, signal).await?;
        Ok(target)
    }
    .await;

    // Detaching a mount that never attached is intentionally quiet, matching
    // the Bun helper's `hdiutil detach ...` in its finally block.
    let _ = exec(
        &[
            "hdiutil".to_string(),
            "detach".into(),
            mount.to_string_lossy().into_owned(),
            "-force".into(),
        ],
        &ExecOptions {
            timeout_ms: Some(DETACH_TIMEOUT_MS),
            ..Default::default()
        },
    )
    .await;
    remove_path(&mount).await.ok();
    remove_path(&image).await.ok();
    remove_path(&stage).await.ok();
    result
}

#[cfg(not(target_os = "macos"))]
async fn unpack_dmg(
    _root: &Path,
    _asset: &str,
    _say: impl Fn(&str),
    _signal: &AbortSignal,
) -> Result<Option<LaunchTarget>, String> {
    Err("disk images can only be unpacked on macOS".into())
}

async fn archive_entries(
    file: &Path,
    kind: crate::launch::UnpackKind,
    signal: &AbortSignal,
) -> Result<Vec<ArchiveEntry>, String> {
    let names_command = match kind {
        crate::launch::UnpackKind::Zip => vec![
            "unzip".into(),
            "-Z1".into(),
            file.to_string_lossy().into_owned(),
        ],
        crate::launch::UnpackKind::Tar => vec![
            "tar".into(),
            "-tf".into(),
            file.to_string_lossy().into_owned(),
        ],
        _ => return Err("not an archive".into()),
    };
    let names = run(
        &names_command,
        "archive listing",
        signal,
        EXTRACT_TIMEOUT_MS,
    )
    .await?
    .stdout
    .lines()
    .map(|line| line.trim_end_matches('\r').to_string())
    .filter(|name| !name.is_empty())
    .collect::<Vec<_>>();
    if names.iter().any(|name| !safe_archive_name(name)) {
        return Err("archive contains a path outside the staging directory".into());
    }
    let metadata_command = match kind {
        crate::launch::UnpackKind::Zip => vec![
            "zipinfo".into(),
            "-l".into(),
            file.to_string_lossy().into_owned(),
        ],
        crate::launch::UnpackKind::Tar => vec![
            "tar".into(),
            "-tvf".into(),
            file.to_string_lossy().into_owned(),
        ],
        _ => unreachable!(),
    };
    let metadata = run(
        &metadata_command,
        "archive metadata listing",
        signal,
        EXTRACT_TIMEOUT_MS,
    )
    .await?
    .stdout;
    let kinds = match kind {
        crate::launch::UnpackKind::Zip => zip_kinds(&metadata),
        crate::launch::UnpackKind::Tar => tar_kinds(&metadata),
        _ => unreachable!(),
    };
    if kinds.len() != names.len() {
        return Err("archive metadata did not describe every member".into());
    }
    let mut entries = Vec::with_capacity(names.len());
    let mut kinds = kinds.into_iter();
    for name in names {
        let (entry_kind, link) = kinds
            .next()
            .ok_or_else(|| "archive metadata did not describe every member".to_string())?;
        let link = match entry_kind {
            ArchiveKind::Symlink | ArchiveKind::Hardlink => Some(match kind {
                crate::launch::UnpackKind::Zip => {
                    let command = vec![
                        "unzip".into(),
                        "-p".into(),
                        file.to_string_lossy().into_owned(),
                        name.clone(),
                    ];
                    run(&command, "archive link target", signal, EXTRACT_TIMEOUT_MS)
                        .await?
                        .stdout
                        .trim_end_matches(['\r', '\n'])
                        .to_string()
                }
                crate::launch::UnpackKind::Tar => link.unwrap_or_default(),
                _ => unreachable!(),
            }),
            _ => None,
        };
        entries.push(ArchiveEntry {
            name,
            kind: entry_kind,
            link,
        });
    }
    validate_archive_entries(&entries)?;
    Ok(entries)
}

fn zip_kinds(output: &str) -> Vec<(ArchiveKind, Option<String>)> {
    output
        .lines()
        .filter_map(|line| {
            let bytes = line.as_bytes();
            if bytes.len() < 10
                || !matches!(bytes[0], b'd' | b'l' | b'-' | b'c' | b'b' | b'p' | b's')
                || !bytes[1..10]
                    .iter()
                    .all(|b| matches!(b, b'-' | b'r' | b'w' | b'x' | b's' | b'S' | b't' | b'T'))
            {
                return None;
            }
            let kind = match bytes[0] {
                b'd' => ArchiveKind::Directory,
                b'l' => ArchiveKind::Symlink,
                b'-' => ArchiveKind::File,
                _ => ArchiveKind::Other,
            };
            Some((kind, None))
        })
        .collect()
}

fn tar_kinds(output: &str) -> Vec<(ArchiveKind, Option<String>)> {
    output
        .lines()
        .filter_map(|line| {
            let first = line.as_bytes().first().copied()?;
            let kind = match first {
                b'd' => ArchiveKind::Directory,
                b'l' => ArchiveKind::Symlink,
                b'h' => ArchiveKind::Hardlink,
                b'-' => ArchiveKind::File,
                _ => ArchiveKind::Other,
            };
            let link = (kind == ArchiveKind::Symlink || kind == ArchiveKind::Hardlink).then(|| {
                line.split_once(" -> ")
                    .or_else(|| line.split_once(" link to "))
                    .map(|(_, target)| target.trim().to_string())
                    .unwrap_or_default()
            });
            Some((kind, link))
        })
        .collect()
}

fn archive_path(raw: &str) -> Result<String, String> {
    let mut parts = Vec::new();
    for component in Path::new(raw.trim_end_matches('/')).components() {
        match component {
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err("archive contains a path outside the staging directory".into());
            }
        }
    }
    Ok(parts.join("/"))
}

fn link_path(name: &str, target: &str) -> Result<String, String> {
    if target.is_empty() || Path::new(target).is_absolute() {
        return Err("archive contains an absolute or empty link target".into());
    }
    let mut parts = Path::new(name)
        .parent()
        .unwrap_or_else(|| Path::new(""))
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>();
    for component in Path::new(target).components() {
        match component {
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.pop().is_none() {
                    return Err("archive link target escapes the staging directory".into());
                }
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err("archive contains an absolute link target".into());
            }
        }
    }
    Ok(parts.join("/"))
}

fn validate_archive_entries(entries: &[ArchiveEntry]) -> Result<(), String> {
    let mut by_path = HashMap::with_capacity(entries.len());
    for entry in entries {
        let path = archive_path(&entry.name)?;
        if path.is_empty() {
            continue;
        }
        if by_path.insert(path.clone(), entry).is_some() {
            return Err(format!("archive contains duplicate member: {path}"));
        }
        if matches!(entry.kind, ArchiveKind::Other) {
            return Err(format!("archive contains an unsupported member: {path}"));
        }
    }
    for entry in entries {
        let path = archive_path(&entry.name)?;
        if matches!(entry.kind, ArchiveKind::Symlink | ArchiveKind::Hardlink) {
            let target = link_path(&path, entry.link.as_deref().unwrap_or_default())?;
            let Some(target_entry) = by_path.get(&target).copied() else {
                return Err(format!(
                    "archive link target is not present: {path} -> {target}"
                ));
            };
            if matches!(target_entry.kind, ArchiveKind::Other) {
                return Err(format!(
                    "archive link target is not a regular member: {path}"
                ));
            }
        }
    }
    for entry in entries {
        let path = archive_path(&entry.name)?;
        let parts = path.split('/').collect::<Vec<_>>();
        for depth in 1..parts.len() {
            let prefix = parts[..depth].join("/");
            if let Some(parent_entry) = by_path.get(&prefix).copied()
                && matches!(
                    parent_entry.kind,
                    ArchiveKind::Symlink | ArchiveKind::Hardlink
                )
            {
                let target = link_path(&prefix, parent_entry.link.as_deref().unwrap_or_default())?;
                let Some(target_entry) = by_path.get(&target).copied() else {
                    return Err(format!("archive link parent is not present: {prefix}"));
                };
                if target_entry.kind != ArchiveKind::Directory {
                    return Err(format!("archive link parent is not a directory: {prefix}"));
                }
            }
        }
    }
    Ok(())
}

async fn run(
    command: &[String],
    what: &str,
    signal: &AbortSignal,
    timeout_ms: u64,
) -> Result<ExecResult, String> {
    if signal.aborted() {
        return Err("stopped".into());
    }
    let result = exec(
        command,
        &ExecOptions {
            timeout_ms: Some(timeout_ms),
            signal: Some(signal.clone()),
            ..Default::default()
        },
    )
    .await;
    if signal.aborted() {
        return Err("stopped".into());
    }
    if result.code != 0 {
        let detail = result.stderr.trim();
        return Err(if detail.is_empty() {
            format!("{what} failed: {}", result.code)
        } else {
            format!("{what} failed: {detail}")
        });
    }
    Ok(result)
}

fn safe_archive_name(name: &str) -> bool {
    let path = Path::new(name.trim_end_matches('/'));
    !path.is_absolute()
        && path.components().all(|component| {
            !matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
}

fn inside(root: &Path, path: &Path) -> bool {
    path == root || path.strip_prefix(root).is_ok()
}

async fn staging_dir(root: &Path) -> Result<PathBuf, String> {
    let path = root.join(format!(
        ".canopy-unpack-{}-{}",
        std::process::id(),
        &crate::js::random_uuid()[..8]
    ));
    fs::create_dir(&path)
        .await
        .map_err(|e| format!("could not make unpack staging directory: {e}"))?;
    Ok(path)
}

async fn validate_tree(root: &Path) -> Result<(), String> {
    let canonical_root = fs::canonicalize(root)
        .await
        .map_err(|e| format!("could not inspect unpacked files: {e}"))?;
    let mut pending = vec![canonical_root.clone()];
    let mut seen = HashSet::new();
    while let Some(dir) = pending.pop() {
        if !seen.insert(dir.clone()) {
            continue;
        }
        let mut entries = fs::read_dir(&dir)
            .await
            .map_err(|e| format!("could not inspect unpacked files: {e}"))?;
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(|e| format!("could not inspect unpacked files: {e}"))?
        {
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path)
                .await
                .map_err(|e| format!("could not inspect unpacked files: {e}"))?;
            if metadata.file_type().is_symlink() {
                let target = fs::canonicalize(&path)
                    .await
                    .map_err(|e| format!("unpacked symlink is broken: {} ({e})", path.display()))?;
                if !inside(&canonical_root, &target) {
                    return Err(format!(
                        "unpacked symlink escapes the staging directory: {}",
                        path.display()
                    ));
                }
                if fs::metadata(&target)
                    .await
                    .map_err(|e| format!("could not inspect unpacked symlink: {e}"))?
                    .is_dir()
                {
                    pending.push(target);
                }
            } else if metadata.file_type().is_dir() {
                pending.push(path);
            }
        }
    }
    Ok(())
}

async fn flatten_one(dir: &Path) -> Result<(), String> {
    let mut entries = Vec::new();
    let mut reader = fs::read_dir(dir)
        .await
        .map_err(|e| format!("could not read unpacked files: {e}"))?;
    while let Some(entry) = reader
        .next_entry()
        .await
        .map_err(|e| format!("could not read unpacked files: {e}"))?
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with('.') {
            entries.push((name, entry.path()));
        }
    }
    if entries.len() != 1 {
        return Ok(());
    }
    let (name, only) = entries.pop().unwrap();
    let metadata = fs::symlink_metadata(&only)
        .await
        .map_err(|e| format!("could not inspect unpacked files: {e}"))?;
    if metadata.file_type().is_symlink()
        || !metadata.file_type().is_dir()
        || name.to_ascii_lowercase().ends_with(".app")
    {
        return Ok(());
    }
    let mut children = fs::read_dir(&only)
        .await
        .map_err(|e| format!("could not read unpacked files: {e}"))?;
    while let Some(child) = children
        .next_entry()
        .await
        .map_err(|e| format!("could not read unpacked files: {e}"))?
    {
        let destination = dir.join(child.file_name());
        if fs::symlink_metadata(&destination).await.is_ok() {
            return Err(format!(
                "unpacked archive has duplicate entry: {}",
                destination.display()
            ));
        }
        fs::rename(child.path(), &destination)
            .await
            .map_err(|e| format!("could not flatten unpacked folder: {e}"))?;
    }
    remove_path(&only).await
}

async fn finish(dir: &Path, asset: &str) -> Result<Option<LaunchTarget>, String> {
    let mut entries = Vec::new();
    let mut reader = fs::read_dir(dir)
        .await
        .map_err(|e| format!("could not read unpacked files: {e}"))?;
    while let Some(entry) = reader
        .next_entry()
        .await
        .map_err(|e| format!("could not read unpacked files: {e}"))?
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || name.ends_with(".part") {
            continue;
        }
        let metadata = fs::symlink_metadata(entry.path())
            .await
            .map_err(|e| format!("could not inspect unpacked files: {e}"))?;
        if !metadata.file_type().is_dir() || name.to_ascii_lowercase().ends_with(".app") {
            entries.push(name);
        }
    }
    let target = launch_target(&entries, asset);
    if let Some(target) = target
        .as_ref()
        .filter(|target| target.kind == LaunchTargetKind::Bin)
    {
        make_executable(&dir.join(&target.name)).await?;
    }
    Ok(target)
}

#[cfg(unix)]
async fn make_executable(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let metadata = fs::metadata(path)
        .await
        .map_err(|e| format!("could not inspect launch target: {e}"))?;
    if !metadata.is_file() {
        return Ok(());
    }
    let mut permissions = metadata.permissions();
    permissions.set_mode(permissions.mode() | 0o755);
    fs::set_permissions(path, permissions)
        .await
        .map_err(|e| format!("could not make launch target executable: {e}"))
}

#[cfg(not(unix))]
async fn make_executable(_path: &Path) -> Result<(), String> {
    Ok(())
}

async fn commit(
    stage: &Path,
    root: &Path,
    asset: &str,
    signal: &AbortSignal,
) -> Result<(), String> {
    let mut names = Vec::new();
    let mut reader = fs::read_dir(stage)
        .await
        .map_err(|e| format!("could not read unpacked files: {e}"))?;
    while let Some(entry) = reader
        .next_entry()
        .await
        .map_err(|e| format!("could not read unpacked files: {e}"))?
    {
        names.push(entry.file_name());
    }
    names.sort();
    remove_path(&root.join(asset)).await?;
    let mut moved: Vec<PathBuf> = Vec::new();
    for name in names {
        if signal.aborted() {
            for path in moved {
                remove_path(&path).await.ok();
            }
            return Err("stopped".into());
        }
        let source = stage.join(&name);
        let destination = root.join(&name);
        if fs::symlink_metadata(&destination).await.is_ok() {
            for path in moved {
                remove_path(&path).await.ok();
            }
            return Err(format!(
                "unpacked archive would overwrite {}",
                destination.display()
            ));
        }
        if let Err(error) = fs::rename(&source, &destination).await {
            for path in moved {
                remove_path(&path).await.ok();
            }
            return Err(format!("could not finish unpacking: {error}"));
        }
        moved.push(destination);
    }
    Ok(())
}

async fn remove_path(path: &Path) -> Result<(), String> {
    let metadata = match fs::symlink_metadata(path).await {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("could not inspect {}: {error}", path.display())),
    };
    if metadata.file_type().is_dir() && !metadata.file_type().is_symlink() {
        fs::remove_dir_all(path)
            .await
            .map_err(|e| format!("could not remove {}: {e}", path.display()))
    } else {
        fs::remove_file(path)
            .await
            .map_err(|e| format!("could not remove {}: {e}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::AbortController;
    use std::cell::RefCell;
    use std::fs::{self, File};
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::TempDir;

    fn signal() -> (AbortController, AbortSignal) {
        let controller = AbortController::new();
        let signal = controller.signal();
        (controller, signal)
    }

    fn root() -> TempDir {
        tempfile::tempdir().unwrap()
    }

    fn write_file(path: &Path, text: &str) {
        let mut file = File::create(path).unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }

    fn app(root: &Path) {
        fs::create_dir_all(root.join("Stub.app/Contents/MacOS")).unwrap();
        fs::create_dir_all(root.join("Stub.app/Contents/Resources")).unwrap();
        write_file(&root.join("Stub.app/Contents/Info.plist"), "<plist/>\n");
        write_file(
            &root.join("Stub.app/Contents/MacOS/Stub"),
            "#!/bin/sh\necho stub\n",
        );
        let mut permissions = fs::metadata(root.join("Stub.app/Contents/MacOS/Stub"))
            .unwrap()
            .permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(root.join("Stub.app/Contents/MacOS/Stub"), permissions).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            "../MacOS/Stub",
            root.join("Stub.app/Contents/Resources/StubLink"),
        )
        .unwrap();
    }

    async fn command(command: &[String], cwd: Option<&Path>) -> ExecResult {
        exec(
            command,
            &ExecOptions {
                cwd: cwd.map(|path| path.to_string_lossy().into_owned()),
                timeout_ms: Some(60_000),
                ..Default::default()
            },
        )
        .await
    }

    #[tokio::test]
    async fn tar_lifts_one_folder_and_makes_the_binary_executable() {
        let scratch = root();
        let source = scratch.path().join("source/tool-1.0");
        fs::create_dir_all(&source).unwrap();
        write_file(&source.join("tool"), "#!/bin/sh\necho tool\n");
        write_file(&source.join("LICENSE"), "mit\n");
        let dir = scratch.path().join("tar-dir");
        fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("tool-1.0-linux-x64.tar.gz");
        let made = command(
            &[
                "tar".into(),
                "-czf".into(),
                archive.to_string_lossy().into_owned(),
                "-C".into(),
                scratch.path().join("source").to_string_lossy().into_owned(),
                "tool-1.0".into(),
            ],
            None,
        )
        .await;
        assert_eq!(made.code, 0, "{}", made.stderr);
        let (_controller, signal) = signal();
        let target = unpack(
            dir.to_str().unwrap(),
            "tool-1.0-linux-x64.tar.gz",
            |_| {},
            &signal,
        )
        .await
        .unwrap();
        assert_eq!(
            target,
            Some(LaunchTarget {
                kind: LaunchTargetKind::Bin,
                name: "tool".into()
            })
        );
        assert!(dir.join("tool").is_file());
        assert!(dir.join("LICENSE").is_file());
        assert_eq!(
            fs::metadata(dir.join("tool")).unwrap().permissions().mode() & 0o111,
            0o111
        );
        assert!(!archive.exists());
    }

    #[tokio::test]
    async fn zip_lifts_an_app_and_drops_finder_metadata_when_zip_exists() {
        let scratch = root();
        let source = scratch.path().join("zip-source");
        fs::create_dir_all(source.join("__MACOSX")).unwrap();
        app(&source);
        write_file(&source.join("__MACOSX/._Stub.app"), "x");
        let dir = scratch.path().join("zip-dir");
        fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("Stub-1.0-macos.zip");
        let made = if cfg!(target_os = "macos") {
            command(
                &[
                    "ditto".into(),
                    "-c".into(),
                    "-k".into(),
                    source.to_string_lossy().into_owned(),
                    archive.to_string_lossy().into_owned(),
                ],
                None,
            )
            .await
        } else {
            command(
                &[
                    "zip".into(),
                    "-q".into(),
                    "-y".into(),
                    "-r".into(),
                    archive.to_string_lossy().into_owned(),
                    "Stub.app".into(),
                    "__MACOSX".into(),
                ],
                Some(&source),
            )
            .await
        };
        if made.code != 0 {
            // Some minimal CI images do not ship zip. The tar and raw tests
            // still exercise the implementation there.
            return;
        }
        let (_controller, signal) = signal();
        let target = unpack(dir.to_str().unwrap(), "Stub-1.0-macos.zip", |_| {}, &signal)
            .await
            .unwrap();
        assert_eq!(
            target,
            Some(LaunchTarget {
                kind: LaunchTargetKind::App,
                name: "Stub.app".into()
            })
        );
        assert!(dir.join("Stub.app/Contents/MacOS/Stub").is_file());
        #[cfg(unix)]
        assert_eq!(
            fs::read_link(dir.join("Stub.app/Contents/Resources/StubLink")).unwrap(),
            PathBuf::from("../MacOS/Stub")
        );
        assert!(!dir.join("__MACOSX").exists());
        assert!(!archive.exists());
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn dmg_copies_the_app_out_for_raw_and_compressed_images() {
        let scratch = root();
        for raw in [false, true] {
            let dir = scratch
                .path()
                .join(if raw { "dmg-raw" } else { "dmg-udzo" });
            fs::create_dir_all(&dir).unwrap();
            let source = dir.join("source");
            fs::create_dir_all(&source).unwrap();
            app(&source);
            write_file(&source.join("README.txt"), "drag to Applications\n");
            let hybrid = dir.join(if raw { "Stub.dmg" } else { "Stub-hybrid.dmg" });
            let made = command(
                &[
                    "hdiutil".into(),
                    "makehybrid".into(),
                    "-quiet".into(),
                    "-hfs".into(),
                    "-hfs-volume-name".into(),
                    "Stub".into(),
                    "-o".into(),
                    hybrid.to_string_lossy().into_owned(),
                    source.to_string_lossy().into_owned(),
                ],
                None,
            )
            .await;
            assert_eq!(made.code, 0, "{}", made.stderr);
            if !raw {
                let converted = command(
                    &[
                        "hdiutil".into(),
                        "convert".into(),
                        "-quiet".into(),
                        hybrid.to_string_lossy().into_owned(),
                        "-format".into(),
                        "UDZO".into(),
                        "-o".into(),
                        dir.join("Stub.dmg").to_string_lossy().into_owned(),
                    ],
                    None,
                )
                .await;
                assert_eq!(converted.code, 0, "{}", converted.stderr);
                fs::remove_file(&hybrid).unwrap();
            }
            fs::remove_dir_all(&source).unwrap();
            let (_controller, signal) = signal();
            let said = RefCell::new(Vec::new());
            let target = unpack(
                dir.to_str().unwrap(),
                "Stub.dmg",
                |line| said.borrow_mut().push(line.to_string()),
                &signal,
            )
            .await
            .unwrap();
            assert_eq!(
                target,
                Some(LaunchTarget {
                    kind: LaunchTargetKind::App,
                    name: "Stub.app".into()
                })
            );
            assert!(dir.join("Stub.app/Contents/MacOS/Stub").is_file());
            assert!(!dir.join("Stub.dmg").exists());
            let said = said.into_inner();
            assert!(said.iter().any(|line| line == "mounting the disk image"));
            assert!(said.iter().any(|line| line == "copying Stub.app"));
        }
    }

    #[tokio::test]
    async fn raw_binary_is_kept_and_package_is_left_for_open() {
        let scratch = root();
        let bin_dir = scratch.path().join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        write_file(&bin_dir.join("tool-macos-arm64"), "#!/bin/sh\necho tool\n");
        let (_controller, signal) = signal();
        let target = unpack(
            bin_dir.to_str().unwrap(),
            "tool-macos-arm64",
            |_| {},
            &signal,
        )
        .await
        .unwrap();
        assert_eq!(
            target,
            Some(LaunchTarget {
                kind: LaunchTargetKind::Bin,
                name: "tool-macos-arm64".into()
            })
        );
        assert!(bin_dir.join("tool-macos-arm64").exists());
        assert_eq!(
            fs::metadata(bin_dir.join("tool-macos-arm64"))
                .unwrap()
                .permissions()
                .mode()
                & 0o111,
            0o111
        );

        let pkg_dir = scratch.path().join("pkg");
        fs::create_dir_all(&pkg_dir).unwrap();
        write_file(&pkg_dir.join("Tool.pkg"), "not really\n");
        let target = unpack(pkg_dir.to_str().unwrap(), "Tool.pkg", |_| {}, &signal)
            .await
            .unwrap();
        assert_eq!(
            target,
            Some(LaunchTarget {
                kind: LaunchTargetKind::Open,
                name: "Tool.pkg".into()
            })
        );
    }

    #[tokio::test]
    async fn cancellation_leaves_no_unpack_staging_directory() {
        let scratch = root();
        write_file(&scratch.path().join("tool.tar"), "not an archive");
        let (controller, signal) = signal();
        controller.abort();
        let error = unpack(
            scratch.path().to_str().unwrap(),
            "tool.tar",
            |_| {},
            &signal,
        )
        .await
        .unwrap_err();
        assert_eq!(error, "stopped");
        assert!(fs::read_dir(scratch.path()).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".canopy-unpack-")
        }));
    }

    #[test]
    fn archive_paths_and_symlink_flattening_stay_inside() {
        assert!(!safe_archive_name("../outside"));
        assert!(!safe_archive_name("/outside"));
        assert!(!safe_archive_name("one/../../outside"));
        assert!(safe_archive_name("./one/two"));
        assert!(safe_archive_name("one/two/"));
        assert_eq!(
            link_path("Frameworks/Foo", "../Versions/Foo").unwrap(),
            "Versions/Foo"
        );
        assert!(
            validate_archive_entries(&[
                ArchiveEntry {
                    name: "Frameworks".into(),
                    kind: ArchiveKind::Directory,
                    link: None,
                },
                ArchiveEntry {
                    name: "Frameworks/Foo".into(),
                    kind: ArchiveKind::Symlink,
                    link: Some("../Versions/Foo".into()),
                },
                ArchiveEntry {
                    name: "Versions/Foo".into(),
                    kind: ArchiveKind::File,
                    link: None,
                },
            ])
            .is_ok()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn flatten_does_not_follow_a_top_level_symlink() {
        use std::os::unix::fs::symlink;
        let scratch = root();
        let outside = root();
        write_file(&outside.path().join("tool"), "outside\n");
        symlink(outside.path(), scratch.path().join("tool-1.0")).unwrap();
        flatten_one(scratch.path()).await.unwrap();
        assert!(scratch.path().join("tool-1.0").is_symlink());
        assert!(!scratch.path().join("tool").exists());
        assert_eq!(
            fs::read_to_string(outside.path().join("tool")).unwrap(),
            "outside\n"
        );
    }
}
