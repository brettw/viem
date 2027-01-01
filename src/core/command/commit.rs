//! Commit prepared model changes with a valid cursor and typed errors.
use super::*;

pub(super) fn command_document_error(error: ModelTransactionError) -> DocumentError {
    match error {
        ModelTransactionError::Document(error) => error,
        ModelTransactionError::WrongDocument { .. } => DocumentError::WrongDocument,
        ModelTransactionError::StaleRevision { expected, actual } => DocumentError::WrongSnapshot {
            expected: actual,
            actual: expected,
        },
        ModelTransactionError::Style(_) => DocumentError::UnsupportedFormatting,
        ModelTransactionError::Position(error) => DocumentError::Position(error),
        ModelTransactionError::History(error) => DocumentError::History(error),
        ModelTransactionError::StaleDocumentState | ModelTransactionError::RevisionExhausted => {
            DocumentError::VerificationFailed
        }
    }
}

pub(super) fn command_position_document_error(error: PositionError) -> DocumentError {
    match error {
        PositionError::WrongDocument { .. } => DocumentError::WrongDocument,
        PositionError::WrongSnapshot { expected, actual } => {
            DocumentError::WrongSnapshot { expected, actual }
        }
        PositionError::InvalidUnicodeBoundary { offset } => {
            DocumentError::NotGraphemeBoundary(offset)
        }
        PositionError::InvalidBoundary { offset, length, .. } => DocumentError::InvalidRange {
            start: offset,
            end: offset,
            length,
        },
        PositionError::WrongDomain { .. }
        | PositionError::WrongSourcePart { .. }
        | PositionError::InvertedRange { .. }
        | PositionError::OverlappingSplices { .. }
        | PositionError::TargetLengthMismatch { .. }
        | PositionError::MapChainLengthMismatch { .. }
        | PositionError::ArithmeticOverflow => DocumentError::VerificationFailed,
    }
}

pub(super) fn prepared_cursor(
    document: &Document,
    prepared: &PreparedModelTransaction,
    at: usize,
    association: Association,
) -> Result<usize, DocumentError> {
    let offset = prepared
        .text_position_map()
        .map_text_point(
            document.text_point(at)?,
            association,
            BoundaryAffinity::Downstream,
            DeletionRecovery::PreferFollowingThenPreceding,
        )
        .map_err(command_position_document_error)?
        .value()
        .ok_or(DocumentError::AmbiguousProjection)?
        .offset();
    Ok(document.prepared_text_point(prepared, offset)?.offset())
}

pub(super) fn commit_model_with_cursor(
    document: &mut Document,
    request: ModelRequest,
    at: usize,
    association: Association,
) -> Result<usize, DocumentError> {
    let prepared = document
        .prepare_model_request(request)
        .map_err(command_document_error)?;
    let caret = prepared_cursor(document, &prepared, at, association)?;
    document
        .commit_model_transaction(prepared)
        .map_err(command_document_error)?;
    Ok(caret)
}

pub(super) fn delete_with_cursor(
    document: &mut Document,
    range: Range<usize>,
) -> Result<usize, DocumentError> {
    let at = range.start;
    commit_model_with_cursor(
        document,
        ModelRequest::ApplyTextEdits {
            document: document.id(),
            revision: document.revision(),
            edits: vec![TextEdit::new(range, "")],
        },
        at,
        Association::BeforeInsertion,
    )
}

pub(super) fn prepared_payload_caret(
    document: &Document,
    prepared: &PreparedModelTransaction,
    edit: &FormattedPayloadEdit,
) -> Result<usize, DocumentError> {
    let exact_splice = matches!(prepared.summary().formatted_splices(), [splice]
        if splice.old_range() == edit.range() && splice.inserted_len() == edit.payload().text().len());
    if !prepared.is_no_op() && !exact_splice {
        prepared_cursor(
            document,
            prepared,
            edit.range().end,
            Association::AfterInsertion,
        )
    } else {
        Ok(edit.range().start + edit.payload().text().len())
    }
}

pub(super) fn commit_typing_payload(
    document: &mut Document,
    edit: FormattedPayloadEdit,
) -> Result<usize, DocumentError> {
    // This is the authored insertion boundary, before grapheme normalization.
    // A grapheme-closed map can also include unchanged suffix characters (for
    // example regional indicators), so mapping its endpoint would skip them.
    let request =
        FormattedPayloadEditRequest::new(document.id(), document.revision(), vec![edit.clone()]);
    let prepared = document
        .prepare_formatted_payload_request(request)
        .map_err(command_document_error)?;
    let caret = prepared_payload_caret(document, &prepared, &edit)?;
    document
        .commit_model_transaction(prepared)
        .map_err(command_document_error)?;
    Ok(caret)
}
