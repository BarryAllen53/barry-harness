pub mod classifier;
pub mod matrix;
pub mod router;
pub mod segment;
pub mod state;
pub mod step;

pub use classifier::{TaskKind, classify};
pub use matrix::{MATRIX, MatrixRow, Routing, route};
pub use router::{MAX_SEGMENT_CHARS, decide_segment};
pub use segment::segment;
pub use state::{
    Artifacts, Phase, PhaseState, advance, approve_phase, current_phase, detect_artifacts,
    gsd_project, load_state, open_phase, record_test_result, save_state,
};
pub use step::{AgentRole, Collection, Step};
