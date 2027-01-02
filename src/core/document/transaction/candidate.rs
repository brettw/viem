//! Explicit outcomes for text-edit candidate strategies.
//!
//! Preparing an edit tries bounded strategies before complete reprojection.
//! Each attempt has exactly one of three outcomes:
//!
//! - **Verified:** the strategy built a candidate and proved it.
//! - **Declined:** the strategy cannot prove locality for this edit. This is
//!   expected; a broader strategy must try. A decline is never an error that a
//!   caller has to recognize.
//! - **Rejected:** the strategy's proof covers the complete change and its
//!   result contradicts the requested intention, or an invariant failed. No
//!   broader strategy can make the edit valid, so preparation stops.
//!
//! A strategy returns [`Regional`]: a verified value or a decline that carries
//! the specific reason as a value, while errors stay errors. The opt-in [`trace_candidate_strategies`] collects outcomes so locality tests and
//! the consistency checker can explain why an edit fell back to complete
//! reprojection, and which strategy produced a result.
//!
//! Shadow verification rebuilds each regionally verified candidate with
//! complete reprojection and compares their semantic projections. It is off by
//! default; [`verify_regional_candidates`] enables it for one operation, and
//! `VIEM_SHADOW_PROJECTION=panic|log` enables it for a whole process (for
//! example `cargo test`). Shadow work is excluded from work statistics and
//! candidate traces, so locality assertions remain meaningful while enabled.
use std::cell::{Cell, RefCell};
use std::sync::OnceLock;

use super::ModelTransactionError;

/// One bounded or complete way to build a text-edit candidate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum CandidateStrategy {
    /// Several literal edits proved independently in Text/Code.
    DisjointLiteral,
    /// A Markdown table row stub or row group.
    TableRow,
    /// A Markdown code or list paragraph reprojected with its owner's style.
    StructuredLocal,
    /// The edited hard lines, with retained list/quote context.
    LineLocal,
    /// A list owner and its independent neighbors.
    ListParagraph,
    /// Independently delimited paragraphs and guarded structural owners.
    IndependentParagraph,
    /// A table and its surrounding paragraphs after a source-intent change.
    TableLocal,
    /// The whole document, verified against the expected formatted text.
    Complete,
    /// A policy that skips every regional strategy for this edit.
    Regional,
}

impl CandidateStrategy {
    pub fn name(self) -> &'static str {
        match self {
            Self::DisjointLiteral => "disjoint-literal",
            Self::TableRow => "table-row",
            Self::StructuredLocal => "structured-local",
            Self::LineLocal => "line-local",
            Self::ListParagraph => "list-paragraph",
            Self::IndependentParagraph => "independent-paragraph",
            Self::TableLocal => "table-local",
            Self::Complete => "complete",
            Self::Regional => "regional",
        }
    }
}

/// What one strategy concluded about one edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CandidateOutcome {
    Verified,
    /// The strategy could not prove locality; the reason is a short static
    /// description of the failed gate.
    Declined(&'static str),
    /// The strategy's proof covered the edit and contradicted it, or it
    /// failed; the error says which.
    Rejected(ModelTransactionError),
    /// Shadow verification found that this verified regional candidate differs
    /// from complete reprojection of the same source.
    ShadowMismatch,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CandidateEvent {
    pub strategy: CandidateStrategy,
    pub outcome: CandidateOutcome,
}

/// A regional candidate that differs from complete reprojection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShadowMismatch {
    pub strategy: CandidateStrategy,
    pub detail: String,
}

const TRACE_LIMIT: usize = 4096;

thread_local! {
    static TRACE: RefCell<Option<Vec<CandidateEvent>>> = const { RefCell::new(None) };
    static SHADOW: RefCell<Option<Vec<ShadowMismatch>>> = const { RefCell::new(None) };
    static SUSPENDED: Cell<bool> = const { Cell::new(false) };
}

/// Collect the candidate strategy outcomes of all synchronous document work in
/// `operation` on this thread. Nested traces are included in the outer trace.
/// At most a few thousand events are kept; later events are dropped.
pub fn trace_candidate_strategies<T>(operation: impl FnOnce() -> T) -> (T, Vec<CandidateEvent>) {
    struct Scope(Option<Vec<CandidateEvent>>);
    impl Drop for Scope {
        fn drop(&mut self) {
            TRACE.with(|trace| {
                let inner = trace.replace(None).unwrap_or_default();
                if let Some(mut outer) = self.0.take() {
                    let room = TRACE_LIMIT.saturating_sub(outer.len());
                    outer.extend(inner.into_iter().take(room));
                    trace.replace(Some(outer));
                }
            });
        }
    }
    let scope = Scope(TRACE.with(|trace| trace.replace(Some(Vec::new()))));
    let result = operation();
    let events = TRACE.with(|trace| trace.borrow().clone().unwrap_or_default());
    drop(scope);
    (result, events)
}

/// Run `operation` with shadow verification enabled on this thread and return
/// every regional candidate that differed from complete reprojection, instead
/// of following the process-wide `VIEM_SHADOW_PROJECTION` policy.
pub fn verify_regional_candidates<T>(operation: impl FnOnce() -> T) -> (T, Vec<ShadowMismatch>) {
    struct Scope(Option<Vec<ShadowMismatch>>);
    impl Drop for Scope {
        fn drop(&mut self) {
            SHADOW.with(|shadow| {
                let inner = shadow.replace(None).unwrap_or_default();
                if let Some(mut outer) = self.0.take() {
                    outer.extend(inner);
                    shadow.replace(Some(outer));
                }
            });
        }
    }
    let scope = Scope(SHADOW.with(|shadow| shadow.replace(Some(Vec::new()))));
    let result = operation();
    let mismatches = SHADOW.with(|shadow| shadow.borrow().clone().unwrap_or_default());
    drop(scope);
    (result, mismatches)
}

fn tracing() -> bool {
    !SUSPENDED.with(Cell::get) && TRACE.with(|trace| trace.borrow().is_some())
}

fn record(strategy: CandidateStrategy, outcome: CandidateOutcome) {
    if !tracing() {
        return;
    }
    TRACE.with(|trace| {
        if let Some(events) = trace.borrow_mut().as_mut() {
            if events.len() < TRACE_LIMIT {
                events.push(CandidateEvent { strategy, outcome });
            }
        }
    });
}

/// What a bounded strategy concluded short of an error: a verified value, or
/// a decline with a short static description of the failed gate.
#[must_use]
pub(super) enum Regional<T> {
    Verified(T),
    Declined(&'static str),
}

impl<T> Regional<T> {
    pub(super) fn is_declined(&self) -> bool {
        matches!(self, Self::Declined(_))
    }

    pub(super) fn verified(self) -> Option<T> {
        match self {
            Self::Verified(value) => Some(value),
            Self::Declined(_) => None,
        }
    }
}

/// Unwrap a verified [`Regional`] value, or return its decline from the
/// enclosing strategy.
macro_rules! proven {
    ($regional:expr) => {
        match $regional {
            Regional::Verified(value) => value,
            Regional::Declined(reason) => return Ok(Regional::Declined(reason)),
        }
    };
}
pub(super) use proven;

/// The explicit result of one strategy attempt.
pub(super) enum Attempt<T> {
    Verified(T),
    Declined(&'static str),
    Rejected(ModelTransactionError),
}

impl<T> Attempt<T> {
    /// Classify a strategy whose errors are final.
    pub(super) fn regional(result: Result<Regional<T>, ModelTransactionError>) -> Self {
        match result {
            Ok(Regional::Verified(value)) => Self::Verified(value),
            Ok(Regional::Declined(reason)) => Self::Declined(reason),
            Err(error) => Self::Rejected(error),
        }
    }

    /// Preparation is followed by verification. Record only terminal failures
    /// here so a successful preparation never counts as a verified candidate.
    pub(super) fn prepared(
        self,
        strategy: CandidateStrategy,
    ) -> Result<Option<T>, ModelTransactionError> {
        match self {
            Self::Verified(value) => Ok(Some(value)),
            Self::Declined(reason) => {
                record(strategy, CandidateOutcome::Declined(reason));
                Ok(None)
            }
            Self::Rejected(error) => {
                if tracing() {
                    record(strategy, CandidateOutcome::Rejected(error.clone()));
                }
                Err(error)
            }
        }
    }

    /// Record this final outcome of `strategy` in any active trace.
    pub(super) fn record(self, strategy: CandidateStrategy) -> Self {
        if !tracing() {
            return self;
        }
        record(
            strategy,
            match &self {
                Self::Verified(_) => CandidateOutcome::Verified,
                Self::Declined(reason) => CandidateOutcome::Declined(reason),
                Self::Rejected(error) => CandidateOutcome::Rejected(error.clone()),
            },
        );
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShadowPolicy {
    Off,
    Log,
    Panic,
}

fn process_policy() -> ShadowPolicy {
    static POLICY: OnceLock<ShadowPolicy> = OnceLock::new();
    *POLICY.get_or_init(
        || match std::env::var("VIEM_SHADOW_PROJECTION").as_deref() {
            Ok("log") => ShadowPolicy::Log,
            Ok("1" | "panic") => ShadowPolicy::Panic,
            _ => ShadowPolicy::Off,
        },
    )
}

/// Shadow verification is limited to documents of at most this many source
/// bytes (default 1 MiB, `VIEM_SHADOW_PROJECTION_LIMIT` to override), so
/// large-document tests keep their bounded cost.
fn shadow_limit() -> usize {
    static LIMIT: OnceLock<usize> = OnceLock::new();
    *LIMIT.get_or_init(|| {
        std::env::var("VIEM_SHADOW_PROJECTION_LIMIT")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(1 << 20)
    })
}

/// Whether a regional candidate for a source of `source_len` bytes should be
/// compared with complete reprojection.
pub(crate) fn shadow_enabled(source_len: usize) -> bool {
    !SUSPENDED.with(Cell::get)
        && source_len <= shadow_limit()
        && (SHADOW.with(|shadow| shadow.borrow().is_some())
            || process_policy() != ShadowPolicy::Off)
}

/// Run shadow work without recording work statistics or candidate events.
pub(crate) fn unobserved<T>(operation: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            SUSPENDED.with(|suspended| suspended.set(self.0));
        }
    }
    let _restore = Restore(SUSPENDED.with(|suspended| suspended.replace(true)));
    super::super::work_statistics::unobserved(operation)
}

/// Report a regional candidate that differs from complete reprojection.
pub(super) fn report_shadow_mismatch(strategy: CandidateStrategy, detail: String) {
    record(strategy, CandidateOutcome::ShadowMismatch);
    let collected = SHADOW.with(|shadow| {
        shadow
            .borrow_mut()
            .as_mut()
            .map(|mismatches| {
                mismatches.push(ShadowMismatch {
                    strategy,
                    detail: detail.clone(),
                })
            })
            .is_some()
    });
    if collected {
        return;
    }
    match process_policy() {
        ShadowPolicy::Panic => panic!(
            "shadow projection mismatch from the {} candidate strategy: {detail}",
            strategy.name()
        ),
        ShadowPolicy::Log => eprintln!(
            "viem: shadow projection mismatch from the {} candidate strategy: {detail}",
            strategy.name()
        ),
        ShadowPolicy::Off => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::DocumentError;

    #[test]
    fn traces_nest_and_record_decline_reasons() {
        let ((), outer) = trace_candidate_strategies(|| {
            let _ = Attempt::<()>::regional(Ok(Regional::Declined("neighbor list")))
                .record(CandidateStrategy::LineLocal);
            let ((), inner) = trace_candidate_strategies(|| {
                let _ = Attempt::regional(Ok(Regional::Verified(())))
                    .record(CandidateStrategy::Complete);
            });
            assert_eq!(inner.len(), 1);
            let _ = Attempt::<()>::regional(Err(DocumentError::VerificationFailed.into()))
                .record(CandidateStrategy::TableRow);
        });
        assert_eq!(
            outer,
            vec![
                CandidateEvent {
                    strategy: CandidateStrategy::LineLocal,
                    outcome: CandidateOutcome::Declined("neighbor list"),
                },
                CandidateEvent {
                    strategy: CandidateStrategy::Complete,
                    outcome: CandidateOutcome::Verified
                },
                CandidateEvent {
                    strategy: CandidateStrategy::TableRow,
                    outcome: CandidateOutcome::Rejected(DocumentError::VerificationFailed.into())
                },
            ]
        );
    }

    #[test]
    fn declined_strategies_return_their_reason_and_untraced_work_records_nothing() {
        fn strategy(proven: bool) -> Result<Regional<u8>, ModelTransactionError> {
            let value = proven!(if proven {
                Regional::Verified(1)
            } else {
                Regional::Declined("gate")
            });
            Ok(Regional::Verified(value + 1))
        }
        assert!(matches!(strategy(true), Ok(Regional::Verified(2))));
        assert!(matches!(strategy(false), Ok(Regional::Declined("gate"))));
        let _ = Attempt::regional(strategy(false)).record(CandidateStrategy::LineLocal);
        let ((), events) = trace_candidate_strategies(|| {
            let _ = Attempt::regional(strategy(false)).record(CandidateStrategy::TableRow);
        });
        assert_eq!(
            events,
            vec![CandidateEvent {
                strategy: CandidateStrategy::TableRow,
                outcome: CandidateOutcome::Declined("gate"),
            }]
        );
    }

    #[test]
    fn scoped_shadow_verification_collects_instead_of_panicking() {
        let ((), mismatches) = verify_regional_candidates(|| {
            assert!(shadow_enabled(10));
            report_shadow_mismatch(CandidateStrategy::LineLocal, "differs".into());
            assert!(!unobserved(|| shadow_enabled(10)));
        });
        assert_eq!(mismatches.len(), 1);
        assert_eq!(mismatches[0].strategy, CandidateStrategy::LineLocal);
    }
}
