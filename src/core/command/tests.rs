use super::*;
use crate::document::{Encoding, Format};
use crate::layout::{LayoutEngine, MockTextMeasurementProvider, ViewLayout};

fn line_start(text: &str, offset: usize) -> usize {
    let document = Document::new(text);
    super::line_start(&document.hard_line_snapshot(), offset)
}

fn nth_line_start(text: &str, one_based: usize) -> usize {
    let document = Document::new(text);
    super::nth_line_start(&document.hard_line_snapshot(), one_based)
}

fn forced_mac_source(text: &str, format: Format) -> Vec<u8> {
    if format == Format::Markdown {
        text.replace('\r', "\r\r").into_bytes()
    } else {
        text.as_bytes().to_vec()
    }
}

fn forced_mac_document(format: Format, encoding: Encoding) -> Document {
    Document::from_bytes_with_file_format(
        forced_mac_source("a\rb\nc", format),
        encoding,
        format,
        FileFormat::Mac,
    )
    .unwrap()
}

fn keys(commands: &mut CommandInterpreter, document: &mut Document, input: &str) -> CommandOutput {
    let mut output = CommandOutput::complete();
    for character in input.chars() {
        output = commands
            .handle(document, InputEvent::key(character))
            .unwrap_or_else(|error| panic!("key {character:?} failed: {error:?}"));
    }
    output
}

fn key(commands: &mut CommandInterpreter, document: &mut Document, input: Key) -> CommandOutput {
    commands.handle(document, InputEvent::Key(input)).unwrap()
}

fn layout_snapshot(document: &Document, width: f32) -> LayoutSnapshot {
    let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(width, 500.0);
    engine.relayout(document, &mut view).unwrap();
    view.snapshot().unwrap().clone()
}

fn layout_key(
    commands: &mut CommandInterpreter,
    document: &mut Document,
    context: &mut LayoutCommandContext<'_>,
    key: Key,
) -> CommandOutput {
    commands
        .handle_with_layout(document, InputEvent::Key(key), context)
        .unwrap()
}

fn layout_keys(
    commands: &mut CommandInterpreter,
    document: &mut Document,
    width: f32,
    input: &[Key],
) -> CommandOutput {
    let snapshot = layout_snapshot(document, width);
    let mut context =
        LayoutCommandContext::new(&snapshot, true, Viewport::new(0.0, 500.0).unwrap());
    let mut output = CommandOutput::complete();
    for key in input {
        output = layout_key(commands, document, &mut context, *key);
    }
    output
}

mod block;
mod block_edit;
mod block_repeat;
mod counts;
mod insert;
mod line_endings;
mod navigation;
mod operators;
mod registers;
mod repeat;
mod replay;
mod search;
mod visual;
