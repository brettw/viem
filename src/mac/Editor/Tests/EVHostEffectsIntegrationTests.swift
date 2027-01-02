import AppKit
import CViemCore
import ViemAppShell
import XCTest

@testable import ViemEditor

@MainActor
final class EVHostEffectsIntegrationTests: XCTestCase {
    private final class Pasteboard: EVPasteboardAccess {
        var text: String?
        var fragment: Data?
        var generation: UInt64 = 1
        var isWritable = true
        var acceptsWrites = true
        var writes: [String] = []

        var viemGeneration: UInt64 { generation }
        var viemIsWritable: Bool { isWritable }
        var stringReads = 0
        var fragmentReads = 0
        var onFragmentRead: (() -> Void)?
        var readUnavailable = false
        func viemString() -> String? { stringReads += 1; return readUnavailable ? nil : text }
        func viemData(forType type: NSPasteboard.PasteboardType) -> Data? {
            fragmentReads += 1
            onFragmentRead?()
            return fragment
        }
        func viemCanReadString() -> Bool { text != nil }
        func viemClearContents() -> Int {
            text = nil
            generation &+= 1
            return Int(generation)
        }
        func viemSetString(_ string: String) -> Bool {
            guard acceptsWrites else { return false }
            text = string
            writes.append(string)
            generation &+= 1
            return true
        }
    }

    private final class DocumentHost: EVDocumentHostEffectHandling {
        var requests: [[EVDocumentHostRequest]] = []
        var result: Result<String?, Error> = .success(nil)

        func perform(
            documentHostRequests: [EVDocumentHostRequest],
            completion: @escaping @MainActor (Result<String?, Error>) -> Void
        ) {
            requests.append(documentHostRequests)
            completion(result)
        }
    }

    private final class CommandTurnHost: EVCommandTurnHost {
        let pasteboard = Pasteboard()
        var plainOnly = false
        var batches: [EVHostEffectBatch] = []

        func clipboardForCommandTurn() -> EVClipboardTurn { EVClipboardTurn(pasteboard, plainOnly: plainOnly) }
        func applyHostEffectBatch(_ batch: EVHostEffectBatch) throws { batches.append(batch) }
    }

    func testClipboardAndPrimaryRegistersShareOneReadPerTurn() throws {
        let (_, surface, session) = try makeSurface("abc")
        let pasteboard = Pasteboard()
        pasteboard.text = "shared"
        surface.pasteboard = pasteboard
        try sendKeys("lh", through: session)
        XCTAssertEqual(pasteboard.stringReads, 0)
        XCTAssertEqual(pasteboard.fragmentReads, 0)
        try sendEx("registers", through: session)
        let output = try commandOutput(from: surface)
        for name in ["\"+", "\"*"] {
            XCTAssertTrue(output.split(separator: "\n").contains { $0.contains(name) && $0.contains("shared") })
        }
        XCTAssertEqual(pasteboard.stringReads, 1)
        XCTAssertEqual(pasteboard.fragmentReads, 1)
    }

    func testClipboardMotionsInAlternatingModesNeverCaptureData() throws {
        let (_, surface, session) = try makeSurface("abc")
        let host = CommandTurnHost()
        host.pasteboard.text = "data"
        session.commandTurnHost = host
        for plain in [true, false, true, false] {
            host.plainOnly = plain
            try sendKeys("lh", through: session)
        }
        XCTAssertEqual(host.pasteboard.stringReads, 0)
        XCTAssertEqual(host.pasteboard.fragmentReads, 0)
        host.plainOnly = true
        try sendKeys("\"*p", through: session)
        XCTAssertEqual(host.pasteboard.stringReads, 1)
        XCTAssertEqual(host.pasteboard.fragmentReads, 0)
        surface.refreshPresentation()
        XCTAssertEqual(surface.formattedText, "adatabc")
    }

    func testPasteAfterClearAndWriteObjectsAtSameChangeCount() throws {
        let (_, surface, session) = try makeSurface("abc")
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        surface.pasteboard = EVAppKitPasteboardAccess(board)
        board.clearContents()
        try sendEx("registers", through: session)
        let item = NSPasteboardItem()
        XCTAssertTrue(item.setString("ready", forType: .string))
        XCTAssertTrue(board.writeObjects([item]))
        surface.editorView.pasteIntoDocument(nil)
        surface.refreshPresentation()
        XCTAssertEqual(surface.formattedText, "readyabc")
    }

    func testClipboardPutReadsReplacementTextFromSamePasteboardOwner() throws {
        let (_, surface, session) = try makeSurface("abc")
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        surface.pasteboard = EVAppKitPasteboardAccess(board)
        board.clearContents()
        XCTAssertTrue(board.setString("old", forType: .string))
        try sendEx("registers", through: session)
        XCTAssertTrue(board.setString("new", forType: .string))
        try sendKeys("\"+p", through: session)
        surface.refreshPresentation()
        XCTAssertEqual(surface.formattedText, "anewbc")
    }

    func testClipboardRetriesTemporarilyUnavailableTextAtTheSameGeneration() throws {
        let (_, surface, session) = try makeSurface("abc")
        let pasteboard = Pasteboard()
        surface.pasteboard = pasteboard
        pasteboard.text = "available"
        pasteboard.readUnavailable = true
        try sendEx("registers", through: session)
        pasteboard.readUnavailable = false
        try sendKeys("\"*p", through: session)
        surface.refreshPresentation()
        XCTAssertEqual(surface.formattedText, "aavailablebc")
    }

    func testClipboardPasteUsesRichDataThatBecameAvailableWithoutAnOwnerChange() throws {
        let donor = EVCoreDocumentBackend()
        try donor.readUntitled(source: Data("**bold**".utf8), typeName: EVDocument.markdownType)
        let (backend, surface, session) = try makeSurface("", type: EVDocument.markdownType)
        let pasteboard = Pasteboard()
        pasteboard.text = "bold"
        surface.pasteboard = pasteboard
        try sendEx("registers", through: session)
        XCTAssertEqual(pasteboard.fragmentReads, 1)
        pasteboard.fragment = try donor.clipboardFragmentJSON(in: 0..<4, snapshot: donor.formattedSnapshot())
        surface.editorView.pasteIntoDocument(nil)
        XCTAssertEqual(try backend.serializedSource(typeName: EVDocument.markdownType), Data("**bold**".utf8))
    }

    func testClipboardCaptureDoesNotMixGenerationsDuringARead() throws {
        let (_, surface, session) = try makeSurface("abc")
        let pasteboard = Pasteboard()
        pasteboard.text = "old"
        surface.pasteboard = pasteboard
        pasteboard.onFragmentRead = { [weak pasteboard] in
            pasteboard?.onFragmentRead = nil
            _ = pasteboard?.viemSetString("new")
        }
        try sendKeys("\"+p", through: session)
        surface.refreshPresentation()
        XCTAssertEqual(surface.formattedText, "anewbc")
        XCTAssertEqual(pasteboard.stringReads, 2)
    }

    func testDefaultPasteboardAdapterSurvivesSequentialSurfaceAutoreleasePools() throws {
        for _ in 0 ..< 4 {
            try autoreleasepool {
                let (_, surface, session) = try makeSurface("abc")
                try sendKey("l", through: session)
                surface.refreshPresentation()
                XCTAssertEqual(surface.viewPresentation.cursor_utf8_offset, 1)
            }
        }
    }

    func testSystemClipboardYankAndPutUseCoreRegisterSemantics() throws {
        do {
            let (_, surface, session) = try makeSurface("abc")
            let pasteboard = Pasteboard()
            surface.pasteboard = pasteboard
            try sendKeys("vl\"+y", through: session)

            XCTAssertEqual(pasteboard.text, "ab")
            XCTAssertEqual(pasteboard.writes, ["ab"])
            XCTAssertEqual(surface.formattedText, "abc")
            XCTAssertEqual(session.hostEffectAccessCounters.copyCalls, 1)
            XCTAssertEqual(session.hostEffectAccessCounters.releaseCalls, 1)
        }

        do {
            let (_, surface, session) = try makeSurface("abc")
            let pasteboard = Pasteboard()
            pasteboard.text = "ZZ"
            pasteboard.generation = 8
            surface.pasteboard = pasteboard
            try sendKeys("\"+p", through: session)
            surface.refreshPresentation()

            XCTAssertEqual(surface.formattedText, "aZZbc")
            XCTAssertTrue(pasteboard.writes.isEmpty)
        }
    }

    func testPrimaryRegisterEffectRetainsTargetShapeAndExactPostTurnIdentity() throws {
        let (_, surface, session) = try makeSurface("abc")
        let host = CommandTurnHost()
        session.commandTurnHost = host

        try sendKeys("vl\"*y", through: session)

        let batch = try XCTUnwrap(host.batches.last)
        let write = try XCTUnwrap(batch.clipboardWrites.first)
        XCTAssertEqual(write.target, UInt32(VIEM_CLIPBOARD_TARGET_PRIMARY))
        XCTAssertEqual(write.registerKind, UInt32(VIEM_REGISTER_KIND_CHARACTER))
        XCTAssertEqual(write.plainText, "ab")
        XCTAssertEqual(write.documentID, surface.documentState.document_id)
        XCTAssertEqual(write.documentRevision, surface.documentState.document_revision)
    }

    func testNativeCharacterPasteInsertsBeforeCaretAndLeavesItAfterInsertedText() throws {
        for insertMode in [false, true] {
            let (_, surface, session) = try makeSurface("abc")
            let pasteboard = Pasteboard()
            pasteboard.text = "ZZ"
            surface.pasteboard = pasteboard
            if insertMode { try sendKey("i", through: session) }
            surface.refreshPresentation()

            surface.editorView.pasteIntoDocument(nil)

            XCTAssertEqual(surface.formattedText, "ZZabc")
            XCTAssertEqual(surface.viewPresentation.cursor_utf8_offset, 2)
            XCTAssertEqual(surface.viewPresentation.mode, UInt32(insertMode ? VIEM_MODE_INSERT : VIEM_MODE_NORMAL))
        }
    }

    func testNativeLinewisePasteStartsAboveCurrentLineIncludingBlankCommitMessageLine() throws {
        let scenarios: [(original: String, command: String, clipboard: String, expected: String, cursor: UInt64)] = [
            ("\n# Please enter the commit message", "", "Subject\n\nDetails\n",
             "Subject\n\nDetails\n\n# Please enter the commit message", 17),
            ("abc\ndef\nghi", "jl", "ZZ\nYY\n", "abc\nZZ\nYY\ndef\nghi", 10),
        ]
        for insertMode in [false, true] {
            for scenario in scenarios {
                let (backend, surface, session) = try makeSurface(scenario.original)
                let pasteboard = Pasteboard()
                pasteboard.text = scenario.clipboard
                surface.pasteboard = pasteboard
                try sendKeys(scenario.command, through: session)
                if insertMode { try sendKey("i", through: session) }
                surface.refreshPresentation()

                surface.editorView.pasteIntoDocument(nil)

                XCTAssertEqual(surface.formattedText, scenario.expected)
                XCTAssertEqual(surface.viewPresentation.cursor_utf8_offset, scenario.cursor)
                XCTAssertEqual(surface.viewPresentation.mode, UInt32(insertMode ? VIEM_MODE_INSERT : VIEM_MODE_NORMAL))
                XCTAssertEqual(try backend.serializedSource(typeName: "public.plain-text"), Data(scenario.expected.utf8))
                surface.perform(menuCommand: .undo, sender: nil)
                XCTAssertEqual(try backend.serializedSource(typeName: "public.plain-text"), Data(scenario.original.utf8))
                surface.perform(menuCommand: .redo, sender: nil)
                XCTAssertEqual(try backend.serializedSource(typeName: "public.plain-text"), Data(scenario.expected.utf8))
            }
        }
    }

    func testExplicitClipboardPutStillUsesVimPutAfterPlacement() throws {
        let (_, surface, session) = try makeSurface("\n# commit guidance")
        let pasteboard = Pasteboard()
        pasteboard.text = "Subject\n"
        surface.pasteboard = pasteboard

        try sendKeys("\"+p", through: session)
        surface.refreshPresentation()

        XCTAssertEqual(surface.formattedText, "\nSubject\n# commit guidance")
    }

    func testNativePasteCancelsPendingCommandAndLiteralNextInterpretation() throws {
        for insertMode in [false, true] {
            let (_, surface, session) = try makeSurface("abc")
            let pasteboard = Pasteboard()
            pasteboard.text = "ZZ"
            surface.pasteboard = pasteboard
            if insertMode {
                try sendKey("i", through: session)
                _ = try session.sendKey(kind: UInt32(VIEM_KEY_CONTROL_CHARACTER), codepoint: 113)
            } else {
                try sendKey("d", through: session)
            }
            surface.refreshPresentation()

            surface.editorView.pasteIntoDocument(nil)

            XCTAssertEqual(surface.formattedText, "ZZabc")
            XCTAssertEqual(surface.viewPresentation.cursor_utf8_offset, 2)
            XCTAssertEqual(surface.viewPresentation.mode, UInt32(insertMode ? VIEM_MODE_INSERT : VIEM_MODE_NORMAL))
            XCTAssertEqual(surface.viewPresentation.flags & UInt32(VIEM_VIEW_PRESENTATION_LITERAL_INPUT_PENDING), 0)
        }
    }

    func testClipboardWriteFailureStillReleasesOwnedBatch() throws {
        let (_, surface, session) = try makeSurface("abc")
        let pasteboard = Pasteboard()
        pasteboard.acceptsWrites = false
        surface.pasteboard = pasteboard

        try sendKeys("vl\"+", through: session)
        XCTAssertThrowsError(try sendKey("y", through: session)) { error in
            XCTAssertEqual(error as? EVCoreFrontendError, .pasteboardWriteFailed)
        }

        let counters = session.hostEffectAccessCounters
        XCTAssertEqual(counters.copyCalls, 1)
        XCTAssertEqual(counters.releaseCalls, 1)
        XCTAssertNotEqual(counters.lastReleasedHandle, 0)
        var info = ViemEffectBatchInfo()
        XCTAssertEqual(
            viem_effect_batch_info(counters.lastReleasedHandle, &info),
            UInt32(VIEM_STATUS_INVALID_HANDLE)
        )
    }

    func testTypedOptionsPrintAndSubstitutionResultsReachMessageSurface() throws {
        let (_, surface, session) = try makeSurface("one\ntwo")

        try sendEx("set ff?", through: session)
        XCTAssertEqual(try commandOutput(from: surface), "fileformat=unix")

        try sendEx("%s/o/O/gp", through: session)
        surface.refreshPresentation()
        XCTAssertEqual(surface.formattedText, "One\ntwO")
        XCTAssertEqual(try commandOutput(from: surface), "One\ntwO\n2 substitutions")
    }

    func testResolvedMarksRegistersAndJumpsRenderWithoutFrontendProjectionReads() throws {
        let (backend, surface, session) = try makeSurface("α one\nβ two\nγ three")
        try sendKeys("ma\"ayyG", through: session)
        backend.resetFormattedAccessCounters()

        try sendEx("marks a", through: session)
        XCTAssertTrue(try commandOutput(from: surface).contains("a  1  0  α one"))

        try sendEx("registers a", through: session)
        XCTAssertTrue(try commandOutput(from: surface).contains("\"a"))
        XCTAssertTrue(try commandOutput(from: surface).contains("α one^J"))

        try sendEx("jumps", through: session)
        XCTAssertTrue(try commandOutput(from: surface).contains("γ three"))
        XCTAssertTrue(try commandOutput(from: surface).contains(">"))
        XCTAssertEqual(
            backend.formattedAccessCounters.fullRangeReadCalls,
            0,
            "resolved Ex payloads must not make the frontend flatten the projection"
        )
    }

    func testFileRequestsPreserveKindFlagsPathRangeAndExactIdentity() throws {
        let (_, surface, session) = try makeSurface("body")
        let host = DocumentHost()
        surface.documentHostEffectHandler = host

        try sendEx("write", through: session)
        let write = try XCTUnwrap(host.requests.last?.first)
        XCTAssertEqual(write.kind, .write)
        XCTAssertNil(write.path)
        XCTAssertNil(write.sourceByteRange)
        XCTAssertEqual(write.documentID, surface.documentState.document_id)
        XCTAssertEqual(write.documentRevision, surface.documentState.document_revision)

        try sendEx("saveas! nested/file.md", through: session)
        let saveAs = try XCTUnwrap(host.requests.last?.first)
        XCTAssertEqual(saveAs.kind, .saveAs)
        XCTAssertEqual(saveAs.path, "nested/file.md")
        XCTAssertTrue(saveAs.force)
    }

    func testArgumentRequestsPreserveCountCaseWritePathAndInitialLine() throws {
        let (_, surface, session) = try makeSurface("body")
        let host = DocumentHost()
        surface.documentHostEffectHandler = host

        try sendEx("3wN! +123 copy file.txt", through: session)
        let writePrevious = try XCTUnwrap(host.requests.last?.first)
        XCTAssertEqual(writePrevious.kind, .navigateArgument)
        XCTAssertEqual(writePrevious.argumentNavigation,
            EVArgumentNavigation(target: .previous, count: 3, writeFirst: true, line: 123))
        XCTAssertEqual(writePrevious.path, "copy file.txt")
        XCTAssertTrue(writePrevious.force)
        XCTAssertEqual(writePrevious.documentID, surface.documentState.document_id)
        XCTAssertEqual(writePrevious.documentRevision, surface.documentState.document_revision)

        try sendEx("n", through: session)
        XCTAssertEqual(host.requests.last?.first?.argumentNavigation,
            EVArgumentNavigation(target: .next))
        try sendEx("argument 2 +", through: session)
        XCTAssertEqual(host.requests.last?.first?.argumentNavigation,
            EVArgumentNavigation(target: .index, count: 2, line: 0))
    }

    func testUppercaseZZUsesExactSaveQuitRequestAndReportsSaveFailure() throws {
        let (_, surface, session) = try makeSurface("body")
        let host = DocumentHost()
        host.result = .failure(EVDocumentHostError.saveCancelledOrFailed)
        surface.documentHostEffectHandler = host

        try sendKeys("ZZ", through: session)

        let request = try XCTUnwrap(host.requests.last?.first)
        XCTAssertEqual(host.requests.count, 1)
        XCTAssertEqual(request.kind, .writeQuit)
        XCTAssertEqual(request.documentID, surface.documentState.document_id)
        XCTAssertEqual(request.documentRevision, surface.documentState.document_revision)
        XCTAssertFalse(request.force)
        XCTAssertEqual(try commandOutput(from: surface),
            EVDocumentHostError.saveCancelledOrFailed.localizedDescription)
        XCTAssertEqual(surface.formattedText, "body")
    }

    func testHostFailureIsRenderedAndWriteQuitRemainsOneTypedRequest() throws {
        let (_, surface, session) = try makeSurface("body")
        let host = DocumentHost()
        host.result = .failure(EVDocumentHostError.saveCancelledOrFailed)
        surface.documentHostEffectHandler = host

        try sendEx("wq", through: session)

        XCTAssertEqual(host.requests.last?.map(\.kind), [.writeQuit])
        XCTAssertEqual(
            try commandOutput(from: surface),
            EVDocumentHostError.saveCancelledOrFailed.localizedDescription
        )
    }

    func testStaleAndInvalidBatchesAreRejectedBeforePasteboardMutation() throws {
        let (_, surface, session) = try makeSurface("abc")
        let pasteboard = Pasteboard()
        pasteboard.text = "original"
        surface.pasteboard = pasteboard
        let oldID = surface.documentState.document_id
        let oldRevision = surface.documentState.document_revision

        try sendKeys("ix", through: session)
        let stale = EVHostEffectBatch(
            documentID: oldID,
            documentRevision: oldRevision,
            flags: 0,
            navigationUTF8Offset: nil,
            navigationRestoresHistory: false,
            substitutionCount: 0,
            clipboardWrites: [],
            exEffects: []
        )
        XCTAssertThrowsError(try surface.applyHostEffectBatch(stale)) { error in
            XCTAssertEqual(error as? EVCoreFrontendError, .staleHostEffect)
        }

        let state = try surface.backend.documentState()
        let invalid = EVHostEffectBatch(
            documentID: state.document_id,
            documentRevision: state.document_revision,
            flags: 0,
            navigationUTF8Offset: nil,
            navigationRestoresHistory: false,
            substitutionCount: 0,
            clipboardWrites: [
                EVClipboardWriteEffect(
                    target: 999,
                    registerKind: UInt32(VIEM_REGISTER_KIND_CHARACTER),
                    documentID: state.document_id,
                    documentRevision: state.document_revision,
                    plainText: "bad",
                    hardBreaks: []
                ),
            ],
            exEffects: []
        )
        XCTAssertThrowsError(try surface.applyHostEffectBatch(invalid)) { error in
            XCTAssertEqual(error as? EVCoreFrontendError, .invalidHostEffect)
        }
        XCTAssertEqual(pasteboard.text, "original")
        XCTAssertTrue(pasteboard.writes.isEmpty)
    }

    private func commandOutput(from surface: EVEditorSurfaceController, file: StaticString = #filePath, line: UInt = #line) throws -> String {
        let output = try XCTUnwrap(surface.commandOutput, file: file, line: line)
        XCTAssertEqual(surface.statusBarState.commandOutput, output, file: file, line: line)
        XCTAssertEqual(surface.statusBarState.message, "", file: file, line: line)
        return output
    }

    private func makeSurface(
        _ text: String, type: String = EVDocument.plainTextType
    ) throws -> (EVCoreDocumentBackend, EVEditorSurfaceController, EVCoreViewSession) {
        let backend = EVCoreDocumentBackend()
        try backend.readUntitled(source: Data(text.utf8), typeName: type)
        let surface = try XCTUnwrap(backend.makeEditorSurface() as? EVEditorSurfaceController)
        surface.loadViewIfNeeded()
        surface.view.frame = NSRect(x: 0, y: 0, width: 520, height: 260)
        surface.viewDidLayout()
        return (backend, surface, try XCTUnwrap(surface.session))
    }

    private func sendEx(_ command: String, through session: EVCoreViewSession) throws {
        try sendKey(":", through: session)
        _ = try session.sendText(command)
        _ = try session.sendKey(kind: UInt32(VIEM_KEY_ENTER))
    }

    private func sendKeys(_ keys: String, through session: EVCoreViewSession) throws {
        for key in keys { try sendKey(key, through: session) }
    }

    private func sendKey(_ key: Character, through session: EVCoreViewSession) throws {
        let scalar = try XCTUnwrap(key.unicodeScalars.first)
        _ = try session.sendKey(kind: UInt32(VIEM_KEY_CHARACTER), codepoint: scalar.value)
    }
}
