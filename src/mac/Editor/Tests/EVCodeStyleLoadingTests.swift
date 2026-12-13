import AppKit
@testable import ViemAppShell
import XCTest
@testable import ViemEditor

@MainActor
final class EVCodeStyleLoadingTests: XCTestCase {
    private func configuration() -> EVConfigurationStore {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent("viem-code-theme-loading-\(UUID().uuidString)")
        addTeardownBlock { try? FileManager.default.removeItem(at: directory) }
        return EVConfigurationStore(directory: directory)
    }

    func testPreparedStylesMatchFreshInitializationWithMissingFamilies() async throws {
        let config = configuration()
        try config.applyScriptCodeOption("guifont", value: "Menlo:h17")
        let code = try XCTUnwrap(config.codeStyleSheet())
        config.activeTheme = ["styles": ["code": try JSONSerialization.jsonObject(with: code)]]
        let launch = try XCTUnwrap(EVCodeStyleSession.prepareForLaunch(configuration: config))
        await launch.value
        let session = try EVCodeStyleSession(configuration: config)
        XCTAssertNil(session.lastError)
        XCTAssertEqual(try session.snapshot().definition(for: .baseParagraph)?
            .properties[.characterSize]?.declared, .float(17))
        let prepared = try EVCodeStyleSession.exportGlobalJSON()
        let fresh = configuration()
        try fresh.applyScriptCodeOption("guifont", value: "Menlo:h23")
        try EVCodeStyleSession.initialize(configuration: fresh)
        try EVCodeStyleSession.initialize(configuration: config)
        XCTAssertEqual(try EVCodeStyleSession.exportGlobalJSON(), prepared)
    }

    func testPreparedStylesCannotReplaceAnInMemoryChangeToTheSameThemeFile() async throws {
        let config = configuration()
        try config.applyScriptCodeOption("guifont", value: "Menlo:h17")
        let file = try XCTUnwrap(config.selectedThemeURL)
        let launch = try XCTUnwrap(EVCodeStyleSession.prepareForLaunch(configuration: config))
        await launch.value
        try config.applyScriptCodeOption("guifont", value: "Menlo:h23")
        XCTAssertEqual(config.selectedThemeURL, file)
        let session = try EVCodeStyleSession(configuration: config)
        XCTAssertEqual(try session.snapshot().definition(for: .baseParagraph)?
            .properties[.characterSize]?.declared, .float(23))
    }

    func testAnotherProfileRejectsPreparedStylesAndKeepsItsRevisionOnRepeatedInitialization() async throws {
        let first = configuration()
        let second = configuration()
        try first.applyScriptCodeOption("guifont", value: "Menlo:h17")
        try second.applyScriptCodeOption("guifont", value: "Menlo:h23")
        let launch = try XCTUnwrap(EVCodeStyleSession.prepareForLaunch(configuration: first))
        await launch.value
        let session = try EVCodeStyleSession(configuration: second)
        let initial = try session.snapshot()
        XCTAssertEqual(initial.definition(for: .baseParagraph)?.properties[.characterSize]?.declared, .float(23))
        try EVCodeStyleSession.initialize(configuration: second)
        XCTAssertEqual(try session.snapshot().identity, initial.identity)
    }

    func testMalformedSelectedThemeFallsBackWithoutRewritingTheFile() throws {
        let original = configuration()
        let file = try XCTUnwrap(original.selectedThemeURL)
        let invalid = Data("invalid JSON".utf8)
        try invalid.write(to: file)
        let reopened = EVConfigurationStore(directory: original.directory)
        let backend = EVCoreDocumentBackend(configuration: reopened)
        XCTAssertEqual(try backend.formattedText(), "")
        XCTAssertNotNil(backend.configurationWarning)
        XCTAssertNil(reopened.currentThemeName)
        let session = try EVCodeStyleSession(configuration: reopened)
        XCTAssertFalse(try session.snapshot().definitions.isEmpty)
        XCTAssertFalse(session.undoManager.canUndo)
        XCTAssertFalse(backend.persistenceState.isDirty)
        XCTAssertEqual(try Data(contentsOf: file), invalid)
    }

    func testRepairedThemeCanBeSelectedWithoutRewritingExternalContents() throws {
        let original = configuration()
        let file = try XCTUnwrap(original.selectedThemeURL)
        let valid = try Data(contentsOf: file)
        try Data("invalid JSON".utf8).write(to: file)
        let reopened = EVConfigurationStore(directory: original.directory)
        let session = try EVCodeStyleSession(configuration: reopened)
        XCTAssertNil(reopened.currentThemeName)
        try valid.write(to: file, options: .atomic)
        try reopened.selectTheme(named: "Midnight")
        XCTAssertEqual(reopened.currentThemeName, "Midnight")
        XCTAssertNil(session.lastError)
        XCTAssertFalse(session.undoManager.canUndo)
        XCTAssertEqual(try Data(contentsOf: file), valid)
        let backend = EVCoreDocumentBackend(configuration: reopened)
        XCTAssertNil(backend.configurationWarning)
    }
}
