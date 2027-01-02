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
    project, project_band, splice_line_local_projection, ProjectionScan, SpliceError,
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
mod markdown_text_tests {
    use super::*;
    use crate::document::{
        measure_document_work, Encoding, StyleNamespace, FORMATTED_TEXT_BUFFER_BYTES,
    };

    fn markdown(prefix: &str) -> Document {
        let source = format!("{prefix}\n\n{}", "x".repeat(FORMATTED_TEXT_BUFFER_BYTES));
        Document::from_bytes(source.into_bytes(), Encoding::Utf8, Format::Markdown).unwrap()
    }

    #[test]
    fn markdown_serialization_reuses_one_transient_scan_across_blocks() {
        let body = "x".repeat(FORMATTED_TEXT_BUFFER_BYTES);
        for prefix in ["", "> "] {
            let source = format!("{prefix}**first**\n{prefix}\n{prefix}{body}é\n{prefix}\n{prefix}last");
            let doc = Document::from_bytes(source.into_bytes(), Encoding::Utf8, Format::Markdown)
                .unwrap();
            let (saved, work) = measure_document_work(|| {
                crate::document::markdown_serialization::markdown_document(doc.projection())
            });
            assert!(saved.contains("**first**"));
            assert!(saved.contains(&format!("{body}é")));
            assert!(saved.contains("last"));
            assert!(work.whole_text_copied_bytes() <= doc.text_len());
            let fresh = Document::from_bytes(saved.into_bytes(), Encoding::Utf8, Format::Markdown)
                .unwrap();
            assert!(doc.projection().text_tree().content_eq(fresh.projection().text_tree()));
        }
    }

    #[test]
    fn full_reprojection_copies_each_fragmented_projection_at_most_once() {
        let body = "a".repeat(FORMATTED_TEXT_BUFFER_BYTES + 1);
        let source = format!("**{body}**");
        let mut doc =
            Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown)
                .unwrap();
        let (result, work) = measure_document_work(|| doc.set_view_format(Format::Code));
        result.unwrap();
        assert_eq!(doc.owned_text(), source);
        assert!(
            work.whole_text_copied_bytes() <= body.len() + source.len(),
            "{work:?}"
        );
    }

    #[test]
    fn reprojection_diff_keeps_equal_length_revisions_distinct() {
        let mut doc = Document::new("ab");
        let original = doc.projection().clone();
        doc.replace(0..1, "z").unwrap();
        let before = original.scan_text();
        let after = doc.projection().scan_text();
        assert_eq!(
            source_backed_edits_from_scans(&before, &after, &[]),
            [TextEdit::new(0..1, "z")]
        );
    }

    #[test]
    fn cross_cell_reprojection_reuses_the_table_scans_and_keeps_the_separator() {
        let large = "x".repeat(FORMATTED_TEXT_BUFFER_BYTES);
        let source = format!("| A | B |\n| - | - |\n| {large}é | 🙂 |");
        let mut doc =
            Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
        let start = source.find('é').unwrap();
        let patch = SourcePatch::primary(start..start + "é | 🙂".len(), "ø | 🙃".as_bytes().to_vec());
        let cells = &doc.projection().tables()[0].rows[1].cells;
        let first = cells[0].range.end;
        let second = cells[1].range.start;
        let (prepared, work) = measure_document_work(|| {
            let patches = [patch];
            let source = apply_source_patches(&doc.state().source, &patches).unwrap();
            doc.prepare_table_local_reprojection(&source, &patches)
                .unwrap()
                .verified()
                .expect("same-shape pipe table can be proven regionally")
        });
        assert!(
            work.whole_text_copied_bytes() <= 2 * doc.text_len(),
            "{work:?}"
        );
        assert_eq!(
            prepared.summary().formatted_splices(),
            &[
                Splice::new(first - "é".len()..first, "ø".len()).unwrap(),
                Splice::new(second..second + "🙂".len(), "🙃".len()).unwrap(),
            ]
        );
        doc.commit_model_transaction(prepared).unwrap();
        let expected = source.replace("é | 🙂", "ø | 🙃");
        assert_eq!(doc.source_bytes(), expected.as_bytes());
        let reopened =
            Document::from_bytes(doc.source_bytes(), Encoding::Utf8, Format::Markdown).unwrap();
        assert!(doc
            .projection()
            .text_tree()
            .content_eq(reopened.projection().text_tree()));
        assert!(doc.undo());
        assert_eq!(doc.source_bytes(), source.as_bytes());
        assert!(doc.redo());
        assert_eq!(doc.source_bytes(), expected.as_bytes());
    }

    #[test]
    fn assigning_code_across_a_leaf_boundary_keeps_text_tree_backed() {
        let prefix = "a".repeat(crate::document::FORMATTED_TEXT_LEAF_BYTES - "é".len());
        let mut doc = markdown(&format!("{prefix}`é`🙂"));
        let original = doc.source_bytes();
        let start = prefix.len() + "é".len();
        let (_, work) = measure_document_work(|| {
            doc.apply_model_request(ModelRequest::AssignNamedStyle {
                document: doc.id(),
                revision: doc.revision(),
                range: start..start + "🙂".len(),
                namespace: StyleNamespace::Character,
                style: "Code".into(),
            })
            .unwrap();
        });
        let after = doc.source_bytes();
        assert!(after.starts_with(format!("{prefix}`é🙂`\n\n").as_bytes()));
        assert!(doc.undo());
        assert_eq!(doc.source_bytes(), original);
        assert!(doc.redo());
        assert_eq!(doc.source_bytes(), after);
        assert_eq!(work.whole_text_copied_bytes(), 0);
    }

    #[test]
    fn styling_part_of_inline_code_keeps_text_tree_backed() {
        let mut doc = markdown("`é🙂z`");
        let (_, work) = measure_document_work(|| {
            let prepared = doc
                .prepare_typing_markdown_style(2..6, SemanticInlineStyle::Strong, true)
                .unwrap();
            doc.commit_model_transaction(prepared).unwrap();
        });
        assert!(doc
            .source_bytes()
            .starts_with("`é`**`🙂`**`z`\n\n".as_bytes()));
        assert_eq!(work.whole_text_copied_bytes(), 0);
    }

    #[test]
    fn editing_a_reference_definition_keeps_text_tree_backed() {
        let mut doc = markdown("[ref]: /old\n\n[label][ref]");
        let work = crate::document::WorkMeasurement::start();
        doc.replace(8..11, "new").unwrap();
        assert!(doc
            .source_bytes()
            .starts_with(b"[ref]: /new\n\n[label][ref]\n\n"));
        work.assert_no_text_flattening();
    }

    #[test]
    fn reference_spelling_matches_flat_text_across_leaf_edges() {
        let edge = crate::document::FORMATTED_TEXT_LEAF_BYTES;
        for (prefix, tail) in [
            (" ".repeat(edge), "\u{2003}[r]: /path"),
            (" ".repeat(edge - 3), "[r]: /path"),
            (" ".repeat(edge - 3), "[r] : /path"),
            (" ".repeat(edge), "label]: /path"),
        ] {
            let text = format!("{prefix}{tail}");
            let doc = Document::new(text.clone());
            for end in [edge, text.len()] {
                let body = &text[..end];
                assert_eq!(
                    doc.looks_like_reference_definition(&(0..end)).unwrap(),
                    body.trim_start().starts_with('[') && body.contains("]:")
                );
            }
        }
    }

    #[test]
    fn reference_batch_inspection_is_bounded_by_the_definition_prefix() {
        let leaf = crate::document::FORMATTED_TEXT_LEAF_BYTES;
        for leaves in [3, 30] {
            for (count, remove) in [(2, 1), (64, 1), (64, 0)] {
                let source = format!("[r]: /{}\n\n[short][r]", "a".repeat(leaf * leaves));
                let mut expected = source.as_bytes().to_vec();
                let mut doc =
                    Document::from_bytes(expected.clone(), Encoding::Utf8, Format::Markdown).unwrap();
                let height = doc.projection().text_tree().height() as usize;
                let edits = (0..count)
                    .map(|i| {
                        let at = 7 + 3 * i;
                        let output_at = at + i * (1 - remove);
                        expected.splice(output_at..output_at + remove, *b"b");
                        TextEdit::new(at..at + remove, "b")
                    })
                    .collect();
                let (_, work) = measure_document_work(|| doc.apply_edits(edits).unwrap());
                assert_eq!(doc.source_bytes(), expected);
                // Paragraph boundaries and space repair each check the first leaf once.
                assert!(
                    (1..=2 * leaf).contains(&work.markdown_reference_scan_bytes),
                    "{work:?}"
                );
                // Only local text should be copied per edit. Borrowed reads
                // also inspect the definition prefix and a boundary leaf.
                assert_eq!(work.whole_text_copied_bytes(), 0);
                assert!(work.formatted_partial_range_copied_bytes <= 32 * count, "{work:?}");
                assert!(work.formatted_range_bytes_visited <= 3 * leaf + 32 * count, "{work:?}");
                // Allow a fixed number of logarithmic walks per edit, including
                // scalar and grapheme validation of both endpoints.
                let paths = (count + 1) * height;
                assert!(work.formatted_range_nodes_visited <= 64 * paths, "{work:?}");
                assert!(work.formatted_lookup_nodes_visited <= 192 * paths, "{work:?}");
                // Resolving references can reparse the document. Allow one
                // regional pass over the definition plus small patch fragments.
                let regional = source.len() + 16 * count;
                assert!(work.source_range_materialized_bytes <= regional, "{work:?}");
                assert!(work.source_region_decoded_bytes <= regional, "{work:?}");
                assert!(work.source_decoded_bytes <= 8 * source.len(), "{work:?}");
                assert!(doc.undo());
                assert_eq!(doc.source_bytes(), source.as_bytes());
                assert!(doc.redo());
                assert_eq!(doc.source_bytes(), expected);
            }
        }
    }

    #[test]
    fn checking_an_empty_quote_keeps_text_tree_backed() {
        for (body, empty) in [("\u{2003}", true), ("\u{2003}é", false)] {
            let doc = markdown(&format!("> {body}"));
            let (request, work) =
                measure_document_work(|| doc.paragraph_boundary_reset_request(0, true).unwrap());
            assert_eq!(request.is_some(), empty);
            assert_eq!(work.whole_text_copied_bytes(), 0);
        }
    }
}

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
        assert_eq!(document.owned_text(), "X__word__");

        document.begin_edit_group();
        let prepared = document.prepare_model_request(request(&document)).unwrap();
        document.end_edit_group();
        let prepared = document
            .rebind_prepared_after_group_close(prepared)
            .unwrap();
        document.commit_model_transaction(prepared).unwrap();
        // Intraword underscores are literal in GFM.
        assert_eq!(document.owned_text(), "X__word__");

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
