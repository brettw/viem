//! A regional splice that cannot place its candidate declines to broader
//! strategies instead of ending preparation.
use crate::support::{assert_exact_undo_redo, Editor};
use viem_core::document::{
    trace_candidate_strategies, CandidateOutcome, CandidateStrategy, Format,
};

#[test]
fn line_local_splice_decline_falls_back_to_broader_strategies() {
    // Typing after a folded line ending in inline code first tries a source
    // spelling whose regional parse adds a block, which the splice declines.
    let source = "`a\nb`";
    let mut editor = Editor::open(source, Format::Markdown);
    editor.type_keys("i");
    editor.place(2);
    let ((), trace) = trace_candidate_strategies(|| editor.type_keys(">"));

    let declined = trace
        .iter()
        .position(|event| {
            event.strategy == CandidateStrategy::LineLocal
                && event.outcome == CandidateOutcome::Declined("the region's block count changed")
        })
        .unwrap_or_else(|| panic!("no line-local splice decline: {trace:?}"));
    assert_eq!(
        trace.get(declined + 1).map(|event| event.strategy),
        Some(CandidateStrategy::ListParagraph),
        "preparation continued with a broader strategy: {trace:?}"
    );
    assert!(
        trace
            .iter()
            .all(|event| event.outcome != CandidateOutcome::ShadowMismatch),
        "{trace:?}"
    );
    assert_eq!(editor.document().text(), "a >b");
    assert_eq!(editor.source(), "`a >b`");
    assert_exact_undo_redo(
        &mut editor,
        source,
        "`a >b`",
        "typed after a folded code ending",
    );
}
