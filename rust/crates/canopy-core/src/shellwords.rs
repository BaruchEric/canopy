//! Shell words and permission rules (`src/core/shellwords.ts`). STUB: the
//! tool sets the runs need now; the explain port fills in the rest.

/// `EDIT_TOOLS`: the file tools that change a file.
pub const EDIT_TOOLS: [&str; 3] = ["Edit", "Write", "MultiEdit"];

/// `FILE_TOOLS`: every file tool, reading ones included.
pub const FILE_TOOLS: [&str; 8] = [
    "Edit",
    "Write",
    "MultiEdit",
    "Read",
    "NotebookRead",
    "Glob",
    "Grep",
    "LS",
];
