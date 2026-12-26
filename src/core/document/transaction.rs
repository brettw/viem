//! Revision-bound document requests and two-phase model transactions.
//!
//! Preparation performs every fallible reverse-projection, encoding, and
//! verification step against immutable document state.  A prepared value owns
//! the candidate state needed for publication.  Commit only rechecks the
//! captured model preconditions and installs that already-verified candidate.

mod clear_content;
mod clipboard_fragment;
mod fragments;
pub use clipboard_fragment::{tabular_table_cells, ClipboardFragment, TableClipboardCell};
mod edit_translation;
mod html_table_break;
mod html_table_edit;
mod html_table_join;
mod input_context;
mod list_indent;
mod list_paragraph_indent;
mod markdown_alerts;
mod markdown_block_styles;
mod markdown_code_exit;
mod markdown_code_language;
mod markdown_code_style;
mod markdown_edit_spelling;
mod markdown_front_matter_edit;
mod markdown_gfm_edit;
mod markdown_html_edit;
mod markdown_indented_edit;
mod markdown_list_edit;
mod markdown_list_structure;
mod markdown_numbering;
mod markdown_paragraph_projection;
mod markdown_paste;
mod markdown_quote_edit;
mod markdown_reference_edit;
mod markdown_reflow_columns;
mod markdown_reflow_transaction;
mod markdown_split;
mod markdown_table_edit;
mod markdown_table_exit;
mod markdown_table_projection;
mod markdown_tasks;
use markdown_edit_spelling::BracketEscapes;
mod comment_style;
mod inline_properties;
mod markdown_autodetect;
mod markdown_reflow;
mod markdown_typing;
mod named_character;
mod paragraph_insertion;
mod paragraph_keys;
mod replacement;
mod strikethrough;
mod structural_style;
pub(crate) use inline_properties::resolved_inline_boolean;
mod addressed_lines;
mod source_transforms;
mod source_typing;
mod typing;
pub use source_transforms::{rot13, PhysicalSourceTransform};
pub(super) mod candidate;
use candidate::{proven, Attempt, CandidateStrategy as Strategy, Regional};
pub use candidate::{
    trace_candidate_strategies, verify_regional_candidates, CandidateEvent, CandidateOutcome,
    CandidateStrategy, ShadowMismatch,
};
pub use fragments::{FragmentEdit, ReplacementFragment};
pub(super) use replacement::PatchComposition;
pub(crate) use replacement::RecordedReplacement;

use super::edit_boundary::InsertionKind;
use super::formatted_text::{FormattedTextSpliceStats, LogicalGraphemeSnapshot};
use super::line_endings::{detect, normalize, normalize_literal};
use super::projection::{
    escape_markdown_insert, escape_markdown_insert_in_encoding, escape_markdown_prose_in_encoding,
    project, project_band, splice_line_local_projection, SpliceError,
};
use super::source_line_index::SourceHardLineSpliceStats;
use super::transfer::{self, HardLineTransfer};
use super::{
    build_state_from_decoded, ranges_overlap, spell_logical_breaks, Association, BlockProperties,
    BoundaryAffinity, CharacterProperties, ConfigurationStyleIntent, DeletionRecovery, Document,
    DocumentError, DocumentId, DocumentState, DocumentStyleAssignment, FileFormat,
    FileFormatOrigin, Format, FormattedDocument, FormattedPayloadEdit, FormattedPayloadEditRequest,
    FormattedTextPayload, FormattedTextTree, HistoryChangeNumber, HistoryError, HistoryLocation,
    HistoryNavigation, HistoryNodeId, HistoryRestoration, HistoryRestorationSnapshot,
    HistorySemanticChangeKind, HistorySourcePatch, HistoryTransactionSummary, MappingOutcome,
    PositionError, PositionMap, Revision, SemanticInlineStyle, SourcePartId, SourcePoint, Splice,
    StyleApplication, StyleDefinitionEdit, StyleError, StyleId, StyleInvalidationEffect,
    StyleProperty, StyleSheet, StyleSheetRevision, StyleSpan, TextEdit, TextRange,
    UnsupportedEditReason,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

mod candidate_builders;
mod commit;
mod format_changes;
mod history_navigation;
mod physical_source;
mod source_patches;
mod styles;
mod text_edits;
mod types;

use candidate_builders::*;
pub(super) use commit::*;
pub(super) use source_patches::*;
use styles::*;
use text_edits::*;
pub use types::*;

#[cfg(test)]
mod scratch_history_tests {
    use super::*;

    #[test]
    fn scratch_planning_shares_live_trees_without_reaccounting_the_document() {
        let source = "plain **bold** tail\n\n".repeat(1_000);
        let document = Document::from_bytes(
            source.as_bytes().to_vec(),
            super::super::Encoding::Utf8,
            Format::Markdown,
        )
        .unwrap();
        let original_history = document.history_status();
        let (mut scratch, work) =
            super::super::measure_document_work(|| document.scratch_document());
        assert_eq!(work.source_full_materialized_bytes, 0, "{work:?}");
        assert_eq!(work.source_decoded_bytes, 0, "{work:?}");
        assert_eq!(scratch.history_status().retained_memory_bytes, 0);
        for _ in 0..8 {
            scratch.insert(1, "X").unwrap();
            assert_eq!(scratch.history_status().node_count, 1);
        }
        assert_eq!(
            scratch.projection().text_tree().slice(0..13).unwrap(),
            "pXXXXXXXXlain"
        );
        assert_eq!(document.source_bytes(), source.as_bytes());
        assert_eq!(document.history_status(), original_history);
    }
}

#[cfg(test)]
mod prepared_group_reuse_tests {
    use super::*;

    fn request(document: &Document) -> ModelRequest {
        ModelRequest::SetViewFormat {
            document: document.id(),
            revision: document.revision(),
            target: Format::Markdown,
        }
    }

    #[test]
    fn closed_group_reuse_is_explicit_and_other_preconditions_remain_strict() {
        let mut document = Document::from_bytes(
            b"__word__".to_vec(),
            super::super::Encoding::Utf8,
            Format::Code,
        )
        .unwrap();
        document.begin_edit_group();
        document.insert(0, "X").unwrap();
        let prepared = document.prepare_model_request(request(&document)).unwrap();
        document.end_edit_group();
        assert!(matches!(
            document.commit_model_transaction(prepared),
            Err(ModelTransactionError::StaleDocumentState)
        ));
        assert_eq!(document.text(), "X__word__");

        document.begin_edit_group();
        let prepared = document.prepare_model_request(request(&document)).unwrap();
        document.end_edit_group();
        let prepared = document
            .rebind_prepared_after_group_close(prepared)
            .unwrap();
        document.commit_model_transaction(prepared).unwrap();
        // Intraword underscores are literal in GFM.
        assert_eq!(document.text(), "X__word__");

        let prepared = document.prepare_model_request(request(&document)).unwrap();
        document.insert(0, "new").unwrap();
        assert!(matches!(
            document.rebind_prepared_after_group_close(prepared),
            Err(ModelTransactionError::StaleRevision { .. })
        ));
        let prepared = document.prepare_model_request(request(&document)).unwrap();
        document.begin_edit_group();
        document.end_edit_group();
        assert!(matches!(
            document.rebind_prepared_after_group_close(prepared),
            Err(ModelTransactionError::StaleDocumentState)
        ));
        document.begin_edit_group();
        let prepared = document.prepare_model_request(request(&document)).unwrap();
        assert!(matches!(
            document.rebind_prepared_after_group_close(prepared),
            Err(ModelTransactionError::StaleDocumentState)
        ));
    }
}

#[cfg(test)]
mod prepared_cursor_tests {
    use super::*;

    #[test]
    fn prepared_cursor_checks_graphemes_and_snapshot_identity() {
        let mut document = Document::new("e");
        let prepared = document
            .prepare_model_request(ModelRequest::ApplyTextEdits {
                document: document.id(),
                revision: document.revision(),
                edits: vec![TextEdit::new(1..1, "\u{301}")],
            })
            .unwrap();
        assert_eq!(
            document.prepared_text_point(&prepared, 1),
            Err(DocumentError::NotGraphemeBoundary(1))
        );
        document.prepared_text_point(&prepared, 3).unwrap();
        document.insert(0, "x").unwrap();
        assert!(matches!(
            document.prepared_text_point(&prepared, 0),
            Err(DocumentError::WrongSnapshot { .. })
        ));
        assert_eq!(
            Document::new("e").prepared_text_point(&prepared, 0),
            Err(DocumentError::WrongDocument)
        );
    }
}

/// Whether an alternative source spelling failed only because its result
/// did not verify, so a caller may try another spelling.
fn spelling_did_not_verify(error: &ModelTransactionError) -> bool {
    matches!(
        error,
        ModelTransactionError::Document(DocumentError::VerificationFailed)
    )
}

/// Whether a paste formulation failed because its payload cannot reproject
/// or its styles were not reproduced, so a caller may try another one.
fn paste_formulation_rejected(error: &ModelTransactionError) -> bool {
    matches!(
        error,
        ModelTransactionError::Document(
            DocumentError::FormattedPayloadCannotReproject | DocumentError::UnsupportedFormatting
        )
    )
}
