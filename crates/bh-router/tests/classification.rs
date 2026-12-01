use bh_router::{TaskKind, classify};

#[test]
fn a_build_failure_question_uses_the_debug_flow() {
    assert_eq!(
        classify("why does the build fail"),
        Some(TaskKind::QuickFix)
    );
}
