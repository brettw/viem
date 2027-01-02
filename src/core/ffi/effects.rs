//! Capture command effects against the invoking view before the next edit.
//! Only owned values cross the boundary into the lazy, immutable export.
use super::*;
use crate::command::ex_execute::{
    ApplicationRequest, ExFileRequest, ExFrontendRequest, ExInfoRequest, ExNavigation,
    ExNormalRequest, ExOptionDisplay, ExOptionName, ExOptionValue, ExOutcome, ResolvedExRange,
};
use crate::command::window::WindowRequest;
use crate::command::{clipboard::ClipboardWriteRequest, RegisterKind};

mod display;
mod export;
#[cfg(test)]
mod tests;

use export::EffectBatchExport;

#[derive(Clone, Debug)]
pub(super) struct OwnedEffectBatch {
    export: OnceLock<Result<EffectBatchExport, ViemStatus>>,
    document_id: DocumentId,
    document_revision: Revision,
    buffer_revision: Revision,
    ex_outcome: Option<CapturedEx>,
    pub(super) clipboard_writes: Vec<ClipboardWriteRequest>,
}

#[derive(Clone, Debug)]
struct OwnedResolvedPoint {
    utf8_offset: usize,
    hard_line_index: usize,
    hard_line_range: std::ops::Range<usize>,
    grapheme_column: usize,
    line_text: String,
}

#[derive(Clone, Debug)]
struct OwnedResolvedMark {
    name: char,
    point: OwnedResolvedPoint,
}

#[derive(Clone, Debug)]
struct OwnedResolvedRegister {
    name: char,
    value: crate::command::RegisterValue,
}

#[derive(Clone, Debug)]
struct OwnedResolvedJump {
    list_index: usize,
    current: bool,
    point: OwnedResolvedPoint,
}

#[derive(Clone, Debug)]
struct OwnedResolvedTextLine {
    hard_line_index: usize,
    utf8_range: std::ops::Range<usize>,
    text: String,
}

#[derive(Clone, Debug, Default)]
struct CapturedEx {
    document_changed: bool,
    navigation: Option<ExNavigation>,
    substitutions: usize,
    requests: Vec<CapturedRequest>,
}

#[derive(Clone, Debug)]
enum CapturedRequest {
    File(ExFileRequest),
    Info(CapturedInfo),
    Window(WindowRequest),
    Application {
        request: ApplicationRequest,
        startup: bool,
    },
    ScriptContinuation(u64),
    Normal(Box<ExNormalRequest>),
}

#[derive(Clone, Debug)]
enum CapturedInfo {
    Message(String),
    Options(Vec<ExOptionDisplay>),
    Marks {
        names: Vec<char>,
        marks: Vec<OwnedResolvedMark>,
    },
    Registers {
        names: Vec<char>,
        registers: Vec<OwnedResolvedRegister>,
    },
    Jumps(Vec<OwnedResolvedJump>),
    PrintLines {
        range: Box<ResolvedExRange>,
        number: bool,
        list: bool,
        lines: Vec<OwnedResolvedTextLine>,
    },
}

fn capture_resolved_point(
    document: &Document,
    snapshot: &crate::document::HardLineSnapshot,
    utf8_offset: usize,
) -> OwnedResolvedPoint {
    let line = snapshot
        .line_at_offset(utf8_offset)
        .expect("a retained command position resolves in its exact snapshot");
    let range = line.content_range();
    let grapheme_column = snapshot
        .grapheme_count(range.start..utf8_offset)
        .expect("a retained command position is a grapheme boundary");
    let line_text = snapshot
        .slice_utf8(range.clone())
        .expect("a hard-line range is a valid UTF-8 range");
    OwnedResolvedPoint {
        utf8_offset,
        hard_line_index: document
            .projection()
            .source_insertion_point(utf8_offset, true)
            .and_then(|source| document.physical_line_index_at_source(source).ok())
            .unwrap_or(0)
            .min(
                document
                    .physical_source_line_number_count()
                    .saturating_sub(1),
            ),
        hard_line_range: range,
        grapheme_column,
        line_text,
    }
}

impl CapturedInfo {
    fn capture(
        request: ExInfoRequest,
        document: &Document,
        commands: &crate::command::CommandInterpreter,
        clipboard: &ClipboardCommandContext,
    ) -> Self {
        match request {
            ExInfoRequest::Message(text) => Self::Message(text),
            ExInfoRequest::Options(options) => Self::Options(options),
            ExInfoRequest::Marks(requested) => {
                let snapshot = document.hard_line_snapshot();
                let resolve = |(name, offset)| OwnedResolvedMark {
                    name,
                    point: capture_resolved_point(document, &snapshot, offset),
                };
                let marks = if requested.is_empty() {
                    commands.mark_positions().map(resolve).collect()
                } else {
                    requested
                        .iter()
                        .filter_map(|requested| {
                            commands
                                .mark_positions()
                                .find(|(name, _)| name == requested)
                        })
                        .map(resolve)
                        .collect()
                };
                Self::Marks {
                    names: requested,
                    marks,
                }
            }
            ExInfoRequest::Registers(requested) => {
                let mut all;
                let names = if requested.is_empty() {
                    all = commands.stored_register_names();
                    if document.artifact_binding().is_some() {
                        all.push('%');
                    }
                    for (name, target) in [
                        ('+', ClipboardTarget::Clipboard),
                        ('*', ClipboardTarget::Primary),
                    ] {
                        if clipboard.read(target).is_some() {
                            all.push(name);
                        }
                    }
                    all.sort_unstable();
                    all.dedup();
                    &all
                } else {
                    &requested
                };
                let registers = names
                    .iter()
                    .copied()
                    .filter_map(|name| {
                        commands
                            .register_with_context(document, clipboard, name)
                            .ok()
                            .flatten()
                            .map(|value| OwnedResolvedRegister { name, value })
                    })
                    .collect();
                Self::Registers {
                    names: requested,
                    registers,
                }
            }
            ExInfoRequest::Jumps => {
                let snapshot = document.hard_line_snapshot();
                let (positions, current) = commands.jump_positions();
                Self::Jumps(
                    positions
                        .iter()
                        .enumerate()
                        .map(|(list_index, offset)| OwnedResolvedJump {
                            list_index,
                            current: current == Some(list_index),
                            point: capture_resolved_point(document, &snapshot, *offset),
                        })
                        .collect(),
                )
            }
            ExInfoRequest::PrintLines {
                range,
                number,
                list,
            } => {
                let lines = crate::command::ex_execute::addressed_text_lines(document, &range)
                    .expect("committed Ex output preserves its exact addressed units")
                    .into_iter()
                    .map(
                        |(hard_line_index, utf8_range, text)| OwnedResolvedTextLine {
                            hard_line_index,
                            utf8_range,
                            text,
                        },
                    )
                    .collect();
                Self::PrintLines {
                    range,
                    number,
                    list,
                    lines,
                }
            }
        }
    }
}

impl CapturedEx {
    fn capture(
        mut ex: ExOutcome,
        document: &Document,
        commands: &crate::command::CommandInterpreter,
        clipboard: &ClipboardCommandContext,
    ) -> Self {
        if matches!(ex.navigation, Some(ExNavigation::PhysicalSourceOffset(_))) {
            ex.navigation = Some(ExNavigation::TextOffset(commands.cursor()));
        }
        let options = ex
            .option_effects
            .into_iter()
            .filter(|effect| {
                matches!(
                    effect.name,
                    ExOptionName::KeyModel
                        | ExOptionName::SelectMode
                        | ExOptionName::AutoSelect
                        | ExOptionName::ShiftSelect
                )
            })
            .map(|effect| ExOptionDisplay {
                name: effect.name,
                value: effect.new_value,
            })
            .collect::<Vec<_>>();
        if !options.is_empty() {
            ex.frontend_requests
                .push(ExFrontendRequest::Info(ExInfoRequest::Options(options)));
        }
        let requests = ex
            .frontend_requests
            .into_iter()
            .map(|request| match request {
                ExFrontendRequest::Info(info) => CapturedRequest::Info(CapturedInfo::capture(
                    info, document, commands, clipboard,
                )),
                ExFrontendRequest::File(file) => CapturedRequest::File(file),
                ExFrontendRequest::Window(window) => CapturedRequest::Window(window),
                ExFrontendRequest::Application(request) => CapturedRequest::Application {
                    request,
                    startup: false,
                },
                ExFrontendRequest::StartupApplication(request) => CapturedRequest::Application {
                    request,
                    startup: true,
                },
                ExFrontendRequest::ScriptContinuation(token) => {
                    CapturedRequest::ScriptContinuation(token)
                }
                ExFrontendRequest::Normal(normal) => CapturedRequest::Normal(normal),
            })
            .collect();
        CapturedEx {
            document_changed: ex.document_changed,
            navigation: ex.navigation,
            substitutions: ex.substitutions,
            requests,
        }
    }
}

impl OwnedEffectBatch {
    pub(super) fn from_command(
        document: &Document,
        commands: &crate::command::CommandInterpreter,
        clipboard: &ClipboardCommandContext,
        command: Option<CommandOutput>,
    ) -> Option<Self> {
        let mut command = command?;
        if let Some(message) = display::command_diagnostic(&command.status) {
            let requests = &mut command
                .ex_outcome
                .get_or_insert_with(ExOutcome::default)
                .frontend_requests;
            let duplicate = requests.iter().any(|request| {
                matches!(request, ExFrontendRequest::Info(ExInfoRequest::Message(existing)) if existing == &message)
            });
            if !duplicate {
                requests.push(ExFrontendRequest::Info(ExInfoRequest::Message(message)));
            }
        }
        if command.ex_outcome.is_none() && command.clipboard_writes.is_empty() {
            return None;
        }
        let ex_outcome = command
            .ex_outcome
            .map(|ex| CapturedEx::capture(ex, document, commands, clipboard));
        Some(Self {
            export: OnceLock::new(),
            document_id: document.id(),
            document_revision: document.revision(),
            buffer_revision: document
                .revision_of(document.kind_for(document.default_presentation())),
            ex_outcome,
            clipboard_writes: command.clipboard_writes,
        })
    }

    pub(super) fn view(
        &self,
        handle: ViemEffectBatchHandle,
    ) -> Result<ViemEffectBatchView, ViemStatus> {
        self.export
            .get_or_init(|| EffectBatchExport::build(handle, self))
            .as_ref()
            .map(EffectBatchExport::view)
            .map_err(|error| *error)
    }
}
