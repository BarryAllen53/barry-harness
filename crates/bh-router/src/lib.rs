pub mod classifier;
pub mod feedback;
pub mod matrix;
pub mod router;
pub mod segment;
pub mod state;
pub mod step;

pub use classifier::{TaskKind, classify};
pub use feedback::{
    Draft, FeedbackError, FeedbackStore, LearningRecord, RecordKind, RecordStatus, RunSummary,
    guidance,
};
pub use matrix::{MATRIX, MatrixRow, Routing, route};
pub use router::{MAX_SEGMENT_CHARS, decide_segment};
pub use segment::segment;
pub use state::{
    Artifacts, Phase, PhaseState, advance, approve_phase, current_phase, detect_artifacts,
    gsd_project, load_state, open_phase, record_test_result, save_state, verified,
};
pub use step::{AgentRole, Collection, Step, ToolAccess};
