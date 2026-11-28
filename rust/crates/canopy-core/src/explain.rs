//! What a shell line does (`src/core/explain.ts`). STUB: only the shape of
//! `writtenPaths`; the explain port replaces this file.

/// `WrittenPaths`: what a Bash line writes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WrittenPaths {
    /// files the line writes, moves, removes or restores, as paths from
    /// `root`; one outside it is kept absolute
    pub paths: Vec<String>,
    /// folders a command moved or removed whole
    pub dirs: Vec<String>,
    /// the line was opaque or vague, or a later relative path had an
    /// unknown cwd
    pub unknown: bool,
}

/// `writtenPaths(command, root, cwd)`. STUB until the explain port lands:
/// every line reads as unknown.
pub fn written_paths(_command: &str, _root: &str, _cwd: &str) -> WrittenPaths {
    WrittenPaths {
        paths: vec![],
        dirs: vec![],
        unknown: true,
    }
}
