import AppKit
import XCTest
@testable import ViemAppShell
@testable import ViemEditor

/// "Diff <directory>" and "Diff Folder…": the files `git diff -- <folder>`
/// lists, shown in diff mode in a reused pristine window or a new one.
@MainActor
final class EVFolderDiffTests: XCTestCase {
    private var windows: [EVDocumentWindowController] = []
    private var documents: [EVDocument] = []
    /// Folder diffs a test started. Teardown cancels them, so one that
    /// finishes after a timeout can't reach the real opener or alert.
    private var folderDiffs: [Task<Void, Never>] = []

    override func setUp() {
        super.setUp()
        // The test host registers no document types, so open files directly.
        EVDocumentWindowController.folderDiffDocumentOpener = { [weak self] url, completion in
            do {
                if let existing = EVDocumentIdentity.existingDocument(at: url) { return completion(existing, nil) }
                let document = EVDocument(editorBackend: EVCoreDocumentBackend())
                document.recordRecentDocument = { _ in }
                try document.read(from: url, ofType: EVDocument.plainTextType)
                document.fileURL = url
                document.fileType = EVDocument.plainTextType
                NSDocumentController.shared.addDocument(document)
                self?.documents.append(document)
                completion(document, nil)
            } catch {
                completion(nil, error)
            }
        }
        EVDocumentWindowController.folderDiffUntitledDocument = { [weak self] in
            let document = EVDocument(editorBackend: EVCoreDocumentBackend())
            self?.documents.append(document)
            return document
        }
    }

    override func tearDown() {
        for task in folderDiffs { task.cancel() }
        folderDiffs = []
        EVDocumentWindowController.folderDiffUntitledDocument = nil
        EVDocumentWindowController.folderDiffDidOpen = nil
        EVDocumentWindowController.folderDiffReport = nil
        EVDocumentWindowController.folderDiffDocumentOpener = nil
        for window in windows { window.diffMode?.disable(); window.close() }
        for document in documents { document.close() }
        windows = []
        documents = []
        super.tearDown()
    }

    private func run(_ arguments: [String], in directory: URL) throws {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/bin/env")
        process.arguments = ["git"] + arguments
        process.currentDirectoryURL = directory
        process.standardOutput = FileHandle.nullDevice
        process.standardError = FileHandle.nullDevice
        try process.run()
        process.waitUntilExit()
        guard process.terminationStatus == 0 else { throw XCTSkip("git is unavailable: git \(arguments)") }
    }

    /// A repository whose `sub` folder has one changed file and whose root
    /// has another; `clean` has no changes.
    private func repository() throws -> URL {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("viem-folder-diff-\(UUID().uuidString)").resolvingSymlinksInPath()
        try FileManager.default.createDirectory(at: root.appendingPathComponent("sub"), withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: root.appendingPathComponent("clean"), withIntermediateDirectories: true)
        addTeardownBlock { try? FileManager.default.removeItem(at: root) }
        for (path, text) in [("a.txt", "a\n"), ("sub/b.txt", "b\n"), ("clean/c.txt", "c\n")] {
            try Data(text.utf8).write(to: root.appendingPathComponent(path))
        }
        try run(["init", "-q"], in: root)
        try run(["-c", "user.name=Viem", "-c", "user.email=viem@example.invalid", "add", "."], in: root)
        try run(["-c", "user.name=Viem", "-c", "user.email=viem@example.invalid", "commit", "-q", "-m", "base"], in: root)
        try Data("a changed\n".utf8).write(to: root.appendingPathComponent("a.txt"))
        try Data("b changed\n".utf8).write(to: root.appendingPathComponent("sub/b.txt"))
        return root
    }

    private func window(text: String?) throws -> EVDocumentWindowController {
        EVFrontendRegistry.install { EVCoreDocumentBackend() }
        let document = EVDocument(editorBackend: EVCoreDocumentBackend())
        if let text {
            try document.read(from: Data(text.utf8), ofType: EVDocument.plainTextType)
            document.fileType = EVDocument.plainTextType
        }
        // Window controllers don't retain their document.
        documents.append(document)
        document.makeWindowControllers()
        let window = try XCTUnwrap(document.windowControllers.first as? EVDocumentWindowController)
        window.argumentDocumentOpener = EVDocumentWindowController.folderDiffDocumentOpener
        window.showWindow(nil)
        windows.append(window)
        return window
    }

    /// Start a folder diff. The expectation is fulfilled when it opens or
    /// reports; the closure then returns the window it opened.
    private func beginDiff(_ folder: URL, from window: EVDocumentWindowController)
        -> (XCTestExpectation, () -> EVDocumentWindowController?) {
        let opened = expectation(description: "folder diff opened")
        var target: EVDocumentWindowController?
        EVDocumentWindowController.folderDiffDidOpen = { controller in
            target = controller
            opened.fulfill()
        }
        EVDocumentWindowController.folderDiffReport = { message in
            XCTFail("reported instead of opening: \(message)")
            opened.fulfill()
        }
        folderDiffs.append(EVDocumentWindowController.diffFolder(folder, from: window))
        return (opened, { [unowned self] in
            if let target, !self.windows.contains(where: { $0 === target }) { self.windows.append(target) }
            return target
        })
    }

    private func diff(_ folder: URL, from window: EVDocumentWindowController) -> EVDocumentWindowController? {
        let (opened, target) = beginDiff(folder, from: window)
        wait(for: [opened], timeout: 20)
        return target()
    }

    /// For async tests, where `wait(for:)` would block the main actor that
    /// the folder diff runs on until it times out.
    private func diff(_ folder: URL, from window: EVDocumentWindowController) async -> EVDocumentWindowController? {
        let (opened, target) = beginDiff(folder, from: window)
        await fulfillment(of: [opened], timeout: 20)
        return target()
    }

    func testAPristineWindowShowsTheFirstChangedFileUnderTheFolder() throws {
        let root = try repository()
        let placeholder = try window(text: nil)
        let target = try XCTUnwrap(diff(root.appendingPathComponent("sub"), from: placeholder))
        XCTAssertTrue(target === placeholder, "the pristine untitled window is reused")
        XCTAssertEqual(target.activeDocument?.fileURL?.resolvingSymlinksInPath(),
                       root.appendingPathComponent("sub/b.txt"))
        let mode = try XCTUnwrap(target.diffMode)
        XCTAssertTrue(mode.isEnabled)
        XCTAssertEqual(mode.base, .unstaged)
        XCTAssertEqual(mode.files.map { $0.url.resolvingSymlinksInPath() }, [root.appendingPathComponent("sub/b.txt")],
                       "only files under the folder are listed")
        XCTAssertEqual(mode.scope, root.appendingPathComponent("sub"))
        XCTAssertEqual(mode.toolbar.previousButton.toolTip, "Previous File (:N)")
        XCTAssertEqual(mode.toolbar.nextButton.toolTip, "Next File (:n)")
        XCTAssertTrue(mode.toolbar.fileCountGroup.isHidden)
        XCTAssertEqual(mode.toolbar.addedLines.stringValue, "+1")
        XCTAssertEqual(mode.toolbar.removedLines.stringValue, "–1")
        let document = try XCTUnwrap(target.activeDocument)
        mode.toolbar.openWindowButton.performClick(nil)
        let regular = try XCTUnwrap(document.windowControllers.compactMap { $0 as? EVDocumentWindowController }
            .first { $0 !== target })
        windows.append(regular)
        XCTAssertTrue(regular.activeDocument === document)
        XCTAssertFalse(regular.diffMode?.isEnabled ?? false)
        XCTAssertTrue(mode.isEnabled)
        let windowCount = document.windowControllers.count
        mode.toolbar.openWindowButton.performClick(nil)
        XCTAssertEqual(document.windowControllers.count, windowCount,
                       "a window that already shows the file is brought forward, not duplicated")
        XCTAssertTrue(mode.isEnabled)
    }

    func testDiffLaunchUsesCallerDirectoryAndOpensEachDirectorySeparately() throws {
        let root = try repository()
        EVEditorComposition.install()
        let delegate = EVApplicationDelegate()
        var scopes: [String] = []
        let opened = expectation(description: "three distinct folder comparisons")
        opened.expectedFulfillmentCount = 3
        EVDocumentWindowController.folderDiffDidOpen = { controller in
            XCTAssertFalse(self.windows.contains { $0 === controller })
            self.windows.append(controller)
            if let scope = controller.diffMode?.scope { scopes.append(scope.standardizedFileURL.path) }
            opened.fulfill()
        }
        let cwd = URL(fileURLWithPath: root.path, isDirectory: true)
        delegate.processLaunchArguments(try EVLaunchArguments.parse(["--diff"]), workingDirectory: cwd)
        delegate.processLaunchArguments(try EVLaunchArguments.parse(["--diff", "clean", "sub"]), workingDirectory: cwd)
        wait(for: [opened], timeout: 20)
        XCTAssertEqual(scopes, [root.path, root.appendingPathComponent("clean").path, root.appendingPathComponent("sub").path])
    }

    func testAWindowWithContentStaysAndTheDiffOpensInANewWindow() throws {
        let root = try repository()
        let busy = try window(text: "keep me\n")
        let target = try XCTUnwrap(diff(root, from: busy))
        XCTAssertFalse(target === busy)
        XCTAssertEqual(target.diffMode?.files.count, 2, "the repository root lists every changed file")
        let toolbar = try XCTUnwrap(target.diffMode?.toolbar)
        XCTAssertFalse(toolbar.fileCountGroup.isHidden)
        XCTAssertEqual(toolbar.fileCount.stringValue, "2")
        XCTAssertEqual(toolbar.addedLines.stringValue, "+2")
        XCTAssertEqual(toolbar.removedLines.stringValue, "–2")
        XCTAssertEqual(busy.activeDocument?.fileURL, nil)
        XCTAssertFalse(busy.diffMode?.isEnabled ?? false)
    }

    func testDiffMenuNamesTheActiveScopeAndSelectingItReturnsToTheEditor() throws {
        let root = try repository()
        let ordinary = try window(text: "a changed\n")
        let active = try XCTUnwrap(ordinary.activeDocument)
        active.fileURL = root.appendingPathComponent("a.txt")
        let application = NSApplication.shared
        let previousWindows = application.windowsMenu
        let previousHelp = application.helpMenu
        defer {
            application.windowsMenu = previousWindows
            application.helpMenu = previousHelp
        }
        let owner = EVApplicationDelegate()
        // The test process need not own the foreground, so model the window
        // whose responder chain would receive the menu's actions.
        var focused: EVDocumentWindowController?
        let builder = EVMenuBuilder(owner: owner, diffTargetProvider: { _ in focused })
        let menu = try XCTUnwrap(builder.buildMainMenu(for: application).item(withTitle: "Diff")?.submenu)
        let file = menu.items[0], directory = menu.items[1]

        ordinary.window?.makeKeyAndOrderFront(nil)
        focused = ordinary
        builder.menuNeedsUpdate(menu)
        XCTAssertEqual(file.title, "Diff a.txt")
        XCTAssertEqual(file.state, .off)
        XCTAssertEqual(directory.state, .off)

        let fileAction = try XCTUnwrap(file.action)
        XCTAssertTrue(application.sendAction(fileAction, to: ordinary, from: file))
        let single = try XCTUnwrap(active.windowControllers.compactMap { $0 as? EVDocumentWindowController }
            .first { $0.isDiffWindow })
        windows.append(single)
        let presented = expectation(description: "file comparison is ready")
        single.diffMode?.didPresent = {
            single.diffMode?.didPresent = nil
            presented.fulfill()
        }
        wait(for: [presented], timeout: 20)
        XCTAssertEqual(single.diffMode?.files.map(\.url.lastPathComponent), ["a.txt"])
        single.window?.makeKeyAndOrderFront(nil)
        focused = single
        builder.menuNeedsUpdate(menu)
        XCTAssertEqual(file.title, "Diff a.txt")
        XCTAssertEqual(file.state, .on)
        XCTAssertEqual(directory.state, .off)
        XCTAssertTrue(application.sendAction(fileAction, to: single, from: file))
        XCTAssertFalse(single.diffMode?.isEnabled ?? false)

        let folder = root.appendingPathComponent("sub")
        let comparison = try XCTUnwrap(diff(folder, from: ordinary))
        let document = try XCTUnwrap(comparison.activeDocument)
        comparison.window?.makeKeyAndOrderFront(nil)
        focused = comparison
        builder.menuNeedsUpdate(menu)
        XCTAssertEqual(comparison.diffMode?.files.count, 1)
        XCTAssertEqual(file.title, "Diff b.txt")
        XCTAssertEqual(file.state, .off)
        XCTAssertEqual(directory.title, EVDiffFolder.menuTitle(forDirectory: folder.path))
        XCTAssertEqual(directory.state, .on)

        XCTAssertTrue(application.sendAction(try XCTUnwrap(directory.action), to: comparison, from: directory))
        XCTAssertFalse(comparison.diffMode?.isEnabled ?? false)
        XCTAssertTrue(document.windowControllers.contains { controller in
            guard let controller = controller as? EVDocumentWindowController else { return false }
            return !controller.isDiffWindow && controller.activeDocument === document
        })
    }

    func testANewDiffWindowAppearsWithItsBaseAlreadyInPlace() throws {
        let root = try repository()
        let timeout = EVDocumentWindowController.diffRevealTimeout
        EVDocumentWindowController.diffRevealTimeout = 60
        defer { EVDocumentWindowController.diffRevealTimeout = timeout }
        let busy = try window(text: "keep me\n")
        var hadBase: Bool?
        let shown = expectation(description: "the diff window appears")
        var target: EVDocumentWindowController?
        let (opened, _) = beginDiff(root.appendingPathComponent("sub"), from: busy)
        EVDocumentWindowController.folderDiffDidOpen = { controller in
            target = controller
            self.windows.append(controller)
            let mode = controller.diffMode
            if let reveal = mode?.reveal {
                XCTAssertFalse(controller.window?.isVisible ?? true, "the window waits for its base")
                mode?.reveal = {
                    hadBase = controller.documentContentController.diffBaseSurface != nil
                    reveal()
                    shown.fulfill()
                }
            } else {
                hadBase = controller.documentContentController.diffBaseSurface != nil
                shown.fulfill()
            }
            opened.fulfill()
        }
        wait(for: [opened, shown], timeout: 20)
        let controller = try XCTUnwrap(target)
        XCTAssertFalse(controller === busy)
        XCTAssertEqual(hadBase, true, "both sides appear in the window's first frame")
        XCTAssertTrue(controller.window?.isVisible ?? false)
        let pane = controller.documentContentController
        let status = try XCTUnwrap(pane.statusBar.diffBase)
        let live = pane.editorSurface.viewController.view
        XCTAssertEqual(status.title, "BASE @ index")
        XCTAssertGreaterThan(status.width, 0)
        XCTAssertEqual(status.width, live.convert(live.bounds, to: pane.statusBar).minX, accuracy: 0.5)
    }

    func testInstallingTheComparisonPreservesBothPopupSelectionsAndEnablesNavigation() throws {
        let root = try repository()
        let controller = try XCTUnwrap(diff(root, from: window(text: nil)))
        let mode = try XCTUnwrap(controller.diffMode)
        let installed = expectation(description: "fresh comparison installed")
        mode.didPresent = { installed.fulfill() }
        mode.present(readingDisk: true)
        let base = try XCTUnwrap(mode.toolbar.basePopup.selectedItem)
        let file = try XCTUnwrap(mode.toolbar.filePopup.selectedItem)
        wait(for: [installed], timeout: 20)
        XCTAssertTrue(mode.toolbar.basePopup.selectedItem === base)
        XCTAssertTrue(mode.toolbar.filePopup.selectedItem === file)
        XCTAssertTrue(mode.toolbar.previousChangeButton.isEnabled)
        XCTAssertTrue(mode.toolbar.nextChangeButton.isEnabled)
    }

    func testANewDiffWindowStartsFromAndRecordsTheDiffFrame() throws {
        let root = try repository()
        let remembered = NSRect(x: 120, y: 140, width: 1000, height: 560)
        var saved: [NSRect] = []
        EVDocumentWindowController.folderDiffPlacement = EVDocumentWindowPlacement(
            loadFrame: { remembered }, saveFrame: { saved.append($0) })
        defer { EVDocumentWindowController.folderDiffPlacement = nil }
        let busy = try window(text: "keep me\n")
        let target = try XCTUnwrap(diff(root, from: busy))
        let window = try XCTUnwrap(target.window)
        XCTAssertEqual(window.frame.height, remembered.height, accuracy: 1, "the hidden window already has its diff frame")
        XCTAssertGreaterThanOrEqual(window.frame.width, remembered.width - 1)
        let deadline = Date(timeIntervalSinceNow: 20)
        while !window.isVisible, Date() < deadline { RunLoop.current.run(until: Date(timeIntervalSinceNow: 0.02)) }
        XCTAssertTrue(window.isVisible)
        XCTAssertEqual(window.frame.height, remembered.height, accuracy: 1)
        saved.removeAll()
        window.setFrame(NSRect(x: 130, y: 150, width: 1100, height: 600), display: false)
        XCTAssertEqual(saved.last?.height, 600, "a diff window's resize is a diff frame")
    }

    func testAReusedPlaceholderTakesTheDiffWindowSize() throws {
        EVFrontendRegistry.install { EVCoreDocumentBackend() }
        let document = EVDocument(editorBackend: EVCoreDocumentBackend())
        documents.append(document)
        let remembered = NSRect(x: 0, y: 0, width: 1000, height: 520)
        let controller = EVDocumentWindowController(
            document: document, editorSurface: document.editorBackend.makeEditorSurface(),
            placement: EVDocumentWindowPlacement(loadFrame: { NSRect(x: 200, y: 200, width: 600, height: 400) }),
            diffPlacement: EVDocumentWindowPlacement(loadFrame: { remembered }))
        document.addWindowController(controller)
        controller.showWindow(nil)
        windows.append(controller)
        let window = try XCTUnwrap(controller.window)
        let top = window.frame.maxY
        XCTAssertEqual(window.frame.height, 400, accuracy: 1, "a regular window starts from the regular frame")
        controller.adoptDiffPlacement()
        XCTAssertEqual(window.frame.height, remembered.height, accuracy: 1)
        XCTAssertGreaterThanOrEqual(window.frame.width, remembered.width - 1)
        XCTAssertEqual(window.frame.maxY, top, accuracy: 1, "the top edge stays put")
    }

    func testAFolderWithoutChangesShowsAnEmptyBufferListingNoChanges() throws {
        let root = try repository()
        for text in [nil, "content"] {
            let source = try window(text: text)
            let target = try XCTUnwrap(diff(root.appendingPathComponent("clean"), from: source))
            XCTAssertEqual(target === source, text == nil, "a pristine window is reused, otherwise a new one opens")
            let mode = try XCTUnwrap(target.diffMode)
            XCTAssertTrue(mode.isEnabled)
            XCTAssertTrue(mode.files.isEmpty)
            XCTAssertFalse(mode.toolbar.fileCountGroup.isHidden)
            XCTAssertEqual(mode.toolbar.fileCount.stringValue, "0")
            XCTAssertEqual(mode.toolbar.addedLines.stringValue, "+0")
            XCTAssertEqual(mode.toolbar.removedLines.stringValue, "–0")
            XCTAssertNil(target.activeDocument?.fileURL)
            XCTAssertEqual(target.activeDocument?.editorBackend.persistenceState.sourceByteCount, 0)
            let popup = mode.toolbar.filePopup
            XCTAssertFalse(popup.isEnabled)
            XCTAssertEqual(popup.titleOfSelectedItem, "no changes")
            let title = try XCTUnwrap(popup.selectedItem?.attributedTitle)
            let font = try XCTUnwrap(title.attribute(.font, at: 0, effectiveRange: nil) as? NSFont)
            XCTAssertTrue(NSFontManager.shared.traits(of: font).contains(.italicFontMask))
            mode.disable()
        }
    }

    func testAFolderOutsideARepositoryOpensWithoutChanges() throws {
        let placeholder = try window(text: nil)
        let outside = FileManager.default.temporaryDirectory.appendingPathComponent("viem-no-repo-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: outside, withIntermediateDirectories: true)
        addTeardownBlock { try? FileManager.default.removeItem(at: outside) }
        let (opened, result) = beginDiff(outside, from: placeholder)
        wait(for: [opened], timeout: 20)
        let target = try XCTUnwrap(result())
        XCTAssertTrue(target === placeholder)
        let mode = try XCTUnwrap(target.diffMode)
        XCTAssertTrue(mode.isEnabled)
        XCTAssertTrue(mode.files.isEmpty)
        XCTAssertEqual(mode.toolbar.filePopup.titleOfSelectedItem, EVDiffModeController.noChangesTitle)
        XCTAssertNil(mode.lastMessage)
    }

    func testToolbarDirectoryChangesOnlyThisDiffAndPreservesRelativeLabels() throws {
        let root = try repository()
        let placeholder = try window(text: nil)
        let cwd = FileManager.default.currentDirectoryPath
        let (opened, result) = beginDiff(root, from: placeholder)
        wait(for: [opened], timeout: 20)
        let target = try XCTUnwrap(result())
        let mode = try XCTUnwrap(target.diffMode)
        let presented = expectation(description: "selected folder presented")
        var completed = false
        mode.didPresent = {
            guard mode.directory == root.appendingPathComponent("sub"), !completed else { return }
            completed = true
            presented.fulfill()
        }
        target.openFilePanelPresenter = { panel, _, selected in
            XCTAssertTrue(panel.canChooseDirectories)
            XCTAssertFalse(panel.canChooseFiles)
            selected(root.appendingPathComponent("sub"))
        }
        mode.toolbar.openFolderButton.performClick(nil)
        wait(for: [presented], timeout: 20)
        XCTAssertEqual(FileManager.default.currentDirectoryPath, cwd)
        XCTAssertEqual(mode.files.count, 1)
        XCTAssertEqual(mode.toolbar.filePopup.titleOfSelectedItem,
                       mode.files[0].title(relativeTo: URL(fileURLWithPath: cwd, isDirectory: true)))
        XCTAssertTrue(target === placeholder)
        mode.didPresent = nil
        target.openFilePanelPresenter = { _, _, selected in selected(nil) }
        mode.toolbar.openFolderButton.performClick(nil)
        XCTAssertEqual(mode.directory, root.appendingPathComponent("sub"))
        XCTAssertEqual(mode.files.count, 1)
    }

    func testACancelledFolderDiffNeitherOpensNorReports() async throws {
        let root = try repository()
        let placeholder = try window(text: nil)
        EVDocumentWindowController.folderDiffDidOpen = { _ in XCTFail("a cancelled folder diff opened a window") }
        EVDocumentWindowController.folderDiffReport = { XCTFail("a cancelled folder diff reported: \($0)") }
        var completions: [EVDocumentWindowController?] = []
        let task = EVDocumentWindowController.diffFolder(root.appendingPathComponent("sub"), from: placeholder) {
            completions.append($0)
        }
        task.cancel()
        await task.value
        XCTAssertEqual(completions.count, 1)
        XCTAssertNil(completions.first ?? nil)
        XCTAssertFalse(placeholder.diffMode?.isEnabled ?? false)
    }

    func testChangingBaseFromAnEmptyFolderComparisonReviewsThePlaceholderBeforeOpeningTheFirstFile() throws {
        let root = try repository()
        let folder = root.appendingPathComponent("clean")
        let file = folder.appendingPathComponent("c.txt")
        try Data("staged\n".utf8).write(to: file)
        try run(["add", "clean/c.txt"], in: root)
        let source = try window(text: nil)
        let target = try XCTUnwrap(diff(folder, from: source))
        let mode = try XCTUnwrap(target.diffMode)
        let placeholder = try XCTUnwrap(target.activeDocument)
        XCTAssertTrue(mode.files.isEmpty)
        XCTAssertTrue(mode.toolbar.basePopup.itemTitles.contains("HEAD"))
        XCTAssertTrue(mode.toolbar.basePopup.itemTitles.contains("Branch…"))
        let surface = try XCTUnwrap(target.editorSurface as? EVEditorSurfaceController)
        surface.editorView.insertText("ikeep", replacementRange: NSRange(location: NSNotFound, length: 0))
        XCTAssertTrue(placeholder.editorBackend.persistenceState.isDirty)
        let cancelled = expectation(description: "save review cancelled")
        placeholder.closeReviewDecisionHandler = { reply in reply(false); cancelled.fulfill() }
        mode.setBase(.head)
        wait(for: [cancelled], timeout: 20)
        XCTAssertTrue(target.activeDocument === placeholder)
        XCTAssertTrue(placeholder.editorBackend.persistenceState.isDirty)
        XCTAssertEqual(mode.base, .unstaged)
        XCTAssertTrue(mode.files.isEmpty)
        XCTAssertEqual(mode.toolbar.basePopup.titleOfSelectedItem, "Unstaged")
        placeholder.closeReviewDecisionHandler = { reply in reply(true) }
        let presented = expectation(description: "first file against HEAD")
        mode.didPresent = { if mode.base == .head { presented.fulfill() } }
        mode.setBase(.head)
        wait(for: [presented], timeout: 20)
        XCTAssertEqual(mode.currentFileIndex, 0)
        XCTAssertEqual(target.activeDocument?.fileURL?.standardizedFileURL, file.standardizedFileURL)
        XCTAssertEqual(mode.toolbar.basePopup.titleOfSelectedItem, "HEAD")
    }

    func testDiscardCannotAbandonANewerRevisionDuringDiffFileReview() throws {
        let root = try repository()
        let source = try window(text: nil)
        let target = try XCTUnwrap(diff(root, from: source))
        let mode = try XCTUnwrap(target.diffMode)
        let document = try XCTUnwrap(target.activeDocument)
        let surface = try XCTUnwrap(target.editorSurface as? EVEditorSurfaceController)
        let selection = NSRange(location: NSNotFound, length: 0)
        surface.editorView.insertText("ikeep", replacementRange: selection)
        let reviewed = expectation(description: "reviewed before opening another file")
        document.closeReviewDecisionHandler = { reply in
            surface.editorView.insertText(" editing", replacementRange: selection)
            reply(true)
            reviewed.fulfill()
        }
        target.argumentDocumentOpener = { _, _ in XCTFail("the stale discard must not open a replacement") }
        mode.moveFile(by: 1)
        wait(for: [reviewed], timeout: 20)
        XCTAssertTrue(target.activeDocument === document)
        XCTAssertTrue(document.editorBackend.persistenceState.isDirty)
    }

    func testTheFilePopupListsSameNamedFilesSeparatelyAndFollowsTheShownFile() throws {
        let root = try repository()
        for folder in ["one", "two"] {
            let directory = root.appendingPathComponent(folder)
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            try Data("same\n".utf8).write(to: directory.appendingPathComponent("same.txt"))
        }
        try run(["-c", "user.name=Viem", "-c", "user.email=viem@example.invalid", "add", "."], in: root)
        try run(["-c", "user.name=Viem", "-c", "user.email=viem@example.invalid", "commit", "-q", "-m", "same"], in: root)
        for folder in ["one", "two"] {
            try Data("changed\n".utf8).write(to: root.appendingPathComponent(folder).appendingPathComponent("same.txt"))
        }
        let placeholder = try window(text: nil)
        let target = try XCTUnwrap(diff(root, from: placeholder))
        let mode = try XCTUnwrap(target.diffMode)
        let popup = mode.toolbar.filePopup
        XCTAssertEqual(popup.numberOfItems, mode.files.count, "one item per listed file")
        XCTAssertEqual(Set(popup.itemTitles).count, popup.numberOfItems, "every title is distinct")
        for folder in ["one", "two"] {
            XCTAssertTrue(popup.itemTitles.contains(EVStatusFilePath.relative(root.appendingPathComponent("\(folder)/same.txt"))))
        }
        for _ in 0..<mode.files.count {
            let presented = expectation(description: "presented")
            mode.didPresent = { presented.fulfill() }
            mode.moveFile(by: 1)
            wait(for: [presented], timeout: 20)
            let shown = try XCTUnwrap(target.activeDocument?.fileURL?.resolvingSymlinksInPath())
            let selected = popup.indexOfSelectedItem
            XCTAssertEqual(mode.files[selected].url.resolvingSymlinksInPath(), shown,
                           "the popup names the shown file: \(popup.titleOfSelectedItem ?? "")")
        }
    }

    func testFilePopupCapsEntriesAndKeepsTheCurrentClippedFileSelected() throws {
        let root = try repository()
        let placeholder = try window(text: nil)
        let target = try XCTUnwrap(diff(root, from: placeholder))
        let mode = try XCTUnwrap(target.diffMode)
        let current = try XCTUnwrap(mode.files.first)
        let prefix = (0..<256).map { i in
            let url = root.appendingPathComponent("other-\(i)")
            return EVDiffFile(url: url, baseURL: url, change: current.change)
        }
        mode.enable(folder: root, files: Array(prefix.dropLast()) + [current])
        let popup = mode.toolbar.filePopup
        XCTAssertEqual(popup.numberOfItems, 256)
        mode.enable(folder: root, files: prefix + [current])
        XCTAssertEqual(mode.files.count, 257)
        XCTAssertEqual(popup.numberOfItems, 257)
        XCTAssertEqual(popup.indexOfSelectedItem, 255)
        XCTAssertEqual(popup.selectedItem?.representedObject as? Int, 256)
        XCTAssertEqual(popup.lastItem?.title, "1 files clipped")
        XCTAssertEqual(popup.lastItem?.isEnabled, false)
    }

    func testCommitBaseUsesResolvedHashAndShowsItsAbbreviation() async throws {
        let root = try repository()
        let placeholder = try window(text: nil)
        let opened = await diff(root, from: placeholder)
        let target = try XCTUnwrap(opened)
        let mode = try XCTUnwrap(target.diffMode)
        XCTAssertEqual(Array(mode.toolbar.basePopup.itemTitles.suffix(2)), ["Commit…", "Choose File…"])
        let commits = try await EVDiffBaseLoader.commits(path: root.path)
        let listed = try XCTUnwrap(commits.first)
        XCTAssertEqual(listed.title, "base")
        let resolved = try await EVDiffBaseLoader.commits(path: root.path, hash: listed.short)
        XCTAssertEqual(resolved.first?.hash, listed.hash)
        let presented = expectation(description: "commit base installed")
        mode.didPresent = { presented.fulfill() }
        mode.setBase(.commit(hash: listed.hash, short: listed.short))
        await fulfillment(of: [presented], timeout: 20)
        XCTAssertEqual(mode.toolbar.basePopup.titleOfSelectedItem, "Commit \(listed.short)")
        XCTAssertEqual(mode.files.count, 2)
    }

    func testChooseFileFromTheBasePopupKeepsTheLiveDocumentAndClearsFolderNavigation() throws {
        let root = try repository()
        let placeholder = try window(text: nil)
        let target = try XCTUnwrap(diff(root, from: placeholder))
        let mode = try XCTUnwrap(target.diffMode)
        let document = try XCTUnwrap(target.activeDocument)
        let popup = mode.toolbar.basePopup
        let chosen = root.appendingPathComponent(".basis")
        try Data("chosen file".utf8).write(to: chosen)
        var picks = 0
        target.openFilePanelPresenter = { panel, _, complete in
            XCTAssertTrue(panel.canChooseFiles && !panel.canChooseDirectories)
            picks += 1
            complete(picks == 1 ? nil : chosen)
        }
        func choose() {
            popup.selectItem(at: popup.numberOfItems - 1)
            popup.sendAction(popup.action!, to: popup.target)
        }
        choose()
        XCTAssertEqual(picks, 1)
        XCTAssertEqual(mode.scope, root)
        XCTAssertEqual(mode.files.count, 2)
        XCTAssertEqual(popup.titleOfSelectedItem, "Unstaged")
        let applied = expectation(description: "chosen file installed")
        mode.didPresent = { if mode.base == .file(chosen) { applied.fulfill() } }
        choose()
        wait(for: [applied], timeout: 20)
        mode.didPresent = nil
        XCTAssertTrue(target.activeDocument === document)
        XCTAssertNil(mode.scope)
        XCTAssertTrue(mode.files.isEmpty)
        XCTAssertFalse(mode.toolbar.filePopup.isEnabled)
        XCTAssertEqual(mode.toolbar.filePopup.titleOfSelectedItem, EVStatusFilePath.relative(try XCTUnwrap(document.fileURL)))
    }

    func testTheMenuNamesTheDirectoryClippedFromTheLeft() {
        XCTAssertEqual(EVDiffFolder.menuTitle(forDirectory: "/Users/me/project"), "Diff /Users/me/project")
        let long = "/Users/someone/projects/" + String(repeating: "deep/", count: 10) + "viem"
        let title = EVDiffFolder.menuTitle(forDirectory: long)
        XCTAssertTrue(title.hasPrefix("Diff …"))
        XCTAssertTrue(title.hasSuffix("deep/viem"))
        XCTAssertEqual(title.count, "Diff ".count + EVDiffFolder.menuPathLimit)
    }
}
