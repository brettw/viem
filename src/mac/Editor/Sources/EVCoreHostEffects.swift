import AppKit
import CViemCore
import ViemAppShell
import Foundation

@MainActor
protocol EVPasteboardAccess: AnyObject {
    var viemGeneration: UInt64 { get }
    var viemIsWritable: Bool { get }
    func viemString() -> String?
    func viemCanReadString() -> Bool
    @discardableResult func viemClearContents() -> Int
    @discardableResult func viemSetString(_ string: String) -> Bool
    func viemData(forType type: NSPasteboard.PasteboardType) -> Data?
    @discardableResult func viemWrite(_ content: EVClipboardRepresentations) -> Bool
}

extension EVPasteboardAccess {
    func viemData(forType type: NSPasteboard.PasteboardType) -> Data? { nil }
    @discardableResult func viemWrite(_ content: EVClipboardRepresentations) -> Bool {
        guard viemIsWritable else { return false }
        viemClearContents()
        return viemSetString(content.plainText)
    }
}

struct EVClipboardRepresentations {
    static let fragmentType = NSPasteboard.PasteboardType("com.viem.clipboard.fragment.v1")
    let plainText: String
    var richText: Data? = nil
    var fragment: Data? = nil
}

/// Do not retain AppKit's process-wide pasteboard proxy in every surface.
/// XCTest tears down autorelease pools between cases and older proxy instances
/// can become unusable even though `NSPasteboard.general` itself remains the
/// right native target. A stable Swift owner resolves the current proxy for
/// each operation and also makes sequential surface lifetimes deterministic.
@MainActor
final class EVAppKitPasteboardAccess: EVPasteboardAccess {
    static let shared = EVAppKitPasteboardAccess()
    static let find = EVAppKitPasteboardAccess(NSPasteboard(name: .find))

    private let explicitPasteboard: NSPasteboard?

    init(_ pasteboard: NSPasteboard? = nil) {
        explicitPasteboard = pasteboard
    }

    private var nativePasteboard: NSPasteboard {
        explicitPasteboard ?? NSPasteboard.general
    }

    var viemGeneration: UInt64 { UInt64(max(nativePasteboard.changeCount, 0)) }
    var viemIsWritable: Bool { true }
    func viemString() -> String? { nativePasteboard.string(forType: .string) }
    func viemCanReadString() -> Bool {
        nativePasteboard.canReadObject(forClasses: [NSString.self])
    }
    func viemClearContents() -> Int { nativePasteboard.clearContents() }
    func viemSetString(_ string: String) -> Bool {
        nativePasteboard.setString(string, forType: .string)
    }
    func viemData(forType type: NSPasteboard.PasteboardType) -> Data? {
        nativePasteboard.data(forType: type)
    }
    @discardableResult func viemWrite(_ content: EVClipboardRepresentations) -> Bool {
        let item = NSPasteboardItem()
        guard item.setString(content.plainText, forType: .string) else { return false }
        if let data = content.richText, !item.setData(data, forType: .rtf) { return false }
        if let data = content.fragment, !item.setData(data, forType: EVClipboardRepresentations.fragmentType) { return false }
        let board = nativePasteboard
        board.clearContents()
        return board.writeObjects([item])
    }
}

/// AppKit can replace text or fulfill a promise without advancing changeCount.
/// Bind the board and representation policy now. Rust requests the data once
/// if the command actually needs it, sharing the result across both registers.
@MainActor
final class EVClipboardTurn {
    let pasteboard: any EVPasteboardAccess
    let plainOnly: Bool

    init(_ pasteboard: any EVPasteboardAccess, plainOnly: Bool) {
        self.pasteboard = pasteboard
        self.plainOnly = plainOnly
    }

    private func capture() -> (ViemClipboardPayloadHandle, UInt64) {
        // A promised representation can change ownership during the read.
        for _ in 0 ..< 2 {
            let generation = pasteboard.viemGeneration
            let string = pasteboard.viemString()
            let fragment = plainOnly || string == nil ? nil : pasteboard.viemData(forType: EVClipboardRepresentations.fragmentType)
            guard generation == pasteboard.viemGeneration else { continue }
            guard var text = string else { break }
            var handle: ViemClipboardPayloadHandle = 0
            let status = text.withUTF8 { bytes in
                (fragment ?? Data()).withUnsafeBytes { json in
                    viem_clipboard_payload_create(
                        ViemUtf8Slice(data: bytes.baseAddress, length: UInt64(bytes.count)),
                        ViemUtf8Slice(data: json.bindMemory(to: UInt8.self).baseAddress, length: UInt64(json.count)),
                        &handle
                    )
                }
            }
            guard status == UInt32(VIEM_STATUS_OK) else { break }
            return (handle, generation)
        }
        return (0, 0)
    }

    func withContext(_ body: (UnsafePointer<ViemCommandTurnContext>) -> UInt32) -> UInt32 {
        var context = ViemCommandTurnContext()
        context.reader_context = Unmanaged.passUnretained(self).toOpaque()
        context.read_shared = { opaque, generation in
            guard let opaque, let generation else { return 0 }
            let turn = Unmanaged<EVClipboardTurn>.fromOpaque(opaque).takeUnretainedValue()
            let (payload, change) = MainActor.assumeIsolated { turn.capture() }
            generation.pointee = change
            return payload
        }
        let writable = pasteboard.viemIsWritable
        let entries = [UInt32(VIEM_CLIPBOARD_TARGET_CLIPBOARD), UInt32(VIEM_CLIPBOARD_TARGET_PRIMARY)].map {
            var entry = ViemClipboardTurnEntry()
            entry.target = $0
            if writable { entry.flags = UInt32(VIEM_CLIPBOARD_TURN_WRITABLE) }
            return entry
        }
        return withExtendedLifetime(self) {
            entries.withUnsafeBufferPointer { buffer in
                context.clipboards = buffer.baseAddress
                context.clipboard_count = UInt64(buffer.count)
                return withUnsafePointer(to: &context, body)
            }
        }
    }
}

struct EVHostEffectAccessCounters: Equatable {
    var infoCalls: UInt64 = 0
    var copyCalls: UInt64 = 0
    var releaseCalls: UInt64 = 0
    var lastReleasedHandle: ViemEffectBatchHandle = 0
}

struct EVClipboardWriteEffect: Equatable {
    let target: UInt32
    let registerKind: UInt32
    let documentID: UInt64
    let documentRevision: UInt64
    let plainText: String
    let hardBreaks: [UInt64]
    var fragmentJSON: Data? = nil
}

enum EVExOptionValue: Equatable {
    case boolean(Bool)
    case fileFormat(UInt32)
    case fileFormats([UInt32])
    case number(UInt32)
    case string(String)
}

struct EVExOptionEffect: Equatable {
    let name: UInt32
    let value: EVExOptionValue
}

struct EVExMarkEffect: Equatable {
    let name: UnicodeScalar
    let utf8Offset: UInt64
    let hardLineIndex: UInt64
    let hardLineRange: Range<UInt64>
    let graphemeColumn: UInt64
    let lineText: String
}

struct EVExRegisterEffect: Equatable {
    let name: UnicodeScalar
    let registerKind: UInt32
    let text: String
    let hardBreaks: [UInt64]
}

struct EVExJumpEffect: Equatable {
    let isCurrent: Bool
    let listIndex: UInt64
    let utf8Offset: UInt64
    let hardLineIndex: UInt64
    let hardLineRange: Range<UInt64>
    let graphemeColumn: UInt64
    let lineText: String
}

struct EVExTextLineEffect: Equatable {
    let hardLineIndex: UInt64
    let utf8Range: Range<UInt64>
    let text: String
}

struct EVExHostEffect: Equatable {
    let kind: UInt32
    let flags: UInt32
    /// One VIEM_WINDOW_* value when `kind` is a window request.
    let windowCommand: UInt32
    /// Window count/index, or initial row height for split/new-pane requests.
    let windowCount: UInt64?
    let documentID: UInt64
    let documentRevision: UInt64
    let text: String
    let sourceByteRange: Range<UInt64>?
    let options: [EVExOptionEffect]
    let marks: [EVExMarkEffect]
    let registers: [EVExRegisterEffect]
    let jumps: [EVExJumpEffect]
    let textLines: [EVExTextLineEffect]
    var windowTarget: UInt64? = nil
    var windowResizeMode: UInt32 = 0
    var argumentNavigation: EVArgumentNavigation? = nil
    var readAfterOffset: UInt64? = nil
    var readAfterIsSource: Bool = false
    var exitStatus: UInt32? = nil
    var displayText: String = ""
    var scriptContinuation: UInt64? = nil
}

struct EVHostEffectBatch: Equatable {
    let documentID: UInt64
    let documentRevision: UInt64
    let flags: UInt32
    let navigationUTF8Offset: UInt64?
    let navigationRestoresHistory: Bool
    let substitutionCount: UInt64
    var clipboardWrites: [EVClipboardWriteEffect]
    var exEffects: [EVExHostEffect]
}

@MainActor
protocol EVCommandTurnHost: AnyObject {
    func clipboardForCommandTurn() -> EVClipboardTurn
    func applyHostEffectBatch(_ batch: EVHostEffectBatch) throws
}

private struct EVRawEffectBatch {
    var info: ViemEffectBatchInfo
    var clipboardWrites: [ViemClipboardWrite]
    var exRequests: [ViemExFrontendRequest]
    var exOptions: [ViemExOptionDisplay]
    var exMarks: [ViemExMark]
    var exRegisters: [ViemExRegister]
    var exJumps: [ViemExJump]
    var exTextLines: [ViemExTextLine]
    var fileFormats: [UInt32]
    var hardBreaks: [UInt64]
    var strings: [UInt8]
}

extension EVCoreViewSession {
    func withCommandTurnContext(
        _ body: (UnsafePointer<ViemCommandTurnContext>) -> UInt32
    ) -> UInt32 {
        if let host = commandTurnHost {
            return host.clipboardForCommandTurn().withContext(body)
        }
        var empty = ViemCommandTurnContext()
        return withUnsafePointer(to: &empty, body)
    }

    func copyAndReleaseHostEffectBatch(
        _ handle: ViemEffectBatchHandle
    ) throws -> EVHostEffectBatch {
        var copied: EVHostEffectBatch?
        var copyError: Error?
        do {
            copied = try copyHostEffectBatch(handle)
        } catch {
            copyError = error
        }

        let releaseStatus = viem_effect_batch_release(handle)
        hostEffectAccessCounters.releaseCalls &+= 1
        hostEffectAccessCounters.lastReleasedHandle = handle
        if let copyError { throw copyError }
        try hostEffectChecked(releaseStatus, operation: "Release host effects")
        guard let copied else {
            throw EVCoreFrontendError.invalidHostEffect
        }
        return copied
    }

    private func copyHostEffectBatch(_ handle: ViemEffectBatchHandle) throws -> EVHostEffectBatch {
        hostEffectAccessCounters.infoCalls &+= 1
        var info = ViemEffectBatchInfo()
        try hostEffectChecked(
            viem_effect_batch_info(handle, &info),
            operation: "Read host effects"
        )
        guard info.batch_handle == handle else { throw EVCoreFrontendError.invalidHostEffect }

        hostEffectAccessCounters.copyCalls &+= 1
        var borrowed = ViemEffectBatchView()
        try hostEffectChecked(viem_effect_batch_read(handle, &borrowed), operation: "Read host effect arrays")
        guard borrowed.info.batch_handle == handle else { throw EVCoreFrontendError.invalidHostEffect }
        let raw = try EVRawEffectBatch(borrowed: borrowed)
        var exported = try raw.exported()
        for index in exported.clipboardWrites.indices {
            exported.clipboardWrites[index].fragmentJSON = try readClipboardJSON(operation: "Read clipboard formats") { bytes, capacity, required in
                viem_effect_batch_copy_clipboard_json(handle, UInt64(index), bytes, capacity, required)
            }
        }
        return exported
    }
}

private extension EVRawEffectBatch {
    init(borrowed: ViemEffectBatchView) throws {
        info = borrowed.info
        func copy<T>(_ pointer: UnsafePointer<T>?, _ count: UInt64) throws -> [T] {
            let size = try hostEffectCount(count)
            guard size == 0 || pointer != nil else { throw EVCoreFrontendError.invalidHostEffect }
            return Array(UnsafeBufferPointer(start: pointer, count: size))
        }
        clipboardWrites = try copy(borrowed.clipboard_writes, info.clipboard_write_count)
        exRequests = try copy(borrowed.ex_requests, info.ex_request_count)
        exOptions = try copy(borrowed.ex_options, info.ex_option_count)
        exMarks = try copy(borrowed.ex_marks, info.ex_mark_count)
        exRegisters = try copy(borrowed.ex_registers, info.ex_register_count)
        exJumps = try copy(borrowed.ex_jumps, info.ex_jump_count)
        exTextLines = try copy(borrowed.ex_text_lines, info.ex_text_line_count)
        fileFormats = try copy(borrowed.file_formats, info.file_format_count)
        hardBreaks = try copy(borrowed.hard_breaks, info.hard_break_count)
        strings = try copy(borrowed.strings, info.string_bytes)
    }

    func exported() throws -> EVHostEffectBatch {
        let writes = try clipboardWrites.map { value -> EVClipboardWriteEffect in
            guard value.document_id == info.document_id,
                  value.document_revision == info.document_revision,
                  value.target == UInt32(VIEM_CLIPBOARD_TARGET_CLIPBOARD)
                    || value.target == UInt32(VIEM_CLIPBOARD_TARGET_PRIMARY)
            else { throw EVCoreFrontendError.invalidHostEffect }
            let breaks = try slice(hardBreaks, first: value.first_hard_break, count: value.hard_break_count)
            return EVClipboardWriteEffect(
                target: value.target,
                registerKind: value.register_kind,
                documentID: value.document_id,
                documentRevision: value.document_revision,
                plainText: try string(value.plain_text),
                hardBreaks: Array(breaks)
            )
        }

        let requests = try exRequests.map { request -> EVExHostEffect in
            guard request.document_id == info.document_id,
                  request.document_revision == info.document_revision
            else { throw EVCoreFrontendError.invalidHostEffect }
            let hasSourceRange = request.flags & UInt32(VIEM_EX_FRONTEND_HAS_RANGE) != 0
                && (request.kind == UInt32(VIEM_EX_FRONTEND_WRITE) || request.kind == UInt32(VIEM_EX_FRONTEND_WRITE_QUIT))
            guard !hasSourceRange || request.hard_line_start <= request.hard_line_end else {
                throw EVCoreFrontendError.invalidHostEffect
            }
            let range: Range<UInt64>? = hasSourceRange
                ? request.hard_line_start ..< request.hard_line_end
                : nil
            let argumentNavigation: EVArgumentNavigation?
            if request.kind == UInt32(VIEM_EX_FRONTEND_ARGUMENT) {
                guard let target = EVArgumentNavigation.Target(rawValue: request.argument_command),
                      request.argument_count > 0
                else { throw EVCoreFrontendError.invalidHostEffect }
                argumentNavigation = EVArgumentNavigation(
                    target: target, count: request.argument_count,
                    writeFirst: request.flags & UInt32(VIEM_EX_FRONTEND_WRITE_FIRST) != 0,
                    line: request.flags & UInt32(VIEM_EX_FRONTEND_HAS_LINE) != 0
                        ? request.argument_line : nil
                )
            } else {
                argumentNavigation = nil
            }
            let exitStatus: UInt32?
            if request.kind == UInt32(VIEM_EX_FRONTEND_CQUIT) {
                guard let code = UInt32(exactly: request.window_count) else {
                    throw EVCoreFrontendError.invalidHostEffect
                }
                exitStatus = code
            } else { exitStatus = nil }
            return EVExHostEffect(
                kind: request.kind,
                flags: request.flags,
                windowCommand: request.window_command,
                windowCount: request.flags & UInt32(VIEM_EX_FRONTEND_HAS_COUNT) != 0
                    ? request.window_count : nil,
                documentID: request.document_id,
                documentRevision: request.document_revision,
                text: try string(request.text),
                sourceByteRange: range,
                options: try options(for: request),
                marks: try marks(for: request),
                registers: try registers(for: request),
                jumps: try jumps(for: request),
                textLines: try textLines(for: request),
                windowTarget: request.kind == UInt32(VIEM_EX_FRONTEND_WINDOW) && request.argument_count > 0 ? request.argument_count : nil,
                windowResizeMode: request.argument_command,
                argumentNavigation: argumentNavigation,
                readAfterOffset: request.kind == UInt32(VIEM_EX_FRONTEND_READ) ? request.hard_line_start : nil,
                readAfterIsSource: request.flags & UInt32(VIEM_EX_FRONTEND_READ_SOURCE) != 0,
                exitStatus: exitStatus,
                displayText: try string(request.display_text),
                scriptContinuation: request.kind == UInt32(VIEM_EX_FRONTEND_SCRIPT_CONTINUATION) ? request.window_count : nil
            )
        }

        let hasNavigation = info.flags & UInt32(VIEM_EFFECT_BATCH_EX_HAS_NAVIGATION) != 0
        return EVHostEffectBatch(
            documentID: info.document_id,
            documentRevision: info.document_revision,
            flags: info.flags,
            navigationUTF8Offset: hasNavigation ? info.navigation_utf8_offset : nil,
            navigationRestoresHistory: info.flags & UInt32(VIEM_EFFECT_BATCH_EX_NAVIGATION_HISTORY) != 0,
            substitutionCount: info.substitution_count,
            clipboardWrites: writes,
            exEffects: requests
        )
    }

    func options(for request: ViemExFrontendRequest) throws -> [EVExOptionEffect] {
        guard request.kind == UInt32(VIEM_EX_FRONTEND_OPTIONS) else {
            guard request.option_count == 0 else { throw EVCoreFrontendError.invalidHostEffect }
            return []
        }
        return try slice(exOptions, first: request.first_option, count: request.option_count).map { option in
            let value: EVExOptionValue
            switch option.value_kind {
            case UInt32(VIEM_EX_OPTION_VALUE_BOOLEAN):
                guard option.scalar_value <= 1, option.file_format_count == 0 else {
                    throw EVCoreFrontendError.invalidHostEffect
                }
                value = .boolean(option.scalar_value != 0)
            case UInt32(VIEM_EX_OPTION_VALUE_FILE_FORMAT):
                guard option.file_format_count == 0 else { throw EVCoreFrontendError.invalidHostEffect }
                value = .fileFormat(option.scalar_value)
            case UInt32(VIEM_EX_OPTION_VALUE_FILE_FORMATS):
                value = .fileFormats(Array(try slice(
                    fileFormats,
                    first: option.first_file_format,
                    count: option.file_format_count
                )))
            case UInt32(VIEM_EX_OPTION_VALUE_NUMBER):
                guard option.file_format_count == 0 else { throw EVCoreFrontendError.invalidHostEffect }
                value = .number(option.scalar_value)
            case UInt32(VIEM_EX_OPTION_VALUE_STRING):
                guard option.file_format_count == 0 else { throw EVCoreFrontendError.invalidHostEffect }
                value = .string(try string(option.text))
            default:
                throw EVCoreFrontendError.invalidHostEffect
            }
            return EVExOptionEffect(name: option.name, value: value)
        }
    }

    func marks(for request: ViemExFrontendRequest) throws -> [EVExMarkEffect] {
        guard request.kind == UInt32(VIEM_EX_FRONTEND_MARKS) else { return [] }
        return try slice(exMarks, first: request.first_payload, count: request.payload_count).map { mark in
            guard mark.hard_line_start <= mark.hard_line_end,
                  let name = UnicodeScalar(mark.name)
            else { throw EVCoreFrontendError.invalidHostEffect }
            return EVExMarkEffect(
                name: name,
                utf8Offset: mark.utf8_offset,
                hardLineIndex: mark.hard_line_index,
                hardLineRange: mark.hard_line_start ..< mark.hard_line_end,
                graphemeColumn: mark.grapheme_column,
                lineText: try string(mark.line_text)
            )
        }
    }

    func registers(for request: ViemExFrontendRequest) throws -> [EVExRegisterEffect] {
        guard request.kind == UInt32(VIEM_EX_FRONTEND_REGISTERS) else { return [] }
        return try slice(exRegisters, first: request.first_payload, count: request.payload_count).map { value in
            guard let name = UnicodeScalar(value.name)
            else { throw EVCoreFrontendError.invalidHostEffect }
            return EVExRegisterEffect(
                name: name,
                registerKind: value.register_kind,
                text: try string(value.text),
                hardBreaks: Array(try slice(
                    hardBreaks,
                    first: value.first_hard_break,
                    count: value.hard_break_count
                ))
            )
        }
    }

    func jumps(for request: ViemExFrontendRequest) throws -> [EVExJumpEffect] {
        guard request.kind == UInt32(VIEM_EX_FRONTEND_JUMPS) else { return [] }
        return try slice(exJumps, first: request.first_payload, count: request.payload_count).map { jump in
            guard jump.hard_line_start <= jump.hard_line_end
            else { throw EVCoreFrontendError.invalidHostEffect }
            return EVExJumpEffect(
                isCurrent: jump.flags & UInt32(VIEM_EX_JUMP_CURRENT) != 0,
                listIndex: jump.list_index,
                utf8Offset: jump.utf8_offset,
                hardLineIndex: jump.hard_line_index,
                hardLineRange: jump.hard_line_start ..< jump.hard_line_end,
                graphemeColumn: jump.grapheme_column,
                lineText: try string(jump.line_text)
            )
        }
    }

    func textLines(for request: ViemExFrontendRequest) throws -> [EVExTextLineEffect] {
        guard request.kind == UInt32(VIEM_EX_FRONTEND_PRINT_LINES) else { return [] }
        return try slice(exTextLines, first: request.first_payload, count: request.payload_count).map { line in
            guard line.utf8_start <= line.utf8_end
            else { throw EVCoreFrontendError.invalidHostEffect }
            return EVExTextLineEffect(
                hardLineIndex: line.hard_line_index,
                utf8Range: line.utf8_start ..< line.utf8_end,
                text: try string(line.text)
            )
        }
    }

    func string(_ reference: ViemEffectBytesRef) throws -> String {
        let bytes = try slice(strings, first: reference.offset, count: reference.length)
        guard let result = String(bytes: bytes, encoding: .utf8) else {
            throw EVCoreFrontendError.invalidHostEffect
        }
        return result
    }
}

private func slice<Element>(
    _ values: [Element],
    first: UInt64,
    count: UInt64
) throws -> ArraySlice<Element> {
    let lower = try hostEffectCount(first)
    let length = try hostEffectCount(count)
    let (upper, overflow) = lower.addingReportingOverflow(length)
    guard !overflow, upper <= values.count else { throw EVCoreFrontendError.invalidHostEffect }
    return values[lower ..< upper]
}

private func hostEffectCount(_ value: UInt64) throws -> Int {
    guard let result = Int(exactly: value) else { throw EVCoreFrontendError.invalidHostEffect }
    return result
}

private func hostEffectChecked(_ status: UInt32, operation: String) throws {
    guard status == UInt32(VIEM_STATUS_OK) else {
        throw EVCoreFrontendError.core(operation: operation, status: status)
    }
}
