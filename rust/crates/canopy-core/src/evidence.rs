//! A judge's evidence read out of a local repo (`src/core/evidence.ts`).
//! Each path is resolved through symlinks and refused when that lands
//! outside the repo; a file that is not a plain file (a FIFO would block)
//! reads as missing, and a huge one as its head and its end.

use crate::pathx::join;
use crate::verdict::{EVIDENCE_EACH, EvidenceFile};
use std::io::{Read, Seek, SeekFrom};

/// bytes a file may have and still be read whole
const READ_WHOLE: u64 = (EVIDENCE_EACH * 8) as u64;

fn read_one(root: &str, path: &str) -> Option<String> {
    let full = std::fs::canonicalize(join(root, path)).ok()?;
    let full_s = full.to_string_lossy();
    if !full_s.starts_with(&format!("{root}/")) {
        return None;
    }
    let meta = std::fs::metadata(&full).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mut f = std::fs::File::open(&full).ok()?;
    if meta.len() <= READ_WHOLE {
        let mut b = vec![];
        f.read_to_end(&mut b).ok()?;
        return Some(String::from_utf8_lossy(&b).into_owned());
    }
    // a byte cut can land inside a multibyte sequence: the replacement
    // characters at the cut are dropped
    let half = READ_WHOLE / 2;
    let mut head = vec![0u8; half as usize];
    f.read_exact(&mut head).ok()?;
    f.seek(SeekFrom::Start(meta.len() - half)).ok()?;
    let mut tail = vec![];
    f.read_to_end(&mut tail).ok()?;
    let head = String::from_utf8_lossy(&head);
    let tail = String::from_utf8_lossy(&tail);
    Some(format!(
        "{}\n[…]\n{}",
        head.trim_end_matches('\u{fffd}'),
        tail.trim_start_matches('\u{fffd}')
    ))
}

/// `readEvidence()`: each path's text, None where it cannot be read; Err
/// when the repo's own folder cannot be resolved, where the TypeScript
/// rejects.
pub async fn read_evidence(repo_path: &str, paths: &[String]) -> Result<Vec<EvidenceFile>, String> {
    let repo = repo_path.to_string();
    let paths = paths.to_vec();
    tokio::task::spawn_blocking(move || {
        let root = std::fs::canonicalize(&repo)
            .map(|p| p.to_string_lossy().into_owned())
            .map_err(|e| e.to_string())?;
        Ok(paths
            .into_iter()
            .map(|path| EvidenceFile {
                text: read_one(&root, &path),
                path,
            })
            .collect())
    })
    .await
    .map_err(|e| e.to_string())?
}
