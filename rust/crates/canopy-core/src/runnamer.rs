//! The model's half of a run's name (FR-073, `src/core/runnamer.ts`). STUB:
//! the helpers port replaces this file and keeps these names.

/// `NamerOpts`: stand-ins for exec and `Bun.which` in tests.
#[derive(Default)]
pub struct NamerOpts {
    pub timeout_ms: Option<u64>,
}

/// `makeNamer`: `modelName` behind a short queue.
pub struct Namer {}

impl Namer {
    pub fn new(_o: NamerOpts) -> Namer {
        Namer {}
    }

    /// A name for a run's first message, or None.
    pub async fn name(&self, _text: String) -> Option<String> {
        None
    }
}
