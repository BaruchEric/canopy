//! The stage runner's words the flow engine reads (`src/core/stagewire.ts`,
//! in part): what a stage says while the runner is away, and the name its
//! away error goes by, which a flow matches by name rather than by type.
//! The wire itself (frames, the client and the runner) is not ported yet.

/// `STAGE_AWAY`
pub const STAGE_AWAY: &str = "the stage runner is not answering";

/// `StageAwayError`'s `name`: a start that throws it parks the flow's step
/// until the runner answers again.
pub const STAGE_AWAY_ERROR: &str = "StageAwayError";
