import AppKit
import CViemCore
import ViemAppShell
import Foundation

extension Notification.Name {
    static let viemEditorSelectionDidChange = Notification.Name("EVEditorSelectionDidChange")
}

@MainActor
public final class EVEditorSurfaceController: NSViewController, EVEditorSurface, EVDocumentHostAttachable {
    public var viewController: NSViewController { self }
    public var defaultColumnWidth: CGFloat? { try? session?.defaultColumnWidth() }
    public var windowFocusPoint: NSPoint? { editorView.windowFocusPoint }
    public var lineNumberGutterWidth: CGFloat { isViewLoaded ? editorView.lineNumberGutterWidth : 0 }
    public var lineNumberGutterWidthWillChange: ((CGFloat, CGFloat) -> Void)?
    public var defaultLineHeight: CGFloat? { try? session?.defaultLineHeight() }
    public private(set) var statusBarState = EVStatusBarState()
    public var statusBarStateDidChange: ((EVStatusBarState) -> Void)?
    lazy var formattingToolbar = EVFormattingToolbarView(surface: self)
    private(set) var inlinePopovers: [EVInlineContentKind: EVInlineContentPopoverController] = [:]
    var linkPopover: EVInlineContentPopoverController { popover(for: .link) }
    var imagePopover: EVInlineContentPopoverController { popover(for: .image) }
    public weak var documentHostEffectHandler: (any EVDocumentHostEffectHandling)? {
        didSet { applyStartupHostEffects() }
    }

    private static var enteredGUI = false

    private func applyStartupHostEffects() {
        guard documentHostEffectHandler != nil, let session else { return }
        do {
            try session.takeStartupEffects()
            if !Self.enteredGUI {
                Self.enteredGUI = true
                try fireAutocmd("VimEnter", matched: "")
                try fireAutocmd("GUIEnter", matched: "")
            }
        } catch { report(error) }
    }

    let backend: EVCoreDocumentBackend
    private(set) var session: EVCoreViewSession?
    var alternateFilePath: String?
    var makeCoreViewSession: @MainActor (EVCoreDocumentBackend, CGSize, EVViewMargins, EVViewDisplay) throws -> EVCoreViewSession = { document, size, margins, display in
        try EVCoreViewSession(document: document, width: size.width, height: size.height, margins: margins, display: display)
    }
    /// What this surface's view shows: the buffer's default, a split's
    /// source view's choice, or a diff's Code. Setting it on an attached
    /// surface switches the view.
    public var requestedDisplay: EVViewDisplay = .default {
        didSet { if session != nil, requestedDisplay != oldValue { setDisplay(requestedDisplay) } }
    }
    public var currentDisplay: EVViewDisplay { (try? session?.display()) ?? requestedDisplay }

    /// Show this view as Preview, its source or a diff's Code. Only this view
    /// changes; nothing is recorded in history.
    func setDisplay(_ display: EVViewDisplay) {
        guard let session else { requestedDisplay = display; return }
        guard (try? session.display()) != display else { return }
        performInput { _ = try session.setDisplay(display) }
    }
    private(set) var formattedSnapshot: EVFormattedSnapshot?
    private(set) var layoutTextSlices: [EVFormattedTextSlice] = []
    private(set) var compositionOverlay: EVCompositionOverlayExport?
    private(set) var compositionTextSlices: [EVCompositionTextSlice] = []
    private(set) var layoutSnapshot: EVLayoutExport?
    var layoutPaint: EVLayoutPaintExport?
    private(set) var commandLine: EVCommandLineExport?
    private(set) var substituteConfirmationPrompt: String?
    private(set) var completion: EVCompletionExport?
    private var completionTimer: Timer?
    private var searchTimer: Timer?
    private(set) var searchWorkPending = false
    private(set) var commandOutput: String?
    static let commandOutputDuration: TimeInterval = 30
    var commandOutputClock: () -> TimeInterval = { ProcessInfo.processInfo.systemUptime }
    private(set) var commandOutputDeadline: TimeInterval?
    private var commandOutputTimer: Timer?
    private(set) var visualSelection: EVVisualSelectionExport?
    private(set) var viewPresentation = ViemViewPresentation()
    private(set) var viewportState = ViemViewportState()
    weak var liveDiffSession: EVCoreDiffSession?
    weak var baseDiffSession: EVCoreDiffSession?
    /// Diff mode refreshes this side's scrollbar marks after each verified
    /// frame, since layout can refine the heights they are measured in.
    var diffPresentationDidRefresh: ((_ scrolled: Bool, _ afterLiveEdit: Bool) -> Void)?
    /// Diff mode opens the collapsed context whose divider borders this hard
    /// line when it is clicked; returns whether a run opened.
    var diffOpenCollapsedContext: ((UInt64) -> Bool)?
    private(set) var documentState = ViemDocumentState()
    private(set) var presentationRefreshCount: UInt64 = 0
    var deferringInitialDiffPresentation = false
    var preserveInitialDiffCaret = false
    private var isRefreshingPresentation = false
    /// Changes only when the immutable text drawing inputs or viewport change.
    /// Selection and caret updates have their own damage tracking in the view.
    private(set) var immutablePresentationGeneration: UInt64 = 0
    private var presentedWhitespaceCopyCount: UInt64 = 0
    private var imageViewportID: UInt64 = 0
    // The offsets themselves remain scoped to viewPresentation's immutable
    // document revision. This associates that snapshot with its owning view.
    private var selectionPresentationViewID: ViemViewId?
    private var selectionCharacterContextGeneration: UInt64 = 0
    private var themeObserver: NSObjectProtocol?
    private let viewPreferences: EVViewPreferences
    private var viewPreferencesObserver: NSObjectProtocol?
    private var appliedMargins: EVViewMargins?
    private var lastErrorMessage = ""
    private var lastLayoutWarning = ""
    // An export boundary also lets native tests exercise persistent failures
    // without corrupting source or retaining invalid core identities.
    var beforePresentationExport: ((String) throws -> Void)?
    var pasteboard: any EVPasteboardAccess = EVAppKitPasteboardAccess.shared
    var findPasteboard: any EVPasteboardAccess = EVAppKitPasteboardAccess.find
    private var pasteMatchesStyle = false
    private var nativeCopyRepresentations: EVClipboardRepresentations?

    var editorView: EVEditorView { view as! EVEditorView }

    /// Compatibility/testing convenience. This is deliberately an explicit
    /// on-demand full read; presentation refresh and drawing never touch it.
    var formattedText: String {
        fullFormattedText() ?? ""
    }

    func fullFormattedText() -> String? {
        guard let snapshot = formattedSnapshot else { return nil }
        return try? backend.formattedText(
            in: 0 ..< snapshot.info.utf8_length,
            snapshot: snapshot
        )
    }

    /// Explicit on-demand read of the projection currently exposed to native
    /// text clients. Normal painting remains coverage-bounded; accessibility's
    /// full value query is the exceptional API that requests the whole value.
    func fullPresentedText() -> String? {
        guard let overlay = compositionOverlay,
              let length = overlay.utf8Length,
              let upper = UInt64(exactly: length),
              let session
        else { return fullFormattedText() }
        return try? session.compositionTextSlice(in: 0 ..< upper, overlay: overlay)
            .text(in: 0 ..< length)
    }

    var formattedUTF8Length: Int {
        formattedSnapshot?.utf8Length ?? 0
    }

    var formattedUTF16Length: Int {
        formattedSnapshot?.utf16Length ?? 0
    }

    init(backend: EVCoreDocumentBackend, viewPreferences: EVViewPreferences? = nil, display: EVViewDisplay = .default) {
        self.viewPreferences = viewPreferences ?? .shared
        self.backend = backend
        self.requestedDisplay = display
        super.init(nibName: nil, bundle: nil)
        themeObserver = NotificationCenter.default.addObserver(forName: .viemThemeDidChange, object: EVThemeStore.shared, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.applyTheme() }
        }
        viewPreferencesObserver = NotificationCenter.default.addObserver(forName: .viemViewPreferencesDidChange, object: self.viewPreferences, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.applyViewMargins() }
        }
        do {
            try attachToCore()
        } catch {
            lastErrorMessage = error.localizedDescription
        }
    }

    deinit {
        commandOutputTimer?.invalidate()
        completionTimer?.invalidate()
        searchTimer?.invalidate()
        if let themeObserver { NotificationCenter.default.removeObserver(themeObserver) }
        if let viewPreferencesObserver { NotificationCenter.default.removeObserver(viewPreferencesObserver) }
    }

    private func applyTheme() {
        if isViewLoaded { refreshPresentation() }
    }

    public func fireAutocmd(_ event: String, matched: String) throws {
        guard let session else { return }
        let outcome = try session.fireAutocmd(event, matched: matched)
        refreshPresentation()
        guard outcome.command_status == UInt32(VIEM_COMMAND_STATUS_NONE)
            || outcome.command_status == UInt32(VIEM_COMMAND_STATUS_COMPLETE) else {
            throw EVCoreFrontendError.command(operation: "Run \(event) autocommands", status: outcome.command_status)
        }
    }

    public func applyScriptAutoselect(_ enabled: Bool) throws {
        try EVSelectionPreferences.setAutoselect(enabled, on: backend)
    }

    public func applyScriptViewOptions() throws {
        let options = backend.configuration.scriptOptions
        var margins = viewPreferences.margins
        if let rows = options.scrolloff {
            let inset = min(1000, Double(rows) * Double(defaultLineHeight ?? 20))
            margins.top = inset; margins.bottom = inset
        }
        try session?.setViewMargins(margins)
        appliedMargins = margins
        if let indent = options.continuationIndent {
            var presentation = backend.configuration.whitespacePresentation
            presentation.codeWrappedLineIndent = indent
            try backend.configureWhitespace(indentation: backend.configuration.indentation, presentation: presentation)
        }
        if isViewLoaded { refreshPresentation() }
    }

    private func applyViewMargins() {
        do { try applyScriptViewOptions() } catch { report(error) }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) is unavailable")
    }

    public func inheritLineNumberOption(from surface: any EVEditorSurface) {
        guard let previous = surface as? EVEditorSurfaceController, let oldSession = previous.session, let session else { return }
        do {
            try session.setNumber(oldSession.number())
            keepsInheritedLineNumbers = presentedCode == nil
            if isViewLoaded { refreshPresentation() }
        } catch { report(error) }
    }

    public override func loadView() {
        EVStartupPerformance.mark("surface.load.begin")
        defer { EVStartupPerformance.mark("surface.load.end") }
        view = EVEditorView(surface: self)
        refreshPresentation()
        if !lastErrorMessage.isEmpty { publishHostMessage(lastErrorMessage) }
    }

    public override func viewDidLayout() {
        EVStartupPerformance.mark("surface.layout.begin")
        defer { EVStartupPerformance.mark("surface.layout.end") }
        super.viewDidLayout()
        guard view.bounds.width > 0, view.bounds.height > 0 else { return }
        do {
            let viewportSize = editorView.layoutViewportSize
            _ = try session?.resize(width: viewportSize.width, height: viewportSize.height)
            refreshPresentation()
        } catch {
            report(error)
        }
    }

    func attachToCore() throws {
        guard session == nil else { return }
        installPreparedSession(try prepareSession(for: backend))
    }

    func prepareReplacementSession(for replacement: EVCoreDocumentBackend) throws -> EVCoreViewSession {
        let viewport = try session?.viewportState()
        // Reloading keeps what this view showed, and a diff view stays Code.
        // Another kind of buffer (Markdown for Text, say) starts from its
        // own default.
        let previous = (try? session?.display()) ?? requestedDisplay
        let display: EVViewDisplay = previous == .diff || replacement.isMarkdownBuffer == backend.isMarkdownBuffer
            ? previous : .default
        let prepared = try prepareSession(for: replacement, initialScale: viewport?.scale, display: display)
        if let session, let viewport {
            _ = try prepared.setWrap(viewport.flags & UInt32(VIEM_VIEWPORT_STATE_WRAP) != 0)
            try prepared.setNumber(session.number())
            if replacement.sourceFormat == backend.sourceFormat {
                try prepared.setLineMode(session.lineMode())
            }
            try prepared.restorePosition(from: session)
        }
        return prepared
    }

    private func prepareSession(for document: EVCoreDocumentBackend, initialScale: Float? = nil,
                                display: EVViewDisplay? = nil) throws -> EVCoreViewSession {
        EVStartupPerformance.mark("surface.session.begin")
        defer { EVStartupPerformance.mark("surface.session.end") }
        let size = isViewLoaded ? view.bounds.size : NSSize(width: 920, height: 655)
        let viewportSize = isViewLoaded ? editorView.layoutViewportSize : EVEditorView.layoutViewportSize(for: size)
        // Initial padding belongs in the first layout request. Applying it
        // afterward discards measured heights and reshapes the opening viewport.
        let prepared = try makeCoreViewSession(document, viewportSize, viewPreferences.margins, display ?? requestedDisplay)
        do {
            let scale = initialScale ?? document.configuration.zoomScale
            if scale != 1 { _ = try prepared.setScale(CGFloat(scale)) }
            return prepared
        } catch {
            prepared.detach()
            throw error
        }
    }

    func installPreparedSession(_ attachedSession: EVCoreViewSession) {
        precondition(session == nil)
        attachedSession.adoptDocument(backend)
        attachedSession.compositionStateDidChange = { [weak self] isActive in
            guard !isActive, let self, self.isViewLoaded else { return }
            self.editorView.coreCompositionDidEnd()
        }
        attachedSession.commandTurnHost = self
        session = attachedSession
        liveDiffSession?.liveViewDidReload()
        do { try attachedSession.setHostRegister(35, text: alternateFilePath ?? "") } catch { report(error) }
        applyStartupHostEffects()
        appliedMargins = viewPreferences.margins
        do { try applyScriptViewOptions() } catch { report(error) }
        lastErrorMessage = backend.configurationWarning ?? ""
        if isViewLoaded { refreshPresentation() }
        if isViewLoaded, let warning = backend.configurationWarning { publishHostMessage(warning) }
    }

    func popover(for kind: EVInlineContentKind) -> EVInlineContentPopoverController {
        if let existing = inlinePopovers[kind] { return existing }
        let popover = EVInlineContentPopoverController(surface: self, kind: kind)
        inlinePopovers[kind] = popover
        return popover
    }

    // Each popover owns an AppKit panel and its form. Focus and layout events
    // also reach literal views, including both sides of a diff.
    func refreshInlinePopovers() {
        guard documentState.document_id != 0, viewFormat.isMarkdown, viewIfLoaded?.window != nil else {
            closeInlinePopovers()
            return
        }
        EVInlineContentPopoverController.refresh(.link, on: self)
        EVInlineContentPopoverController.refresh(.image, on: self)
    }

    func closeInlinePopovers(keepingEditors: Bool = false) {
        for popover in inlinePopovers.values where !keepingEditors || !popover.isEditing {
            popover.close()
        }
    }

    func detachFromCore() {
        closeInlinePopovers()
        lastLayoutWarning = ""
        stopSearchPolling()
        completionTimer?.invalidate()
        completionTimer = nil
        completion = nil
        if isViewLoaded { editorView.hideCompletionPopup() }
        session?.detach()
        session = nil
        selectionPresentationViewID = nil
        formattedSnapshot = nil
        layoutTextSlices = []
        compositionOverlay = nil
        compositionTextSlices = []
        layoutSnapshot = nil
        layoutPaint = nil
        commandLine = nil
        substituteConfirmationPrompt = nil
        visualSelection = nil
        viewportState = ViemViewportState()
        documentState = ViemDocumentState()
    }

    private var speculativeExtentRefresh: DispatchWorkItem?

    /// Speculative layout can make the document extent exact without a frame.
    /// Publish it once input is quiet; any intervening refresh already did.
    private func scheduleSpeculativeExtentRefresh() {
        speculativeExtentRefresh?.cancel()
        let refresh = DispatchWorkItem { [weak self] in
            guard let self, let session = self.session, let current = try? session.viewportState() else { return }
            self.speculativeExtentRefresh = nil
            guard current.maximum_top != self.viewportState.maximum_top || current.top != self.viewportState.top
                    || current.layout_revision != self.viewportState.layout_revision else { return }
            self.refreshPresentation(advancingSearch: false)
        }
        speculativeExtentRefresh = refresh
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.15, execute: refresh)
    }

    /// Drawing reads current bitmaps through the render registry; geometry,
    /// layout caches and the scroll extent are unchanged.
    private func imageRastersDidChange() {
        immutablePresentationGeneration &+= 1
        if isViewLoaded { editorView.applyPresentation() }
    }

    func refreshPresentation(advancingSearch: Bool = true, afterLiveDiffEdit: Bool = false) {
        guard session != nil, !deferringInitialDiffPresentation, !isRefreshingPresentation else { return }
        installPresentation(advancingSearch: advancingSearch, afterLiveDiffEdit: afterLiveDiffEdit)
        followCodeWordWrap()
    }

    /// Reports a word-wrap change this Code view made, so diff mode can give
    /// the other side the same wrapping.
    var codeWordWrapDidChange: ((Bool) -> Void)?
    private var presentedCode: Bool?
    private var presentedWrap = true
    private var proseWrap = true
    private var proseLineNumbers = false
    /// A split shows the line numbers it copied from its source view, rather
    /// than the remembered Code choice, when it first appears.
    private var keepsInheritedLineNumbers = false

    /// Code views share one remembered word-wrap choice with diff mode, off
    /// until first set: a view takes it when it starts showing Code, and its
    /// changes there become the choice. Text and Markdown keep this view's
    /// own wrapping, which resumes when the view leaves Code. Line numbers
    /// follow the remembered Code choice the same way, but only once one is
    /// remembered.
    private func followCodeWordWrap() {
        guard let session, documentState.document_id != 0, viewportState.document_id == documentState.document_id
        else { return }
        let isCode = documentState.format == UInt32(VIEM_FORMAT_CODE)
        let wrap = wrapEnabled
        let previous = presentedCode
        presentedCode = isCode
        let keepsLineNumbers = previous == nil && keepsInheritedLineNumbers
        keepsInheritedLineNumbers = false
        defer { presentedWrap = wrapEnabled }
        var numbersChanged = false
        let target: Bool
        switch (previous, isCode) {
        case (true?, true):
            guard wrap != presentedWrap else { return }
            do { try backend.configuration.setCodeWordWrap(wrap) }
            catch { publishHostMessage("Could not remember word wrap. \(error.localizedDescription)") }
            codeWordWrapDidChange?(wrap)
            return
        case (true?, false):
            target = proseWrap
            numbersChanged = restoreProseLineNumbers()
        case (_, true):
            proseWrap = wrap
            proseLineNumbers = (try? session.number()) ?? false
            target = backend.configuration.codeWordWrap
            numbersChanged = !keepsLineNumbers && takeRememberedCodeLineNumbers()
        case (_, false):
            proseWrap = wrap
            return
        }
        guard target != wrap || numbersChanged else { return }
        if target != wrap {
            do { _ = try session.setWrap(target) } catch { report(error); return }
        }
        installPresentation(advancingSearch: false)
    }

    /// Diff mode applies its own line-number choice to both sides.
    private func takeRememberedCodeLineNumbers() -> Bool {
        guard let session, let shows = backend.configuration.codeLineNumbers,
              liveDiffSession == nil, baseDiffSession == nil, currentDisplay != .diff,
              (try? session.number()) != shows else { return false }
        do { try session.setNumber(shows) } catch { report(error); return false }
        return true
    }

    private func restoreProseLineNumbers() -> Bool {
        guard let session, (try? session.number()) != proseLineNumbers else { return false }
        do { try session.setNumber(proseLineNumbers) } catch { report(error); return false }
        return true
    }

    /// Give this view `wrap`; in Code, that is also the remembered choice.
    func setWordWrap(_ wrap: Bool) {
        guard let session else { return }
        if deferringInitialDiffPresentation {
            do {
                let enabled = try session.viewportState().flags & UInt32(VIEM_VIEWPORT_STATE_WRAP) != 0
                if enabled != wrap { _ = try session.setWrap(wrap) }
            } catch { report(error) }
            return
        }
        guard wrapEnabled != wrap else { return }
        performInput { _ = try session.setWrap(wrap) }
    }

    private func installPresentation(advancingSearch: Bool, afterLiveDiffEdit: Bool = false) {
        guard let session, !isRefreshingPresentation else { return }
        speculativeExtentRefresh?.cancel(); speculativeExtentRefresh = nil
        isRefreshingPresentation = true
        EVStartupPerformance.mark("surface.refresh.begin")
        var installed = false
        let previousTop = viewportState.top
        let previousDocument = layoutSnapshot?.info.identity
        defer {
            isRefreshingPresentation = false
            EVStartupPerformance.mark("surface.refresh.end")
            if installed, let diffPresentationDidRefresh {
                let liveChanged = liveDiffSession != nil && (previousDocument?.document_id != viewportState.document_id
                    || previousDocument?.document_revision != viewportState.document_revision)
                diffPresentationDidRefresh(previousTop != viewportState.top, afterLiveDiffEdit || liveChanged)
            }
        }
        do {
            session.provider.imageRastersDidChange = { [weak self] in
                MainActor.assumeIsolated { self?.imageRastersDidChange() }
            }
            session.provider.imagesDidChange = { [weak self] previous, destinations in
                // Cache publication and its metrics acknowledgement form one
                // main-thread operation; no frame sees a partially installed size.
                MainActor.assumeIsolated {
                    guard let self, let current = self.session else { return }
                    do { try current.imageResourcesChanged(previousMetricsGeneration: previous, destinations: destinations) }
                    catch { self.report(error) }
                    self.refreshPresentation(advancingSearch: false)
                }
            }
            if advancingSearch { _ = session.optionalPresentation("search highlights", fallback: false) { try session.pollSearch() } }
            try session.refreshLayoutIfNeeded()
            if isViewLoaded, session.optionalPresentation("line-number gutter", fallback: false, {
                try editorView.synchronizeLineNumberWidth()
            }) {
                let size = editorView.layoutViewportSize
                _ = try session.resize(width: size.width, height: size.height)
                try session.refreshLayoutIfNeeded()
            }
            // Diff layout starts with provisional geometry. Let both workers
            // run, but spend the paint grace period only on the paired rows.
            let awaitingDiff = requestedDisplay == .diff && liveDiffSession == nil && baseDiffSession == nil
                && viewIfLoaded?.window?.isVisible != true
            if !awaitingDiff, session.optionalPresentation("syntax highlighting", fallback: false, {
                try backend.waitForSyntax(viewID: session.viewID)
            }) {
                // A syntax style may change metrics as well as paint. Capture
                // geometry and colors only after installing the same result.
                try session.refreshLayoutIfNeeded()
            }
            // This view's projection: its revision and format.
            let nextDocumentState = try session.viewDocumentState()
            let nextFormattedSnapshot = try backend.formattedSnapshot()
            let nextPresentation = try session.presentation()
            let nextViewport = try session.viewportState()
            let nextCompositionOverlay = try session.compositionOverlayExport()
            let nextCompletion = session.optionalPresentation("completion popup", fallback: nil as EVCompletionExport?) { try session.completionExport() }
            let nextSearchWorkPending = session.optionalPresentation("search highlights", fallback: false) { try session.searchWorkPending() }
            guard nextFormattedSnapshot.info.identity.document_id == nextDocumentState.document_id,
                  nextFormattedSnapshot.info.identity.document_revision == nextDocumentState.document_revision,
                  nextFormattedSnapshot.info.identity.document_id == nextPresentation.document_id,
                  nextFormattedSnapshot.info.identity.document_revision == nextPresentation.document_revision,
                  nextFormattedSnapshot.info.identity.document_id == nextViewport.document_id,
                  nextFormattedSnapshot.info.identity.document_revision == nextViewport.document_revision
            else {
                throw EVCoreFrontendError.core(
                    operation: "Match formatted snapshot",
                    status: UInt32(VIEM_STATUS_STALE_REVISION)
                )
            }
            if let nextCompositionOverlay {
                guard nextCompositionOverlay.info.identity.document_id == nextDocumentState.document_id,
                      nextCompositionOverlay.info.identity.document_revision
                        == nextDocumentState.document_revision,
                      nextCompositionOverlay.info.identity.view_id == session.viewID,
                      nextCompositionOverlay.info.replacement_end
                        <= nextFormattedSnapshot.info.utf8_length
                else {
                    throw EVCoreFrontendError.core(
                        operation: "Match composition projection",
                        status: UInt32(VIEM_STATUS_STALE_REVISION)
                    )
                }
            }

            let reusableLayout = layoutSnapshot.flatMap { previous in
                (try? session.layoutSnapshotInfo().identity.isSameLayout(as: previous.info.identity)) == true ? previous : nil
            }
            let nextLayoutSnapshot = session.optionalPresentation("layout geometry", fallback: reusableLayout) {
                try beforePresentationExport?("layout")
                return try session.layoutExport()
            }
            let nextLayoutPaint: EVLayoutPaintExport?
            let nextLayoutTextSlices: [EVFormattedTextSlice]
            let nextCompositionTextSlices: [EVCompositionTextSlice]
            if let nextLayoutSnapshot {
                guard nextLayoutSnapshot.info.identity.document_id
                        == nextFormattedSnapshot.info.identity.document_id,
                      nextLayoutSnapshot.info.identity.document_revision
                        == nextFormattedSnapshot.info.identity.document_revision
                else {
                    throw EVCoreFrontendError.core(
                        operation: "Match formatted layout",
                        status: UInt32(VIEM_STATUS_STALE_REVISION)
                    )
                }
                nextLayoutPaint = session.optionalPresentation("text colors", fallback: nil as EVLayoutPaintExport?) {
                    try beforePresentationExport?("paint")
                    let paint = try session.layoutPaintExport()
                    guard paint.info.identity.isSameLayout(as: nextLayoutSnapshot.info.identity) else {
                        throw EVCoreFrontendError.core(operation: "Match layout paint", status: UInt32(VIEM_STATUS_STALE_REVISION))
                    }
                    return paint
                }
                let sameLayout = layoutSnapshot?.info.identity.isSameLayout(as: nextLayoutSnapshot.info.identity) == true
                let sameFormatted = formattedSnapshot?.info.identity.isSameSnapshot(as: nextFormattedSnapshot.info.identity) == true
                let sameComposition = compositionOverlay?.info.identity.isSameOverlay(
                    as: nextCompositionOverlay?.info.identity ?? ViemCompositionOverlayIdentity()) == true
                let hasRetainedText = nextCompositionOverlay != nil ? !compositionTextSlices.isEmpty : !layoutTextSlices.isEmpty
                let reuseText = sameLayout && hasRetainedText && (nextCompositionOverlay != nil
                    ? sameComposition : sameFormatted && compositionOverlay == nil)
                let ranges = reuseText ? [] : layoutUTF8Ranges(
                    for: nextLayoutSnapshot,
                    formattedLength: nextCompositionOverlay?.info.utf8_length
                        ?? nextFormattedSnapshot.info.utf8_length
                )
                if let nextCompositionOverlay {
                    nextLayoutTextSlices = []
                    if reuseText {
                        nextCompositionTextSlices = compositionTextSlices
                    } else {
                        nextCompositionTextSlices = session.optionalPresentation("composition text", fallback: []) {
                            try beforePresentationExport?("composition text")
                            return try ranges.map { try session.compositionTextSlice(in: $0, overlay: nextCompositionOverlay) }
                        }
                    }
                } else {
                    if reuseText {
                        nextLayoutTextSlices = layoutTextSlices
                    } else {
                        nextLayoutTextSlices = session.optionalPresentation("visible text", fallback: []) {
                            try beforePresentationExport?("text")
                            return try ranges.map { try backend.formattedSlice(in: $0, snapshot: nextFormattedSnapshot) }
                        }
                    }
                    nextCompositionTextSlices = []
                }
            } else {
                nextLayoutPaint = nil
                nextLayoutTextSlices = []
                nextCompositionTextSlices = []
            }

            let nextCommandLine = session.optionalPresentation("command line", fallback: nil as EVCommandLineExport?) {
                try beforePresentationExport?("command line")
                let nextCommandLine = try session.commandLineExport()
                guard nextCommandLine.info.identity.document_id
                    == nextFormattedSnapshot.info.identity.document_id,
                      nextCommandLine.info.identity.document_revision
                        == nextFormattedSnapshot.info.identity.document_revision
                else {
                    throw EVCoreFrontendError.core(
                        operation: "Match command line",
                        status: UInt32(VIEM_STATUS_STALE_REVISION)
                    )
                }
                return nextCommandLine
            }
            let nextSubstituteConfirmation = session.optionalPresentation("substitute prompt", fallback: nil as String?) {
                try session.substituteConfirmationPrompt()
            }
            let nextVisualSelection = session.optionalPresentation("selection", fallback: nil as EVVisualSelectionExport?) {
                let nextVisualSelection: EVVisualSelectionExport?
                do {
                    try beforePresentationExport?("selection")
                    nextVisualSelection = try session.visualSelectionExport()
                } catch EVCoreFrontendError.core(_, let status)
                where status == UInt32(VIEM_STATUS_OUTSIDE_LAYOUT_COVERAGE)
                    || status == UInt32(VIEM_STATUS_LAYOUT_UNAVAILABLE)
                {
                    // Exact selection geometry cannot be approximated safely. It
                    // will become available when core materializes its coverage.
                    nextVisualSelection = nil
                }
                if let nextVisualSelection, let nextLayoutSnapshot {
                    guard nextVisualSelection.info.identity.layout.isSameLayout(
                        as: nextLayoutSnapshot.info.identity
                    ) else {
                        throw EVCoreFrontendError.core(
                            operation: "Match Visual selection",
                            status: UInt32(VIEM_STATUS_STALE_REVISION)
                        )
                    }
                }
                return nextVisualSelection
            }

            let selectionChanged = selectionPresentationChanged(nextPresentation, viewID: session.viewID,
                characterContextGeneration: session.characterContextGeneration)
            let imageViewportChanged = selectionPresentationViewID != session.viewID
                || documentState.document_id != nextDocumentState.document_id
                || documentState.document_revision != nextDocumentState.document_revision
                || viewportState.left != nextViewport.left || viewportState.top != nextViewport.top
                || layoutSnapshot?.info.viewport_width != nextLayoutSnapshot?.info.viewport_width
                || layoutSnapshot?.info.viewport_height != nextLayoutSnapshot?.info.viewport_height
            if imageViewportChanged { imageViewportID += 1 }
            let immutableInputsChanged = layoutSnapshot?.info.identity.isSameLayout(
                as: nextLayoutSnapshot?.info.identity ?? ViemLayoutSnapshotIdentity()) != true
                || viewportState.left != nextViewport.left || viewportState.top != nextViewport.top
                || layoutSnapshot?.info.viewport_width != nextLayoutSnapshot?.info.viewport_width
                || layoutSnapshot?.info.viewport_height != nextLayoutSnapshot?.info.viewport_height
                || presentedWhitespaceCopyCount != session.presentationExportCounters.whitespaceCopies
                || compositionOverlay?.info.identity.generation != nextCompositionOverlay?.info.identity.generation
                || (layoutPaint == nil) != (nextLayoutPaint == nil)
                || layoutTextSlices.isEmpty != nextLayoutTextSlices.isEmpty
                || compositionTextSlices.isEmpty != nextCompositionTextSlices.isEmpty
                || layoutSnapshot?.decorations.count != nextLayoutSnapshot?.decorations.count
                || layoutSnapshot?.tableCells.count != nextLayoutSnapshot?.tableCells.count
            if immutableInputsChanged { immutablePresentationGeneration &+= 1 }
            presentedWhitespaceCopyCount = session.presentationExportCounters.whitespaceCopies
            documentState = nextDocumentState
            formattedSnapshot = nextFormattedSnapshot
            compositionOverlay = nextCompositionOverlay
            completion = nextCompletion
            if requestedDisplay == .diff, liveDiffSession == nil, baseDiffSession == nil,
               nextPresentation.cursor_utf8_offset != viewPresentation.cursor_utf8_offset {
                preserveInitialDiffCaret = true
            }
            viewPresentation = nextPresentation
            selectionPresentationViewID = session.viewID
            selectionCharacterContextGeneration = session.characterContextGeneration
            viewportState = nextViewport
            layoutSnapshot = nextLayoutSnapshot
            layoutPaint = nextLayoutPaint
            layoutTextSlices = nextLayoutTextSlices
            compositionTextSlices = nextCompositionTextSlices
            commandLine = nextCommandLine
            substituteConfirmationPrompt = nextSubstituteConfirmation
            if nextCommandLine?.prompt != nil { clearCommandOutput() }
            visualSelection = nextVisualSelection
            presentationRefreshCount &+= 1
            if immutableInputsChanged, let nextLayoutSnapshot {
                // Admit bitmaps a screen beyond each edge as well, so ordinary
                // scrolling finds them decoded. Admission starts loads itself;
                // a decoded bitmap is repainted without reshaping.
                let height = CGFloat(nextLayoutSnapshot.info.viewport_height)
                let nearby = CGRect(x: CGFloat(nextViewport.left), y: CGFloat(nextViewport.top) - height,
                    width: CGFloat(nextLayoutSnapshot.info.viewport_width), height: height * 3)
                let renderRuns = nextLayoutSnapshot.clusters.compactMap { cluster -> (identifier: UInt64, metricsGeneration: UInt64)? in
                    let rect = cluster.typographic_bounds
                    guard cluster.flags & UInt32(VIEM_POSITIONED_CLUSTER_HAS_RENDER_RUN) != 0,
                          nearby.intersects(CGRect(x: CGFloat(rect.x), y: CGFloat(rect.y),
                              width: CGFloat(rect.width), height: CGFloat(rect.height))) else { return nil }
                    return (cluster.render_run.identifier, cluster.render_run.metrics_generation)
                }
                session.provider.updateVisibleImages(renderRuns, viewportID: imageViewportID)
            }
            synchronizeCompletionPolling()
            synchronizeSearchPolling(pending: nextSearchWorkPending)
            session.tableWidthRefinement.didInstall = { [weak self] in self?.refreshPresentation(advancingSearch: false) }
            // Publish the exact extent once a speculative window completes;
            // individual installations never repaint or move visible text.
            session.backgroundLayout.didFinish = { [weak self] in self?.scheduleSpeculativeExtentRefresh() }
            session.tableWidthRefinement.update()
            session.backgroundLayout.update()
            updateStatusBar()
            installed = true
            if isViewLoaded {
                editorView.updateLineNumberPresentation()
                editorView.applyPresentation()
                refreshInlinePopovers()
            }
            // Warnings are optional presentation data. A warning-copy failure
            // must not suppress an otherwise verified frame or replay input.
            if let layoutSnapshot, let warning = try? session.layoutDiagnostics(identity: layoutSnapshot.info.identity),
               warning != lastLayoutWarning {
                lastLayoutWarning = warning
                if !warning.isEmpty { publishHostMessage(warning) }
            }
            if selectionChanged {
                NotificationCenter.default.post(name: .viemEditorSelectionDidChange, object: self)
            }
        } catch {
            stopSearchPolling()
            // Input mode and scroll capabilities remain current independently
            // of optional drawing exports. In particular, never send a stale
            // expected viewport back to core after a failed refresh.
            if let state = try? session.viewDocumentState(),
               let presentation = try? session.presentation(),
               let viewport = try? session.viewportState(),
               state.document_id == presentation.document_id,
               state.document_revision == presentation.document_revision,
               state.document_id == viewport.document_id,
               state.document_revision == viewport.document_revision {
                documentState = state
                viewPresentation = presentation
                viewportState = viewport
                updateStatusBar()
            }
            // Retain a frame only while core can still attest to its complete
            // source/configuration/metrics identity. Never draw a stale frame.
            if let current = try? session.layoutSnapshotInfo(),
               layoutSnapshot?.info.identity.isSameLayout(as: current.identity) == true {
                // The previous verified frame remains usable.
            } else {
                layoutSnapshot = nil; layoutPaint = nil; layoutTextSlices = []
                compositionOverlay = nil; compositionTextSlices = []; visualSelection = nil
                immutablePresentationGeneration &+= 1
                if isViewLoaded { editorView.applyPresentation() }
            }
            report(error)
        }
    }

    /// Every attached pane can display shared search highlights, including an
    /// inactive pane. Work remains finite and core determines the slice budget.
    private func synchronizeSearchPolling(pending: Bool) {
        searchWorkPending = pending
        guard pending else { stopSearchPolling(); return }
        guard searchTimer == nil else { return }
        let timer = Timer(timeInterval: 1.0 / 60.0, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.pollSearch() }
        }
        RunLoop.main.add(timer, forMode: .common)
        searchTimer = timer
    }

    private func stopSearchPolling() {
        searchTimer?.invalidate()
        searchTimer = nil
        searchWorkPending = false
    }

    func pollSearch() {
        guard let session else { stopSearchPolling(); return }
        do {
            if try session.pollSearch() {
                refreshPresentation(advancingSearch: false)
            } else {
                synchronizeSearchPolling(pending: try session.searchWorkPending())
            }
        } catch {
            stopSearchPolling()
            report(error)
        }
    }

    var isSearchPolling: Bool { searchTimer?.isValid == true }

    /// The frontend schedules opportunities for bounded work; the core decides
    /// which work remains and publishes every candidate/selection transition.
    private func synchronizeCompletionPolling() {
        guard completion?.isSearching == true,
              !isViewLoaded || editorView.isCaretActive else {
            completionTimer?.invalidate()
            completionTimer = nil
            return
        }
        guard completionTimer == nil else { return }
        let timer = Timer(timeInterval: 1.0 / 60.0, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.pollCompletion() }
        }
        RunLoop.main.add(timer, forMode: .common)
        completionTimer = timer
    }

    func pollCompletion() {
        guard let session, completion?.isSearching == true else { return }
        do {
            if try session.pollCompletion() { refreshPresentation() }
        } catch {
            completionTimer?.invalidate()
            completionTimer = nil
            report(error)
        }
    }

    var isCompletionPolling: Bool { completionTimer?.isValid == true }

    func completionFocusDidChange() {
        if isViewLoaded, !editorView.isCaretActive { _ = acceptCompletionForNativeInput() }
        synchronizeCompletionPolling()
    }

    /// Materialize any preview before AppKit constructs a revision-bound native
    /// intention. Core decides acceptance; the native operation then runs as usual.
    @discardableResult
    func acceptCompletionForNativeInput() -> Bool {
        guard completion?.isActive == true, let session else { return true }
        do {
            let previousRefresh = presentationRefreshCount
            if try session.acceptCompletion(), previousRefresh == presentationRefreshCount {
                refreshPresentation()
            }
            return true
        } catch {
            report(error)
            backend.configuration.scriptOptions.beep()
            return false
        }
    }

    /// Detect changes in the caret, selection, or pending character context without
    /// keeping persistent offsets or resolving a second selection/layout query. A new
    /// source revision alone updates the retained snapshot silently: editing a
    /// style may patch source while leaving the logical selection unchanged.
    /// Old offsets are never reused as positions in that new revision.
    private func selectionPresentationChanged(_ next: ViemViewPresentation, viewID: ViemViewId,
                                              characterContextGeneration: UInt64) -> Bool {
        guard let previousViewID = selectionPresentationViewID else { return false }
        let previous = viewPresentation
        if previousViewID != viewID || previous.document_id != next.document_id { return true }
        if selectionCharacterContextGeneration != characterContextGeneration { return true }
        if previous.cursor_utf8_offset != next.cursor_utf8_offset || previous.cursor_affinity != next.cursor_affinity { return true }

        let selectionFlags = UInt32(VIEM_VIEW_PRESENTATION_HAS_VISUAL_ANCHOR)
            | UInt32(VIEM_VIEW_PRESENTATION_VISUAL_ANCHOR_AFFINITY_EXACT)
            | UInt32(VIEM_VIEW_PRESENTATION_HAS_VISUAL_BLOCK)
        if previous.flags & selectionFlags != next.flags & selectionFlags { return true }
        if next.flags & UInt32(VIEM_VIEW_PRESENTATION_HAS_VISUAL_ANCHOR) == 0,
           previous.mode != next.mode {
            func hasCharacterContext(_ mode: UInt32) -> Bool {
                mode == UInt32(VIEM_MODE_NORMAL) || mode == UInt32(VIEM_MODE_INSERT)
                    || mode == UInt32(VIEM_MODE_REPLACE)
            }
            if hasCharacterContext(previous.mode), hasCharacterContext(next.mode) { return true }
        }
        if next.flags & UInt32(VIEM_VIEW_PRESENTATION_HAS_VISUAL_ANCHOR) != 0 {
            if previous.visual_anchor_utf8_offset != next.visual_anchor_utf8_offset { return true }
            if next.flags & UInt32(VIEM_VIEW_PRESENTATION_VISUAL_ANCHOR_AFFINITY_EXACT) != 0,
               previous.visual_anchor_affinity != next.visual_anchor_affinity { return true }
            // Ex/search temporarily changes the command mode while retaining
            // the same Visual selection. It must not act like a new selection.
            if previous.mode != UInt32(VIEM_MODE_COMMAND_LINE), next.mode != UInt32(VIEM_MODE_COMMAND_LINE),
               previous.mode != next.mode { return true }
        }
        if next.flags & UInt32(VIEM_VIEW_PRESENTATION_HAS_VISUAL_BLOCK) != 0 {
            return previous.visual_block_left_x != next.visual_block_left_x
                || previous.visual_block_right_x != next.visual_block_right_x
        }
        return false
    }

    func performInput(_ operation: () throws -> Void) {
        clearCommandOutput()
        do {
            lastErrorMessage = ""
            let refreshCountBeforeInput = presentationRefreshCount
            try operation()
            if presentationRefreshCount == refreshCountBeforeInput {
                refreshPresentation()
            }
        } catch {
            refreshPresentation()
            report(error)
            backend.configuration.scriptOptions.beep()
        }
    }

    func report(_ error: Error) {
        publishHostMessage(error.localizedDescription)
    }

    func sharedDocumentDidChange(originatingViewIDs: Set<ViemViewId>) {
        if originatingViewIDs.count != 1 || !originatingViewIDs.contains(session?.viewID ?? 0) {
            session?.noteExternalDocumentChange()
        }
        refreshPresentation(afterLiveDiffEdit: true)
    }

    /// Font registration can retire core geometry without a native input turn.
    /// Validate cheaply before hit testing or deriving a scroll target;
    /// copy a new presentation only when geometry was rebuilt or is missing.
    func refreshGeometryBeforeInteraction() -> Bool {
        guard let session else { return false }
        do {
            let rebuilt = try session.refreshLayoutIfNeeded()
            let current = try session.layoutSnapshotInfo()
            let viewport = try session.viewportState()
            if rebuilt || layoutSnapshot?.info.identity.isSameLayout(as: current.identity) != true
                || viewportState.left != viewport.left || viewportState.top != viewport.top
                || layoutSnapshot?.info.viewport_width != current.viewport_width
                || layoutSnapshot?.info.viewport_height != current.viewport_height {
                refreshPresentation(advancingSearch: false)
            }
            // A failed refresh must never leave an unchecked old hit-test target.
            return layoutSnapshot?.info.identity.isSameLayout(as: current.identity) == true
                && viewportState.left == viewport.left && viewportState.top == viewport.top
        } catch {
            report(error)
            return false
        }
    }

    func requestVerticalViewport(top: CGFloat) {
        dismissCommandOutput()
        guard let session else { return }
        do {
            try session.refreshLayoutIfNeeded()
            let currentViewport = try session.viewportState()
            _ = try session.setViewportOrigin(
                left: CGFloat(currentViewport.left),
                top: top,
                expected: currentViewport
            )
            refreshPresentation()
        } catch {
            report(error)
            backend.configuration.scriptOptions.beep()
        }
    }

    /// Place the command-line caret where the status line was clicked.
    public func selectCommandLine(atUTF8Offset offset: Int, extending: Bool) {
        guard let session, let prompt = commandLine else { return }
        let clamped = min(max(offset, 0), prompt.text.utf8.count)
        performInput {
            _ = try session.editCommandLine(
                prompt,
                anchor: extending ? Int(prompt.selectionAnchorUTF8Offset) : clamped,
                active: clamped
            )
        }
    }

    public func htmlExportData() async throws -> Data {
        guard let session else { throw EVCoreFrontendError.unavailableLayout }
        return try await session.htmlExportData()
    }

    public func perform(statusOption: EVStatusBarOption) {
        guard acceptCompletionForNativeInput() else { return }
        guard let session else { return }
        performInput {
            switch statusOption {
            case let .lineMode(mode): try session.setLineMode(mode)
            }
        }
    }

    /// The format this surface's view shows: Preview is per view, so views
    /// of one Markdown buffer may differ. The buffer's own format is
    /// `backend.sourceFormat`.
    public var viewFormat: EVSourceFormat {
        guard documentState.document_id != 0 else { return backend.sourceFormat }
        switch documentState.format {
        case UInt32(VIEM_FORMAT_MARKDOWN): return .markdown
        case UInt32(VIEM_FORMAT_CODE): return .code
        default: return .plainText
        }
    }

    /// Markdown documents: Preview on, or literal Code with the Markdown language.
    var isMarkdownDocument: Bool {
        viewFormat == .markdown || backend.sourceFormat == .markdown
            || (viewFormat == .code && backend.codeLanguageIsMarkdown)
    }

    /// The Preview toggle: this view only. Its explicit choice is remembered
    /// for views opened later; existing views never change.
    func setMarkdownPreview(_ enabled: Bool) {
        guard isMarkdownDocument, acceptCompletionForNativeInput(), let session else { return }
        let expected = documentState
        let wasPreview = viewFormat == .markdown
        performInput { _ = try session.setMarkdownPreview(enabled, expected: expected) }
        // Remember only a choice that changed this view, not a no-op request.
        if (viewFormat == .markdown) != wasPreview { backend.rememberMarkdownPreview(enabled) }
    }

    public func perform(menuCommand: EVMenuCommand, sender: Any?) {
        if menuCommand.formattingShortcut != nil, isViewLoaded, !editorView.formattingInputAvailable { return }
        guard acceptCompletionForNativeInput() else { return }
        if menuCommand.formattingShortcut != nil, !presentation(for: menuCommand).isEnabled { return }
        if isViewLoaded, editorView.statusBar?.performCommandOutputAction(menuCommand) == true { return }
        dismissCommandOutput()
        guard let session else { return }
        switch menuCommand {
        case .editStyles:
            EVStyleEditorCoordinator.shared.show(document: self, sender: sender)
            return
        case .reloadStyleSheet:
            reloadCodeStyleSheet()
            return
        default: break
        }
        if viewFormat == .code {
            if (300..<400).contains(menuCommand.rawValue) { return }
        }
        switch menuCommand {
        case .heading0, .heading1, .heading2, .heading3, .heading4, .heading5, .heading6:
            performHeadingShortcut(level: UInt32(menuCommand.rawValue - EVMenuCommand.heading0.rawValue))
        case .undo:
            performInput { _ = try session.undo() }
        case .redo:
            performInput { _ = try session.redo() }
        case .copy:
            copyOrCutSelection(cut: false)
        case .copySource:
            copySelectedSource()
        case .cut:
            copyOrCutSelection(cut: true)
        case .paste, .pasteAndMatchStyle:
            pasteMatchesStyle = menuCommand == .pasteAndMatchStyle
            defer { pasteMatchesStyle = false }
            pastePlainText()
        case .delete:
            performInput {
                if self.isTextSelectionMode {
                    _ = try session.sendKey(kind: UInt32(VIEM_KEY_DELETE))
                } else if self.hasSelection {
                    _ = try self.sendCommandCharacter("d", session: session)
                } else if self.viewPresentation.mode == UInt32(VIEM_MODE_NORMAL) {
                    _ = try self.sendCommandCharacter("x", session: session)
                } else {
                    _ = try session.sendKey(kind: UInt32(VIEM_KEY_DELETE))
                }
            }
        case .selectAll:
            performInput { try session.selectAll() }
        case .selectWord:
            performInput { _ = try session.nativeAction(UInt32(VIEM_NATIVE_SELECT_WORD)) }
        case .selectSentence:
            performInput { _ = try session.nativeAction(UInt32(VIEM_NATIVE_SELECT_SENTENCE)) }
        case .selectParagraph:
            performInput { _ = try session.nativeAction(UInt32(VIEM_NATIVE_SELECT_PARAGRAPH)) }
        case .selectHardLine:
            performInput { _ = try session.nativeAction(UInt32(VIEM_NATIVE_SELECT_LINE)) }
        case .selectVisualRow:
            performInput { _ = try session.nativeAction(UInt32(VIEM_NATIVE_SELECT_VISUAL_ROW)) }
        case .find:
            performInput { _ = try session.nativeAction(UInt32(VIEM_NATIVE_FIND)) }
        case .findAndReplace:
            performInput { _ = try session.nativeAction(UInt32(VIEM_NATIVE_FIND_REPLACE)) }
        case .findNext:
            performInput { _ = try session.nativeAction(UInt32(VIEM_NATIVE_FIND_NEXT)) }
        case .findPrevious:
            performInput { _ = try session.nativeAction(UInt32(VIEM_NATIVE_FIND_PREVIOUS)) }
        case .useSelectionForFind:
            useCurrentSelectionForFind(session: session)
        case .jumpToSelection:
            guard hasSelection else { backend.configuration.scriptOptions.beep(); return }
            performInput { _ = try session.revealSelection() }
        case .makeUppercase:
            guard hasSelection else { backend.configuration.scriptOptions.beep(); return }
            performInput { _ = try self.sendCommandCharacter("U", session: session) }
        case .makeLowercase:
            guard hasSelection else { backend.configuration.scriptOptions.beep(); return }
            performInput { _ = try self.sendCommandCharacter("u", session: session) }
        case .toggleCase:
            guard hasSelection || viewPresentation.mode == UInt32(VIEM_MODE_NORMAL) else {
                backend.configuration.scriptOptions.beep()
                return
            }
            performInput { _ = try self.sendCommandCharacter("~", session: session) }
        case .wordWrap:
            performInput { _ = try session.setWrap(!self.wrapEnabled) }
        case .lineEndingUnix:
            setFileFormat(UInt32(VIEM_FILE_FORMAT_UNIX), session: session)
        case .lineEndingWindows:
            setFileFormat(UInt32(VIEM_FILE_FORMAT_DOS), session: session)
        case .lineEndingClassicMac:
            setFileFormat(UInt32(VIEM_FILE_FORMAT_MAC), session: session)
        case .encodingUTF8, .encodingLatin1, .encodingUTF16LE, .encodingUTF16BE:
            let expected = documentState
            performInput { _ = try session.setEncoding(self.encodingValue(menuCommand), expected: expected) }
        case .showLineNumbers:
            performInput { try session.setNumber(!session.number()) }
        case .showInvisibleCharacters:
            guard layoutSnapshot?.whitespace.applicable == true else { return }
            performInput { try session.setVisibleWhitespace(!(self.layoutSnapshot?.whitespace.enabled ?? true)) }
        case .alignIndentsToPreviousLine:
            guard viewFormat == .code else { return }
            performInput { try session.setAlignIndentsToPreviousLine(!(self.layoutSnapshot?.whitespace.alignIndentsToPreviousLine ?? false)) }
        case .zoomIn:
            setZoom(adjacentTo: zoomScale, increasing: true, session: session)
        case .zoomOut:
            setZoom(adjacentTo: zoomScale, increasing: false, session: session)
        case .actualSize:
            setZoom(1)
        case .bulletedList, .numberedList, .taskList, .removeList:
            guard menuCommand != .taskList || presentation(for: menuCommand).isEnabled else { return }
            let remove = menuCommand == .removeList || presentation(for: menuCommand).state == .on
            performInput {
                let selection = try session.listSelection()
                let style: UInt32 = remove ? UInt32(VIEM_LIST_STYLE_NONE)
                    : menuCommand == .bulletedList ? UInt32(VIEM_LIST_STYLE_BULLET)
                    : menuCommand == .taskList ? UInt32(VIEM_LIST_STYLE_TASK) : UInt32(VIEM_LIST_STYLE_NUMBERED)
                _ = try session.setListStyle(style, expected: selection)
            }
        case .increaseIndent, .decreaseIndent:
            guard presentation(for: menuCommand).isEnabled else { return }
            performInput {
                _ = try session.indentList(unindent: menuCommand == .decreaseIndent,
                                          expected: session.listSelection())
            }
        case .insertListParagraph:
            guard presentation(for: menuCommand).isEnabled else { return }
            performInput {
                _ = try session.insertListParagraph(expected: session.listSelection())
            }
        case .characterCode:
            formattingToolbar.toggleCharacterCode(formattingToolbar.characterCode)
        case .insertLink:
            linkPopover.openEditor()
        case .insertReference:
            guard presentation(for: .insertReference).isEnabled else { return }
            linkPopover.openReferenceEditor()
        case .insertImage:
            guard presentation(for: .insertImage).isEnabled else { return }
            imagePopover.performToolbarAction()
        case .insertTable:
            formattingToolbar.openTablePicker()
        case .blockQuote:
            formattingToolbar.toggleBlockQuote(formattingToolbar.blockQuote)
        case .alertNote, .alertTip, .alertImportant, .alertWarning, .alertCaution:
            guard let kind = menuCommand.alertKind, presentation(for: menuCommand).isEnabled else { return }
            formattingToolbar.chooseAlert(kind)
        case .codeBlock:
            formattingToolbar.toggleCodeBlock(formattingToolbar.codeBlock)
        case .bold:
            toggleSemanticStyle(UInt32(VIEM_SEMANTIC_STYLE_STRONG), session: session)
        case .italic:
            toggleSemanticStyle(UInt32(VIEM_SEMANTIC_STYLE_EMPHASIS), session: session)
        case .underline, .superscript, .subscript:
            performInput {
                let property: EVStyleProperty = menuCommand == .underline ? .characterUnderline : menuCommand == .superscript ? .characterSuperscript : .characterSubscript
                let state = try session.inlinePropertyState(property)
                _ = try session.setInlineProperty(property, state != UInt32(VIEM_SEMANTIC_STYLE_STATE_ON), expected: session.listSelection())
            }
        case .strikethrough:
            performInput {
                let state = try session.strikethroughState()
                _ = try session.setStrikethrough(state != UInt32(VIEM_SEMANTIC_STYLE_STATE_ON),
                    expected: session.listSelection())
            }
        case .editStyles:
            break // Routed above for both document and global Code styles.
        case .save:
            (view.window?.windowController as? EVDocumentWindowController)?.activeDocument?.save(sender)
        case .saveAs:
            (view.window?.windowController as? EVDocumentWindowController)?.activeDocument?.saveAs(sender)
        case .exportHTML:
            (view.window?.windowController as? EVDocumentWindowController)?.activeDocument?.exportHTML(from: self)
        case .pageSetup:
            NSPageLayout().runModal()
        case .printDocument:
            // Printing is intentionally unavailable until core exposes a
            // paginated projection. The unpaginated viewport is not a print
            // document and must not be submitted as one.
            return
        default:
            backend.configuration.scriptOptions.beep()
        }
    }

    private var linkEditorPresentation: EVMenuItemPresentation {
        guard viewFormat.isMarkdown, commandLine?.prompt == nil, let session,
              documentState.flags & UInt32(VIEM_DOCUMENT_STATE_READ_ONLY) == 0,
              !session.hasActiveComposition, let context = try? session.inlineContentContext(.link)
            else { return .disabled }
        return EVMenuItemPresentation(isEnabled: context.item?.editable == true || context.canInsert,
            state: context.linked ? .on : .off)
    }

    public func presentation(for menuCommand: EVMenuCommand) -> EVMenuItemPresentation {
        if menuCommand.formattingShortcut != nil, isViewLoaded, !editorView.formattingInputAvailable { return .disabled }
        if isViewLoaded, let presentation = editorView.statusBar?.commandOutputPresentation(for: menuCommand) {
            return presentation
        }
        if viewFormat == .code, (300..<400).contains(menuCommand.rawValue) {
            if [.editStyles, .reloadStyleSheet].contains(menuCommand) {
                return .enabled
            }
            return .disabled
        }
        if let action = menuCommand.formattingAction { return formattingPresentation(action) }
        return switch menuCommand {
        case .paragraphStyles, .characterStyles:
            EVMenuItemPresentation(isEnabled: session != nil && viewFormat != .plainText)
        case .save, .saveAs, .exportHTML, .pageSetup, .selectAll:
            .enabled
        case .selectWord: EVMenuItemPresentation(isEnabled: session?.nativeActionAvailable(UInt32(VIEM_NATIVE_SELECT_WORD)) == true)
        case .selectSentence: EVMenuItemPresentation(isEnabled: session?.nativeActionAvailable(UInt32(VIEM_NATIVE_SELECT_SENTENCE)) == true)
        case .selectParagraph: EVMenuItemPresentation(isEnabled: session?.nativeActionAvailable(UInt32(VIEM_NATIVE_SELECT_PARAGRAPH)) == true)
        case .selectHardLine: EVMenuItemPresentation(isEnabled: session?.nativeActionAvailable(UInt32(VIEM_NATIVE_SELECT_LINE)) == true)
        case .selectVisualRow: EVMenuItemPresentation(isEnabled: session?.nativeActionAvailable(UInt32(VIEM_NATIVE_SELECT_VISUAL_ROW)) == true)
        case .find: EVMenuItemPresentation(isEnabled: session?.nativeActionAvailable(UInt32(VIEM_NATIVE_FIND)) == true)
        case .findAndReplace: EVMenuItemPresentation(isEnabled: session?.nativeActionAvailable(UInt32(VIEM_NATIVE_FIND_REPLACE)) == true)
        case .findNext: EVMenuItemPresentation(isEnabled: session?.nativeActionAvailable(UInt32(VIEM_NATIVE_FIND_NEXT)) == true)
        case .findPrevious: EVMenuItemPresentation(isEnabled: session?.nativeActionAvailable(UInt32(VIEM_NATIVE_FIND_PREVIOUS)) == true)

        case .undo:
            EVMenuItemPresentation(
                isEnabled: canUndo,
                title: historyTitle(prefix: "Undo", category: documentState.undo_action_category)
            )
        case .redo:
            EVMenuItemPresentation(
                isEnabled: canRedo,
                title: historyTitle(prefix: "Redo", category: documentState.redo_action_category)
            )
        case .copy, .copySource, .cut:
            // The core owns the logical Visual selection even when none of
            // its geometry is materialized in the current viewport.
            EVMenuItemPresentation(isEnabled: hasSelection)
        case .paste, .pasteAndMatchStyle:
            EVMenuItemPresentation(isEnabled: pasteboard.viemCanReadString())
        case .delete:
            .enabled
        case .makeUppercase, .makeLowercase:
            EVMenuItemPresentation(isEnabled: hasSelection)
        case .toggleCase:
            EVMenuItemPresentation(
                isEnabled: hasSelection || viewPresentation.mode == UInt32(VIEM_MODE_NORMAL)
            )
        case .wordWrap:
            EVMenuItemPresentation(isEnabled: true, state: wrapEnabled ? .on : .off)
        case .lineEndingUnix:
            fileFormatPresentation(UInt32(VIEM_FILE_FORMAT_UNIX))
        case .lineEndingWindows:
            fileFormatPresentation(UInt32(VIEM_FILE_FORMAT_DOS))
        case .lineEndingClassicMac:
            fileFormatPresentation(UInt32(VIEM_FILE_FORMAT_MAC))
        case .encodingUTF8, .encodingLatin1, .encodingUTF16LE, .encodingUTF16BE:
            EVMenuItemPresentation(
                isEnabled: true,
                state: documentState.encoding == encodingValue(menuCommand) ? .on : .off
            )
        case .showLineNumbers:
            EVMenuItemPresentation(isEnabled: session != nil, state: (try? session?.number()) == true ? .on : .off)
        case .showInvisibleCharacters:
            EVMenuItemPresentation(isEnabled: layoutSnapshot?.whitespace.applicable == true,
                                  state: layoutSnapshot?.whitespace.enabled == true ? .on : .off)
        case .alignIndentsToPreviousLine:
            EVMenuItemPresentation(isEnabled: viewFormat == .code,
                                  state: viewFormat == .code && layoutSnapshot?.whitespace.alignIndentsToPreviousLine == true ? .on : .off)
        case .useSelectionForFind:
            EVMenuItemPresentation(
                isEnabled: selectedUTF8Ranges().contains(where: { !$0.isEmpty })
            )
        case .jumpToSelection:
            EVMenuItemPresentation(isEnabled: hasSelection)
        case .zoomIn:
            EVMenuItemPresentation(
                isEnabled: ((try? session?.adjacentZoomScale(from: zoomScale, increasing: true)) ?? zoomScale) != zoomScale
            )
        case .zoomOut:
            EVMenuItemPresentation(
                isEnabled: ((try? session?.adjacentZoomScale(from: zoomScale, increasing: false)) ?? zoomScale) != zoomScale
            )
        case .actualSize:
            .enabled
        case .insertLink:
            linkEditorPresentation
        case .reloadStyleSheet:
            .enabled
        case .editStyles:
            EVMenuItemPresentation(isEnabled: viewFormat != .code)
        case .printDocument:
            .disabled
        default:
            .disabled
        }
    }

    var hasSelection: Bool { EVSelectionModes.hasSelection(viewPresentation.mode) }
    var isTextSelectionMode: Bool { EVSelectionModes.isTextSelection(viewPresentation.mode) }

    var isVisualBlockMode: Bool {
        viewPresentation.mode == UInt32(VIEM_MODE_VISUAL_BLOCK)
            || viewPresentation.mode == UInt32(VIEM_MODE_SELECT_BLOCK)
            || viewPresentation.mode == UInt32(VIEM_MODE_SELECTION_BLOCK)
    }

    var wrapEnabled: Bool {
        viewportState.flags & UInt32(VIEM_VIEWPORT_STATE_WRAP) != 0
    }

    var zoomScale: Float {
        viewportState.scale.isFinite && viewportState.scale > 0
            ? viewportState.scale
            : 1
    }

    var canUndo: Bool {
        documentState.flags & UInt32(VIEM_DOCUMENT_STATE_CAN_UNDO) != 0
    }

    var canRedo: Bool {
        documentState.flags & UInt32(VIEM_DOCUMENT_STATE_CAN_REDO) != 0
    }


    func formattedText(in utf8Range: Range<Int>) -> String? {
        guard let snapshot = formattedSnapshot,
              utf8Range.lowerBound >= 0,
              utf8Range.lowerBound <= utf8Range.upperBound,
              utf8Range.upperBound <= formattedUTF8Length,
              let lower = UInt64(exactly: utf8Range.lowerBound),
              let upper = UInt64(exactly: utf8Range.upperBound)
        else { return nil }
        // AppKit asks for selected text when we notify it of a caret/selection
        // change. Reuse the matching visible slice just as drawing does; larger
        // or offscreen accessibility/input-method requests still read on demand.
        if let slice = layoutTextSlices.first(where: {
            $0.identity.isSameSnapshot(as: snapshot.info.identity)
                && $0.utf8Range.lowerBound <= lower && upper <= $0.utf8Range.upperBound
        }) {
            return slice.text(in: utf8Range)
        }
        return try? backend.formattedText(in: lower ..< upper, snapshot: snapshot)
    }

    func layoutText(in utf8Range: Range<Int>) -> String? {
        if compositionOverlay != nil,
           let slice = compositionTextSlices.first(where: {
               guard let lower = UInt64(exactly: utf8Range.lowerBound),
                     let upper = UInt64(exactly: utf8Range.upperBound)
               else { return false }
               return $0.utf8Range.lowerBound <= lower && upper <= $0.utf8Range.upperBound
           })
        {
            return slice.text(in: utf8Range)
        }
        guard let snapshot = formattedSnapshot,
              let lower = UInt64(exactly: utf8Range.lowerBound),
              let upper = UInt64(exactly: utf8Range.upperBound),
              let slice = layoutTextSlices.first(where: {
                  $0.identity.isSameSnapshot(as: snapshot.info.identity)
                      && $0.utf8Range.lowerBound <= lower
                      && upper <= $0.utf8Range.upperBound
              })
        else { return nil }
        return slice.text(in: utf8Range)
    }

    func presentedText(in utf8Range: Range<Int>) -> String? {
        guard let overlay = compositionOverlay else { return formattedText(in: utf8Range) }
        if let cached = layoutText(in: utf8Range) { return cached }
        guard utf8Range.lowerBound >= 0,
              utf8Range.lowerBound <= utf8Range.upperBound,
              utf8Range.upperBound <= (overlay.utf8Length ?? -1),
              let lower = UInt64(exactly: utf8Range.lowerBound),
              let upper = UInt64(exactly: utf8Range.upperBound),
              let session
        else { return nil }
        return try? session.compositionTextSlice(in: lower ..< upper, overlay: overlay)
            .text(in: utf8Range)
    }

    func formattedByte(atUTF8Offset offset: Int) -> UInt8? {
        guard let snapshot = formattedSnapshot,
              let converted = UInt64(exactly: offset),
              let slice = layoutTextSlices.first(where: {
                  $0.identity.isSameSnapshot(as: snapshot.info.identity)
                      && $0.utf8Range.contains(converted)
              })
        else { return nil }
        return slice.byte(atUTF8Offset: offset)
    }

    func layoutByte(atUTF8Offset offset: Int) -> UInt8? {
        if compositionOverlay != nil,
           let slice = compositionTextSlices.first(where: {
               guard let converted = UInt64(exactly: offset) else { return false }
               return $0.utf8Range.contains(converted)
           })
        {
            return slice.byte(atUTF8Offset: offset)
        }
        return formattedByte(atUTF8Offset: offset)
    }

    func utf16Offsets(forUTF8 offsets: [Int]) -> [Int]? {
        guard let snapshot = formattedSnapshot,
              offsets.allSatisfy({ $0 >= 0 && $0 <= formattedUTF8Length })
        else { return nil }
        let input = offsets.compactMap(UInt64.init(exactly:))
        guard input.count == offsets.count,
              let mapped = try? backend.mapFormattedUTF8ToUTF16(input, snapshot: snapshot)
        else { return nil }
        let result = mapped.compactMap(Int.init(exactly:))
        return result.count == mapped.count ? result : nil
    }

    func utf8Offsets(forUTF16 offsets: [Int]) -> [Int]? {
        guard let snapshot = formattedSnapshot,
              offsets.allSatisfy({ $0 >= 0 && $0 <= formattedUTF16Length })
        else { return nil }
        let input = offsets.compactMap(UInt64.init(exactly:))
        guard input.count == offsets.count,
              let mapped = try? backend.mapFormattedUTF16ToUTF8(input, snapshot: snapshot)
        else { return nil }
        let result = mapped.compactMap(Int.init(exactly:))
        return result.count == mapped.count ? result : nil
    }

    func formattedPointInfo(atUTF8Offset offset: Int) -> ViemFormattedPointInfo? {
        guard let snapshot = formattedSnapshot,
              offset >= 0,
              offset <= formattedUTF8Length,
              let converted = UInt64(exactly: offset)
        else { return nil }
        return try? backend.formattedPointInfo(atUTF8Offset: converted, snapshot: snapshot)
    }

    func selectedUTF8Ranges() -> [Range<Int>] {
        if let session, let selection = try? session.tableSelection(), selection.active != 0 {
            return (try? session.tableSelectionRanges(selection)) ?? []
        }
        guard hasSelection,
              let visualSelection,
              visualSelection.info.identity.kind != UInt32(VIEM_VISUAL_SELECTION_KIND_NONE)
        else { return [] }

        let byteCount = formattedUTF8Length
        var ranges: [Range<Int>] = []
        ranges.reserveCapacity(visualSelection.segments.count)
        for segment in visualSelection.segments {
            guard let start = Int(exactly: segment.text_start),
                  let end = Int(exactly: segment.text_end),
                  start >= 0,
                  start <= end,
                  end <= byteCount
            else { return [] }
            ranges.append(start ..< end)
        }
        return ranges
    }

    /// NSTextInputClient and composition replacement accept only one range.
    /// Never turn a multi-row Visual Block into a destructive bounding range.
    func selectedUTF8Range() -> Range<Int>? {
        let ranges = selectedUTF8Ranges()
        return ranges.count == 1 ? ranges[0] : nil
    }

    /// AppKit's text-input protocol can report only one native selection.
    /// For Visual Block, expose its first exact logical segment rather than a
    /// fabricated range spanning unselected text on intervening rows.
    func primarySelectedUTF8Range() -> Range<Int>? {
        selectedUTF8Ranges().first
    }

    func selectionText() -> String? {
        if let session, let selection = try? session.tableSelection(), selection.active != 0 {
            return try? session.tableSelectionText(selection)
        }
        let ranges = selectedUTF8Ranges()
        guard !ranges.isEmpty else { return nil }
        let pieces = ranges.compactMap(formattedText(in:))
        guard pieces.count == ranges.count else { return nil }
        if visualSelection?.info.identity.kind == UInt32(VIEM_VISUAL_SELECTION_KIND_BLOCK) {
            return pieces.joined(separator: "\n")
        }
        return pieces.joined()
    }

    private func copyOrCutSelection(cut: Bool) {
        guard hasSelection, let session else { backend.configuration.scriptOptions.beep(); return }
        performInput {
            // Native Copy and Cut preserve the selected text exactly, including an
            // absent final newline. The core's internal linewise register can
            // still retain its Vim shape for subsequent register commands.
            if [UInt32(VIEM_MODE_VISUAL_LINE), UInt32(VIEM_MODE_SELECT_LINE), UInt32(VIEM_MODE_SELECTION_LINE)].contains(viewPresentation.mode),
               let range = selectedUTF8Range(), let snapshot = formattedSnapshot {
                let json = try backend.clipboardFragmentJSON(in: range, snapshot: snapshot)
                nativeCopyRepresentations = try EVClipboardFragment.decode(json).representations(json: json)
            }
            defer { nativeCopyRepresentations = nil }
            let outcome: ViemCoreOutcome
            if cut {
                _ = try self.sendCommandCharacter("\"", session: session)
                _ = try self.sendCommandCharacter("+", session: session)
                outcome = try self.sendCommandCharacter("d", session: session)
            } else {
                // Copy is a platform intention, so no temporary Visual mode
                // or Vim yank should move the caret or collapse selection.
                outcome = try session.sendKey(kind: UInt32(VIEM_KEY_COPY_SELECTION))
            }
            guard outcome.command_status == UInt32(VIEM_COMMAND_STATUS_COMPLETE) else {
                throw EVCoreFrontendError.command(
                    operation: cut ? "Cut" : "Copy",
                    status: outcome.command_status
                )
            }
        }
    }

    private func copySelectedSource() {
        let ranges = selectedUTF8Ranges()
        guard !ranges.isEmpty, let snapshot = formattedSnapshot else { backend.configuration.scriptOptions.beep(); return }
        performInput {
            let fragments = try ranges.map {
                let fragment = try backend.clipboardFragment(in: $0, snapshot: snapshot)
                guard !fragment.sourceText.isEmpty || fragment.plainText.isEmpty else {
                    throw EVCoreFrontendError.core(operation: "Selection has no exact source fragment", status: UInt32(VIEM_STATUS_AMBIGUOUS_PROJECTION))
                }
                return fragment.sourceText
            }
            let isBlock = visualSelection?.info.identity.kind == UInt32(VIEM_VISUAL_SELECTION_KIND_BLOCK)
            let content = EVClipboardRepresentations(plainText: fragments.joined(separator: isBlock ? "\n" : ""))
            guard pasteboard.viemWrite(content) else { throw EVCoreFrontendError.pasteboardWriteFailed }
        }
    }

    private func useCurrentSelectionForFind(session: EVCoreViewSession) {
        guard let selection = visualSelection,
              selection.info.identity.kind != UInt32(VIEM_VISUAL_SELECTION_KIND_NONE),
              let text = selectionText(),
              !text.isEmpty
        else {
            backend.configuration.scriptOptions.beep()
            return
        }
        performInput {
            _ = try session.useSelectionForFind(selection.info.identity)
            self.findPasteboard.viemClearContents()
            guard self.findPasteboard.viemSetString(text) else {
                throw EVCoreFrontendError.pasteboardWriteFailed
            }
        }
    }

    private func setZoom(
        adjacentTo current: Float,
        increasing: Bool,
        session: EVCoreViewSession
    ) {
        guard let target = try? session.adjacentZoomScale(from: current, increasing: increasing) else { return }
        setZoom(target)
    }

    private func setZoom(_ scale: Float) {
        guard scale.isFinite, scale > 0 else { return }
        performInput {
            if let diff = liveDiffSession ?? baseDiffSession {
                try diff.setZoom(scale, from: self)
            } else {
                try applyZoom(scale)
            }
            // Persist explicit choices even at the current scale: another
            // view may have changed the default, or a previous save failed.
            try backend.configuration.setZoomScale(scale)
        }
    }

    func applyZoom(_ scale: Float) throws {
        guard let session, try session.viewportState().scale != scale else { return }
        try editorView.performZoomGeometryUpdate {
            try session.setScale(CGFloat(scale))
            refreshPresentation()
        }
    }

    private func toggleSemanticStyle(_ style: UInt32, session: EVCoreViewSession) {
        do {
            // Menu validation is advisory. Re-query at activation so the
            // mutation is bound to the current logical selection, independent
            // of viewport/layout coverage.
            let value = try session.semanticStylePresentation(style)
            guard value.style == style,
                  value.flags & UInt32(VIEM_SEMANTIC_STYLE_HAS_ACTIVE_RANGE | VIEM_SEMANTIC_STYLE_TYPING_CONTEXT) != 0
            else {
                backend.configuration.scriptOptions.beep()
                return
            }

            let enabled: Bool
            let requiredCapability: UInt32
            switch value.state {
            case UInt32(VIEM_SEMANTIC_STYLE_STATE_OFF):
                enabled = true
                requiredCapability = UInt32(VIEM_SEMANTIC_STYLE_CAN_SET)
            case UInt32(VIEM_SEMANTIC_STYLE_STATE_ON):
                enabled = false
                requiredCapability = UInt32(VIEM_SEMANTIC_STYLE_CAN_CLEAR)
            case UInt32(VIEM_SEMANTIC_STYLE_STATE_MIXED):
                enabled = true
                requiredCapability = UInt32(VIEM_SEMANTIC_STYLE_CAN_SET)
            default:
                backend.configuration.scriptOptions.beep()
                return
            }
            guard value.flags & requiredCapability != 0 else {
                backend.configuration.scriptOptions.beep()
                return
            }

            lastErrorMessage = ""
            let refreshCountBeforeInput = presentationRefreshCount
            _ = try session.setSemanticStyle(
                style,
                enabled: enabled,
                expected: value.selection
            )
            if presentationRefreshCount == refreshCountBeforeInput {
                refreshPresentation()
            }
        } catch {
            report(error)
            // A stale selection or adapter rejection must invalidate the menu
            // state that led to the attempted action; never retry another
            // inferred range.
            refreshPresentation()
            backend.configuration.scriptOptions.beep()
        }
    }

    private func pastePlainText() {
        guard pasteboard.viemString() != nil,
              let session
        else {
            backend.configuration.scriptOptions.beep()
            return
        }
        // Markdown Preview interprets ordinary pasted text as Markdown; Paste
        // and Match Style keeps it literal.
        let key = pasteMatchesStyle ? VIEM_KEY_PASTE_CLIPBOARD_MATCHING_STYLE : VIEM_KEY_PASTE_CLIPBOARD
        performInput {
            _ = try session.sendKey(kind: UInt32(key))
        }
    }

    func selectLineFromPointer(_ event: NSEvent, returningTo mode: UInt32) {
        guard let session else { return }
        performInput { _ = try session.nativeAction(UInt32(VIEM_NATIVE_SELECT_LINE), origin: UInt32(VIEM_SELECTION_ORIGIN_MOUSE), returningTo: mode) }
    }

    private func sendCommandCharacter(
        _ character: Character,
        session: EVCoreViewSession
    ) throws -> ViemCoreOutcome {
        // Native menu actions are commands even when ordinary typed characters
        // replace a Select-mode range. This also keeps synthesized viw working
        // when selectmode includes cmd.
        if EVSelectionModes.isTextSelection(session.lastOutcome.mode) {
            _ = try session.sendKey(kind: UInt32(VIEM_KEY_CONTROL_CHARACTER), codepoint: 111)
        }
        guard character.unicodeScalars.count == 1,
              let scalar = character.unicodeScalars.first
        else {
            return try session.sendText(String(character))
        }
        return try session.sendKey(
            kind: UInt32(VIEM_KEY_CHARACTER),
            codepoint: scalar.value
        )
    }

    private func setFileFormat(_ target: UInt32, session: EVCoreViewSession) {
        let expected = documentState
        performInput { _ = try session.setFileFormat(target, expected: expected) }
    }

    private func encodingValue(_ command: EVMenuCommand) -> UInt32 {
        switch command {
        case .encodingUTF8: UInt32(VIEM_ENCODING_UTF8)
        case .encodingLatin1: UInt32(VIEM_ENCODING_LATIN1)
        case .encodingUTF16LE: UInt32(VIEM_ENCODING_UTF16_LE)
        case .encodingUTF16BE: UInt32(VIEM_ENCODING_UTF16_BE)
        default: preconditionFailure("Expected an encoding menu command")
        }
    }

    private func fileFormatPresentation(_ target: UInt32) -> EVMenuItemPresentation {
        EVMenuItemPresentation(
            isEnabled: true,
            state: documentState.file_format == target ? .on : .off
        )
    }

    private func historyTitle(prefix: String, category: UInt32) -> String {
        let action = switch category {
        case UInt32(VIEM_HISTORY_ACTION_CATEGORY_TEXT): "Text Change"
        case UInt32(VIEM_HISTORY_ACTION_CATEGORY_STYLE): "Style Change"
        case UInt32(VIEM_HISTORY_ACTION_CATEGORY_FILE_FORMAT): "Line Endings"
        case UInt32(VIEM_HISTORY_ACTION_CATEGORY_HARD_LINE_TRANSFER): "Move Lines"
        case UInt32(VIEM_HISTORY_ACTION_CATEGORY_SOURCE_METADATA): "Source Metadata"
        case UInt32(VIEM_HISTORY_ACTION_CATEGORY_MIXED): "Changes"
        default: ""
        }
        return action.isEmpty ? prefix : "\(prefix) \(action)"
    }

    /// Republish the status line after a focus change, so the command caret
    /// blinks only in the active pane.
    func refreshStatusBarActivity() { updateStatusBar() }

    private func updateStatusBar() {
        let point = try? session?.lineLocation()
        let line = String(point?.line ?? 1)
        let column = point?.column ?? 1
        let pending = withUnsafeBytes(of: viewPresentation.pending_command) {
            String(decoding: $0.prefix(Int(viewPresentation.pending_command_length)), as: UTF8.self)
        }
        let recording = UnicodeScalar(viewPresentation.recording_register).flatMap { $0.value == 0 ? nil : "Recording @\($0)" }
        let lineMode = (try? session?.lineModeState()) ?? (.visual, false)
        statusBarState = EVStatusBarState(
            mode: recording ?? modeLabel(viewPresentation.mode),
            message: substituteConfirmationPrompt ?? (pending.isEmpty ? lastErrorMessage : pending),
            location: "Ln \(line), Col \(column)",
            lineMode: lineMode.mode,
            lineModeIsFixed: lineMode.isFixed,
            commandLine: editorView.commandLineRenderState().map {
                EVStatusCommandLine(
                    prompt: $0.prompt,
                    text: $0.text,
                    cursorUTF8Offset: $0.cursorUTF8Offset,
                    markedDisplayRange: $0.markedDisplayRange,
                    selectedDisplayRange: $0.selectedDisplayRange
                )
            },
            commandOutput: commandOutput,
            requiresInteraction: substituteConfirmationPrompt != nil,
            isActive: editorView.isCaretActive
        )
        statusBarStateDidChange?(statusBarState)
    }

    private func layoutUTF8Ranges(
        for snapshot: EVLayoutExport,
        formattedLength: UInt64
    ) -> [Range<UInt64>] {
        let maximumSliceLength: UInt64 = 32 * 1024
        var intervals: [Range<UInt64>] = []
        intervals.reserveCapacity(snapshot.clusters.count + snapshot.rows.count)
        for cluster in snapshot.clusters {
            guard cluster.text_start < cluster.text_end,
                  cluster.text_end <= formattedLength
            else { continue }
            intervals.append(cluster.text_start ..< cluster.text_end)
        }
        let rowStarts = Set(snapshot.rows.map(\.text_start))
        for row in snapshot.rows where row.flags & UInt32(VIEM_VISUAL_ROW_WRAPS_TO_NEXT) == 0 {
            // A table cell may end its visual line at an internal hard break
            // before the enclosing table row's hard-line boundary. Accessibility
            // selection needs that real LF to join the materialized line ranges.
            // Two valid text boundaries one byte apart also guarantee a whole
            // scalar, unlike a clipped long-line fragment ending before Unicode.
            if row.text_end < formattedLength && rowStarts.contains(row.text_end + 1) {
                intervals.append(row.text_end ..< row.text_end + 1)
            }
            if row.hard_line_end < formattedLength {
                intervals.append(row.hard_line_end ..< row.hard_line_end + 1)
            }
        }
        intervals.sort {
            $0.lowerBound == $1.lowerBound
                ? $0.upperBound < $1.upperBound
                : $0.lowerBound < $1.lowerBound
        }

        var result: [Range<UInt64>] = []
        for interval in intervals {
            guard let previous = result.last else {
                result.append(interval)
                continue
            }
            if interval.upperBound <= previous.upperBound { continue }
            let mergedUpper = max(previous.upperBound, interval.upperBound)
            if interval.lowerBound <= previous.upperBound,
               mergedUpper - previous.lowerBound <= maximumSliceLength
            {
                result[result.count - 1] = previous.lowerBound ..< mergedUpper
            } else {
                result.append(interval)
            }
        }
        return result
    }

    private func modeLabel(_ mode: UInt32) -> String {
        switch mode {
        case UInt32(VIEM_MODE_INSERT): "INSERT"
        case UInt32(VIEM_MODE_REPLACE): "REPLACE"
        case UInt32(VIEM_MODE_VISUAL_CHARACTER): "VISUAL"
        case UInt32(VIEM_MODE_VISUAL_LINE): "VISUAL LINE"
        case UInt32(VIEM_MODE_VISUAL_BLOCK): "VISUAL BLOCK"
        case UInt32(VIEM_MODE_SELECTION_CHARACTER), UInt32(VIEM_MODE_SELECTION_LINE), UInt32(VIEM_MODE_SELECTION_BLOCK): "SELECTION"
        case UInt32(VIEM_MODE_SELECT_CHARACTER): "SELECT"
        case UInt32(VIEM_MODE_SELECT_LINE): "SELECT LINE"
        case UInt32(VIEM_MODE_SELECT_BLOCK): "SELECT BLOCK"
        case UInt32(VIEM_MODE_COMMAND_LINE): "COMMAND"
        default: "NORMAL"
        }
    }
}

@MainActor
extension EVEditorSurfaceController: EVCommandTurnHost {
    func clipboardSnapshotsForCommandTurn() -> [EVClipboardTurnSnapshot] {
        let text = pasteboard.viemString()
        let fragment = pasteMatchesStyle || viewFormat == .code ? nil : pasteboard.viemData(forType: EVClipboardRepresentations.fragmentType)
        let generation = text == nil ? 0 : pasteboard.viemGeneration
        let writable = pasteboard.viemIsWritable
        return [
            EVClipboardTurnSnapshot(
                target: UInt32(VIEM_CLIPBOARD_TARGET_CLIPBOARD),
                generation: generation,
                plainText: text,
                isWritable: writable,
                fragmentJSON: fragment
            ),
            EVClipboardTurnSnapshot(
                target: UInt32(VIEM_CLIPBOARD_TARGET_PRIMARY),
                generation: generation,
                plainText: text,
                isWritable: writable,
                fragmentJSON: fragment
            ),
        ]
    }

    /// Map one exported window effect. The core has already validated the
    /// grammar; an unknown command or a missing required count is a broken
    /// contract, not user input.
    private func windowRequest(from effect: EVExHostEffect) throws -> EVWindowRequest {
        let index = effect.windowCount.flatMap { Int(exactly: $0) }
        if effect.windowCount != nil, index == nil {
            throw EVCoreFrontendError.invalidHostEffect
        }
        func required() throws -> Int {
            guard let index, index >= 0 else { throw EVCoreFrontendError.invalidHostEffect }
            return index
        }
        switch effect.windowCommand {
        case UInt32(VIEM_WINDOW_FOCUS_DOWN): return .focusDown(count: try required())
        case UInt32(VIEM_WINDOW_FOCUS_UP): return .focusUp(count: try required())
        case UInt32(VIEM_WINDOW_FOCUS_LEFT): return .focusLeft(count: try required())
        case UInt32(VIEM_WINDOW_FOCUS_RIGHT): return .focusRight(count: try required())
        case UInt32(VIEM_WINDOW_FOCUS_NEXT): return .focusNext(index: index)
        case UInt32(VIEM_WINDOW_FOCUS_PREVIOUS): return .focusPrevious(index: index)
        case UInt32(VIEM_WINDOW_FOCUS_TOP): return .focusTop
        case UInt32(VIEM_WINDOW_FOCUS_BOTTOM): return .focusBottom
        case UInt32(VIEM_WINDOW_FOCUS_LAST_ACCESSED): return .focusLastAccessed
        case UInt32(VIEM_WINDOW_ROTATE_DOWN): return .rotateDown(count: try required())
        case UInt32(VIEM_WINDOW_ROTATE_UP): return .rotateUp(count: try required())
        case UInt32(VIEM_WINDOW_EXCHANGE): return .exchange(index: index)
        case UInt32(VIEM_WINDOW_MOVE_TO_TOP): return .moveToTop
        case UInt32(VIEM_WINDOW_MOVE_TO_BOTTOM): return .moveToBottom
        case UInt32(VIEM_WINDOW_CLOSE_OTHERS): return .closeOthers
        case UInt32(VIEM_WINDOW_GROW): return .grow(rows: try required())
        case UInt32(VIEM_WINDOW_SHRINK): return .shrink(rows: try required())
        case UInt32(VIEM_WINDOW_RESIZE_INDEXED):
            let target = effect.windowTarget.flatMap { Int(exactly: $0) }
            guard effect.windowTarget == nil || target != nil, effect.windowResizeMode <= 2 else { throw EVCoreFrontendError.invalidHostEffect }
            return .resize(index: target, width: effect.flags & UInt32(VIEM_EX_FRONTEND_VERTICAL) != 0,
                size: index, change: effect.windowResizeMode == 2 ? -1 : Int(effect.windowResizeMode))
        case UInt32(VIEM_WINDOW_SET_HEIGHT): return .setHeight(rows: index)
        case UInt32(VIEM_WINDOW_EQUALIZE_HEIGHTS): return .equalizeHeights
        case UInt32(VIEM_WINDOW_MOVE_TO_LEFT): return .moveToLeft
        case UInt32(VIEM_WINDOW_MOVE_TO_RIGHT): return .moveToRight
        case UInt32(VIEM_WINDOW_GROW_WIDTH): return .growWidth(columns: try required())
        case UInt32(VIEM_WINDOW_SHRINK_WIDTH): return .shrinkWidth(columns: try required())
        case UInt32(VIEM_WINDOW_SET_WIDTH): return .setWidth(columns: index)
        case UInt32(VIEM_WINDOW_EQUALIZE_HEIGHT_ONLY): return .equalizeHeightOnly
        case UInt32(VIEM_WINDOW_EQUALIZE_WIDTH_ONLY): return .equalizeWidthOnly
        default: throw EVCoreFrontendError.invalidHostEffect
        }
    }

    func applyHostEffectBatch(_ batch: EVHostEffectBatch) throws {
        let continuations = batch.exEffects.compactMap(\.scriptContinuation)
        guard continuations.count <= 1 else { throw EVCoreFrontendError.invalidHostEffect }
        let continuation = continuations.first
        let origin = session
        // A session borrows its document. The surface may close or replace its
        // backend before either a native completion or the queued ack runs.
        let originDocument = backend
        var dispatched = false
        func complete(_ success: Bool) {
            guard let continuation, let origin else { return }
            DispatchQueue.main.async { [weak self, origin, originDocument] in
                withExtendedLifetime(originDocument) {
                    guard let self else { try? origin.resumeScript(token: continuation, success: false); return }
                    let sameView = self.session === origin && self.documentHostEffectHandler?.isCurrentScriptSurface(self) == true
                    do { try origin.resumeScript(token: continuation, success: success && sameView) }
                    catch { self.report(error) }
                }
            }
        }
        defer { if !dispatched { complete(false) } }
        guard let session else { throw EVCoreFrontendError.staleHostEffect }
        let state = try session.viewDocumentState()
        guard state.document_id == batch.documentID,
              state.document_revision == batch.documentRevision
        else { throw EVCoreFrontendError.staleHostEffect }

        var messages: [String] = []
        var documentRequests: [EVDocumentHostRequest] = []
        var windowRequests: [EVWindowRequest] = []
        for effect in batch.exEffects {
            guard effect.documentID == batch.documentID,
                  effect.documentRevision == batch.documentRevision
            else { throw EVCoreFrontendError.invalidHostEffect }
            if effect.kind == UInt32(VIEM_EX_FRONTEND_SCRIPT_CONTINUATION) {
                guard effect.scriptContinuation != nil, effect == batch.exEffects.last else { throw EVCoreFrontendError.invalidHostEffect }
                continue
            }
            if effect.kind == UInt32(VIEM_EX_FRONTEND_WINDOW) {
                windowRequests.append(try windowRequest(from: effect))
            } else if let request = try documentHostRequest(from: effect) {
                documentRequests.append(request)
            } else if let message = try displayMessage(for: effect) {
                messages.append(message)
            }
        }
        if batch.substitutionCount > 0 {
            messages.append(
                batch.substitutionCount == 1
                    ? "1 substitution"
                    : "\(batch.substitutionCount) substitutions"
            )
        }

        // Validate the entire batch before crossing into NSPasteboard so an
        // invalid later record cannot leave a partially applied host turn.
        for write in batch.clipboardWrites {
            guard write.documentID == batch.documentID,
                  write.documentRevision == batch.documentRevision,
                  write.target == UInt32(VIEM_CLIPBOARD_TARGET_CLIPBOARD)
                    || write.target == UInt32(VIEM_CLIPBOARD_TARGET_PRIMARY)
            else { throw EVCoreFrontendError.invalidHostEffect }
        }
        let representations = try batch.clipboardWrites.map { write in
            if let nativeCopyRepresentations { return nativeCopyRepresentations }
            if let json = write.fragmentJSON {
                let fragment = try EVClipboardFragment.decode(json)
                guard (fragment.imagePlainText ?? fragment.plainText) == write.plainText else { throw EVCoreFrontendError.invalidHostEffect }
                return try fragment.representations(json: json)
            }
            return EVClipboardRepresentations(plainText: write.plainText)
        }
        for effect in batch.exEffects {
            try EVSelectionPreferences.apply(effect.options, from: backend)
        }
        for content in representations {
            guard pasteboard.viemWrite(content) else {
                throw EVCoreFrontendError.pasteboardWriteFailed
            }
        }

        if !messages.isEmpty {
            publishHostMessage(messages.joined(separator: "\n"))
        }
        if !windowRequests.isEmpty {
            guard let documentHostEffectHandler else {
                throw EVCoreFrontendError.unsupportedHostEffect
            }
            if continuation != nil { try documentHostEffectHandler.performScript(windowRequests: windowRequests, from: self) }
            else { documentHostEffectHandler.perform(windowRequests: windowRequests, from: self) }
        }
        guard !documentRequests.isEmpty else { dispatched = true; complete(true); return }
        guard let documentHostEffectHandler else {
            throw EVCoreFrontendError.unsupportedHostEffect
        }
        dispatched = true
        documentHostEffectHandler.perform(documentHostRequests: documentRequests) {
            [weak self] result in
            if case .success = result { complete(true) } else { complete(false) }
            guard let self else { return }
            switch result {
            case let .success(message):
                if let message, !message.isEmpty { self.publishHostMessage(message) }
                self.refreshPresentation()
            case let .failure(error):
                if (error as? CocoaError)?.code == .userCancelled { return }
                self.report(error)
                self.backend.configuration.scriptOptions.beep()
            }
        }
    }

    public func insertFileContents(_ bytes: Data, after: UInt64, source: Bool, expected: EVDocumentPersistenceState) throws {
        guard let session else { throw EVCoreFrontendError.unsupportedHostEffect }
        _ = try session.readFile(bytes, after: after, source: source, expected: expected)
        refreshPresentation()
    }

    private func documentHostRequest(
        from effect: EVExHostEffect
    ) throws -> EVDocumentHostRequest? {
        let force = effect.flags & UInt32(VIEM_EX_FRONTEND_FORCE) != 0
        var path = effect.flags & UInt32(VIEM_EX_FRONTEND_HAS_PATH) != 0
            ? effect.text
            : nil
        let kind: EVDocumentHostRequest.Kind
        switch effect.kind {
        case UInt32(VIEM_EX_FRONTEND_READ): kind = .read
        case UInt32(VIEM_EX_FRONTEND_THEME):
            kind = .theme
            path = effect.text
        case UInt32(VIEM_EX_FRONTEND_APPLICATION_OPTION):
            kind = .applicationOption
            path = effect.text
        case UInt32(VIEM_EX_FRONTEND_FILE): kind = .file
        case UInt32(VIEM_EX_FRONTEND_ONLY): kind = .only
        case UInt32(VIEM_EX_FRONTEND_SPLIT): kind = .split
        case UInt32(VIEM_EX_FRONTEND_NEW_PANE): kind = .newPane
        case UInt32(VIEM_EX_FRONTEND_ARGUMENT): kind = .navigateArgument
        case UInt32(VIEM_EX_FRONTEND_EDIT): kind = .edit
        case UInt32(VIEM_EX_FRONTEND_EDIT_ALTERNATE): kind = .editAlternate
        case UInt32(VIEM_EX_FRONTEND_JUMP_FILE_MARK): kind = .jumpFileMark(name: effect.windowCommand, linewise: effect.flags & UInt32(VIEM_EX_FRONTEND_FORCE) != 0)
        case UInt32(VIEM_EX_FRONTEND_EDIT_NEW_WINDOW): kind = .editNewWindow
        case UInt32(VIEM_EX_FRONTEND_PWD): kind = .printWorkingDirectory
        case UInt32(VIEM_EX_FRONTEND_CHECKTIME): kind = .checkTime
        case UInt32(VIEM_EX_FRONTEND_CD): kind = .changeDirectory
        case UInt32(VIEM_EX_FRONTEND_NEW): kind = .new
        case UInt32(VIEM_EX_FRONTEND_WRITE): kind = .write
        case UInt32(VIEM_EX_FRONTEND_SAVE_AS): kind = .saveAs
        case UInt32(VIEM_EX_FRONTEND_QUIT): kind = .quit
        case UInt32(VIEM_EX_FRONTEND_QUIT_ALL): kind = .quitAll
        case UInt32(VIEM_EX_FRONTEND_CQUIT):
            guard effect.exitStatus != nil else { throw EVCoreFrontendError.invalidHostEffect }
            kind = .cquit
        case UInt32(VIEM_EX_FRONTEND_WRITE_QUIT): kind = .writeQuit
        case UInt32(VIEM_EX_FRONTEND_XIT): kind = .xit
        case UInt32(VIEM_EX_FRONTEND_WRITE_ALL): kind = .writeAll
        case UInt32(VIEM_EX_FRONTEND_MESSAGE),
             UInt32(VIEM_EX_FRONTEND_MARKS),
             UInt32(VIEM_EX_FRONTEND_REGISTERS),
             UInt32(VIEM_EX_FRONTEND_JUMPS),
             UInt32(VIEM_EX_FRONTEND_OPTIONS),
             UInt32(VIEM_EX_FRONTEND_PRINT_LINES):
            return nil
        case UInt32(VIEM_EX_FRONTEND_NORMAL):
            // :normal is executed by the core before publication. Seeing its
            // raw request here would otherwise tempt AppKit to become another
            // command interpreter.
            throw EVCoreFrontendError.unsupportedHostEffect
        default:
            throw EVCoreFrontendError.invalidHostEffect
        }
        let initialHeightRows: Int?
        if let count = effect.windowCount {
            guard kind == .split || kind == .newPane,
                  let rows = Int(exactly: count), rows >= 0
            else { throw EVCoreFrontendError.invalidHostEffect }
            initialHeightRows = rows
        } else {
            initialHeightRows = nil
        }
        return EVDocumentHostRequest(
            kind: kind,
            documentID: effect.documentID,
            documentRevision: effect.documentRevision,
            force: force,
            path: path,
            sourceByteRange: effect.sourceByteRange,
            initialHeightRows: initialHeightRows,
            verticalSplit: effect.flags & UInt32(VIEM_EX_FRONTEND_VERTICAL) != 0,
            argumentNavigation: effect.argumentNavigation,
            readAfterOffset: effect.readAfterOffset,
            readAfterIsSource: effect.readAfterIsSource,
            exitStatus: effect.exitStatus.map { Int32(bitPattern: $0) } ?? 1
        )
    }

    private func displayMessage(for effect: EVExHostEffect) throws -> String? {
        switch effect.kind {
        case UInt32(VIEM_EX_FRONTEND_MESSAGE), UInt32(VIEM_EX_FRONTEND_OPTIONS),
             UInt32(VIEM_EX_FRONTEND_MARKS), UInt32(VIEM_EX_FRONTEND_REGISTERS),
             UInt32(VIEM_EX_FRONTEND_JUMPS), UInt32(VIEM_EX_FRONTEND_PRINT_LINES):
            return effect.displayText
        default: return nil
        }
    }

    private func clearCommandOutput() {
        commandOutput = nil
        commandOutputDeadline = nil
        commandOutputTimer?.invalidate()
        commandOutputTimer = nil
    }

    public func dismissCommandOutput() {
        guard commandOutput != nil else { return }
        clearCommandOutput()
        updateStatusBar()
    }

    /// The deadline is checked separately from scheduling so a stale timer
    /// cannot dismiss a replacement message, and tests need no real-time wait.
    func expireCommandOutput(at now: TimeInterval) {
        guard let deadline = commandOutputDeadline, now >= deadline else { return }
        dismissCommandOutput()
    }

    public func handleStatusMessageKey(_ event: NSEvent) {
        dismissCommandOutput()
        editorView.window?.makeFirstResponder(editorView)
        if event.characters == ":",
           event.modifierFlags.intersection([.command, .control, .option]).isEmpty,
           [UInt32(VIEM_MODE_INSERT), UInt32(VIEM_MODE_REPLACE)].contains(viewPresentation.mode) {
            performInput { _ = try session?.sendKey(kind: UInt32(VIEM_KEY_ESCAPE)) }
        }
        editorView.keyDown(with: event)
    }

    public func showDocumentMessage(_ message: String) { publishHostMessage(message) }

    /// Reload the selected theme aggregate, including all format style families.
    private func reloadCodeStyleSheet() {
        do {
            try backend.configuration.reloadCurrentTheme()
            publishHostMessage("Reloaded theme \(backend.configuration.currentThemeName ?? "Default")")
        } catch { publishHostMessage(error.localizedDescription) }
    }

    func publishHostMessage(_ message: String) {
        clearCommandOutput()
        commandOutput = message
        commandOutputDeadline = commandOutputClock() + Self.commandOutputDuration
        let timer = Timer(timeInterval: Self.commandOutputDuration, repeats: false) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                self.expireCommandOutput(at: self.commandOutputClock())
            }
        }
        commandOutputTimer = timer
        RunLoop.main.add(timer, forMode: .common)
        lastErrorMessage = ""
        updateStatusBar()
    }
}
