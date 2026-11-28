//! What never reaches a run's transcript (`src/core/redact.ts`). STUB: the
//! runlog port replaces this file.

/// `Secret`: a value to take out, under the name it is redacted as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Secret {
    pub name: String,
    pub value: String,
}

/// `redactLine(line, secrets)`: the line with each secret, and every canopy
/// token, replaced by `<redacted:NAME>`, and how many were taken out.
pub fn redact_line(line: &str, _secrets: &[Secret]) -> (String, usize) {
    (line.to_string(), 0)
}
