//! Optional authored-Markdown recognition. Speculative typing and delimiter
//! removal compose into one verified source transaction, never a visible edit
//! followed by an unverified formatting operation.
use super::replacement::PatchComposition;
use super::*;
use crate::document::{ReplacementTypingContext, StylePropertyValue};

const CONTEXT_BYTES: usize = 8192;

// Six-digit ASCII references deliberately retain literal-next intent across
// saves, view changes, subsequent typing and spelling cleanup.
pub(super) fn protected_reference(text: &str) -> bool {
    text.starts_with("&#x0000")
        && text.as_bytes().get(9) == Some(&b';')
        && text
            .as_bytes()
            .get(7..9)
            .is_some_and(|s| s.iter().all(u8::is_ascii_hexdigit))
}

struct Recognition {
    patches: Vec<SourcePatch>,
    edits: Vec<TextEdit>,
    caret: usize,
    exit_source: Option<usize>,
}

/// What typed Markdown syntax becomes.
enum Recognized {
    /// A conversion for the parser to verify.
    Conversion(Recognition),
    /// A construct the parser is proven to reject. The typed text stays the
    /// plain insertion, exactly as when verification fails, with no pending
    /// escapes.
    Rejected,
}

impl Document {
    pub(crate) fn markdown_pending_code_delimiter(
        &self,
        caret: usize,
    ) -> Result<Option<usize>, DocumentError> {
        let Some(block) = super::super::edit_boundary::paragraph_at(self, caret)? else {
            return Ok(None);
        };
        if block.markdown_html && !self.raw_table_prose(&(caret..caret)) {
            return Ok(None);
        }
        if caret - block.range.start > CONTEXT_BYTES {
            return Err(DocumentError::UnsupportedFormatting);
        }
        let text = self
            .projection()
            .text_tree()
            .slice(block.range.start..caret)
            .map_err(DocumentError::FormattedTextStorage)?;
        let mut active = None;
        let mut offset = 0;
        while let Some(relative) = text[offset..].find('`') {
            let start = offset + relative;
            let width = text[start..]
                .bytes()
                .take_while(|byte| *byte == b'`')
                .count();
            offset = start + width;
            if self
                .markdown_literal_syntax(block.range.start + start..block.range.start + offset)?
                .is_some()
            {
                if active == Some(width) {
                    active = None;
                } else if active.is_none() {
                    active = Some(width);
                }
            }
        }
        Ok(active)
    }

    pub(crate) fn prepare_markdown_typing_batch(
        &self,
        edit: FormattedPayloadEdit,
        named: Option<&StyleId>,
        values: &[(StyleProperty, StylePropertyValue)],
        inherited: Option<&ReplacementTypingContext>,
        literal: bool,
        exit: Option<crate::document::SourcePoint>,
    ) -> Result<(PreparedModelTransaction, usize, usize, Option<usize>), ModelTransactionError>
    {
        self.validate_typing_payload(&edit)?;
        if exit.is_some_and(|point| {
            point.document() != self.id() || point.revision() != self.revision()
        }) {
            return Err(DocumentError::AmbiguousProjection.into());
        }
        if !literal
            && exit.is_none()
            && !edit
                .payload
                .text()
                // A semicolon can complete a named reference and end a URL
                // before the next character in this batch arrives.
                .contains([
                    '*', '_', '~', '`', ')', '.', '-', '>', '#', '[', ']', '+', ';',
                ])
            && !edit.payload.text().starts_with(' ')
            && self.word_underscore_escape(&edit)?.is_none()
        {
            return self
                .prepare_insertion_with_typing_context(edit, named, values, inherited)
                .map(|(p, c, s)| (p, c, s, None));
        }
        if edit.payload.text().graphemes(true).count() == 1 {
            return self
                .prepare_markdown_typing_grapheme(edit, named, values, inherited, literal, exit);
        }
        let mut scratch = self.scratch_document();
        let mut sources = PatchComposition::new(self.source_byte_len());
        let mut formatted = PatchComposition::new(self.projection().text_tree().byte_len());
        let mut caret = edit.range.start;
        let mut authored_start = caret;
        let mut exit_source = exit.map(|point| point.offset());
        for (index, grapheme) in edit.payload.text().grapheme_indices(true) {
            let lines = scratch.hard_line_snapshot();
            let breaks = if edit.payload.break_offsets().contains(&index) {
                vec![0]
            } else {
                vec![]
            };
            let payload = FormattedTextPayload::new(&lines, grapheme, breaks)
                .expect("grapheme slice preserves validated payload breaks");
            let range = if index == 0 {
                edit.range.clone()
            } else {
                caret..caret
            };
            if index > 0
                && matches!(
                    scratch.validate_boundary(caret),
                    Err(DocumentError::NotGraphemeBoundary(_))
                )
            {
                // The typed prefix combined with the following text, so the
                // rest has no insertion boundary of its own; insert it whole.
                return self
                    .prepare_insertion_with_typing_context(edit, named, values, inherited)
                    .map(|(p, c, s)| (p, c, s, None));
            }
            let (prepared, next, start, closed) = scratch.prepare_markdown_typing_grapheme(
                FormattedPayloadEdit::new(range, payload).with_boundary_affinity(if index == 0 {
                    edit.boundary_affinity
                        .unwrap_or(BoundaryAffinity::Downstream)
                } else if exit_source.is_some() {
                    BoundaryAffinity::Downstream
                } else {
                    BoundaryAffinity::Upstream
                }),
                named,
                values,
                if index == 0 { inherited } else { None },
                literal,
                exit_source.map(|at| scratch.source_point(at)).transpose()?,
            )?;
            if index == 0 {
                authored_start = start;
            }
            for patch in prepared.summary.source_patches.iter().rev() {
                sources.splice(patch.range(), patch.replacement());
            }
            formatted.record_formatted(&prepared)?;
            scratch.commit_model_transaction(prepared)?;
            caret = next;
            exit_source = closed;
        }
        let edits = formatted.formatted_edits();
        let patches = sources.source_patches();
        let prepared = self.prepare_text_edits_with_patch_policy(edits, Some(patches), true)?;
        Ok((prepared, caret, authored_start.min(caret), exit_source))
    }

    pub(super) fn prepare_markdown_typing_grapheme(
        &self,
        edit: FormattedPayloadEdit,
        named: Option<&StyleId>,
        values: &[(StyleProperty, StylePropertyValue)],
        inherited: Option<&ReplacementTypingContext>,
        literal: bool,
        exit: Option<crate::document::SourcePoint>,
    ) -> Result<(PreparedModelTransaction, usize, usize, Option<usize>), ModelTransactionError>
    {
        let input = edit.payload.text().to_owned();
        let mut edit = edit;
        if input == ")" && named.is_none() && values.is_empty() {
            edit.boundary_affinity = Some(BoundaryAffinity::Downstream);
        }
        let (first, caret, start) = if let Some(point) = exit.filter(|_| {
            edit.range.is_empty()
                && named.is_none()
                && values.is_empty()
                && inherited.is_none()
                && !input.contains(['\n', '\r'])
        }) {
            if point.document() != self.id() || point.revision() != self.revision() {
                return Err(DocumentError::AmbiguousProjection.into());
            }
            let at = edit.range.start;
            let syntax = if self.raw_table_prose(&edit.range) {
                self.html_cell_literal(&input)
            } else {
                self.escape_markdown_source_text(point.offset(), &input)?
            };
            let patch = SourcePatch::primary(
                point.offset()..point.offset(),
                self.encoding().encode_fragment(&syntax)?,
            );
            let prepared = self.prepare_text_edits_with_patch_policy(
                vec![edit.text_edit()],
                Some(vec![patch]),
                true,
            )?;
            (prepared, at + input.len(), at)
        } else if matches!(input.as_str(), "`" | "~")
            && edit.range.is_empty()
            && named.is_none()
            && values.is_empty()
            && inherited.is_none()
            && !self.is_code_at(
                edit.range.start,
                edit.boundary_affinity
                    .unwrap_or(BoundaryAffinity::Downstream),
            )?
            && !super::super::edit_boundary::paragraph_at(self, edit.range.start)?
                .is_some_and(|block| block.markdown_html)
        {
            let at = super::super::source_edit::insertion_point(
                self.projection(),
                edit.range.start,
                edit.boundary_affinity,
            )
            .ok_or(DocumentError::AmbiguousProjection)?;
            let patch = SourcePatch::primary(
                at..at,
                self.encoding().encode_fragment(&format!("\\{input}"))?,
            );
            match self.prepare_text_edits_with_patch_policy(
                vec![edit.text_edit()],
                Some(vec![patch]),
                true,
            ) {
                Ok(prepared) => (prepared, edit.range.start + input.len(), edit.range.start),
                Err(ModelTransactionError::Document(
                    DocumentError::UnsupportedFormatting
                    | DocumentError::VerificationFailed
                    | DocumentError::FormattedPayloadCannotReproject,
                )) => self.prepare_insertion_with_typing_context(
                    edit.clone(),
                    named,
                    values,
                    inherited,
                )?,
                Err(error) => return Err(error),
            }
        } else {
            match self.prepare_insertion_with_typing_context(edit.clone(), named, values, inherited)
            {
                Ok(prepared) => prepared,
                Err(ModelTransactionError::Document(
                    DocumentError::FormattedPayloadCannotReproject
                    | DocumentError::VerificationFailed,
                )) if input.chars().all(|ch| ch.is_ascii_punctuation())
                    && named.is_none()
                    && values.is_empty()
                    && inherited.is_none() =>
                {
                    let range = if edit.range.is_empty() {
                        let at = super::super::source_edit::insertion_point(
                            self.projection(),
                            edit.range.start,
                            edit.boundary_affinity,
                        )
                        .ok_or(DocumentError::AmbiguousProjection)?;
                        at..at
                    } else {
                        self.projection()
                            .source_range(edit.range.clone())
                            .ok_or(DocumentError::AmbiguousProjection)?
                    };
                    let syntax = input
                        .chars()
                        .map(|ch| format!("\\{ch}"))
                        .collect::<String>();
                    let patch =
                        SourcePatch::primary(range, self.encoding().encode_fragment(&syntax)?);
                    let prepared = self.prepare_text_edits_with_patch_policy(
                        vec![edit.text_edit()],
                        Some(vec![patch]),
                        true,
                    )?;
                    (prepared, edit.range.start + input.len(), edit.range.start)
                }
                Err(error) => return Err(error),
            }
        };
        let mut scratch = self.scratch_document();
        let PreparedPublication::State(state) = &first.publication else {
            return Ok((first, caret, start, None));
        };
        scratch.install_transient_state(state.clone());
        scratch.next_revision = first
            .after_revision
            .0
            .checked_add(1)
            .ok_or(ModelTransactionError::RevisionExhausted)?;
        scratch.next_projected_block_id = first.next_projected_block_id_after;
        let mut sources = PatchComposition::new(self.source_byte_len());
        let mut formatted = PatchComposition::new(self.projection().text_tree().byte_len());
        for patch in first.summary.source_patches.iter().rev() {
            sources.splice(patch.range(), patch.replacement());
        }
        formatted.record_formatted(&first)?;
        // A typed character that combines with the text after it, such as a
        // space before a lone accent, ends inside that grapheme. It keeps the
        // plain insertion's spelling, without automatic formatting.
        // Literal input still protects what it typed, in the context of the
        // whole combined grapheme.
        let mut context = caret;
        if matches!(
            scratch.validate_boundary(caret),
            Err(DocumentError::NotGraphemeBoundary(_))
        ) {
            if !literal {
                return Ok((first, caret, start, None));
            }
            context = scratch
                .projection()
                .next_logical_grapheme_boundary(caret)
                .map_err(|_| DocumentError::NotGraphemeBoundary(caret))?
                .ok_or(DocumentError::NotGraphemeBoundary(caret))?;
        }
        let raw_cell = scratch.raw_table_prose(&(context..context));
        if scratch.is_code_at(context, BoundaryAffinity::Upstream)?
            || !raw_cell
                && super::super::edit_boundary::paragraph_at(&scratch, context)?
                    .is_some_and(|block| block.markdown_html)
        {
            return Ok((first, caret, start, None));
        }
        if literal {
            for (index, ch) in input.char_indices().rev() {
                if !ch.is_ascii_punctuation() && !ch.is_ascii_digit() && ch != ' ' {
                    continue;
                }
                let at = start + index;
                let source = scratch
                    .projection()
                    .source_range(at..at + ch.len_utf8())
                    .ok_or(DocumentError::AmbiguousProjection)?;
                let reference = self
                    .encoding()
                    .encode_fragment(&format!("&#x{:06X};", ch as u32))?;
                if ch == ' ' {
                    // A space can already have moved surrounding emphasis
                    // delimiters. Protect it in that updated source.
                    let mut protected = Vec::new();
                    scratch.protect_url_before_reference(
                        at,
                        SourcePatch::primary(source, reference),
                        &mut protected,
                    )?;
                    validate_source_patches(&mut protected)?;
                    for patch in protected.into_iter().rev() {
                        sources.splice(patch.range(), patch.replacement());
                    }
                } else {
                    sources.splice(source, &reference);
                }
            }
            let mut patches = sources.source_patches();
            // A digit or punctuation can have joined the URL in the first
            // insertion. Use its original boundary for the literal spelling.
            if patches.len() == 1
                && edit.range.is_empty()
                && input.starts_with(|ch: char| ch.is_ascii_punctuation() || ch.is_ascii_digit())
            {
                let patch = patches.pop().unwrap();
                self.protect_url_before_reference(edit.range.start, patch, &mut patches)?;
            }
            return Ok((
                self.prepare_text_edits_with_patch_policy(
                    formatted.formatted_edits(),
                    Some(patches),
                    true,
                )?,
                caret,
                start,
                None,
            ));
        }
        // A letter or digit typed after `\_` that follows one makes that
        // underscore intraword, where it can never delimit emphasis, so its
        // pending protection is no longer needed.
        let first = if let Some(backslash) = self.word_underscore_escape(&edit)? {
            let mut respelled = sources.clone();
            respelled.splice(backslash, &[]);
            match self.prepare_text_edits_with_patch_policy(
                formatted.clone().formatted_edits(),
                Some(respelled.clone().source_patches()),
                true,
            ) {
                Ok(prepared) => {
                    sources = respelled;
                    prepared
                }
                Err(ModelTransactionError::Document(
                    DocumentError::UnsupportedFormatting
                    | DocumentError::VerificationFailed
                    | DocumentError::FormattedPayloadCannotReproject,
                )) => first,
                Err(error) => return Err(error),
            }
        } else {
            first
        };
        let recognition = match scratch.recognize_markdown(caret, &input)? {
            Some(Recognized::Conversion(recognition)) => Some(recognition),
            Some(Recognized::Rejected) => return Ok((first, caret, start, None)),
            None => None,
        };
        let Some(recognition) = recognition else {
            // In raw HTML the markers already mean literal text.
            if raw_cell {
                return Ok((first, caret, start, None));
            }
            // Keep incomplete syntax escaped even when today's parser would
            // permit a bare marker. Later typing must not reinterpret an
            // earlier completed span before the new span is complete.
            let mut pending = false;
            for (index, ch) in input.char_indices().rev() {
                if !matches!(
                    ch,
                    '*' | '_' | '~' | '`' | '-' | '+' | '#' | '>' | '[' | ']'
                ) {
                    continue;
                }
                // `-`, `+` and `#` form syntax only at the start of a hard line
                // (markers, rules, setext underlines) or, for `#`, as a
                // heading's closing sequence. After other content on the line
                // they are literal, as in `path-specific`.
                if ch == '_' && scratch.underscore_is_intraword(start + index)? {
                    continue;
                }
                if matches!(ch, '-' | '+' | '#')
                    && scratch.line_has_content_before(start + index)?
                    && !(ch == '#'
                        && super::super::edit_boundary::paragraph_at(&scratch, start + index)?
                            .is_some_and(|block| {
                                matches!(block.kind, super::super::BlockKind::Heading(_))
                            }))
                {
                    continue;
                }
                if let Some(mut patch) =
                    scratch.markdown_literal_syntax(start + index..start + index + ch.len_utf8())?
                {
                    patch.replacement = self.encoding().encode_fragment(&format!("\\{ch}"))?;
                    if scratch.state().source.bytes_in(patch.range())
                        == Some(patch.replacement.clone())
                    {
                        continue;
                    }
                    sources.splice(patch.range(), patch.replacement());
                    pending = true;
                }
            }
            if pending {
                let protected = self.prepare_text_edits_with_patch_policy(
                    formatted.formatted_edits(),
                    Some(sources.source_patches()),
                    true,
                );
                return Ok((
                    // Escaping is optional protection for future input. A
                    // source owner that cannot accept it keeps the already
                    // verified literal insertion available.
                    match protected {
                        Ok(prepared) => prepared,
                        Err(ModelTransactionError::Document(
                            DocumentError::UnsupportedFormatting
                            | DocumentError::VerificationFailed
                            | DocumentError::FormattedPayloadCannotReproject,
                        )) => first,
                        Err(error) => return Err(error),
                    },
                    caret,
                    start,
                    None,
                ));
            }
            return Ok((first, caret, start, None));
        };
        // Parser verification also enforces flanking, intraword underscores,
        // container ownership and code-space normalization. An incomplete or
        // unsupported construct remains the successfully typed literal text.
        match scratch.prepare_text_edits_with_patch_policy(
            recognition.edits,
            Some(recognition.patches),
            true,
        ) {
            Ok(converted) => {
                for patch in converted.summary.source_patches.iter().rev() {
                    sources.splice(patch.range(), patch.replacement());
                }
                formatted.record_formatted(&converted)?;
                let prepared = self.prepare_text_edits_with_patch_policy(
                    formatted.formatted_edits(),
                    Some(sources.source_patches()),
                    true,
                )?;
                Ok((
                    prepared,
                    recognition.caret,
                    start.min(recognition.caret),
                    recognition.exit_source,
                ))
            }
            Err(ModelTransactionError::Document(
                DocumentError::VerificationFailed
                | DocumentError::UnsupportedFormatting
                | DocumentError::AmbiguousProjection,
            )) => Ok((first, caret, start, None)),
            Err(error) => Err(error),
        }
    }

    /// Whether the visible grapheme just before (or after) formatted `at` is
    /// a letter or digit whose literal source spelling touches `source`.
    fn literal_alphanumeric_beside(
        &self,
        at: usize,
        source: usize,
        before: bool,
    ) -> Result<bool, DocumentError> {
        let neighbor = if before {
            self.previous_grapheme_boundary(at).map(|start| start..at)
        } else {
            self.next_grapheme_boundary(at).map(|end| at..end)
        };
        let Some(neighbor) = neighbor else {
            return Ok(false);
        };
        let text = self
            .projection()
            .text_tree()
            .slice(neighbor.clone())
            .map_err(DocumentError::FormattedTextStorage)?;
        let alphanumeric = if before {
            text.chars().next_back()
        } else {
            text.chars().next()
        };
        if !alphanumeric.is_some_and(char::is_alphanumeric) {
            return Ok(false);
        }
        let Some(spelled) = self.projection().source_range(neighbor) else {
            return Ok(false);
        };
        if (if before { spelled.end } else { spelled.start }) != source {
            return Ok(false);
        }
        Ok(self.state().source.bytes_in(spelled).as_deref()
            == Some(self.encoding().encode_fragment(&text)?.as_slice()))
    }

    /// Whether the `_` at `at` lies between letters or digits, where Markdown
    /// never treats it as an emphasis delimiter.
    fn underscore_is_intraword(&self, at: usize) -> Result<bool, DocumentError> {
        let text = self.projection().text_tree();
        let character = |range: Option<Range<usize>>| -> Result<bool, DocumentError> {
            let Some(range) = range else { return Ok(false) };
            Ok(text
                .slice(range)
                .map_err(DocumentError::FormattedTextStorage)?
                .chars()
                .next()
                .is_some_and(char::is_alphanumeric))
        };
        let end = at + '_'.len_utf8();
        Ok(
            character(self.previous_grapheme_boundary(at).map(|before| before..at))?
                && character(self.next_grapheme_boundary(end).map(|after| end..after))?,
        )
    }

    /// The backslash of an escaped `_` after a letter or digit, when `edit`
    /// inserts a letter or digit just after it and so makes it intraword.
    /// The insertion lies after that source, whose offsets it keeps.
    fn word_underscore_escape(
        &self,
        edit: &FormattedPayloadEdit,
    ) -> Result<Option<Range<usize>>, DocumentError> {
        let at = edit.range.start;
        if !edit.range.is_empty()
            || !edit
                .payload
                .text()
                .chars()
                .next()
                .is_some_and(char::is_alphanumeric)
        {
            return Ok(None);
        }
        let Some(underscore) = self.previous_grapheme_boundary(at) else {
            return Ok(None);
        };
        let Some(before) = self.previous_grapheme_boundary(underscore) else {
            return Ok(None);
        };
        let text = self.projection().text_tree();
        if text
            .slice(underscore..at)
            .map_err(DocumentError::FormattedTextStorage)?
            != "_"
            || !text
                .slice(before..underscore)
                .map_err(DocumentError::FormattedTextStorage)?
                .chars()
                .next()
                .is_some_and(char::is_alphanumeric)
        {
            return Ok(None);
        }
        let escaped = self.encoding().encode_fragment("\\_")?;
        let backslash = self.encoding().encode_fragment("\\")?.len();
        Ok(self
            .projection()
            .provenance_for_region(&(underscore..at))
            .into_iter()
            .find(|span| span.formatted == (underscore..at))
            .filter(|span| {
                self.state().source.bytes_in(span.source.clone()).as_deref()
                    == Some(escaped.as_slice())
            })
            .map(|span| span.source.start..span.source.start + backslash))
    }

    /// Return a raw-syntax patch only for independently mapped literal input.
    /// Protected Control-Q references never qualify. Ordinary escaping chosen
    /// by the text-edit translator still represents recognizable punctuation.
    fn markdown_literal_syntax(
        &self,
        range: Range<usize>,
    ) -> Result<Option<SourcePatch>, DocumentError> {
        self.markdown_literal_source(range, false)
    }

    fn markdown_literal_source(
        &self,
        range: Range<usize>,
        protected_content: bool,
    ) -> Result<Option<SourcePatch>, DocumentError> {
        let visible = self
            .projection()
            .text_tree()
            .slice(range.clone())
            .map_err(DocumentError::FormattedTextStorage)?;
        let Some(source) = self.projection().source_range(range.clone()) else {
            return Ok(None);
        };
        let mut expected = String::new();
        for (index, ch) in visible.char_indices() {
            let Some(run) = self
                .projection()
                .source_range(range.start + index..range.start + index + ch.len_utf8())
            else {
                return Ok(None);
            };
            let bytes = self
                .state()
                .source
                .bytes_in(run)
                .ok_or(DocumentError::AmbiguousProjection)?;
            let raw = self.encoding().decode_region(&bytes, 0)?.text;
            // A space that would activate an ordered marker can be protected
            // by the ordinary edit translator until recognition runs.
            let marker_space = ch == ' '
                && raw == "&#32;"
                && index + 1 == visible.len()
                && super::super::edit_boundary::paragraph_at(self, range.start)?.is_some_and(
                    |block| block.range.start == range.start && block.list_level().is_none(),
                );
            let ordinary_reference =
                (protected_content || ch.is_ascii_punctuation() || marker_space)
                    && raw.starts_with('&')
                    && raw.ends_with(';')
                    && raw.len() <= 16
                    && (protected_content || !protected_reference(&raw));
            if raw != ch.to_string()
                && !(ch.is_ascii_punctuation() && raw == format!("\\{ch}"))
                && !ordinary_reference
            {
                return Ok(None);
            }
            expected.push_str(&raw);
        }
        if self.state().source.bytes_in(source.clone())
            != Some(self.encoding().encode_fragment(&expected)?)
        {
            return Ok(None);
        }
        Ok(Some(SourcePatch::primary(
            source,
            self.encoding().encode_fragment(&visible)?,
        )))
    }

    /// Whether the hard line containing `at` has visible content before it
    /// that no block marker, rule or setext underline can contain.
    fn line_has_content_before(&self, at: usize) -> Result<bool, DocumentError> {
        let lines = self.hard_line_snapshot();
        let line = lines
            .line_at_offset(at)
            .map_err(|_| DocumentError::AmbiguousProjection)?
            .content_range();
        if at.saturating_sub(line.start) > CONTEXT_BYTES {
            return Ok(true);
        }
        let before = self
            .projection()
            .text_tree()
            .slice(line.start..at)
            .map_err(DocumentError::FormattedTextStorage)?;
        Ok(before.chars().any(|ch| {
            !ch.is_ascii_digit()
                && !matches!(
                    ch,
                    ' ' | '\t' | '-' | '*' | '_' | '+' | '=' | '#' | '>' | ':' | '|' | '.' | ')'
                )
        }))
    }

    fn recognize_markdown(
        &self,
        caret: usize,
        input: &str,
    ) -> Result<Option<Recognized>, DocumentError> {
        if self.format() != Format::Markdown
            || !input.ends_with([' ', '*', '_', '~', '`', ')', '-', '>'])
        {
            return Ok(None);
        }
        let lines = self.hard_line_snapshot();
        let line = lines
            .line_at_offset(caret)
            .map_err(|_| DocumentError::AmbiguousProjection)?
            .content_range();
        let mut start = line.start.max(caret.saturating_sub(CONTEXT_BYTES));
        while !self
            .projection()
            .text_tree()
            .is_char_boundary(start)
            .map_err(DocumentError::FormattedTextStorage)?
        {
            start += 1;
        }
        let prefix = self
            .projection()
            .text_tree()
            .slice(start..caret)
            .map_err(DocumentError::FormattedTextStorage)?;
        let in_table = self.projection().table_cell_at(caret).is_some();
        let raw_cell = in_table && self.raw_table_prose(&(caret..caret));
        if !in_table && (prefix.ends_with("```") || prefix.ends_with("~~~")) {
            if let Some(fence) =
                self.recognize_markdown_fence(caret, prefix.chars().next_back().unwrap())?
            {
                return Ok(Some(Recognized::Conversion(fence)));
            }
        }
        if !in_table && start == line.start {
            let marker = prefix.strip_suffix(' ');
            let heading =
                marker.is_some_and(|m| (1..=6).contains(&m.len()) && m.bytes().all(|b| b == b'#'));
            // A leading hyphen in an existing bullet's body is text. List
            // nesting is an explicit Tab action, not a side effect of typing.
            let literal_hyphen = marker == Some("-")
                && super::super::edit_boundary::paragraph_at(self, start)?.is_some_and(|block| {
                    block.range.start == start
                        && matches!(
                            block.kind,
                            super::super::BlockKind::ListItem {
                                ordered: false,
                                item_start: true,
                                ..
                            }
                        )
                });
            let bullet = matches!(marker, Some("-" | "*" | "+")) && !literal_hyphen;
            let quote = marker == Some(">");
            let task = matches!(marker, Some("[ ]" | "[x]" | "[X]"))
                && self.can_set_task_list(start..start)
                && self
                    .checkbox_at(start, BoundaryAffinity::Downstream)
                    .is_none()
                && super::super::edit_boundary::paragraph_at(self, start)?.is_some_and(|block| {
                    block.range.start == start
                        && matches!(
                            block.kind,
                            super::super::BlockKind::ListItem {
                                item_start: true,
                                ..
                            }
                        )
                });
            let ordered = marker.is_some_and(|m| {
                let digits = m
                    .strip_suffix('.')
                    .or_else(|| m.strip_suffix(')'))
                    .unwrap_or("");
                (1..=9).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
            });
            let rule =
                (prefix == "---" || matches!(marker, Some("___" | "***"))) && caret == line.end;
            // A marker typed (or pasted) as the whole body of an empty list
            // item's first paragraph, or of an empty quoted paragraph, repeats
            // the structure that Enter already continued. It continues that
            // item or quote instead of nesting a new list or quote; Tab nests.
            if bullet || ordered || quote {
                if let Some(block) = super::super::edit_boundary::paragraph_at(self, start)? {
                    let whole = block.range.start == start && block.range.end == caret;
                    let same_list = matches!(block.kind,
                        super::super::BlockKind::ListItem { ordered: item_ordered, item_start: true, .. }
                            if item_ordered == ordered);
                    let quoted = quote && block.quote_depth > 0;
                    if whole && ((bullet || ordered) && same_list || quoted) {
                        if let Some(mut patch) = self.markdown_literal_syntax(start..caret)? {
                            patch.replacement.clear();
                            return Ok(Some(Recognized::Conversion(Recognition {
                                patches: vec![patch],
                                edits: vec![TextEdit::new(start..caret, "")],
                                caret: start,
                                exit_source: None,
                            })));
                        }
                    }
                }
            }
            if heading || bullet || quote || ordered || rule || task {
                if let Some(patch) = self.markdown_literal_syntax(start..caret)? {
                    let at = if let Some(block) =
                        super::super::edit_boundary::paragraph_at(self, start)?
                            .filter(|block| block.range.start == start)
                    {
                        self.insertion_site(
                            &block,
                            start,
                            BoundaryAffinity::Downstream,
                            super::InsertionKind::Prefix,
                        )?
                    } else {
                        patch.range.start
                    };
                    let mut patches = vec![patch];
                    // A Markdown rule must occupy its line. A passive inline
                    // rule can share that line with retained markup.
                    if at < patches[0].range.start {
                        if rule {
                            patches[0].replacement = self.encoding().encode_fragment("<hr>")?;
                        } else {
                            let marker = std::mem::take(&mut patches[0].replacement);
                            patches.insert(0, SourcePatch::primary(at..at, marker));
                        }
                    } else if rule {
                        if let Some(suffix) = self.markdown_inline_suffix(patches[0].range.end)? {
                            patches[0].replacement.clear();
                            patches.push(SourcePatch::primary(
                                suffix.end..suffix.end,
                                self.encoding().encode_fragment("<hr>")?,
                            ));
                        }
                    }
                    return Ok(Some(Recognized::Conversion(Recognition {
                        patches,
                        edits: vec![TextEdit::new(start..caret, "")],
                        caret: start,
                        exit_source: None,
                    })));
                }
            }
        }
        let Some(last) = prefix.chars().next_back() else {
            return Ok(None);
        };
        if last != '`' && !matches!(self.markdown_pending_code_delimiter(caret), Ok(None)) {
            return Ok(None);
        }
        if matches!(last, '*' | '_' | '~' | '`') {
            let width = prefix
                .bytes()
                .rev()
                .take_while(|b| *b == last as u8)
                .count();
            if (last != '`' && width > 3) || prefix.len() <= width {
                return Ok(None);
            }
            let closing = caret - width..caret;
            let body_end = prefix.len() - width;
            let marker = last.to_string().repeat(width);
            let mut search = body_end;
            while let Some(open) = prefix[..search].rfind(last) {
                let run_start = prefix[..open + 1].trim_end_matches(last).len();
                let run_end = open + 1;
                let opening_width = run_end - run_start;
                search = run_start;
                if opening_width != width {
                    // Wait for the rest of a closing bold/combined run.
                    if opening_width > width {
                        return Ok(None);
                    }
                    continue;
                }
                if run_end == body_end {
                    continue;
                }
                let opening = start + run_start..start + run_end;
                let Some(mut open_patch) = self.markdown_literal_syntax(opening.clone())? else {
                    continue;
                };
                let Some(mut close_patch) = self.markdown_literal_syntax(closing.clone())? else {
                    return Ok(None);
                };
                // A `_` run after a literal letter or digit in source cannot
                // open emphasis, and one before a literal letter or digit
                // cannot close it, so the parser would reject the conversion.
                // Visible neighbors are not enough: hidden syntax such as
                // `**` may separate them from the run in source.
                if !raw_cell
                    && last == '_'
                    && (self.literal_alphanumeric_beside(
                        opening.start,
                        open_patch.range.start,
                        true,
                    )? || self.literal_alphanumeric_beside(
                        closing.end,
                        close_patch.range.end,
                        false,
                    )?)
                {
                    return Ok(Some(Recognized::Rejected));
                }
                if raw_cell {
                    let body = &prefix[run_end..body_end];
                    if body.trim() != body
                        || !self.raw_table_prose(&(opening.start..closing.end))
                        || last == '_'
                            && (prefix[..run_start].ends_with(char::is_alphanumeric)
                                || self.underscore_is_intraword(closing.end - 1)?)
                    {
                        return Ok(None);
                    }
                    let (open, close) = match (last, width) {
                        ('*' | '_', 1) => ("<em>", "</em>"),
                        ('*' | '_', 2) => ("<strong>", "</strong>"),
                        ('*' | '_', 3) => ("<strong><em>", "</em></strong>"),
                        ('~', 1 | 2) => ("<del>", "</del>"),
                        ('`', _) => ("<code>", "</code>"),
                        _ => return Ok(None),
                    };
                    open_patch.replacement = self.encoding().encode_fragment(open)?;
                    close_patch.replacement = self.encoding().encode_fragment(close)?;
                    let end = close_patch.range.end;
                    let patches = vec![open_patch, close_patch];
                    let exit_source =
                        rebase_source_boundary(end, &patches, Association::AfterInsertion)
                            .map_err(|_| DocumentError::AmbiguousProjection)?;
                    return Ok(Some(Recognized::Conversion(Recognition {
                        patches,
                        edits: vec![TextEdit::new(opening, ""), TextEdit::new(closing, "")],
                        caret: caret - width * 2,
                        exit_source: Some(exit_source),
                    })));
                }
                // Touching delimiter runs are not always separate spans in
                // CommonMark. Join an identical, certified preceding scope
                // instead; its visible text and formatting remain unchanged.
                let bytes = self.encoding().encode_fragment(&marker)?;
                if let Some(before) = open_patch.range.start.checked_sub(bytes.len()) {
                    let spans = self
                        .projection()
                        .style_spans_for_region(&(opening.start.saturating_sub(1)..opening.start));
                    let has = |application| {
                        spans.iter().any(|span| {
                            span.range.end == opening.start && span.application == application
                        })
                    };
                    let bold = has(StyleApplication::Semantic(SemanticInlineStyle::Strong));
                    let italic = has(StyleApplication::Semantic(SemanticInlineStyle::Emphasis));
                    let code = has(StyleApplication::Semantic(SemanticInlineStyle::Code));
                    let strike = has(StyleApplication::direct(CharacterProperties {
                        strikethrough: Some(true),
                        ..Default::default()
                    }));
                    let same = match last {
                        '*' | '_' => {
                            !code
                                && !strike
                                && bold == (width >= 2)
                                && italic == (width == 1 || width == 3)
                        }
                        '~' => strike && !bold && !italic && !code,
                        '`' => code && !bold && !italic && !strike,
                        _ => false,
                    };
                    let preceding_marker = before
                        .checked_sub(self.encoding().encode_fragment(&last.to_string())?.len())
                        .and_then(|start| self.state().source.bytes_in(start..before))
                        == Some(self.encoding().encode_fragment(&last.to_string())?);
                    if same
                        && !preceding_marker
                        && self.state().source.bytes_in(before..open_patch.range.start)
                            == Some(bytes)
                    {
                        open_patch.range.start = before;
                        open_patch.replacement.clear();
                    }
                }
                let patches = if last == '`' {
                    // Code owns literal body spelling. Do not preserve prose
                    // escapes as visible backslashes inside the code span.
                    let Some(literal) =
                        self.markdown_literal_source(opening.start..closing.end, true)?
                    else {
                        return Ok(None);
                    };
                    let source = literal.range;
                    self.reject_unsafe_opaque_mapping(&(opening.start..closing.end), &source)?;
                    let joined = open_patch.replacement.is_empty();
                    vec![SourcePatch::primary(
                        if joined {
                            open_patch.range.start..source.end
                        } else {
                            source
                        },
                        self.encoding().encode_fragment(&format!(
                            "{}{}{marker}",
                            if joined { "" } else { &marker },
                            &prefix[run_end..body_end]
                        ))?,
                    )]
                } else {
                    vec![open_patch, close_patch]
                };
                let end = patches.last().unwrap().range.end;
                let exit_source =
                    rebase_source_boundary(end, &patches, Association::AfterInsertion)
                        .map_err(|_| DocumentError::AmbiguousProjection)?;
                return Ok(Some(Recognized::Conversion(Recognition {
                    patches,
                    edits: vec![TextEdit::new(opening, ""), TextEdit::new(closing, "")],
                    caret: caret - width * 2,
                    exit_source: Some(exit_source),
                })));
            }
        } else if last == ')' {
            if let Some(close) = prefix.rfind("](") {
                if let Some(open) = prefix[..close]
                    .rfind('[')
                    .filter(|open| *open == 0 || prefix.as_bytes()[open - 1] != b'!')
                {
                    if close > open + 1 {
                        let opening = start + open..start + open + 1;
                        let closing = start + close..caret;
                        if let (Some(mut a), Some(mut b)) = (
                            self.markdown_literal_syntax(opening.clone())?,
                            self.markdown_literal_syntax(closing.clone())?,
                        ) {
                            if raw_cell {
                                let destination = &prefix[close + 2..prefix.len() - 1];
                                if destination.chars().any(char::is_control)
                                    || !self.can_insert_link(opening.end..closing.start)
                                {
                                    return Ok(None);
                                }
                                a.replacement = self.html_link_opening(destination)?;
                                b.replacement = self.encoding().encode_fragment("</a>")?;
                            }
                            let exit_source = rebase_source_boundary(
                                b.range.end,
                                &[a.clone(), b.clone()],
                                Association::AfterInsertion,
                            )
                            .map_err(|_| DocumentError::AmbiguousProjection)?;
                            return Ok(Some(Recognized::Conversion(Recognition {
                                patches: vec![a, b],
                                edits: vec![
                                    TextEdit::new(opening, ""),
                                    TextEdit::new(closing.clone(), ""),
                                ],
                                caret: caret - closing.len() - 1,
                                exit_source: Some(exit_source),
                            })));
                        }
                    }
                }
            }
        }
        Ok(None)
    }

    fn recognize_markdown_fence(
        &self,
        caret: usize,
        delimiter: char,
    ) -> Result<Option<Recognition>, DocumentError> {
        let Some(block) = super::super::edit_boundary::paragraph_at(self, caret)? else {
            return Ok(None);
        };
        if block.markdown_html || block.range.len() > CONTEXT_BYTES || caret < block.range.start + 3
        {
            return Ok(None);
        }
        let marker = caret - 3..caret;
        let Some(body_source) = self.projection().source_range(block.range.clone()) else {
            return Ok(None);
        };
        if body_source.len() > CONTEXT_BYTES * 2 {
            return Ok(None);
        }
        // Only a literal body can be rewritten as code without discarding
        // hidden inline content or opaque source contributors.
        if self.markdown_literal_syntax(marker.clone())?.is_none()
            || self
                .markdown_literal_source(block.range.clone(), true)?
                .is_none()
        {
            return Ok(None);
        }
        let lines = &self.state().source_hard_lines;
        let Some(first) = lines
            .line_at_offset(body_source.start)
            .and_then(|i| lines.get(i))
        else {
            return Ok(None);
        };
        let Some(last) = lines
            .line_at_offset(body_source.end.saturating_sub(1))
            .and_then(|i| lines.get(i))
        else {
            return Ok(None);
        };
        let physical = first.start..last.end;
        if physical.len() > CONTEXT_BYTES * 2 {
            return Ok(None);
        }
        let bytes = self
            .state()
            .source
            .bytes_in(physical.clone())
            .ok_or(DocumentError::AmbiguousProjection)?;
        let decoded = self.encoding().decode_region(&bytes, physical.start)?;
        if decoded.spans.iter().any(|span| span.diagnostic.is_some()) {
            return Ok(None);
        }
        let normalized = normalize(&decoded, self.file_format());
        let end = normalized
            .endings
            .last()
            .filter(|ending| ending.source.end == physical.end)
            .map_or(physical.end, |ending| ending.source.start);
        let opening = normalized.text.split('\n').next().unwrap_or("");
        let quote = super::super::markdown_quotes::prefix(opening);
        let tail = &opening[quote..];
        let list = super::super::markdown_blocks::marker_prefix_geometry(tail);
        let indentation = tail.len() - tail.trim_start_matches([' ', '\t']).len();
        let first_prefix = &opening[..quote + list.map_or(indentation, |(bytes, _)| bytes)];
        let continued = if let Some((_, width)) = list {
            format!("{}{}", &opening[..quote], " ".repeat(width))
        } else {
            first_prefix.to_owned()
        };
        let mut body = self
            .projection()
            .text_tree()
            .slice(block.range.clone())
            .map_err(DocumentError::FormattedTextStorage)?;
        body.replace_range(
            marker.start - block.range.start..marker.end - block.range.start,
            "",
        );
        let at = if marker == block.range {
            self.markdown_body_start(&block)?
        } else {
            body_source.start
        };
        let marker_after_tags = at < body_source.start;
        let visible = if marker_after_tags {
            at..at
        } else {
            body_source.clone()
        };
        let edges = match markdown_code_style::fence_edges(&normalized, visible) {
            Ok(edges) => edges,
            Err(DocumentError::UnsupportedFormatting) => return Ok(None),
            Err(error) => return Err(error),
        };
        let suffix = edges.suffix_start;
        let language = self
            .projection()
            .default_code_language(block.range.start)
            .unwrap_or_default();
        let (opening, body, closing) =
            edges.enclose(&body, delimiter, &language, first_prefix, &continued);
        let mut edits = Vec::new();
        if edges.prefix_end.is_some() {
            if marker.start == block.range.start {
                edits.push(TextEdit::new(marker, "\n"));
            } else {
                edits.push(TextEdit::new(block.range.start..block.range.start, "\n"));
                edits.push(TextEdit::new(marker, ""));
            }
        } else {
            edits.push(TextEdit::new(marker, ""));
        }
        if suffix.is_some() {
            if caret == block.range.end {
                edits.last_mut().unwrap().replacement.push('\n');
            } else {
                edits.push(TextEdit::new(block.range.end..block.range.end, "\n"));
            }
        }
        let syntax = spell_logical_breaks(&format!("{opening}{body}{closing}"), self.file_format());
        let mut patches = vec![SourcePatch::primary(
            edges.prefix_end.unwrap_or(physical.start)..suffix.unwrap_or(end),
            self.encoding().encode_fragment(&syntax)?,
        )];
        if marker_after_tags && suffix.is_some() {
            patches.push(SourcePatch::primary(body_source, Vec::new()));
        }
        Ok(Some(Recognition {
            patches,
            edits,
            caret: block.range.start + usize::from(edges.prefix_end.is_some()),
            exit_source: None,
        }))
    }
}
