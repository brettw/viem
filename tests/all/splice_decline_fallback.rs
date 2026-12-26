//! A regional splice that cannot place its candidate declines to broader
//! strategies instead of ending preparation.
use crate::support::{assert_exact_undo_redo, Editor};
use viem_core::document::{
    trace_candidate_strategies, CandidateEvent, CandidateOutcome, CandidateStrategy, Document,
    DocumentError, Encoding, Format, ModelRequest,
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

#[test]
fn line_local_text_mismatch_declines_and_rejections_carry_their_error() {
    // Typing the second underscore of `a_b_` first tries a spelling whose
    // local reparse no longer matches the requested text. Line-local declines
    // it, and the broader strategy that covers the edit rejects that spelling
    // as unverifiable before the caller retries another one.
    let mut editor = Editor::open("see  here", Format::Markdown);
    editor.place(4);
    editor.type_keys("i");
    editor.type_keys("a_b");
    let ((), trace) = trace_candidate_strategies(|| editor.type_keys("_"));

    let declined = trace
        .iter()
        .position(|event| {
            event.strategy == CandidateStrategy::LineLocal
                && event.outcome
                    == CandidateOutcome::Declined(
                        "the regional text length differs from the target",
                    )
        })
        .unwrap_or_else(|| panic!("no line-local text decline: {trace:?}"));
    let rejected = trace[declined + 1..]
        .iter()
        .find(|event| matches!(event.outcome, CandidateOutcome::Rejected(_)))
        .unwrap_or_else(|| panic!("no broader rejection: {trace:?}"));
    assert_eq!(
        rejected.strategy,
        CandidateStrategy::IndependentParagraph,
        "{trace:?}"
    );
    assert_eq!(
        rejected.outcome,
        CandidateOutcome::Rejected(DocumentError::VerificationFailed.into())
    );
    assert!(
        trace
            .iter()
            .all(|event| event.outcome != CandidateOutcome::ShadowMismatch),
        "{trace:?}"
    );
    assert_eq!(editor.document().text(), "see a_b_ here");
}

#[test]
fn paragraph_rows_that_miss_the_edited_source_decline_to_complete_reprojection() {
    // Removing a quoted fence deletes its delimiter rows, so the paragraph's
    // new rows no longer cover the edited source.
    let source = "> ```\n> code\n> ```";
    let mut document =
        Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
    let style = document.projection().style_sheet().base_paragraph.clone();
    let request = ModelRequest::SetParagraphStyle {
        document: document.id(),
        revision: document.revision(),
        range: 0..4,
        style,
    };
    let (prepared, trace) = trace_candidate_strategies(|| document.prepare_model_request(request));

    let declined = trace
        .iter()
        .position(|event| {
            event.strategy == CandidateStrategy::IndependentParagraph
                && event.outcome
                    == CandidateOutcome::Declined(
                        "the paragraph's source rows do not cover the edited source",
                    )
        })
        .unwrap_or_else(|| panic!("no paragraph row decline: {trace:?}"));
    assert_eq!(
        trace.get(declined + 1),
        Some(&CandidateEvent {
            strategy: CandidateStrategy::Complete,
            outcome: CandidateOutcome::Verified,
        }),
        "{trace:?}"
    );
    document
        .commit_model_transaction(prepared.unwrap())
        .unwrap();
    assert_eq!(document.source_bytes(), b"> code");
    assert!(document.undo());
    assert_eq!(document.source_bytes(), source.as_bytes());
}
