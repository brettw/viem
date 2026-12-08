//! Open untrusted bytes in every format/encoding/line-ending policy, then run
//! the read-only consumers that act on a freshly opened document.
#![no_main]
use libfuzzer_sys::fuzz_target;
use viem_core::document::{Document, Encoding, FileFormat, Format};

/// Selector 1 opens Markdown and then shows it with Preview off (literal Code).
fn open(selector: u8, bytes: &[u8]) -> Option<Document> {
    let format = match selector & 3 {
        0 | 1 => Format::Markdown,
        2 => Format::Code,
        _ => Format::PlainText,
    };
    let encoding = match (selector >> 2) & 7 {
        4 => Some(Encoding::Utf8),
        5 => Some(Encoding::Latin1),
        6 => Some(Encoding::Utf16Le),
        7 => Some(Encoding::Utf16Be),
        _ => None,
    };
    let file_format = match (selector >> 5) & 3 {
        1 => Some(FileFormat::Unix),
        2 => Some(FileFormat::Dos),
        3 => Some(FileFormat::Mac),
        _ => None,
    };
    let bytes = bytes.to_vec();
    let document = match (encoding, file_format) {
        (Some(e), Some(f)) => Document::from_bytes_with_file_format(bytes, e, format, f),
        (Some(e), None) => Document::from_bytes(bytes, e, format),
        (None, Some(f)) => Document::from_bytes_detect_encoding_with_file_format(bytes, format, f),
        (None, None) => Document::from_bytes_detect_encoding(bytes, format),
    };
    let mut document = document.ok()?;
    if selector & 3 == 1 {
        document
            .set_view_format(Format::Code)
            .expect("a freshly opened Markdown document must show its source");
    }
    Some(document)
}

fuzz_target!(|data: &[u8]| {
    let Some((&selector, bytes)) = data.split_first() else {
        return;
    };
    let Some(mut document) = open(selector, bytes) else {
        return;
    };
    // Identity: opening without an edit reproduces the exact artifact.
    assert_eq!(document.source_bytes(), bytes, "open must preserve source bytes");
    let text_len = document.text().len();
    let _ = document.decoding_diagnostics();
    let _ = document.prepare_html_export().render();
    // Toggling Preview reprojects the same source and never converts it.
    if selector & 3 <= 1 {
        let (shown, other) = match document.format() {
            Format::Markdown => (Format::Markdown, Format::Code),
            _ => (Format::Code, Format::Markdown),
        };
        if document.set_view_format(other).is_ok() {
            assert_eq!(document.source_bytes(), bytes, "Preview toggle must preserve bytes");
            let _ = document.prepare_html_export().render();
            let _ = document.set_view_format(shown);
            assert_eq!(document.source_bytes(), bytes, "Preview toggle must preserve bytes");
        }
    }
    let _ = text_len;
});
