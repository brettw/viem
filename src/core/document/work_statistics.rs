//! Opt-in work accounting across an entire synchronous document operation.
//! Counters include scratch preparation and pre-transaction context queries;
//! unlike candidate projection statistics they do not stop at commit boundaries.
use std::cell::Cell;

/// Aggregate actual work, including repeated work on discarded candidates.
/// Byte counts measure input consumed/copied, not unique source coverage.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DocumentWorkStatistics {
    /// Records and tree nodes inspected by structural list affordances.
    pub list_capability_blocks_visited: usize,
    pub list_capability_nodes_visited: usize,
    pub source_full_materializations: usize,
    pub source_full_materialized_bytes: usize,
    pub source_range_materializations: usize,
    pub source_range_materialized_bytes: usize,
    pub source_decode_calls: usize,
    pub source_decoded_bytes: usize,
    /// Subset of decoded input passed to the region decoder, including
    /// replacement fragments and repeated reads of the same source bytes.
    pub source_region_decoded_bytes: usize,
    pub html_tokenization_calls: usize,
    pub html_tokenized_bytes: usize,
    pub html_tree_tokenization_calls: usize,
    pub html_tree_tokenized_bytes: usize,
    pub scratch_documents: usize,
    pub retained_memory_allocation_visits: usize,
    pub retained_memory_allocations_registered: usize,
    pub retained_memory_release_visits: usize,
    pub retained_memory_allocations_released: usize,
    /// Source rope nodes and buffers registered with, or released from, the
    /// history's retained-source ledger.
    pub history_source_visits: usize,
    pub history_source_release_visits: usize,
    /// Hard lines lexed for comment context.
    pub comment_context_lexed_lines: usize,
    pub model_requests: usize,
    pub transaction_commits: usize,
    /// Lineages other than the acting one reprojected (regionally or
    /// completely) to catch up with a transaction because no cached
    /// projection applied. Diagnoses slow typing with Code and Preview views
    /// of one buffer open.
    pub follower_reprojections: usize,
    pub full_projection_candidates: usize,
    pub regional_projection_candidates: usize,
    pub projected_formatted_bytes: usize,
    pub projection_persistent_nodes_visited: usize,
    pub projection_persistent_nodes_copied: usize,
    pub formatted_full_materialized_bytes: usize,
    /// Bytes copied by flattening formatted text trees, including temporary scans.
    pub formatted_compatibility_materialized_bytes: usize,
    /// Bytes copied by full-range slices and appends, including scratch trees.
    /// Explicit `flatten` calls are counted separately above.
    pub formatted_full_range_copied_bytes: usize,
    /// Bytes copied by slices and appends shorter than their tree.
    pub formatted_partial_range_copied_bytes: usize,
    /// Nodes inspected by range walks, including branches pruned by bounds.
    /// Point lookups for boundary validation are accounted for separately.
    pub formatted_range_nodes_visited: usize,
    /// Leaf fragments delivered to range visitors, including borrowed reads.
    pub formatted_range_leaves_visited: usize,
    pub formatted_range_bytes_visited: usize,
    /// Root-to-leaf visits for byte lookups in either direction.
    pub formatted_lookup_nodes_visited: usize,
    /// Whole range stores (blocks, styles, provenance and other records)
    /// copied into retained compatibility slices, and their record counts.
    pub compatibility_record_materializations: usize,
    pub compatibility_records_materialized: usize,
    /// Paragraph records inspected while capturing or verifying clipboard styles.
    pub clipboard_style_blocks_visited: usize,
    /// Paragraph text copied for clipboard style direction resolution.
    pub clipboard_style_text_bytes: usize,
    /// Complete logical contributors inspected while retaining moved identities.
    pub source_relocation_graphemes_visited: usize,
    /// Bytes examined to measure Markdown container prefixes: columns before
    /// list markers, thematic-break checks after them, and quote markers.
    pub markdown_container_prefix_bytes: usize,
    /// Total leaf bytes visited while recognizing reference definition spellings.
    pub markdown_reference_scan_bytes: usize,
    /// Complete Markdown block grammar passes and their normalized input bytes.
    pub markdown_block_parse_calls: usize,
    pub markdown_block_parsed_bytes: usize,
    /// Batches advanced by the cooperative search presentation scanners
    /// (visible matches and match counts).
    pub search_scan_batches: usize,
    /// Text copied to decide grapheme boundaries whose rules reach before
    /// their leaf, such as a split emoji sequence.
    pub grapheme_context_bytes: usize,
    /// Text inspected by command grapheme scans, including borrowed indicator
    /// runs and repeated reads of context across leaf boundaries.
    pub command_grapheme_scan_bytes: usize,
}

impl DocumentWorkStatistics {
    /// Complete tree copies through either a flat read or a range read.
    pub fn whole_text_copied_bytes(&self) -> usize {
        self.formatted_compatibility_materialized_bytes
            .saturating_add(self.formatted_full_range_copied_bytes)
    }

    fn accumulate(&mut self, other: Self) {
        macro_rules! sum { ($($field:ident),+ $(,)?) => { $(self.$field = self.$field.saturating_add(other.$field);)+ }; }
        sum!(
            list_capability_blocks_visited,
            list_capability_nodes_visited,
            source_full_materializations,
            source_full_materialized_bytes,
            source_range_materializations,
            source_range_materialized_bytes,
            source_decode_calls,
            source_decoded_bytes,
            source_region_decoded_bytes,
            html_tokenization_calls,
            html_tokenized_bytes,
            html_tree_tokenization_calls,
            html_tree_tokenized_bytes,
            scratch_documents,
            retained_memory_allocation_visits,
            retained_memory_allocations_registered,
            retained_memory_release_visits,
            retained_memory_allocations_released,
            history_source_visits,
            history_source_release_visits,
            comment_context_lexed_lines,
            model_requests,
            transaction_commits,
            follower_reprojections,
            full_projection_candidates,
            regional_projection_candidates,
            projected_formatted_bytes,
            projection_persistent_nodes_visited,
            projection_persistent_nodes_copied,
            formatted_full_materialized_bytes,
            formatted_compatibility_materialized_bytes,
            formatted_full_range_copied_bytes,
            formatted_partial_range_copied_bytes,
            formatted_range_nodes_visited,
            formatted_range_leaves_visited,
            formatted_range_bytes_visited,
            formatted_lookup_nodes_visited,
            compatibility_record_materializations,
            compatibility_records_materialized,
            clipboard_style_blocks_visited,
            clipboard_style_text_bytes,
            source_relocation_graphemes_visited,
            markdown_container_prefix_bytes,
            markdown_reference_scan_bytes,
            markdown_block_parse_calls,
            markdown_block_parsed_bytes,
            search_scan_batches,
            grapheme_context_bytes,
            command_grapheme_scan_bytes
        );
    }
}

thread_local! {
    static ACTIVE: Cell<Option<DocumentWorkStatistics>> = const { Cell::new(None) };
}

/// Measure all synchronous work performed by `operation` on this thread.
/// Nested measurements are included in their enclosing measurement. Other
/// threads are independent. Unwinding restores any enclosing measurement.
/// Disabled instrumentation allocates no records or per-query diagnostic logs.
pub fn measure_document_work<T>(operation: impl FnOnce() -> T) -> (T, DocumentWorkStatistics) {
    let measurement = WorkMeasurement::start();
    let result = operation();
    (result, measurement.finish())
}

/// Synchronous measurements nest in stack order and stay on their starting thread.
#[must_use]
pub(crate) struct WorkMeasurement {
    parent: Option<DocumentWorkStatistics>,
    thread_bound: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl WorkMeasurement {
    pub(crate) fn start() -> Self {
        Self {
            parent: ACTIVE.with(|active| active.replace(Some(DocumentWorkStatistics::default()))),
            thread_bound: std::marker::PhantomData,
        }
    }

    pub(crate) fn finish(self) -> DocumentWorkStatistics {
        ACTIVE.with(|active| active.get().unwrap_or_default())
    }

    #[cfg(test)]
    #[track_caller]
    pub(crate) fn assert_no_text_flattening(self) {
        let work = self.finish();
        assert_eq!(work.whole_text_copied_bytes(), 0, "{work:?}");
    }
}

impl Drop for WorkMeasurement {
    fn drop(&mut self) {
        ACTIVE.with(|active| {
            let measured = active.replace(None).unwrap_or_default();
            if let Some(mut parent) = self.parent {
                parent.accumulate(measured);
                active.set(Some(parent));
            }
        });
    }
}

/// Run `operation` without recording its work in any enclosing measurement,
/// for diagnostics that must not distort locality assertions.
pub(super) fn unobserved<T>(operation: impl FnOnce() -> T) -> T {
    struct Restore(Option<DocumentWorkStatistics>);
    impl Drop for Restore {
        fn drop(&mut self) {
            ACTIVE.with(|active| active.set(self.0));
        }
    }
    let _restore = Restore(ACTIVE.with(|active| active.replace(None)));
    operation()
}

#[inline]
pub(crate) fn record(update: impl FnOnce(&mut DocumentWorkStatistics)) {
    ACTIVE.with(|active| {
        if let Some(mut counters) = active.get() {
            update(&mut counters);
            active.set(Some(counters));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_counters_measure_actual_full_and_bounded_reads() {
        let source = super::super::source::SourceSnapshot::new(b"abcdef".to_vec());
        let (_, work) = measure_document_work(|| {
            assert_eq!(source.bytes(), b"abcdef");
            let selected = source.bytes_in(2..4).unwrap();
            super::super::Encoding::Utf8
                .decode_region(&selected, 2)
                .unwrap();
        });
        assert_eq!(work.source_full_materializations, 1);
        assert_eq!(work.source_full_materialized_bytes, 6);
        assert_eq!(work.source_range_materializations, 1);
        assert_eq!(work.source_range_materialized_bytes, 2);
        assert_eq!(work.source_decode_calls, 1);
        assert_eq!(work.source_decoded_bytes, 2);
        record(|_| panic!("disabled instrumentation must not evaluate diagnostic work"));
    }

    #[test]
    fn repeated_region_decodes_count_input_bytes_separately_from_full_decodes() {
        use crate::document::Encoding;
        let bytes = b"a\0b\0c\0";
        let (_, outer) = measure_document_work(|| {
            Encoding::Utf16Le.decode(bytes).unwrap();
            let (_, inner) = measure_document_work(|| {
                for _ in 0..3 {
                    Encoding::Utf16Le.decode_region(&bytes[2..], 2).unwrap();
                }
            });
            assert_eq!(inner.source_region_decoded_bytes, 12);
        });
        assert_eq!(outer.source_region_decoded_bytes, 12);
        assert_eq!(outer.source_decoded_bytes, 18);
        assert_eq!(outer.source_decode_calls, 4);
    }

    #[test]
    fn partial_reads_accumulate_across_repeated_nested_walks() {
        use crate::document::{FormattedTextTree, FORMATTED_TEXT_LEAF_BYTES};

        let edge = FORMATTED_TEXT_LEAF_BYTES;
        let tree = FormattedTextTree::try_from_text(format!("{}茶!", "a".repeat(edge))).unwrap();
        let range = edge - 1..edge + 3;
        let (_, outer) = measure_document_work(|| {
            assert_eq!(tree.slice(range.clone()).unwrap(), "a茶");
            let (_, inner) = measure_document_work(|| {
                let mut out = String::new();
                tree.append_to(range.clone(), &mut out).unwrap();
                assert_eq!(out, "a茶");
                // Stop in the first leaf. The rest of the requested range
                // must not be charged to this borrowed read.
                assert!(!tree.all_chunks(&range, |chunk| chunk != "a").unwrap());
            });
            assert_eq!(inner.formatted_partial_range_copied_bytes, 4);
            assert_eq!(inner.formatted_range_bytes_visited, 5);
            assert_eq!(inner.formatted_range_leaves_visited, 3);
            assert_eq!(inner.formatted_range_nodes_visited, 5);
            unobserved(|| tree.slice(range.clone()).unwrap());
            assert!(tree.slice(edge..edge + 1).is_err());
        });
        assert_eq!(outer.formatted_partial_range_copied_bytes, 8);
        assert_eq!(outer.formatted_range_bytes_visited, 9);
        assert_eq!(outer.formatted_range_leaves_visited, 5);
        assert_eq!(outer.formatted_range_nodes_visited, 8);
        assert_eq!(outer.whole_text_copied_bytes(), 0);
    }

    #[test]
    fn repeated_byte_lookups_count_both_paths_at_a_leaf_seam() {
        use crate::document::{FormattedTextTree, FORMATTED_TEXT_LEAF_BYTES};

        let edge = FORMATTED_TEXT_LEAF_BYTES;
        let tree = FormattedTextTree::try_from_text(format!("{}z", "a".repeat(edge))).unwrap();
        let (_, outer) = measure_document_work(|| {
            for _ in 0..3 {
                let (_, inner) = measure_document_work(|| {
                    assert_eq!(tree.byte_chunk_at(edge), b"z");
                    assert_eq!(tree.byte_chunk_before(edge).len(), edge);
                });
                assert_eq!(inner.formatted_lookup_nodes_visited, 4);
            }
        });
        assert_eq!(outer.formatted_lookup_nodes_visited, 12);
        assert_eq!(outer.formatted_range_nodes_visited, 0);
        assert_eq!(outer.formatted_partial_range_copied_bytes, 0);
    }

    #[test]
    fn nested_scopes_accumulate_and_threads_are_independent() {
        let (_, outer) = measure_document_work(|| {
            record(|stats| stats.source_decoded_bytes += 2);
            let (_, inner) =
                measure_document_work(|| record(|stats| stats.source_decoded_bytes += 3));
            assert_eq!(inner.source_decoded_bytes, 3);
            std::thread::spawn(|| record(|stats| stats.source_decoded_bytes += 100))
                .join()
                .unwrap();
        });
        assert_eq!(outer.source_decoded_bytes, 5);
        assert_eq!(ACTIVE.with(Cell::get), None);
    }

    #[test]
    fn unwinding_restores_the_enclosing_scope() {
        let (_, outer) = measure_document_work(|| {
            let _ = std::panic::catch_unwind(|| {
                measure_document_work(|| {
                    record(|stats| stats.source_decoded_bytes += 7);
                    panic!("test unwind");
                })
            });
            record(|stats| stats.source_decoded_bytes += 2);
        });
        assert_eq!(outer.source_decoded_bytes, 9);
        assert_eq!(ACTIVE.with(Cell::get), None);
    }
}
