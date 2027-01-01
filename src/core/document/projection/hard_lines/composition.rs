use super::*;

/// Text and display boundaries of one immutable marked-text splice. The
/// native selection and marked range retain their exact UTF-8 coordinates.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CompositionText {
    pub(crate) base: FormattedTextTree,
    pub(crate) tree: FormattedTextTree,
    marked: Range<usize>,
    aligned: Range<usize>,
    suffix_changed: bool,
}

impl CompositionText {
    pub(crate) fn new(
        base: &FormattedDocument,
        replaced: Range<usize>,
        value: &str,
    ) -> Result<Self, FormattedTextError> {
        let tree = base
            .text
            .splice_prevalidated_batch(&[(replaced.clone(), value)])?;
        let marked = replaced.start..replaced.start + value.len();

        // Only surviving objects can force a boundary at the splice. A
        // marked LF is a new hard break. In the suffix consult the original
        // projection so a literal LF retains its original interpretation.
        let suffix_boundary = item_boundaries(&base.hard_lines, &base.inline_images);
        let forced = |at: usize| {
            if at == marked.start && at > 0 && base.has_inline_images_in_region(&(at - 1..at)) {
                return true;
            }
            if at < marked.end {
                return tree.byte_chunk_at(at).first() == Some(&b'\n');
            }
            let old = replaced.end;
            old < base.text.byte_len()
                && (base.has_inline_images_in_region(&(old..old + 1))
                    || (tree.byte_chunk_at(at).first() == Some(&b'\n')
                        && !base.hard_breaks_for_region(&(old..old + 1)).is_empty()))
        };
        let trailing = |at| -> Result<usize, FormattedTextError> {
            if tree.is_grapheme_boundary(at)? || forced(at) {
                return Ok(at);
            }
            tree.grapheme_boundary_toward(at, tree.byte_len(), |offset, left, right| {
                if offset > marked.end {
                    suffix_boundary(replaced.end + (offset - marked.end), left, right)
                } else {
                    (right == '\n' || right == '\u{fffc}') && forced(offset)
                }
            })?
            .ok_or(FormattedTextError::UnicodeBoundaryResolutionFailed)
        };
        let start = trailing(marked.start)?;
        let end = if start >= marked.end {
            start
        } else {
            trailing(marked.end)?
        };
        let suffix_changed = end > marked.end
            && !base.is_logical_grapheme_boundary(replaced.end + (end - marked.end))?;
        Ok(Self {
            base: base.text.clone(),
            tree,
            marked,
            aligned: start..end,
            suffix_changed,
        })
    }

    pub(crate) fn caret(&self, relative: usize) -> Result<usize, FormattedTextError> {
        let at = self.marked.start + relative;
        if at == self.marked.end {
            return Ok(self.aligned.end);
        }
        if at == self.marked.start {
            return Ok(self.aligned.start);
        }
        // The selection is validated within the marked string. Only a join
        // on the left can change its interior segmentation.
        if self.marked.start == self.aligned.start || self.tree.is_grapheme_boundary(at)? {
            return Ok(at);
        }
        Ok(self
            .tree
            .grapheme_boundary_toward(at, self.marked.end, |_, _, _| false)?
            .filter(|end| *end < self.marked.end)
            .unwrap_or(self.aligned.end))
    }

    /// Yield just the intervals whose style boundaries move to their end.
    /// Following a join, walk the identical suffix with both segmentations
    /// until their first shared boundary. Each scan carries RI pairing state.
    pub(crate) fn joined_ranges(&self) -> impl Iterator<Item = Range<usize>> + '_ {
        let left = self.marked.start..self.aligned.start;
        let right = self.marked.end.max(left.end)..self.aligned.end;
        let end = self.aligned.end;
        let old_end = self.base.byte_len() - (self.tree.byte_len() - end);
        let mut before =
            GraphemeScan::new(&self.base, old_end, self.base.byte_len()).items(|_, _, _| false);
        let mut after =
            GraphemeScan::new(&self.tree, end, self.tree.byte_len()).items(|_, _, _| false);
        let mut diverged = self.suffix_changed;
        let mut old = 0;
        let suffix = std::iter::from_fn(move || {
            if !diverged {
                return None;
            }
            let range = after.next()?.range;
            while old < range.end - end {
                old = before.next()?.range.end - old_end;
            }
            diverged = old != range.end - end;
            Some(range)
        });
        [left, right]
            .into_iter()
            .filter(|range| !range.is_empty())
            .chain(suffix)
    }
}
