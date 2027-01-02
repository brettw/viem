//! Persistent, ordered cache of complete lines. A viewport install replaces
//! consecutive runs together. An edit cuts out the invalidated interval and
//! tags the retained suffix, leaving both sides shared with staged views.
use super::*;
use crate::persistent::{Item, LeafSplit, Node, Seek, Side, Summary, Tag, Tree, View, Work};
use std::mem::{size_of, size_of_val};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Shift {
    lines: i128,
    bytes: i128,
    revision: Option<Revision>,
}

fn shifted(value: usize, delta: i128) -> usize {
    usize::try_from(value as i128 + delta).expect("retained coordinates outside a validated edit")
}

impl Tag<Block> for Shift {
    fn then(&mut self, later: &Self) {
        self.lines += later.lines;
        self.bytes += later.bytes;
        self.revision = later.revision.or(self.revision);
    }

    fn item(&self, entry: &Block) -> Block {
        #[cfg(test)]
        REKEYED.set(REKEYED.get() + usize::from(self.lines != 0));
        let mut result = entry.clone();
        result.shift.then(self);
        result
    }

    fn summary(&self, totals: &mut Totals) {
        totals.first = shifted(totals.first, self.lines);
        totals.last = shifted(totals.last, self.lines);
        totals.last_start = shifted(totals.last_start, self.bytes);
        totals.last_end = shifted(totals.last_end, self.bytes);
    }
}

// Contiguous lines share both the tree path and one pending shift.
// Splitting a block only copies handles and cached sizes, never row geometry.
const BLOCK_LINES: usize = 32;
const ARC_HEADER: usize = 2 * size_of::<usize>();
const NODE_BYTES: usize = ARC_HEADER + size_of::<Node<Block>>();

#[derive(Clone, Debug)]
struct CachedLine {
    line: Arc<RegionalHardLineLayout>,
    bytes: usize,
}

#[derive(Clone, Debug)]
struct Block {
    lines: Arc<[CachedLine]>,
    shift: Shift,
}

impl Block {
    fn slice(&self, range: Range<usize>) -> Self {
        Self {
            lines: Arc::from(&self.lines[range]),
            shift: self.shift,
        }
    }

    fn split(&self, before: impl Fn(&Totals) -> bool) -> LeafSplit<Self> {
        let at = self
            .lines
            .partition_point(|line| before(&Self::totals(std::slice::from_ref(line), self.shift)));
        match at {
            0 => LeafSplit::Before,
            n if n == self.lines.len() => LeafSplit::After,
            _ => LeafSplit::Parts(self.slice(0..at), self.slice(at..self.lines.len())),
        }
    }

    fn totals(lines: &[CachedLine], shift: Shift) -> Totals {
        let last = &lines.last().unwrap().line;
        let mut totals = Totals {
            first: lines[0].line.hard_line_index,
            last: last.hard_line_index,
            last_start: last.hard_line_range.start,
            last_end: last.hard_line_range.end,
            count: lines.len(),
            runs: 1,
            rows: lines.iter().map(|l| l.line.rows.len()).sum(),
            bytes: NODE_BYTES
                + ARC_HEADER
                + size_of_val(lines)
                + lines.iter().map(|l| l.bytes).sum::<usize>(),
        };
        shift.summary(&mut totals);
        totals
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Totals {
    first: usize,
    last: usize,
    last_start: usize,
    last_end: usize,
    count: usize,
    runs: usize,
    rows: usize,
    bytes: usize,
}

impl Summary for Totals {
    fn add(&mut self, right: &Self) {
        if right.count == 0 {
            return;
        }
        if self.count == 0 {
            *self = *right;
            return;
        }
        debug_assert!(self.last < right.first && self.last_end <= right.last_start);
        self.runs += right.runs - usize::from(self.last + 1 == right.first);
        self.last = right.last;
        self.last_start = right.last_start;
        self.last_end = right.last_end;
        self.count += right.count;
        self.rows += right.rows;
        self.bytes += NODE_BYTES + right.bytes;
    }
}

impl Item for Block {
    type Summary = Totals;
    type Tag = Shift;

    fn summary(&self) -> Totals {
        Self::totals(&self.lines, self.shift)
    }
}

// Both hard-line indices and text offsets are ordered. Split before the
// first entry for which the prefix predicate no longer holds.
struct Prefix<F>(F);

impl<F: Fn(&Totals) -> bool> Seek<Totals> for Prefix<F> {
    fn side(&self, left: &Totals) -> Side {
        if (self.0)(left) {
            Side::Right
        } else {
            Side::Left
        }
    }
    fn advance(&mut self, _: &Totals) {}
}

fn split(
    tree: &Tree<Block>,
    before: impl Fn(&Totals) -> bool,
    work: &mut Work,
) -> (Tree<Block>, Tree<Block>) {
    tree.split(
        &mut Prefix(before),
        |block, seek| block.split(&seek.0),
        work,
    )
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Hit<'a> {
    pub line: &'a Arc<RegionalHardLineLayout>,
    shift: Shift,
}
impl Hit<'_> {
    pub fn unshifted(&self) -> bool {
        self.shift.revision.is_none()
    }

    pub fn materialize(self) -> Option<Arc<RegionalHardLineLayout>> {
        match self.shift.revision {
            None => Some(Arc::clone(self.line)),
            Some(revision) => self
                .line
                .shifted(self.shift.lines, self.shift.bytes, revision)
                .map(Arc::new),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct RegionalLayoutCache {
    pub identity: Option<RegionalCacheIdentity>,
    lines: Tree<Block>,
    /// Evict the farthest line from the most recently installed viewport.
    pub focus: Option<usize>,
    eviction_count: u64,
}

impl PartialEq for RegionalLayoutCache {
    fn eq(&self, other: &Self) -> bool {
        if self.identity != other.identity
            || self.focus != other.focus
            || self.statistics() != other.statistics()
        {
            return false;
        }
        if self.lines.ptr_eq(&other.lines) {
            return true;
        }
        let mut same = true;
        self.visit(0..usize::MAX, |i, hit| same &= Some(hit) == other.get(i));
        same
    }
}

#[derive(Clone, Copy)]
enum Walk {
    Entries,
    Spans,
    ReverseSpans,
}

impl RegionalLayoutCache {
    pub fn replacement(&self, identity: Option<RegionalCacheIdentity>) -> Self {
        Self {
            identity,
            focus: self.focus,
            ..Self::default()
        }
    }

    pub fn statistics(&self) -> RegionalLayoutCacheStatistics {
        let t = self.lines.summary();
        RegionalLayoutCacheStatistics {
            hard_line_count: t.count,
            contiguous_region_count: t.runs,
            visual_row_count: t.rows,
            estimated_bytes: t.bytes,
            eviction_count: self.eviction_count,
        }
    }

    // A node's own summary already includes its tag. Its children still
    // need that shift, followed by any newer shifts from the ancestors.
    fn walk<'a>(
        &'a self,
        range: Range<usize>,
        mode: Walk,
        mut visit: impl FnMut(Range<usize>, Option<Hit<'a>>) -> bool,
    ) {
        fn descend<'a>(
            node: &'a Node<Block>,
            inherited: Shift,
            range: &Range<usize>,
            mode: Walk,
            visit: &mut impl FnMut(Range<usize>, Option<Hit<'a>>) -> bool,
        ) -> bool {
            let totals = node.summary();
            let start = shifted(totals.first, inherited.lines).max(range.start);
            let end = (shifted(totals.last, inherited.lines) + 1).min(range.end);
            if start >= end {
                return true;
            }
            if totals.runs == 1 && !matches!(mode, Walk::Entries) {
                return visit(start..end, None);
            }
            match node.view() {
                View::Leaf(block) => {
                    let mut shift = block.shift;
                    shift.then(&inherited);
                    let first = shifted(totals.first, inherited.lines);
                    (start..end).all(|i| {
                        visit(
                            i..i + 1,
                            Some(Hit {
                                line: &block.lines[i - first].line,
                                shift,
                            }),
                        )
                    })
                }
                View::Branch(left, right) => {
                    let mut shift = node.tag().copied().unwrap_or_default();
                    shift.then(&inherited);
                    let (first, second) = if matches!(mode, Walk::ReverseSpans) {
                        (right, left)
                    } else {
                        (left, right)
                    };
                    descend(first, shift, range, mode, visit)
                        && descend(second, shift, range, mode, visit)
                }
            }
        }
        if let Some(root) = self.lines.root() {
            descend(root, Shift::default(), &range, mode, &mut visit);
        }
    }

    pub fn visit<'a>(&'a self, range: Range<usize>, mut visit: impl FnMut(usize, Hit<'a>)) {
        self.walk(range, Walk::Entries, |span, hit| {
            visit(span.start, hit.expect("entry traversal reaches leaves"));
            true
        });
    }

    pub fn spans(&self, range: Range<usize>, mut visit: impl FnMut(Range<usize>)) {
        self.walk(range, Walk::Spans, |span, _| {
            visit(span);
            true
        });
    }

    pub fn get(&self, index: usize) -> Option<Hit<'_>> {
        let mut hit = None;
        self.visit(index..index.saturating_add(1), |_, value| hit = Some(value));
        hit
    }

    pub fn first_gap(&self, mut range: Range<usize>, forward: bool) -> Option<usize> {
        let mode = if forward {
            Walk::Spans
        } else {
            Walk::ReverseSpans
        };
        self.walk(range.clone(), mode, |span, _| {
            if forward && span.start == range.start {
                range.start = span.end;
            } else if !forward && span.end == range.end {
                range.end = span.start;
            } else {
                return false;
            }
            true
        });
        if forward {
            range.next()
        } else {
            range.next_back()
        }
    }

    #[cfg(test)]
    pub fn shared_entries(&self, other: &Self) -> usize {
        let shared: std::collections::HashSet<_> =
            other.lines.iter().map(std::ptr::from_ref).collect();
        self.lines
            .iter()
            .filter(|b| shared.contains(&std::ptr::from_ref(*b)))
            .map(|b| b.lines.len())
            .sum()
    }

    pub fn insert(&mut self, mut lines: &[Arc<RegionalHardLineLayout>]) {
        while let Some((first, rest)) = lines.split_first() {
            if first.is_elided() || first.text_coverage != first.hard_line_range {
                lines = rest;
                continue;
            }
            let start = first.hard_line_index;
            let count = 1 + rest
                .iter()
                .enumerate()
                .take_while(|(i, line)| {
                    line.hard_line_index == start + i + 1
                        && !line.is_elided()
                        && line.text_coverage == line.hard_line_range
                })
                .count();
            let entries = lines[..count].chunks(BLOCK_LINES).map(|chunk| Block {
                lines: chunk
                    .iter()
                    .map(|line| CachedLine {
                        line: Arc::clone(line),
                        bytes: estimated_regional_line_bytes(line),
                    })
                    .collect(),
                shift: Shift::default(),
            });
            self.replace(
                start..start + count,
                Tree::from_items(entries, &mut Work::default()),
            );
            lines = &lines[count..];
        }
    }

    fn replace(&mut self, range: Range<usize>, replacement: Tree<Block>) {
        let work = &mut Work::default();
        let (left, tail) = split(&self.lines, |t| t.last < range.start, work);
        let (_, right) = split(&tail, |t| t.last < range.end, work);
        self.lines = left.concat(&replacement, work).concat(&right, work);
    }

    pub fn remove_range(&mut self, range: Range<usize>) {
        self.replace(range, Tree::new());
    }

    pub fn rebase(
        &mut self,
        invalid: Range<usize>,
        hull: &Range<usize>,
        lines: i128,
        bytes: i128,
        revision: Revision,
    ) {
        let work = &mut Work::default();
        #[cfg(test)]
        REKEYED.set(0);
        // A line touching either end of the edited byte hull may also depend
        // on the edit, even when its ordinal lies outside the invalidation.
        let (left, tail) = split(
            &self.lines,
            |t| t.last < invalid.start && t.last_end < hull.start,
            work,
        );
        let (_, right) = split(
            &tail,
            |t| t.last < invalid.end || t.last_start <= hull.end,
            work,
        );
        let shift = Shift {
            lines,
            bytes,
            revision: Some(revision),
        };
        self.lines = left.concat(&right.tagged(&shift, work), work);
        if let Some(focus) = self.focus.as_mut().filter(|f| **f >= invalid.end) {
            *focus = shifted(*focus, lines);
        }
        #[cfg(test)]
        REBASE_WORK.set((work.visited, REKEYED.get()));
    }

    pub fn enforce_limits(&mut self, limits: RegionalLayoutCacheLimits) {
        self.evict(limits, 1., None);
    }

    pub fn evict_outside(
        &mut self,
        keep: &Range<usize>,
        limits: RegionalLayoutCacheLimits,
        fraction: f64,
    ) {
        self.evict(limits, fraction, Some(keep));
    }

    fn evict(
        &mut self,
        limits: RegionalLayoutCacheLimits,
        fraction: f64,
        keep: Option<&Range<usize>>,
    ) -> Work {
        let over = |t: Totals| {
            t.count as f64 > limits.max_hard_lines as f64 * fraction
                || t.rows as f64 > limits.max_visual_rows as f64 * fraction
                || t.bytes as f64 > limits.max_estimated_bytes as f64 * fraction
        };
        let all = self.lines.summary();
        if !over(all) {
            return Work::default();
        }

        // Farthest-first eviction leaves a window around the focus (or
        // protected range). Find the first radius that exceeds the budget
        // using read-only summaries, then cut the two ends just once.
        let focus = self.focus.unwrap_or(all.last);
        let center = keep.cloned().unwrap_or(focus..focus.saturating_add(1));
        let window =
            |radius| center.start.saturating_sub(radius)..center.end.saturating_add(radius);
        let mut low = 0;
        let mut high = center
            .start
            .saturating_sub(all.first)
            .max((all.last + 1).saturating_sub(center.end));
        while low < high {
            let mid = low + (high - low) / 2;
            if over(self.totals_in(window(mid))) {
                high = mid;
            } else {
                low = mid + 1;
            }
        }
        let mut retained = window(low);
        if low > 0 {
            // At equal distances the earlier line is evicted first.
            let inner = window(low - 1);
            retained.start = inner.start;
            if over(self.totals_in(retained.clone())) {
                retained.end = inner.end;
            }
        } else if keep.is_none() {
            retained.end = retained.start;
        }

        let mut work = Work::default();
        if retained.is_empty() {
            self.lines = Tree::new();
        } else {
            if all.first < retained.start {
                self.lines = split(&self.lines, |t| t.last < retained.start, &mut work).1;
            }
            if all.last >= retained.end {
                self.lines = split(&self.lines, |t| t.last < retained.end, &mut work).0;
            }
        }
        let removed = all.count - self.lines.summary().count;
        self.eviction_count = self.eviction_count.saturating_add(removed as u64);
        work
    }

    fn totals_in(&self, range: Range<usize>) -> Totals {
        fn collect(node: &Node<Block>, range: &Range<usize>, inherited: Shift, sum: &mut Totals) {
            let mut t = *node.summary();
            inherited.summary(&mut t);
            if range.is_empty() || t.last < range.start || t.first >= range.end {
                return;
            }
            if range.start <= t.first && t.last < range.end {
                sum.add(&t);
                return;
            }
            match node.view() {
                View::Leaf(block) => {
                    let start = range.start.saturating_sub(t.first);
                    let end = (range.end - t.first).min(t.count);
                    let mut shift = block.shift;
                    shift.then(&inherited);
                    sum.add(&Block::totals(&block.lines[start..end], shift));
                }
                View::Branch(left, right) => {
                    let mut shift = node.tag().copied().unwrap_or_default();
                    shift.then(&inherited);
                    collect(left, range, shift, sum);
                    collect(right, range, shift, sum);
                }
            }
        }
        let mut sum = Totals::default();
        if let Some(root) = self.lines.root() {
            collect(root, &range, Shift::default(), &mut sum);
        }
        sum
    }

    #[cfg(test)]
    pub fn consistent(&self) -> bool {
        let mut totals = Totals::default();
        let mut bytes = 0;
        self.visit(0..usize::MAX, |index, hit| {
            let line = CachedLine {
                line: hit.line.clone(),
                bytes: estimated_regional_line_bytes(hit.line),
            };
            bytes += line.bytes + size_of::<CachedLine>();
            let entry = Block::totals(&[line], hit.shift);
            assert_eq!(index, entry.first);
            totals.add(&entry);
        });
        let blocks = self.lines.iter().count();
        totals.bytes = bytes + blocks * ARC_HEADER + (blocks * 2).saturating_sub(1) * NODE_BYTES;
        totals == self.lines.summary()
    }
}

#[cfg(test)]
thread_local! {
    static REKEYED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static REBASE_WORK: std::cell::Cell<(usize,usize)> = const { std::cell::Cell::new((0,0)) };
}

#[cfg(test)]
mod tests;
