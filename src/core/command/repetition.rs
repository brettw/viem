//! Check the size of counted text and register payloads before expanding them.
use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct TextRepetitionError {
    count: usize,
}

impl TextRepetitionError {
    pub(super) fn new(count: usize) -> Self {
        Self { count }
    }

    pub(super) fn into_command_output(self) -> CommandOutput {
        CommandOutput {
            status: CommandStatus::Error(format!(
                "count {} would create text too large to represent",
                self.count
            )),
            ..CommandOutput::complete()
        }
    }
}

pub(super) fn checked_text_repetition(
    input: &str,
    count: usize,
) -> Result<String, TextRepetitionError> {
    let Some(capacity) = input.len().checked_mul(count) else {
        return Err(TextRepetitionError::new(count));
    };
    if capacity == 0 {
        return Ok(String::new());
    }
    let mut repeated = String::new();
    if repeated.try_reserve_exact(capacity).is_err() {
        return Err(TextRepetitionError::new(count));
    }
    for _ in 0..count {
        repeated.push_str(input);
    }
    Ok(repeated)
}

pub(super) fn checked_register_repetition(
    input: &RegisterValue,
    count: usize,
) -> Result<RegisterValue, TextRepetitionError> {
    if count == 1 {
        return Ok(input.clone());
    }
    if input.text.is_empty() && input.hard_break_offsets().is_empty() {
        return Ok(input.clone());
    }
    let text = checked_text_repetition(&input.text, count)?;
    let Some(marker_capacity) = input.hard_break_offsets().len().checked_mul(count) else {
        return Err(TextRepetitionError::new(count));
    };
    let mut hard_break_offsets = Vec::new();
    if hard_break_offsets
        .try_reserve_exact(marker_capacity)
        .is_err()
    {
        return Err(TextRepetitionError::new(count));
    }
    for repetition in 0..count {
        let Some(base) = input.text.len().checked_mul(repetition) else {
            return Err(TextRepetitionError::new(count));
        };
        for &offset in input.hard_break_offsets() {
            let Some(offset) = base.checked_add(offset) else {
                return Err(TextRepetitionError::new(count));
            };
            hard_break_offsets.push(offset);
        }
    }
    Ok(RegisterValue::try_new(text, input.kind, hard_break_offsets)
        .expect("repeating validated register contents preserves break offsets"))
}

pub(super) fn checked_block_register_rows(
    input: &RegisterValue,
    count: usize,
) -> Result<Vec<String>, TextRepetitionError> {
    debug_assert_eq!(input.kind, RegisterKind::Blockwise);
    // Script-defined block widths can exceed the bytes in their rows. Bound
    // the complete padded result before allocating any individual row.
    let mut total = 0usize;
    for row in input.text.split('\n') {
        let padding = input
            .explicit_block_width()
            .unwrap_or(0)
            .saturating_sub(registers::block_cells(row));
        total = row
            .len()
            .checked_add(padding)
            .and_then(|bytes| bytes.checked_mul(count))
            .and_then(|bytes| total.checked_add(bytes))
            .filter(|bytes| *bytes <= 64 * 1024 * 1024)
            .ok_or_else(|| TextRepetitionError::new(count))?;
    }
    input
        .text
        .split('\n')
        .map(|row| {
            let Some(width) = input.explicit_block_width() else {
                return checked_text_repetition(row, count);
            };
            if count == 1 {
                return Ok(row.to_owned());
            }
            let padding = width.saturating_sub(registers::block_cells(row));
            // Validate the complete padded allocation, including a final copy
            // that may need padding when inserted before surviving text.
            let spaces = checked_text_repetition(" ", padding)?;
            let padded = format!("{row}{spaces}");
            let mut repeated = checked_text_repetition(&padded, count)?;
            if padding > 0 {
                repeated.truncate(repeated.len() - padding);
            }
            Ok(repeated)
        })
        .collect()
}

pub(super) fn repetition_too_large(count: usize) -> CommandOutput {
    TextRepetitionError::new(count).into_command_output()
}
