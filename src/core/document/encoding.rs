use super::{DocumentError, Revision};
use std::ops::Range;

/// Bounds local conversion work and mapping metadata independently of lines.
pub(crate) const MAPPING_CHUNK_BYTES: usize = 4096;

/// Encoding of the authoritative textual source artifact.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Encoding {
    Utf8,
    Latin1,
    Utf16Le,
    Utf16Be,
}

/// Policy used when a document is created or explicitly changes its BOM.
/// Opening with [`BomPolicy::Preserve`] never changes the original bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BomPolicy {
    Preserve,
    Always,
    Never,
}

/// Why a source byte range could not be decoded as a Unicode scalar value.
///
/// Malformed input is not rejected or normalized away. Each diagnostic is
/// projected as one visible U+FFFD item whose provenance covers the exact
/// opaque source bytes described by the diagnostic.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DecodingDiagnosticKind {
    InvalidUtf8Sequence,
    TruncatedUtf8Sequence,
    UnpairedUtf16HighSurrogate,
    UnpairedUtf16LowSurrogate,
    TruncatedUtf16CodeUnit,
}

/// A read-only decoding diagnostic expressed in both source-byte and current
/// formatted-text coordinates.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DecodingDiagnostic {
    pub revision: Revision,
    pub encoding: Encoding,
    pub kind: DecodingDiagnosticKind,
    pub source_range: Range<usize>,
    pub formatted_range: Range<usize>,
}

#[derive(Clone, Debug)]
pub(crate) struct DecodedText {
    pub(crate) text: String,
    pub(crate) spans: Vec<DecodedSpan>,
    /// Absolute start of the payload, after any artifact BOM.
    pub(crate) source_start: usize,
    pub(crate) encoding: Encoding,
}

#[derive(Clone, Debug)]
pub(crate) struct DecodedSpan {
    pub(crate) decoded: Range<usize>,
    pub(crate) source: Range<usize>,
    pub(crate) diagnostic: Option<DecodingDiagnosticKind>,
}

impl Encoding {
    pub(crate) fn scalar_source_width(self, ch: char) -> usize {
        match self {
            Self::Utf8 => ch.len_utf8(),
            Self::Latin1 => 1,
            Self::Utf16Le | Self::Utf16Be => ch.len_utf16() * 2,
        }
    }

    pub(crate) fn encoded_text_len(self, text: &str) -> usize {
        match self {
            Self::Utf8 => text.len(),
            _ => text.chars().map(|ch| self.scalar_source_width(ch)).sum(),
        }
    }

    /// Select the initial textual encoding without interpreting or rewriting
    /// the authoritative source bytes.
    ///
    /// Supported BOMs take precedence, including when their following payload
    /// is malformed. Without a BOM, a wholly valid UTF-8 source selects UTF-8;
    /// every other byte sequence uses the editor's existing ISO-8859-1
    /// fallback. Deliberately no BOM-less UTF-16 or statistical charset
    /// guessing is performed.
    pub fn detect(bytes: &[u8]) -> Self {
        Self::detect_with_utf8(bytes).0
    }

    /// Retain the validation result so opening a BOM-less UTF-8 artifact
    /// doesn't have to scan it again.
    fn detect_with_utf8(bytes: &[u8]) -> (Self, Option<&str>) {
        for encoding in [Self::Utf8, Self::Utf16Le, Self::Utf16Be] {
            if bytes.starts_with(encoding.bom_bytes()) {
                return (encoding, None);
            }
        }
        match std::str::from_utf8(bytes) {
            Ok(valid) => (Self::Utf8, Some(valid)),
            Err(_) => (Self::Latin1, None),
        }
    }

    pub(crate) fn detect_and_decode(bytes: &[u8]) -> Result<DecodedText, DocumentError> {
        let (encoding, valid) = Self::detect_with_utf8(bytes);
        let Some(valid) = valid else {
            return encoding.decode(bytes);
        };
        record_decode(bytes.len(), false);
        let mut decoded = DecodedText::new(encoding, 0);
        decoded.push_valid_utf8(0, valid);
        Ok(decoded)
    }

    pub(crate) fn decode(self, bytes: &[u8]) -> Result<DecodedText, DocumentError> {
        record_decode(bytes.len(), false);
        match self {
            Self::Utf16Le if bytes.starts_with(Self::Utf16Be.bom_bytes()) => {
                return Err(DocumentError::MismatchedBom)
            }
            Self::Utf16Be if bytes.starts_with(Self::Utf16Le.bom_bytes()) => {
                return Err(DocumentError::MismatchedBom)
            }
            _ => {}
        }
        let payload = bytes.strip_prefix(self.bom_bytes()).unwrap_or(bytes);
        Ok(self.decode_payload(payload, bytes.len() - payload.len()))
    }

    /// A region never owns the artifact BOM, even at offset zero. Its first
    /// scalar is content and all source ranges are snapshot-absolute.
    pub(crate) fn decode_region(
        self,
        bytes: &[u8],
        source_origin: usize,
    ) -> Result<DecodedText, DocumentError> {
        record_decode(bytes.len(), true);
        source_origin
            .checked_add(bytes.len())
            .ok_or(DocumentError::InternalInconsistency)?;
        Ok(self.decode_payload(bytes, source_origin))
    }

    fn decode_payload(self, bytes: &[u8], origin: usize) -> DecodedText {
        let mut decoded = DecodedText::new(self, origin);
        match self {
            Self::Utf8 => decoded.decode_utf8(bytes),
            Self::Latin1 => decoded.decode_latin1(bytes),
            Self::Utf16Le => decoded.decode_utf16(bytes, u16::from_le_bytes),
            Self::Utf16Be => decoded.decode_utf16(bytes, u16::from_be_bytes),
        }
        decoded
    }

    pub(super) fn can_encode(self, ch: char) -> bool {
        match self {
            Self::Latin1 => ch <= '\u{ff}',
            Self::Utf8 | Self::Utf16Le | Self::Utf16Be => true,
        }
    }

    pub(crate) fn encode_fragment(self, text: &str) -> Result<Vec<u8>, DocumentError> {
        match self {
            Self::Utf8 => Ok(text.as_bytes().to_vec()),
            Self::Latin1 => {
                let mut result = Vec::with_capacity(text.len());
                for ch in text.chars() {
                    if !self.can_encode(ch) {
                        return Err(DocumentError::UnrepresentableCharacter {
                            encoding: self,
                            character: ch,
                        });
                    }
                    result.push(ch as u8);
                }
                Ok(result)
            }
            Self::Utf16Le | Self::Utf16Be => {
                let mut result = Vec::with_capacity(text.len() * 2);
                for unit in text.encode_utf16() {
                    let bytes = if self == Self::Utf16Le {
                        unit.to_le_bytes()
                    } else {
                        unit.to_be_bytes()
                    };
                    result.extend_from_slice(&bytes);
                }
                Ok(result)
            }
        }
    }

    pub(crate) fn bom_bytes(self) -> &'static [u8] {
        match self {
            Self::Utf8 => &[0xef, 0xbb, 0xbf],
            Self::Latin1 => &[],
            Self::Utf16Le => &[0xff, 0xfe],
            Self::Utf16Be => &[0xfe, 0xff],
        }
    }
}

fn record_decode(bytes: usize, regional: bool) {
    super::work_statistics::record(|stats| {
        stats.source_decode_calls += 1;
        stats.source_decoded_bytes += bytes;
        if regional {
            stats.source_region_decoded_bytes += bytes;
        }
    });
}

impl DecodedText {
    fn new(encoding: Encoding, source_start: usize) -> Self {
        Self {
            encoding,
            source_start,
            text: String::new(),
            spans: Vec::new(),
        }
    }

    /// Compatibility iteration for format parsers: scalar records are values
    /// produced on demand, never a second retained table.
    pub(crate) fn scalar_spans(&self) -> impl Iterator<Item = DecodedSpan> + '_ {
        self.spans.iter().flat_map(move |span| {
            self.text[span.decoded.clone()].char_indices().scan(
                span.source.start,
                move |source, (at, ch)| {
                    let width = if span.diagnostic.is_some() {
                        span.source.len()
                    } else {
                        self.encoding.scalar_source_width(ch)
                    };
                    let result = DecodedSpan {
                        decoded: span.decoded.start + at..span.decoded.start + at + ch.len_utf8(),
                        source: *source..*source + width,
                        diagnostic: span.diagnostic,
                    };
                    *source += width;
                    Some(result)
                },
            )
        })
    }

    /// Map an exact decoded UTF-8 boundary back into source bytes. At the
    /// beginning this deliberately returns the first byte after a BOM.
    pub(crate) fn source_boundary(&self, decoded: usize) -> Option<usize> {
        if decoded == 0 {
            return Some(self.source_start);
        }
        let index = self
            .spans
            .partition_point(|span| span.decoded.end < decoded);
        let span = self.spans.get(index)?;
        if decoded == span.decoded.end {
            return Some(span.source.end);
        }
        if span.diagnostic.is_some() {
            return None;
        }
        let prefix = self.text.get(span.decoded.start..decoded)?;
        Some(span.source.start + self.encoding.encoded_text_len(prefix))
    }

    fn decode_utf8(&mut self, mut bytes: &[u8]) {
        let mut source = self.source_start;
        while !bytes.is_empty() {
            let error = match std::str::from_utf8(bytes) {
                Ok(valid) => {
                    self.push_valid_utf8(source, valid);
                    return;
                }
                Err(error) => error,
            };
            let (valid, rest) = bytes.split_at(error.valid_up_to());
            self.push_valid_utf8(
                source,
                std::str::from_utf8(valid).expect("valid UTF-8 prefix"),
            );
            source += valid.len();

            // A truncated final sequence is one opaque item. Otherwise Rust
            // reports the exact length of the ill-formed prefix.
            let (width, kind) = match error.error_len() {
                Some(n) => (n, DecodingDiagnosticKind::InvalidUtf8Sequence),
                None => (rest.len(), DecodingDiagnosticKind::TruncatedUtf8Sequence),
            };
            self.push_opaque(source..source + width, kind);
            source += width;
            bytes = &rest[width..];
        }
    }

    fn decode_latin1(&mut self, bytes: &[u8]) {
        self.text.reserve(bytes.len());
        let mut run_start = self.text.len();
        for (index, &byte) in bytes.iter().enumerate() {
            self.push_char(&mut run_start, char::from(byte), self.source_start + index);
        }
        self.finish_run(run_start, self.source_start + bytes.len());
    }

    fn decode_utf16(&mut self, bytes: &[u8], read: impl Fn([u8; 2]) -> u16) {
        let (pairs, trailing) = bytes.as_chunks::<2>();
        let mut source = self.source_start;
        let mut run_start = self.text.len();
        for scalar in char::decode_utf16(pairs.iter().copied().map(read)) {
            match scalar {
                Ok(ch) => {
                    self.push_char(&mut run_start, ch, source);
                    source += ch.len_utf16() * 2;
                }
                Err(error) => {
                    let kind = if error.unpaired_surrogate() < 0xdc00 {
                        DecodingDiagnosticKind::UnpairedUtf16HighSurrogate
                    } else {
                        DecodingDiagnosticKind::UnpairedUtf16LowSurrogate
                    };
                    self.finish_run(run_start, source);
                    self.push_opaque(source..source + 2, kind);
                    run_start = self.text.len();
                    source += 2;
                }
            }
        }
        self.finish_run(run_start, source);
        if !trailing.is_empty() {
            self.push_opaque(
                source..source + 1,
                DecodingDiagnosticKind::TruncatedUtf16CodeUnit,
            );
        }
    }

    fn push_valid_utf8(&mut self, source: usize, valid: &str) {
        let decoded = self.text.len();
        self.text.push_str(valid);
        let mut start = 0;
        while start < valid.len() {
            let mut end = (start + MAPPING_CHUNK_BYTES).min(valid.len());
            while !valid.is_char_boundary(end) {
                end -= 1;
            }
            self.push_regular_span(decoded + start..decoded + end, source + start..source + end);
            start = end;
        }
    }

    /// Keep one unfinished run of valid scalars. Only touch the span table
    /// at a chunk limit, a decoding error or the end of the input.
    #[inline(always)]
    fn push_char(&mut self, run_start: &mut usize, ch: char, source: usize) {
        if self.text.len() - *run_start + ch.len_utf8() > MAPPING_CHUNK_BYTES {
            self.finish_run(*run_start, source);
            *run_start = self.text.len();
        }
        self.text.push(ch);
    }

    fn finish_run(&mut self, run_start: usize, source_end: usize) {
        if run_start == self.text.len() {
            return;
        }
        let source_start = self
            .spans
            .last()
            .map_or(self.source_start, |span| span.source.end);
        self.push_regular_span(run_start..self.text.len(), source_start..source_end);
    }

    fn push_regular_span(&mut self, decoded: Range<usize>, source: Range<usize>) {
        self.spans.push(DecodedSpan {
            decoded,
            source,
            diagnostic: None,
        });
    }

    fn push_opaque(&mut self, source: Range<usize>, kind: DecodingDiagnosticKind) {
        let start = self.text.len();
        self.text.push('\u{fffd}');
        self.spans.push(DecodedSpan {
            decoded: start..self.text.len(),
            source,
            diagnostic: Some(kind),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whole_artifacts_consume_a_leading_bom() {
        for encoding in [Encoding::Utf8, Encoding::Utf16Le, Encoding::Utf16Be] {
            let bom = encoding.bom_bytes();
            let whole = encoding.decode(bom).unwrap();
            assert!(whole.text.is_empty());
            assert_eq!(whole.source_boundary(0), Some(bom.len()));
            for origin in [0, 17] {
                let region = encoding.decode_region(bom, origin).unwrap();
                assert_eq!(region.text, "\u{feff}");
                assert_eq!(region.source_boundary(0), Some(origin));
                assert_eq!(region.source_boundary(1), None);
                assert_eq!(region.source_boundary(3), Some(origin + bom.len()));
                assert_eq!(region.source_boundary(4), None);
            }
        }
        for (encoding, opposite) in [
            (Encoding::Utf16Le, Encoding::Utf16Be),
            (Encoding::Utf16Be, Encoding::Utf16Le),
        ] {
            let bytes = opposite.bom_bytes();
            assert!(matches!(
                encoding.decode(bytes),
                Err(DocumentError::MismatchedBom)
            ));
            assert_eq!(encoding.decode_region(bytes, 0).unwrap().text, "\u{fffe}");
        }
    }

    #[test]
    fn malformed_utf16_does_not_consume_a_following_pair_or_dangling_byte() {
        use DecodingDiagnosticKind::*;
        for encoding in [Encoding::Utf16Le, Encoding::Utf16Be] {
            let mut bytes = Vec::new();
            for unit in [0xd800_u16, 0xd83d, 0xde00, 0xdc00, 0xd800] {
                bytes.extend(if encoding == Encoding::Utf16Le {
                    unit.to_le_bytes()
                } else {
                    unit.to_be_bytes()
                });
            }
            bytes.push(0xff);
            let region = encoding.decode_region(&bytes, 8).unwrap();
            assert_eq!(region.text, "�😀���");
            let spans: Vec<_> = region
                .scalar_spans()
                .map(|s| (s.source, s.diagnostic))
                .collect();
            assert_eq!(
                spans,
                [
                    (8..10, Some(UnpairedUtf16HighSurrogate)),
                    (10..14, None),
                    (14..16, Some(UnpairedUtf16LowSurrogate)),
                    (16..18, Some(UnpairedUtf16HighSurrogate)),
                    (18..19, Some(TruncatedUtf16CodeUnit)),
                ]
            );
            for span in region.scalar_spans() {
                assert_eq!(
                    region.source_boundary(span.decoded.start),
                    Some(span.source.start)
                );
                assert_eq!(
                    region.source_boundary(span.decoded.end),
                    Some(span.source.end)
                );
                assert_eq!(region.source_boundary(span.decoded.start + 1), None);
            }
        }
    }

    #[test]
    fn regular_encoding_mappings_are_bounded_runs_with_exact_scalar_boundaries() {
        for encoding in [
            Encoding::Utf8,
            Encoding::Latin1,
            Encoding::Utf16Le,
            Encoding::Utf16Be,
        ] {
            let small = if encoding == Encoding::Latin1 {
                "aé\r\nÿ"
            } else {
                "aé😀e\u{301}\r\n"
            };
            let text = small.repeat(20_000);
            let bytes = encoding.encode_fragment(&text).unwrap();
            let decoded = encoding.decode(&bytes).unwrap();
            assert_eq!(decoded.text, text);
            assert!(decoded.spans.len() <= text.len().div_ceil(MAPPING_CHUNK_BYTES - 4));
            assert!(decoded
                .spans
                .iter()
                .all(|span| span.decoded.len() <= MAPPING_CHUNK_BYTES));
            let mut source = 0;
            for span in decoded.scalar_spans() {
                assert_eq!(span.source.start, source);
                if span.decoded.start < 100 || span.decoded.start % 127 == 0 {
                    assert_eq!(decoded.source_boundary(span.decoded.start), Some(source));
                }
                let ch = decoded.text[span.decoded.clone()].chars().next().unwrap();
                source += encoding.scalar_source_width(ch);
                assert_eq!(span.source.end, source);
                if span.decoded.start < 100 {
                    for interior in span.decoded.start + 1..span.decoded.end {
                        assert_eq!(decoded.source_boundary(interior), None);
                    }
                }
            }
            assert_eq!(decoded.source_boundary(text.len()), Some(bytes.len()));
        }
    }

    #[test]
    fn regional_mappings_keep_multibyte_characters_whole_at_the_chunk_limit() {
        let prefix = "x".repeat(MAPPING_CHUNK_BYTES - 1);
        for (encoding, tail) in [
            (Encoding::Latin1, "é"),
            (Encoding::Utf16Le, "😀"),
            (Encoding::Utf16Be, "😀"),
        ] {
            let text = format!("{prefix}{tail}");
            let bytes = encoding.encode_fragment(&text).unwrap();
            let origin = 17;
            let split = origin + encoding.encoded_text_len(&prefix);
            let decoded = encoding.decode_region(&bytes, origin).unwrap();
            assert_eq!(decoded.text, text);
            assert_eq!(decoded.spans.len(), 2);
            assert_eq!(decoded.spans[0].source, origin..split);
            assert_eq!(decoded.spans[1].source, split..origin + bytes.len());
            assert_eq!(decoded.source_boundary(prefix.len()), Some(split));
            assert_eq!(decoded.source_boundary(prefix.len() + 1), None);
            assert_eq!(
                decoded.source_boundary(text.len()),
                Some(origin + bytes.len())
            );
        }
    }

    #[test]
    fn latin1_is_iso_8859_1_not_windows_1252() {
        let decoded = Encoding::Latin1.decode(&[0x41, 0x80, 0xe9, 0xff]).unwrap();
        assert_eq!(decoded.text, "A\u{80}\u{e9}\u{ff}");
        assert_eq!(
            Encoding::Latin1.encode_fragment(&decoded.text).unwrap(),
            [0x41, 0x80, 0xe9, 0xff]
        );
    }

    #[test]
    fn detection_is_bom_first_then_strict_utf8_then_latin1() {
        assert_eq!(Encoding::detect(&[]), Encoding::Utf8);
        assert_eq!(Encoding::detect(b"plain UTF-8"), Encoding::Utf8);
        assert_eq!(Encoding::detect("café 😀".as_bytes()), Encoding::Utf8);
        assert_eq!(
            Encoding::detect(&[0xef, 0xbb, 0xbf, 0xff]),
            Encoding::Utf8,
            "a supported BOM owns detection even when its payload is malformed"
        );
        assert_eq!(Encoding::detect(&[0xff, 0xfe, b'A', 0]), Encoding::Utf16Le);
        assert_eq!(Encoding::detect(&[0xfe, 0xff, 0, b'A']), Encoding::Utf16Be);
        assert_eq!(Encoding::detect(b"caf\xe9"), Encoding::Latin1);
        assert_eq!(
            Encoding::detect(&[0xf0, 0x28, 0x8c, 0x28]),
            Encoding::Latin1
        );
        assert_eq!(
            Encoding::detect(&[b'A', 0, b'B', 0]),
            Encoding::Utf8,
            "BOM-less UTF-16 is intentionally not guessed"
        );
    }

    #[test]
    fn utf16_both_endiannesses_and_surrogates() {
        let le = [0xff, 0xfe, 0x41, 0x00, 0x3d, 0xd8, 0x00, 0xde];
        let be = [0xfe, 0xff, 0x00, 0x41, 0xd8, 0x3d, 0xde, 0x00];
        assert_eq!(Encoding::Utf16Le.decode(&le).unwrap().text, "A😀");
        assert_eq!(Encoding::Utf16Be.decode(&be).unwrap().text, "A😀");
    }

    #[test]
    fn malformed_utf8_is_visible_and_keeps_exact_source_extents() {
        let decoded = Encoding::Utf8
            .decode(&[b'a', 0xf0, 0x9f, b'b', 0xe2, 0x82])
            .unwrap();
        assert_eq!(decoded.text, "a\u{fffd}b\u{fffd}");
        let opaque: Vec<_> = decoded
            .spans
            .iter()
            .filter(|span| span.diagnostic.is_some())
            .map(|span| (span.diagnostic.unwrap(), span.source.clone()))
            .collect();
        assert_eq!(
            opaque,
            [
                (DecodingDiagnosticKind::InvalidUtf8Sequence, 1..3),
                (DecodingDiagnosticKind::TruncatedUtf8Sequence, 4..6),
            ]
        );
    }

    #[test]
    fn malformed_utf16_units_are_visible_and_keep_exact_source_extents() {
        // BOM, unpaired high surrogate, A, unpaired low surrogate, odd byte.
        let bytes = [0xff, 0xfe, 0x00, 0xd8, 0x41, 0x00, 0x00, 0xdc, 0xab];
        let decoded = Encoding::Utf16Le.decode(&bytes).unwrap();
        assert_eq!(decoded.text, "\u{fffd}A\u{fffd}\u{fffd}");
        let opaque: Vec<_> = decoded
            .spans
            .iter()
            .filter(|span| span.diagnostic.is_some())
            .map(|span| span.source.clone())
            .collect();
        assert_eq!(opaque, [2..4, 6..8, 8..9]);
    }
}
