import AppKit
import CViemCore
import Metal
import UniformTypeIdentifiers
import ViemCoreTextProvider

@MainActor
public enum EVApplication {
    public static func run(prepareCodeStyles: (EVConfigurationStore) -> Void,
                           registerBundledFonts: @escaping @Sendable () -> Void) {
        // Viem owns argv, including its lazy argument list and Vim flags.
        // Otherwise AppKit also turns those arguments into native open-file
        // callbacks during finishLaunching(), creating one window per file.
        // AppKit expects the string "NO" for this nonpersistent launch default.
        UserDefaults.standard.register(defaults: ["NSTreatUnknownArgumentsAsOpen": "NO"])
        let request = EVInstanceLaunchRequest(
            arguments: Array(CommandLine.arguments.dropFirst()),
            workingDirectory: FileManager.default.currentDirectoryPath
        )
        let instance: EVSingleInstance
        let launchArguments: EVLaunchArguments
        let blockingCompletion: EVBlockingEditCompletion?
        let launchCompletion: EVBlockingEditCompletion?
        do {
            // Development subprocess tests isolate their IPC endpoint just as
            // VIEM_CONFIG_DIR isolates settings; normal launches share one.
            let instanceDirectory = ProcessInfo.processInfo.environment["VIEM_INSTANCE_DIRECTORY"].map {
                URL(fileURLWithPath: $0, isDirectory: true)
            }
            switch try EVSingleInstance.start(request: request, directory: instanceDirectory) {
            case let .forwarded(response):
                if let error = response.errorMessage {
                    FileHandle.standardError.write(Data("Viem: \(error)\n".utf8))
                    exit(EXIT_FAILURE)
                }
                return
            case let .primary(primary):
                instance = primary
            }
            let parsed = try parse(request)
            launchArguments = parsed.arguments
            blockingCompletion = parsed.completion
            launchCompletion = parsed.launchCompletion
        } catch {
            FileHandle.standardError.write(Data("Viem: \(error.localizedDescription)\n".utf8))
            exit(EXIT_FAILURE)
        }
        EVStartupPerformance.mark("instance.ready")
        let startupQueue = DispatchQueue.global(qos: .userInitiated)
        // The first display lookup connects to WindowServer. Start it while
        // loading the profile so NSApplication.shared spends less time waiting.
        // AppKit still chooses the screen when each window is placed.
        startupQueue.async {
            _ = CGMainDisplayID()
        }
        // Only the primary process needs the fonts. Overlap Core Text
        // registration with AppKit startup, before any editor measures text.
        let fonts = DispatchWorkItem(block: registerBundledFonts)
        startupQueue.async(execute: fonts)
        // AppKit enumerates Metal devices synchronously when it creates the
        // first window's backing store. Start discovery during launch and
        // leave device selection and window creation to AppKit.
        startupQueue.async {
            _ = MTLCopyAllDevices()
        }
        let directory = URL(fileURLWithPath: request.workingDirectory, isDirectory: true)
        var firstDiff: EVDiffFilePreparation?
        if let filename = launchArguments.filenames.first {
            let url = URL(fileURLWithPath: filename, relativeTo: directory).absoluteURL
            if launchArguments.diff {
                let canonical = EVDocumentIdentity.canonicalURL(url)
                var folder: ObjCBool = false
                if !FileManager.default.fileExists(atPath: canonical.path, isDirectory: &folder) || !folder.boolValue {
                    firstDiff = EVDiffFilePreparation(url: canonical, unsaved: false)
                }
            }
            if !launchArguments.diff || firstDiff != nil {
                prepareLaunchSyntax(for: url, diff: launchArguments.diff, configuration: .shared)
            }
        }
        let families = launchFontFamilies(configuration: .shared)
        fonts.notify(queue: startupQueue) {
            for family in families { _ = EVFontCatalog.faces(for: family) }
        }
        prepareCodeStyles(.shared)
        EVStartupPerformance.mark("application.create.begin")
        let application = NSApplication.shared
        EVStartupPerformance.mark("application.created")
        fonts.wait()
        EVStartupPerformance.mark("fonts.registered")
        let delegate = EVApplicationDelegate(launchArguments: launchArguments,
            launchDirectory: directory, firstDiff: firstDiff,
            blockingCompletion: blockingCompletion, launchCompletion: launchCompletion)

        EVStartupPerformance.mark("configuration.loaded")
        application.setActivationPolicy(.regular)
        application.delegate = delegate
        withExtendedLifetime((delegate, instance)) {
            // A SwiftPM executable enters AppKit directly rather than through
            // NSApplicationMain, so complete launch explicitly before starting
            // the event loop. This delivers the delegate launch callbacks that
            // install the menu and create the initial untitled document.
            application.finishLaunching()
            instance.setLaunchHandler { request in
                do {
                    let parsed = try parse(request)
                    // Acknowledge acceptance before document recovery or open
                    // errors can enter a modal event loop in the editor.
                    delegate.processLaunchArguments(parsed.arguments, workingDirectory:
                        URL(fileURLWithPath: request.workingDirectory, isDirectory: true),
                        blockingCompletion: parsed.completion, launchCompletion: parsed.launchCompletion,
                        forwarded: true)
                    return nil
                } catch { return error.localizedDescription }
            }
            application.activate()
            application.run()
        }
    }

    // These are discovery hints only. The actual status bar and editor still
    // resolve inheritance and fallback against the current theme.
    static func launchFontFamilies(configuration: EVConfigurationStore) -> [String] {
        guard let styles = configuration.activeTheme["styles"] as? [String: Any] else { return [] }
        var families: [String] = []
        for (name, id) in [("text", "Status bar"), ("code", "Paragraph")] {
            guard let sheet = styles[name] as? [String: Any],
                  let blocks = sheet["block_styles"] as? [[String: Any]],
                  let block = blocks.first(where: { $0["id"] as? String == id }),
                  let character = block["character"] as? [String: Any],
                  let names = character["font_families"] as? [String],
                  let family = names.first, !families.contains(family) else { continue }
            families.append(family)
        }
        return families
    }

    // Only the primary process's first file can use the cold-start overlap.
    // Startup commands can disable or redirect syntax on BufReadPost. Leave
    // those profiles to normal detection instead of interpreting scripts here.
    @discardableResult
    static func prepareLaunchSyntax(for url: URL, diff: Bool,
                                    configuration: EVConfigurationStore) -> Task<Void, Never>? {
        guard configuration.startupFile.text.isEmpty, configuration.startupFile.diagnostics.isEmpty,
              diff || EVDocument.defaultOpeningType(for: url, nativeType: EVDocument.plainTextType,
                  markdownFormattedView: configuration.markdownFormattedView) != EVDocument.markdownType,
              let associations = try? configuration.codeFilenameAssociationsJSON() else { return nil }
        let tracing = EVStartupPerformance.isEnabled
        EVStartupPerformance.mark("syntax.prepare.begin")
        return Task.detached(priority: .userInitiated) {
            let file = EVDocumentIdentity.canonicalURL(url)
            var folder: ObjCBool = false
            if FileManager.default.fileExists(atPath: file.path, isDirectory: &folder), !folder.boolValue {
                let name = Array(file.path.utf8)
                _ = name.withUnsafeBufferPointer { path in
                    associations.withUnsafeBytes { table in
                        viem_prepare_code_syntax_for_filename(path.baseAddress, UInt64(path.count),
                            table.bindMemory(to: UInt8.self).baseAddress, UInt64(table.count))
                    }
                }
            }
            if tracing {
                let finished = ProcessInfo.processInfo.systemUptime
                await EVStartupPerformance.mark("syntax.prepare.end", at: finished)
            }
        }
    }

    static func activateForCommandLineLaunch(onFailure: @escaping @MainActor () -> Void) {
        // Sonoma and later ignore ignoringOtherApps. Ask Launch Services to
        // hand activation to the actual document owner, not the short-lived
        // process that forwarded the command-line request to this instance. Unwind
        // finishLaunching first so a cold launch is registered with AppKit.
        // Include modal panels: a forwarded request can open a recovery alert
        // before returning from its current main-dispatch block.
        RunLoop.main.perform(inModes: [.default, .modalPanel]) {
            // This callback is scheduled exclusively on the main run loop.
            MainActor.assumeIsolated {
                let bundle = Bundle.main.bundleURL
                guard bundle.pathExtension == "app" else {
                    if !NSRunningApplication.current.activate(options: []) { onFailure() }
                    return
                }
                let configuration = NSWorkspace.OpenConfiguration()
                configuration.activates = true
                configuration.allowsRunningApplicationSubstitution = false
                configuration.addsToRecentItems = false
                configuration.promptsUserIfNeeded = false
                // A default reopen event can create a blank window or focus a
                // different document. This request only transfers activation.
                configuration.appleEvent = NSAppleEventDescriptor(
                    eventClass: AEEventClass(kAEMiscStandards), eventID: AEEventID(kAEActivate),
                    targetDescriptor: nil, returnID: AEReturnID(kAutoGenerateReturnID),
                    transactionID: AETransactionID(kAnyTransactionID))
                NSWorkspace.shared.openApplication(at: bundle, configuration: configuration) { _, error in
                    if let error {
                        FileHandle.standardError.write(Data("Viem: Could not activate editor: \(error.localizedDescription)\n".utf8))
                        DispatchQueue.main.async { onFailure() }
                    }
                }
            }
        }
    }

    static func parse(_ request: EVInstanceLaunchRequest) throws
        -> (arguments: EVLaunchArguments, completion: EVBlockingEditCompletion?,
            launchCompletion: EVBlockingEditCompletion?) {
        // Older Launch Services versions add native process metadata to argv.
        var arguments = request.arguments
        if arguments.first?.hasPrefix("-psn_") == true { arguments.removeFirst() }
        if arguments.first == "--blocking-edit" {
            guard arguments.count == 3 else { throw EVLaunchArgumentError("Invalid blocking editor launch request.") }
            let parsed = try EVLaunchArguments.parse(["--", arguments[2]])
            return (parsed, try EVBlockingEditCompletion.connect(endpoint: arguments[1]), nil)
        }
        let launchEndpoint: String?
        if arguments.first == "--cli-launch" {
            guard arguments.count >= 2 else { throw EVLaunchArgumentError("Invalid command-line launch request.") }
            launchEndpoint = arguments[1]
            arguments.removeFirst(2)
        } else { launchEndpoint = nil }
        do {
            let parsed = try EVLaunchArguments.parse(arguments)
            return (parsed, nil, try launchEndpoint.map { try EVBlockingEditCompletion.connect(endpoint: $0) })
        }
        catch {
            throw EVLaunchArgumentError("\(error.localizedDescription)\nUsage: Viem [--diff] [-o[count]] [-O[count]] [+line] [--] [path ...]")
        }
    }
}

@MainActor
final class EVApplicationDelegate: NSObject,
    NSApplicationDelegate,
    EVApplicationCommandRouting
{
    private var menuBuilder: EVMenuBuilder?
    private(set) var settingsWindowController: EVSettingsWindowController?
    private lazy var themeStore = configuration === EVConfigurationStore.shared
        ? EVThemeStore.shared : EVThemeStore(configuration: configuration)
    private weak var launchPlaceholderDocument: EVDocument?
    private let configuration: EVConfigurationStore
    private var firstDiff: EVDiffFilePreparation?
    private let launchArguments: EVLaunchArguments
    private let launchDirectory: URL
    private var initialBlockingCompletion: EVBlockingEditCompletion?
    private var initialLaunchCompletion: EVBlockingEditCompletion?
    private var hasProcessedLaunchArguments = false
    private var pendingLaunches: [(EVLaunchArguments, URL, UUID?, Bool)] = []
    private var isProcessingLaunch = false
    private final class LaunchActivation {
        weak var window: NSWindow?
    }
    private var pendingLaunchActivation: LaunchActivation?
    var documentFactory: () -> EVDocument = { EVDocument() }
    var mainWindow: () -> NSWindow? = { NSApplication.shared.mainWindow }
    var applicationWindows: () -> [NSWindow] = { NSApplication.shared.windows }
    var applicationIsActive: () -> Bool = { NSApplication.shared.isActive }
    var hasOpenDocumentWindows: () -> Bool = { EVDocumentWindowController.hasOpenDocumentWindows }
    var terminateApplication: () -> Void = { NSApplication.shared.terminate(nil) }
    var activateForCommandLineLaunch: (@escaping @MainActor () -> Void) -> Void = {
        EVApplication.activateForCommandLineLaunch(onFailure: $0)
    }
    var chooseLaunchFile: (EVDocumentWindowController, URL) -> Void = { $0.chooseFile(inLaunchDirectory: $1) }
    var recordRecentDocument: (URL) -> Void

    init(configuration: EVConfigurationStore? = nil, launchArguments: EVLaunchArguments = EVLaunchArguments(),
         launchDirectory: URL = URL(fileURLWithPath: FileManager.default.currentDirectoryPath, isDirectory: true),
         firstDiff: EVDiffFilePreparation? = nil, blockingCompletion: EVBlockingEditCompletion? = nil,
         launchCompletion: EVBlockingEditCompletion? = nil) {
        let configuration = configuration ?? .shared
        self.configuration = configuration
        self.firstDiff = firstDiff
        self.launchArguments = launchArguments
        self.launchDirectory = launchDirectory
        self.initialBlockingCompletion = blockingCompletion
        self.initialLaunchCompletion = launchCompletion
        recordRecentDocument = { try? configuration.recordRecentDocument($0) }
        super.init()
    }

    func applicationWillFinishLaunching(_ notification: Notification) {
        // Direct SwiftPM startup can receive this again when run() follows
        // finishLaunching(). Menu construction has process-wide side effects.
        guard menuBuilder == nil else { return }
        let builder = EVMenuBuilder(owner: self, recentDocumentURLs: { [configuration] in
            configuration.recentDocumentURLs
        }, themeStore: themeStore)
        NSApplication.shared.mainMenu = builder.buildMainMenu(for: NSApplication.shared)
        menuBuilder = builder
        EVStartupPerformance.mark("menus.created")
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        openLaunchArguments()
        NSApplication.shared.activate()
    }

    func applicationDidBecomeActive(_ notification: Notification) {
        // AppKit can restore the previously key window when Launch Services
        // activates us after the requested document has already been shown.
        let window = pendingLaunchActivation?.window
        pendingLaunchActivation = nil
        if let window, window.isVisible, !window.isMiniaturized,
           NSApplication.shared.modalWindow == nil, window.attachedSheet == nil {
            window.makeKeyAndOrderFront(nil)
        }
        try? configuration.ensureCurrentThemeExists()
    }

    func applicationShouldOpenUntitledFile(_ sender: NSApplication) -> Bool {
        false
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        false
    }

    /// Only a successful editor quit command requests this check. Defer until
    /// AppKit has finished closing the window and the command has completed.
    /// No flag survives to affect a later stoplight/menu window close.
    func terminateAfterCommandClose() {
        guard hasNoOpenWindows else { return }
        DispatchQueue.main.async { [weak self] in
            guard let self, self.hasNoOpenWindows else { return }
            self.terminateApplication()
        }
    }

    private var hasNoOpenWindows: Bool {
        !hasOpenDocumentWindows() && !applicationWindows().contains {
            !($0 is NSPanel) && ($0.isVisible || $0.isMiniaturized)
        }
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        processLaunchArguments(EVLaunchArguments(), workingDirectory: launchDirectory)
        return true
    }

    func application(_ sender: NSApplication, openFiles filenames: [String]) {
        let replacement = captureUntitledReplacement()
        var openedAny = false
        for filename in filenames {
            openedAny = presentDocument(at: URL(fileURLWithPath: filename), replacing: replacement) || openedAny
        }
        sender.reply(toOpenOrPrint: openedAny ? .success : .failure)
    }

    @objc func newDocument(_ sender: Any?) {
        createUntitledDocument()
    }

    /// Folder diffs also work with no window open; a window's own actions
    /// handle them otherwise.
    @objc func diffCurrentDirectory(_ sender: Any?) {
        EVDocumentWindowController.diffFolder(
            URL(fileURLWithPath: FileManager.default.currentDirectoryPath, isDirectory: true), from: nil)
    }

    @objc func chooseDiffFolder(_ sender: Any?) {
        EVDocumentWindowController.chooseDiffFolder(from: nil)
    }

    @objc func openDocument(_ sender: Any?) {
        let diff = (NSApp.keyWindow?.windowController as? EVDocumentWindowController)?.diffMode
        let replacement = captureUntitledReplacement()
        let panel = NSOpenPanel()
        panel.allowsMultipleSelection = true
        panel.canChooseDirectories = false
        // Code commonly has unknown or extensionless UTIs. The portable
        // decoder and detection profile decide how to present the bytes.
        panel.allowsOtherFileTypes = true
        panel.begin { [weak self] response in
            guard response == .OK else { return }
            if let diff, diff.isEnabled { diff.openDocuments(panel.urls) }
            else {
                for url in panel.urls { _ = self?.presentDocument(at: url, replacing: replacement) }
            }
        }
    }

    @objc func openRecentDocument(_ sender: Any?) {
        guard let url = (sender as? NSMenuItem)?.representedObject as? URL else { return }
        _ = presentDocument(at: url, replacing: captureUntitledReplacement())
    }

    @objc func clearRecentDocuments(_ sender: Any?) {
        do { try configuration.clearRecentDocuments() }
        catch { NSApplication.shared.presentError(error) }
    }

    @objc func showSettings(_ sender: Any?) {
        showSettings(sender, selectTheme: false)
    }

    @objc func showThemeSettings(_ sender: Any?) {
        showSettings(sender, selectTheme: true)
    }

    private func showSettings(_ sender: Any?, selectTheme: Bool) {
        if settingsWindowController == nil {
            settingsWindowController = EVSettingsWindowController(store: themeStore)
            settingsWindowController?.openSettingsFile = { [weak self] url in
                do { try self?.loadDocument(at: url).showAdditionalWindow() }
                catch {
                    if (error as? CocoaError)?.code != .userCancelled { NSApplication.shared.presentError(error) }
                }
            }
        }
        if selectTheme { settingsWindowController?.selectThemeCategory() }
        settingsWindowController?.showWindow(sender)
        settingsWindowController?.window?.makeKeyAndOrderFront(sender)
    }

    @objc func showHelpItem(_ sender: Any?) {
        let topic = (sender as? NSMenuItem)?.representedObject as? String ?? "Viem Help"
        let alert = NSAlert()
        alert.messageText = topic
        alert.informativeText = "This help topic will be supplied with the Viem documentation bundle."
        alert.alertStyle = .informational
        alert.addButton(withTitle: "OK")
        alert.runModal()
    }

    @discardableResult
    private func createUntitledDocument() -> EVDocument {
        let document = documentFactory()
        NSDocumentController.shared.addDocument(document)
        document.makeWindowControllers()
        document.showWindows()
        return document
    }

    @discardableResult
    func openLaunchArguments() -> Bool {
        let hasLaunchOptions = !launchArguments.isEmpty
        guard !hasProcessedLaunchArguments else { return hasLaunchOptions }
        hasProcessedLaunchArguments = true
        processLaunchArguments(launchArguments, workingDirectory: launchDirectory,
            blockingCompletion: initialBlockingCompletion, launchCompletion: initialLaunchCompletion)
        initialBlockingCompletion = nil
        initialLaunchCompletion = nil
        return hasLaunchOptions
    }

    /// Startup and later executable invocations share this dispatch path.
    /// Serializing requests also prevents nested recovery panels from opening
    /// the same file twice before the first request has installed its window.
    func processLaunchArguments(_ arguments: EVLaunchArguments, workingDirectory: URL,
                               blockingCompletion: EVBlockingEditCompletion? = nil,
                               launchCompletion: EVBlockingEditCompletion? = nil,
                               forwarded: Bool = false) {
        let token: UUID?
        do { token = try blockingCompletion.map { try EVBlockingEditSessions.shared.begin($0) } }
        catch {
            blockingCompletion?.finish(exitCode: 1)
            launchCompletion?.finish(exitCode: 1)
            FileHandle.standardError.write(Data("Viem: \(error.localizedDescription)\n".utf8))
            return
        }
        let activates = forwarded || token != nil || launchCompletion != nil
        pendingLaunches.append((arguments, workingDirectory, token, activates))
        // A normal CLI caller waits only for acceptance, including on a cold
        // launch. Recovery dialogs and file-open errors belong to the GUI and
        // must not keep the terminal waiting for user interaction.
        launchCompletion?.finish(exitCode: 0)
        if forwarded { DispatchQueue.main.async { [self] in processNextLaunch() } }
        else { processNextLaunch() }
    }

    private func processNextLaunch() {
        guard !isProcessingLaunch, !pendingLaunches.isEmpty else { return }
        isProcessingLaunch = true
        let (arguments, workingDirectory, blockingToken, activates) = pendingLaunches.removeFirst()
        let activation = activates ? LaunchActivation() : nil
        pendingLaunchActivation = activation
        // Recovery/open panels must receive the same handoff as the eventual
        // editor window. The completion socket still owns the caller's wait.
        if let activation {
            activateForCommandLineLaunch { [weak self] in
                if self?.pendingLaunchActivation === activation { self?.pendingLaunchActivation = nil }
            }
        }
        func finish(in window: NSWindow? = nil) {
            if applicationIsActive() { pendingLaunchActivation = nil }
            else { pendingLaunchActivation?.window = window }
            NSApplication.shared.activate()
            isProcessingLaunch = false
            processNextLaunch()
        }
        var urls = arguments.filenames.map {
            URL(fileURLWithPath: $0, relativeTo: workingDirectory).absoluteURL
        }
        if arguments.diff {
            let targets = urls.isEmpty ? [workingDirectory] : urls
            var index = 0
            var initialLine = arguments.initialLine
            func openNextDiff(after lastWindow: NSWindow?) {
                while index < targets.count {
                    let url = targets[index]
                    index += 1
                    var isFolder: ObjCBool = false
                    if FileManager.default.fileExists(atPath: url.path, isDirectory: &isFolder), isFolder.boolValue {
                        EVDocumentWindowController.diffFolder(url, from: nil) { target in
                            openNextDiff(after: target?.window ?? lastWindow)
                        }
                        return
                    }
                    let canonical = EVDocumentIdentity.canonicalURL(url)
                    let preparation = firstDiff ?? EVDiffFilePreparation(url: canonical,
                        unsaved: EVDocumentIdentity.existingDocument(at: canonical)?.editorBackend.persistenceState.isDirty == true)
                    firstDiff = nil
                    do {
                        let document = try loadDocument(at: canonical)
                        let line = initialLine
                        initialLine = nil
                        EVDocumentWindowController.openLaunchFileDiff(document, initialLine: line, directory: workingDirectory,
                            preparation: preparation) { target in
                            openNextDiff(after: target?.window ?? lastWindow)
                        }
                        return
                    } catch {
                        preparation.task.cancel()
                        if (error as? CocoaError)?.code != .userCancelled { NSApplication.shared.presentError(error) }
                    }
                }
                finish(in: lastWindow)
            }
            openNextDiff(after: nil)
            return
        }
        // Directories open the `:e {directory}` chooser after the files are
        // installed. Only the first directory is used; the rest are ignored.
        // Blocking edits still require a file and report the directory.
        var chooserDirectory: URL?
        if blockingToken == nil {
            urls.removeAll { url in
                var isDirectory: ObjCBool = false
                guard FileManager.default.fileExists(atPath: url.path, isDirectory: &isDirectory),
                      isDirectory.boolValue else { return false }
                if chooserDirectory == nil { chooserDirectory = url }
                return true
            }
        }
        func chooseDirectoryFile(in window: NSWindow?) {
            guard let chooserDirectory,
                  let controller = window?.windowController as? EVDocumentWindowController
            else { return }
            chooseLaunchFile(controller, chooserDirectory)
        }
        guard !arguments.isEmpty, !(urls.isEmpty && chooserDirectory != nil) else {
            if let blockingToken { EVBlockingEditSessions.shared.fail(blockingToken) }
            let window: NSWindow?
            if hasNoOpenWindows {
                let document = createUntitledDocument()
                launchPlaceholderDocument = document
                window = document.windowControllers.first?.window
            } else {
                window = mainWindow() ?? applicationWindows().first(where: {
                    !($0 is NSPanel) && ($0.isVisible || $0.isMiniaturized)
                })
                if window?.isMiniaturized == true { window?.deminiaturize(nil) }
                window?.makeKeyAndOrderFront(nil)
            }
            chooseDirectoryFile(in: window)
            finish(in: window)
            return
        }
        var preparedFirstDocument: EVDocument?
        if let first = urls.first, EVDocumentIdentity.existingDocument(at: first) == nil {
            do {
                // Build the first surface from the requested document. A blank
                // surface would be immediately discarded after doing its own
                // layout, font resolution and native control initialization.
                preparedFirstDocument = try loadDocument(at: first)
            } catch {
                if let blockingToken { EVBlockingEditSessions.shared.fail(blockingToken) }
                else { launchPlaceholderDocument = createUntitledDocument() }
                if (error as? CocoaError)?.code != .userCancelled {
                    if blockingToken == nil { NSApplication.shared.presentError(error) }
                    else { FileHandle.standardError.write(Data("Viem: \(error.localizedDescription)\n".utf8)) }
                }
                finish()
                return
            }
        }
        let document = preparedFirstDocument ?? documentFactory()
        if preparedFirstDocument == nil { EVStartupPerformance.mark("placeholder.created") }
        document.recordRecentDocument = recordRecentDocument
        if preparedFirstDocument == nil { NSDocumentController.shared.addDocument(document) }
        document.makeWindowControllers()
        EVStartupPerformance.mark("window.created")
        launchPlaceholderDocument = document
        guard let controller = document.windowControllers.first as? EVDocumentWindowController else {
            if let blockingToken { EVBlockingEditSessions.shared.fail(blockingToken) }
            document.showWindows()
            finish(in: document.windowControllers.first?.window)
            return
        }
        controller.argumentDocumentOpener = { [weak self] url, completion in
            guard let self else { completion(nil, CocoaError(.userCancelled)); return }
            do { completion(try self.loadDocument(at: url), nil) }
            catch { completion(nil, error) }
        }
        controller.openArgumentList(urls, splitCount: arguments.splitCount,
            initialLine: arguments.initialLine, vertical: arguments.verticalSplits,
            preparedFirstDocument: preparedFirstDocument) { result in
            if let blockingToken {
                if case .success = result, let url = urls.first,
                   let opened = EVDocumentIdentity.existingDocument(at: url),
                   EVDocumentWindowController.hasOpenViews(of: opened) {
                    EVBlockingEditSessions.shared.attach(blockingToken, to: opened)
                } else {
                    EVBlockingEditSessions.shared.fail(blockingToken)
                    controller.close()
                }
            }
            switch result {
            case let .success(window):
                chooseDirectoryFile(in: window)
                finish(in: window)
            case let .failure(error):
                if blockingToken == nil { NSApplication.shared.presentError(error) }
                else { FileHandle.standardError.write(Data("Viem: \(error.localizedDescription)\n".utf8)) }
                finish()
            }
        }
    }

    /// CLI launches also work directly from the executable, where an app
    /// bundle's NSDocumentController type registration may not be installed.
    private func loadDocument(at url: URL) throws -> EVDocument {
        let url = EVDocumentIdentity.canonicalURL(url)
        if let existing = EVDocumentIdentity.existingDocument(at: url) {
            recordRecentDocument(url)
            return existing
        }
        EVStartupPerformance.mark("document.open.begin")
        let document = documentFactory()
        EVStartupPerformance.mark("document.backend.created")
        document.recordRecentDocument = recordRecentDocument
        if FileManager.default.fileExists(atPath: url.path) {
            try document.read(from: url, ofType: Self.documentType(for: url))
        } else {
            try document.openMissingFile(at: url)
        }
        EVStartupPerformance.mark("document.read.finished")
        document.fileURL = url
        document.fileType = EVDocument.typeName(for: document.editorBackend.sourceFormat)
        if !document.editorBackend.persistenceState.isDirty { document.updateChangeCount(.changeCleared) }
        NSDocumentController.shared.addDocument(document)
        return document
    }

    func captureUntitledReplacement() -> EVDocumentWindowController.UntitledReplacement? {
        if let controller = mainWindow()?.windowController as? EVDocumentWindowController {
            return controller.captureUntitledReplacement()
        }
        return (launchPlaceholderDocument?.windowControllers.first as? EVDocumentWindowController)?
            .captureUntitledReplacement()
    }

    @discardableResult
    func openDocument(
        at url: URL, replacing replacement: EVDocumentWindowController.UntitledReplacement?
    ) throws -> EVDocument {
        let url = EVDocumentIdentity.canonicalURL(url)
        if let existing = EVDocumentIdentity.existingDocument(at: url) {
            recordRecentDocument(url)
            if let window = EVDocumentWindowController.windowShowing(document: existing) {
                window.windowController?.showWindow(nil)
            } else if replacement?.install(existing) != true {
                if existing.windowControllers.isEmpty { existing.makeWindowControllers() }
                existing.showWindows()
            }
            return existing
        }

        let type = Self.documentType(for: url)
        let document = documentFactory()
        document.recordRecentDocument = recordRecentDocument
        try document.read(from: url, ofType: type)
        document.fileURL = url
        if !document.editorBackend.persistenceState.isDirty {
            document.updateChangeCount(.changeCleared)
        }
        NSDocumentController.shared.addDocument(document)
        if replacement?.install(document) != true {
            document.makeWindowControllers()
            document.showWindows()
        }
        return document
    }

    private func presentDocument(
        at url: URL, replacing replacement: EVDocumentWindowController.UntitledReplacement?
    ) -> Bool {
        do {
            try openDocument(at: url, replacing: replacement)
            return true
        } catch {
            NSApplication.shared.presentError(error)
            return false
        }
    }

    private static func documentType(for url: URL) -> String {
        switch url.pathExtension.lowercased() {
        case "md", "markdown", "mdown", "mkd":
            EVDocument.markdownType
        case "html", "htm", "xhtml":
            EVDocument.codeType
        default:
            EVDocument.plainTextType
        }
    }
}
