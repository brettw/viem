import AppKit
import CViemCore
import ViemAppShell
import ViemCoreTextProvider
import Foundation

public enum EVCoreFrontendError: LocalizedError, Equatable {
    case core(operation: String, status: UInt32)
    case command(operation: String, status: UInt32)
    case invalidUTF8
    case unavailableLayout
    case pasteboardWriteFailed
    case invalidHostEffect
    case staleHostEffect
    case unsupportedHostEffect

    public var errorDescription: String? {
        switch self {
        case let .core(operation, status):
            switch status {
            case UInt32(VIEM_STATUS_VERIFICATION_FAILED):
                "The edit failed an internal consistency check."
            case UInt32(VIEM_STATUS_AMBIGUOUS_PROJECTION):
                "This edit is not supported for the selected content structure."
            case UInt32(VIEM_STATUS_UNREPRESENTABLE_CHARACTER):
                "This character cannot be represented in the document's encoding."
            case UInt32(VIEM_STATUS_UNSUPPORTED_OPERATION):
                "This operation is not supported for the current format or selection."
            case UInt32(VIEM_STATUS_UNFINISHED_COMMENT):
                "Can’t create a comment inside an unfinished comment, please fix the source."
            case UInt32(VIEM_STATUS_POLICY_REQUIRED):
                "This change needs a format or encoding policy before it can be applied."
            default:
                "\(operation) failed (Viem core status \(status))."
            }
        case let .command(operation, status):
            status == UInt32(VIEM_COMMAND_STATUS_READ_ONLY)
                ? "E45: readonly option is set (use ! to override)"
                : "\(operation) was rejected (Viem command status \(status))."
        case .invalidUTF8:
            "The formatted projection was not valid UTF-8."
        case .unavailableLayout:
            "The current view has no exact layout snapshot."
        case .pasteboardWriteFailed:
            "The system pasteboard did not accept the copied text."
        case .invalidHostEffect:
            "The core returned an invalid host-effect batch."
        case .staleHostEffect:
            "The host effect referred to an older document revision."
        case .unsupportedHostEffect:
            "The requested host operation is not supported."
        }
    }
}

struct EVLayoutExport {
    var info: ViemLayoutSnapshotInfo
    var rows: [ViemVisualRow]
    var clusters: [ViemPositionedCluster]
    var carets: [ViemPositionedCaret]
    var decorations: [ViemLayoutDecoration] = []
    var decorationLabels: [UInt8] = []
    var tableCells: [ViemTableCell] = []
    var whitespace = EVWhitespaceMarkerExport()
}

@MainActor
public final class EVCoreDocumentBackend: EVDocumentBackend {
    public var sourceDidChange: (() -> Void)?
    public var persistenceStateDidChange: ((EVDocumentPersistenceState) -> Void)?

    public var persistenceState: EVDocumentPersistenceState {
        Self.persistenceState(from: currentDocumentState)
    }

    public var sourceFormat: EVSourceFormat {
        Self.sourceFormat(from: currentDocumentState)
    }

    public var prefersMarkdownFormattedView: Bool { configuration.markdownFormattedView }
    public var isMarkdownBuffer: Bool {
        currentDocumentState.flags & UInt32(VIEM_DOCUMENT_STATE_MARKDOWN_SOURCE) != 0
    }

    /// The theme stylesheet this buffer's prose views use, or nil when every
    /// view shows Code. A Markdown buffer always takes the Markdown sheet, even
    /// while its views show source: a Preview view may open at any time.
    var themeStyleFamily: EVSourceFormat? { Self.themeStyleFamily(from: currentDocumentState) }

    private static func themeStyleFamily(from state: ViemDocumentState) -> EVSourceFormat? {
        if state.flags & UInt32(VIEM_DOCUMENT_STATE_MARKDOWN_SOURCE) != 0 { return .markdown }
        let format = sourceFormat(from: state)
        return format == .code ? nil : format
    }

    private(set) var core: ViemCoreHandle = 0
    private var source = Data()
    private var typeName = "public.plain-text"
    private(set) var openingFilename = ""
    // The document owns resource identity. A pane being prepared is not yet
    // registered with its window, so its host URL lookup may temporarily be nil.
    private(set) var documentImages = CoreTextDocumentImages()
    private var allowAutomaticCode = false
    private var recoveryInterpretation: EVRecoverySnapshot?
    private var isStylePreview = false
    var cachedStyleSheet: EVStyleSheetSnapshot?
    private(set) var currentDocumentState = ViemDocumentState()
    private(set) var formattedAccessCounters = EVFormattedAccessCounters()
    private var surfaces: [WeakSurface] = []
    private var isRefreshingLayoutSurfaces = false
    private var isRefreshingSurfaces = false
    private var isApplyingThemeStyles = false
    private var pendingSourceChangeOrigins: [ViemViewId] = []
    /// Diff mode comparisons of this document, synchronized on each change.
    var diffSessions: [WeakDiffSession] = []
    weak var deletionProtection: EVDiffFileProtection?

    let configuration: EVConfigurationStore
    public private(set) var configurationWarning: String?
    private var codeObservers: [NSObjectProtocol] = []
    private(set) var backgroundWork: EVBackgroundWork?
    private var isPublishingSyntaxChange = false
    private let syntaxDiagnosticSource = UUID().uuidString

    public init(configuration: EVConfigurationStore? = nil) {
        let configuration = configuration ?? .shared
        self.configuration = configuration
        do {
            try createCore()
        } catch {
            configurationWarning = "Unable to create the initial editor. \(error.localizedDescription)"
        }
        observeConfiguration()
    }

    /// Unlike a staged replacement, a newly opened buffer owns its observers
    /// and publishes diagnostics from the start.
    convenience init(opening source: Data, typeName: String, filename: String,
                     allowAutomaticCode: Bool, configuration: EVConfigurationStore) throws {
        try self.init(preparing: source, typeName: typeName, filename: filename,
                      allowAutomaticCode: allowAutomaticCode, recoveryInterpretation: nil,
                      reloading: 0, configuration: configuration)
        observeConfiguration()
        refreshSyntaxDiagnostics()
    }

    private func observeConfiguration() {
        codeObservers.append(NotificationCenter.default.addObserver(forName: .viemGlobalCodeStyleDidChange, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                if self.sourceFormat == .code, self.configurationWarning != self.configuration.lastError {
                    self.configurationWarning = self.configuration.lastError
                    self.refreshSyntaxDiagnostics()
                }
                self.backgroundWork?.wake.request()
            }
        })
        codeObservers.append(NotificationCenter.default.addObserver(forName: .viemThemeDidChange, object: configuration, queue: .main) { [weak self] notification in
            MainActor.assumeIsolated {
                guard let self else { return }
                let names = notification.userInfo?["styleNames"] as? [String] ?? []
                self.applyThemeStyles(changedNames: names)
            }
        })
    }

    /// Style specimens use the document/layout pipeline without loading startup
    /// commands or mutating the application-wide syntax-style authority.
    init(stylePreviewMarkdown: String) throws {
        configuration = .shared
        isStylePreview = true
        source = Data(stylePreviewMarkdown.utf8)
        typeName = "net.daringfireball.markdown"
        try createCore(publishDiagnostics: false)
    }

    /// An isolated editing target for one theme style family. It never owns a
    /// user's source file, startup commands, or global style observers.
    init(themeStyleFormat: EVSourceFormat, configuration: EVConfigurationStore) throws {
        self.configuration = configuration
        isStylePreview = true
        typeName = Self.openingType(for: themeStyleFormat)
        source = Data()
        try createCore(publishDiagnostics: false)
        do {
            let json = try configuration.themeStyleDefaults(for: themeStyleFormat)
            let result = EVCoreStyleDefaults.initialize(core: core,
                revision: currentDocumentState.document_revision, json: json,
                path: configuration.selectedThemeURL?.path ?? "Default")
            try checked(result.status, operation: "Load theme styles")
        }
    }

    private func applyThemeStyles(changedNames: [String], refreshSurfaces: Bool = true) {
        guard !isStylePreview, !isApplyingThemeStyles else { return }
        isApplyingThemeStyles = true
        defer { isApplyingThemeStyles = false }
        do {
            guard changedNames.contains(where: ["text", "markdown", "code"].contains) else { return }
            try EVCodeStyleSession.initialize(configuration: configuration)
            guard let family = themeStyleFamily else { return }
            let json = try configuration.themeStyleDefaults(for: family)
            let result = EVCoreStyleDefaults.initialize(core: core, revision: currentDocumentState.document_revision, json: json,
                path: configuration.selectedThemeURL?.path ?? "Default", replacing: true)
            try checked(result.status, operation: "Apply theme styles")
            if !result.messages.isEmpty { noteConfigurationWarning(result.messages.joined(separator: "\n")) }
            if refreshSurfaces {
                for surface in surfaces.compactMap(\.value) { surface.refreshPresentation() }
            }
            NotificationCenter.default.post(name: .viemCoreDocumentDidChange, object: self)
        } catch { noteConfigurationWarning("Could not apply theme styles; keeping available styles. \(error.localizedDescription)") }
    }

    fileprivate func noteConfigurationWarning(_ warning: String) {
        let previous = configurationWarning
        var messages: [String] = []
        for message in [configurationWarning, warning].compactMap({ $0 }).joined(separator: "\n").split(separator: "\n") {
            let bounded = String(message.prefix(1024))
            if !messages.contains(bounded) { messages.append(bounded) }
        }
        configurationWarning = messages.suffix(8).joined(separator: "\n")
        guard configurationWarning != previous else { return }
        for surface in surfaces.compactMap(\.value) { surface.showDocumentMessage(String(warning.prefix(8192))) }
    }

    /// Optional setup may retain validated defaults; an invalid core handle,
    /// reentrant owner or failed integrity boundary still aborts opening.
    private func configureOptional(_ name: String, _ operation: () throws -> Void) throws {
        do { try operation() }
        catch {
            if case EVCoreFrontendError.core(_, let status) = error,
               [UInt32(VIEM_STATUS_INVALID_HANDLE), UInt32(VIEM_STATUS_CORE_BUSY),
                UInt32(VIEM_STATUS_INTERNAL_ERROR), UInt32(VIEM_STATUS_CORE_FAILURE), UInt32(VIEM_STATUS_PANIC),
                UInt32(VIEM_STATUS_VERIFICATION_FAILED)].contains(status) {
                throw error
            }
            noteConfigurationWarning("Could not load \(name); keeping available defaults. \(error.localizedDescription)")
        }
    }

    /// A replacement has no global observers, surfaces, or persistence
    /// callbacks. Its background scheduler transfers with its configured core.
    private init(preparing source: Data, typeName: String, filename: String,
                 allowAutomaticCode: Bool, recoveryInterpretation: EVRecoverySnapshot?,
                 reloading previous: ViemCoreHandle, configuration: EVConfigurationStore) throws {
        self.configuration = configuration
        self.source = source
        self.typeName = typeName
        self.openingFilename = filename
        documentImages.setDocumentURL(filename.isEmpty ? nil : URL(fileURLWithPath: filename))
        self.allowAutomaticCode = allowAutomaticCode
        self.recoveryInterpretation = recoveryInterpretation
        try createCore(publishDiagnostics: false, reloading: previous)
    }

    deinit {
        let source = syntaxDiagnosticSource
        if !isStylePreview { Task { @MainActor in EVCodePreferences.shared.reportLoadDiagnostics([], source: source) } }
        backgroundWork?.wake.invalidate()
        for observer in codeObservers { NotificationCenter.default.removeObserver(observer) }
        if core != 0 {
            _ = viem_core_destroy(core)
        }
    }

    public func makeEditorSurface() -> any EVEditorSurface {
        makeEditorSurface(display: .default)
    }

    public func makeEditorSurface(display: EVViewDisplay) -> any EVEditorSurface {
        let surface = EVEditorSurfaceController(backend: self, display: display)
        surfaces.removeAll { $0.value == nil }
        surfaces.append(WeakSurface(surface))
        return surface
    }

    /// The document's editor surfaces that are still open.
    var liveEditorSurfaces: [EVEditorSurfaceController] { surfaces.compactMap(\.value) }

    public func updateFilename(_ filename: String) {
        guard openingFilename != filename else { return }
        openingFilename = filename
        documentImages.setDocumentURL(filename.isEmpty ? nil : URL(fileURLWithPath: filename))
        guard core != 0 else { return }
        let bytes = Array(filename.utf8)
        let status = bytes.withUnsafeBufferPointer {
            viem_core_redetect_code_language(core, $0.baseAddress, UInt64($0.count))
        }
        if status != Status.ok {
            configurationWarning = "Unable to update syntax filename (\(status))."
        }
        for session in diffSessions { session.value?.followLanguage() }
        backgroundWork?.wake.request()
    }

    public func read(source: Data, typeName: String, origin: EVSourceOrigin) throws {
        let (filename, allowAutomaticCode) = switch origin {
        case .untitled: ("", false)
        case let .file(path, automaticCode): (path, automaticCode)
        }
        try replace(source: source, typeName: typeName, filename: filename, allowAutomaticCode: allowAutomaticCode, reloading: 0)
    }

    /// Every reload, whatever asked for it, reads the buffer in its own
    /// format and carries its language choice into the replacement core.
    public func reload(source: Data, path: String) throws {
        try replace(source: source, typeName: Self.openingType(for: sourceFormat), filename: path,
                    allowAutomaticCode: false, reloading: core)
    }

    private func replace(source: Data, typeName: String, filename: String, allowAutomaticCode: Bool,
                         reloading: ViemCoreHandle) throws {
        let replacement = try EVCoreDocumentBackend(
            preparing: source, typeName: typeName, filename: filename,
            allowAutomaticCode: allowAutomaticCode, recoveryInterpretation: recoveryInterpretation,
            reloading: reloading, configuration: configuration
        )
        let liveSurfaces = surfaces.compactMap(\.value)
        let replacementSessions = try liveSurfaces.map {
            try $0.prepareReplacementSession(for: replacement)
        }
        // Parsing, configuration, and every replacement view must succeed
        // before the old source, history, or sessions can be discarded. A
        // failed close likewise leaves the original sessions attached.
        if core != 0 {
            let status = viem_core_destroy(core)
            guard status == Status.ok else {
                throw EVCoreFrontendError.core(operation: "Close document", status: status)
            }
        }
        backgroundWork?.cancel()
        for surface in liveSurfaces {
            surface.detachFromCore()
        }
        deletionProtection = nil
        core = replacement.core
        replacement.core = 0
        // The registration belongs to this core, not its temporary backend.
        // Keep its retained context and queued wakeups, rebinding only the weak
        // frontend owner after every fallible replacement step has succeeded.
        backgroundWork = replacement.backgroundWork
        replacement.backgroundWork = nil
        backgroundWork?.service = backgroundWorkService(for: core)
        documentImages = replacement.documentImages
        openingFilename = replacement.openingFilename
        self.allowAutomaticCode = replacement.allowAutomaticCode
        self.typeName = replacement.typeName
        configurationWarning = replacement.configurationWarning
        installDocumentState(replacement.currentDocumentState)
        for (surface, session) in zip(liveSurfaces, replacementSessions) {
            surface.installPreparedSession(session)
        }
        refreshSyntaxDiagnostics()
    }

    public func recoverySnapshot() throws -> EVRecoverySnapshot {
        let state = try documentState()
        return EVRecoverySnapshot(source: try copySourceBytes(expectedRevision: state.document_revision),
                                  format: Self.sourceFormat(from: state), encoding: state.encoding, fileFormat: state.file_format,
                                  documentID: state.document_id, documentRevision: state.document_revision)
    }

    public func restoreRecovery(_ snapshot: EVRecoverySnapshot) throws {
        recoveryInterpretation = snapshot
        defer { recoveryInterpretation = nil }
        // The snapshot's format is explicit; the current name keeps its language.
        try read(source: snapshot.source, typeName: Self.openingType(for: snapshot.format),
                 origin: openingFilename.isEmpty ? .untitled : .file(path: openingFilename, automaticCode: false))
        let state = try documentState()
        try checked(viem_core_mark_recovered(core, state.document_id, state.document_revision), operation: "Restore unsaved recovery state")
        _ = try documentState()
        for surface in surfaces.compactMap(\.value) { surface.refreshPresentation() }
    }

    public func setReadOnly(_ readOnly: Bool) throws {
        let state = try documentState()
        try checked(viem_core_set_read_only(core, state.document_id, state.document_revision, readOnly ? 1 : 0), operation: "Set read-only policy")
        _ = try documentState()
        for surface in surfaces.compactMap(\.value) { surface.refreshPresentation() }
    }

    public func serializedSource(typeName: String) throws -> Data {
        let state = try documentState()
        try validateSerializationType(typeName, currentFormat: Self.sourceFormat(from: state))
        return try copySourceBytes(expectedRevision: state.document_revision)
    }

    public func nativeSaveSnapshot(typeName: String) throws -> EVDocumentSaveSnapshot {
        let state = try documentState()
        try validateSerializationType(typeName, currentFormat: Self.sourceFormat(from: state))
        return EVDocumentSaveSnapshot(
            data: try copySourceBytes(expectedRevision: state.document_revision),
            documentID: state.document_id,
            documentRevision: state.document_revision
        )
    }

    public func nativeSaveSnapshot(typeName: String, sourceByteRange: Range<UInt64>) throws -> EVDocumentSaveSnapshot {
        let state = try documentState()
        try validateSerializationType(typeName, currentFormat: Self.sourceFormat(from: state))
        var count: UInt64 = 0
        var complete: UInt32 = 0
        let status = viem_core_copy_source_range_bytes(core, state.document_id, state.document_revision,
            sourceByteRange.lowerBound, sourceByteRange.upperBound, nil, 0, &count, &complete)
        if status == VIEM_STATUS_POLICY_REQUIRED { throw EVDocumentHostError.preparedWriteUnavailable }
        guard status == VIEM_STATUS_OK || status == VIEM_STATUS_BUFFER_TOO_SMALL, count <= UInt64(Int.max) else {
            throw EVCoreFrontendError.core(operation: "Prepare ranged source write", status: status)
        }
        var data = Data(count: Int(count))
        let copied = data.withUnsafeMutableBytes { buffer in
            viem_core_copy_source_range_bytes(core, state.document_id, state.document_revision,
                sourceByteRange.lowerBound, sourceByteRange.upperBound, buffer.bindMemory(to: UInt8.self).baseAddress, count, &count, &complete)
        }
        try checked(copied, operation: "Copy ranged source write")
        return EVDocumentSaveSnapshot(data: data, documentID: state.document_id, documentRevision: state.document_revision, isCompleteSource: complete != 0)
    }

    public func acknowledgeNativeSave(_ snapshot: EVDocumentSaveSnapshot) throws {
        guard snapshot.isCompleteSource else { throw EVDocumentHostError.preparedWriteUnavailable }
        var request = ViemMarkSaved()
        request.document_id = snapshot.documentID
        request.document_revision = snapshot.documentRevision
        try checked(viem_core_mark_saved(core, &request), operation: "Acknowledge saved document")
        _ = try documentState()
        surfaces.removeAll { $0.value == nil }
        for surface in surfaces.compactMap(\.value) {
            surface.refreshPresentation()
        }
    }

    func formattedText() throws -> String {
        let snapshot = try formattedSnapshot()
        return try formattedText(
            in: 0 ..< snapshot.info.utf8_length,
            snapshot: snapshot
        )
    }

    func formattedSnapshot() throws -> EVFormattedSnapshot {
        formattedAccessCounters.snapshotInfoCalls &+= 1
        var info = ViemFormattedSnapshotInfo()
        try checked(
            viem_core_formatted_snapshot_info(core, &info),
            operation: "Read formatted snapshot"
        )
        guard info.utf8_length <= UInt64(Int.max),
              info.utf16_length <= UInt64(Int.max),
              info.hard_line_count <= UInt64(Int.max)
        else {
            throw EVCoreFrontendError.core(
                operation: "Read formatted snapshot",
                status: Status.lengthOverflow
            )
        }
        return EVFormattedSnapshot(info: info)
    }

    func formattedText(
        in utf8Range: Range<UInt64>,
        snapshot: EVFormattedSnapshot
    ) throws -> String {
        let bytes = try formattedBytes(in: utf8Range, snapshot: snapshot)
        guard let text = String(bytes: bytes, encoding: .utf8) else {
            throw EVCoreFrontendError.invalidUTF8
        }
        return text
    }

    func formattedSlice(
        in utf8Range: Range<UInt64>,
        snapshot: EVFormattedSnapshot
    ) throws -> EVFormattedTextSlice {
        EVFormattedTextSlice(
            identity: snapshot.info.identity,
            utf8Range: utf8Range,
            bytes: try formattedBytes(in: utf8Range, snapshot: snapshot)
        )
    }

    func mapFormattedUTF8ToUTF16(
        _ offsets: [UInt64],
        snapshot: EVFormattedSnapshot
    ) throws -> [UInt64] {
        try mapFormattedOffsets(
            offsets,
            snapshot: snapshot,
            operation: "Map formatted UTF-8 to UTF-16",
            direction: .utf8ToUTF16
        )
    }

    func mapFormattedUTF16ToUTF8(
        _ offsets: [UInt64],
        snapshot: EVFormattedSnapshot
    ) throws -> [UInt64] {
        try mapFormattedOffsets(
            offsets,
            snapshot: snapshot,
            operation: "Map formatted UTF-16 to UTF-8",
            direction: .utf16ToUTF8
        )
    }

    func formattedPointInfo(
        atUTF8Offset offset: UInt64,
        snapshot: EVFormattedSnapshot
    ) throws -> ViemFormattedPointInfo {
        formattedAccessCounters.pointInfoCalls &+= 1
        var identity = snapshot.info.identity
        var info = ViemFormattedPointInfo()
        try checked(
            viem_core_formatted_point_info(core, &identity, offset, &info),
            operation: "Read formatted point"
        )
        guard info.identity.isSameSnapshot(as: snapshot.info.identity),
              info.utf8_offset == offset
        else {
            throw EVCoreFrontendError.core(
                operation: "Read formatted point",
                status: UInt32(VIEM_STATUS_STALE_REVISION)
            )
        }
        return info
    }

    func resetFormattedAccessCounters() {
        formattedAccessCounters = EVFormattedAccessCounters()
    }

    func revision() throws -> UInt64 {
        var value: UInt64 = 0
        try checked(viem_core_revision(core, &value), operation: "Read revision")
        return value
    }

    @discardableResult
    func documentState() throws -> ViemDocumentState {
        var state = ViemDocumentState()
        try checked(viem_core_document_state(core, &state), operation: "Read document state")
        installDocumentState(state)
        return state
    }

    var encodingLabel: String {
        switch currentDocumentState.encoding {
        case UInt32(VIEM_ENCODING_LATIN1): "Latin-1"
        case UInt32(VIEM_ENCODING_UTF16_LE): "UTF-16 LE"
        case UInt32(VIEM_ENCODING_UTF16_BE): "UTF-16 BE"
        default: "UTF-8"
        }
    }

    var lineEndingLabel: String {
        switch currentDocumentState.file_format {
        case UInt32(VIEM_FILE_FORMAT_DOS): "CRLF"
        case UInt32(VIEM_FILE_FORMAT_MAC): "CR"
        default: "LF"
        }
    }

    func noteSourceChange(originatingViewID: ViemViewId) {
        pendingSourceChangeOrigins.append(originatingViewID)
        guard !isRefreshingSurfaces else { return }

        isRefreshingSurfaces = true
        defer { isRefreshingSurfaces = false }
        while !pendingSourceChangeOrigins.isEmpty {
            let origins = Set(pendingSourceChangeOrigins)
            let changeCount = pendingSourceChangeOrigins.count
            pendingSourceChangeOrigins.removeAll(keepingCapacity: true)
            for _ in 0..<changeCount {
                sourceDidChange?()
            }
            // NSDocument first observes that a source transaction happened;
            // the exact core dirty bit then wins. This order matters when an
            // undo returns to the saved revision and must clear AppKit's
            // provisional change count again.
            _ = try? documentState()
            // Diff presentation must match this revision before views redraw.
            diffSessions.removeAll { $0.value == nil }
            for session in diffSessions.compactMap(\.value) { session.sync(afterLiveEdit: true) }
            surfaces.removeAll { $0.value == nil }
            for surface in surfaces.compactMap(\.value) {
                surface.sharedDocumentDidChange(originatingViewIDs: origins)
            }
            NotificationCenter.default.post(name: .viemCoreDocumentDidChange, object: self)
        }
    }

    /// Buffer presentation options and shared search state can change another
    /// pane without a source edit or a cursor move in the invoking pane.
    func notePresentationChange(originatingViewID: ViemViewId) {
        // Choosing Text or Code, or what a view shows, is not a source change
        // but can change the buffer's format and the file type it saves as.
        _ = try? documentState()
        guard !isRefreshingLayoutSurfaces else { return }
        isRefreshingLayoutSurfaces = true
        defer { isRefreshingLayoutSurfaces = false }
        for session in diffSessions { session.value?.followLanguage() }
        for surface in surfaces.compactMap(\.value) {
            guard let session = surface.session, session.viewID != originatingViewID else { continue }
            var info = ViemLayoutSnapshotInfo()
            let status = viem_core_view_layout_snapshot_info(core, session.viewID, &info)
            if status == UInt32(VIEM_STATUS_LAYOUT_UNAVAILABLE)
                || (status == UInt32(VIEM_STATUS_OK)
                    && info.identity.layout_revision != surface.layoutSnapshot?.info.identity.layout_revision)
                || (try? session.searchWorkPending()) == true {
                surface.refreshPresentation()
            }
        }
    }

    /// `previous` is the core a reload replaces, which supplies the language
    /// choice and whether detected Text may become Code.
    private func createCore(publishDiagnostics: Bool = true, reloading previous: ViemCoreHandle = 0) throws {
        EVStartupPerformance.mark("core.begin.\(typeName)")
        configurationWarning = configuration.lastError
        if !isStylePreview {
            do { try EVCodeStyleSession.initialize(configuration: configuration) }
            catch { configurationWarning = error.localizedDescription }
        }
        EVStartupPerformance.mark("core.codeStyles.ready")
        var options = ViemDocumentOptions()
        // Opening policy belongs to the portable encoding projection. The
        // frontend identifies the format container but never decodes or scans
        // authoritative source bytes itself.
        options.encoding = recoveryInterpretation?.encoding ?? UInt32(VIEM_ENCODING_DETECT)
        options.format = Self.formatOption(typeName: recoveryInterpretation.map { Self.openingType(for: $0.format) } ?? typeName)
        options.file_format = recoveryInterpretation?.fileFormat ?? UInt32(VIEM_FILE_FORMAT_DETECT)
        var handle: ViemCoreHandle = 0
        var revision: UInt64 = 0
        let status = source.withUnsafeBytes { raw in
            viem_core_create(
                raw.bindMemory(to: UInt8.self).baseAddress,
                UInt64(raw.count),
                &options,
                &handle,
                &revision
            )
        }
        EVStartupPerformance.mark("core.document.created")
        try checked(status, operation: "Open document")
        core = handle
        let work = EVBackgroundWork(service: backgroundWorkService(for: handle))
        var callbacks = work.wake.callbacks
        try checked(viem_core_set_background_wake(handle, &callbacks), operation: "Observe background work")
        backgroundWork = work
        work.wake.request()
        source.removeAll(keepingCapacity: false)
        if isStylePreview {
            _ = try documentState()
            return
        }
        configureSyntax()
        EVStartupPerformance.mark("core.syntax.configured")
        try configureOptional("text width") {
            try checked(viem_core_set_text_width_default(core, configuration.textWidth), operation: "Load text width")
        }
        try configureOptional("whitespace settings") {
            try configureWhitespace(indentation: configuration.indentation, presentation: configuration.whitespacePresentation)
        }
        try configureOptional("Code filename associations") {
            let associations = try configuration.codeFilenameAssociationsJSON()
            try checked(associations.withUnsafeBytes {
                viem_core_set_code_filename_associations_json(core, $0.bindMemory(to: UInt8.self).baseAddress, UInt64($0.count))
            }, operation: "Load Code filename associations")
        }
        try configureOptional("language detection") {
            let filename = Array(openingFilename.utf8)
            try checked(filename.withUnsafeBufferPointer {
                previous == 0
                    ? viem_core_initialize_code_detection(core, $0.baseAddress, UInt64($0.count), allowAutomaticCode ? 1 : 0)
                    : viem_core_initialize_reloaded_code_detection(core, $0.baseAddress, UInt64($0.count), previous)
            }, operation: "Detect code language")
        }
        // Publish the initial format once. Otherwise automatic detection
        // looks like a later Text-to-Code switch and reloads the theme.
        _ = try documentState()
        let defaultStyleFile = configuration.selectedThemeURL ?? configuration.themesDirectory.appendingPathComponent("Default")
        do {
            if let family = themeStyleFamily {
                let defaults = try configuration.themeStyleDefaults(for: family)
                let result = EVCoreStyleDefaults.initialize(core: core,
                    revision: currentDocumentState.document_revision, json: defaults, path: defaultStyleFile.path)
                var warnings = result.messages
                if result.status != Status.ok {
                    let reason = warnings.isEmpty ? " Core status \(result.status)." : ""
                    warnings.append("\(defaultStyleFile.path): Could not load saved styles. Using built-in defaults.\(reason)")
                }
                if !warnings.isEmpty {
                    configurationWarning = ([configurationWarning].compactMap { $0 } + warnings).joined(separator: "\n")
                }
            }
        } catch {
            let warning = "Could not load saved styles from \(defaultStyleFile.path). Using built-in defaults. \(error.localizedDescription)"
            configurationWarning = ([configurationWarning].compactMap { $0 } + [warning]).joined(separator: "\n")
        }
        EVStartupPerformance.mark("core.styles.loaded")
        try configureOptional("selection settings") { try EVSelectionPreferences.seed(self) }
        let startupDiagnostics = EVCoreStartup.initialize(core: core, file: configuration.startupFile, themeNames: configuration.availableThemeNames)
        try configureOptional("selection settings") { try EVSelectionPreferences.attach(self) }
        if !startupDiagnostics.isEmpty {
            configurationWarning = ([configurationWarning].compactMap { $0 } + startupDiagnostics).joined(separator: "\n")
        }
        if publishDiagnostics { refreshSyntaxDiagnostics() }
        EVStartupPerformance.mark("core.ready")
    }

    private static func openingType(for format: EVSourceFormat) -> String {
        format == .code ? EVDocument.codeType : EVDocument.typeName(for: format)
    }

    private func configureSyntax() {
        guard core != 0 else { return }
        let bytes = Array(configuration.bundledVimSyntaxDirectory.utf8)
        let status = bytes.withUnsafeBufferPointer {
            viem_core_configure_syntax(core, $0.baseAddress, UInt64($0.count))
        }
        if status != Status.ok { configurationWarning = "Unable to configure syntax highlighting (\(status))." }
    }

    private func backgroundWorkService(for handle: ViemCoreHandle) -> EVBackgroundWork.Service {
        { [weak self] in
            guard let self, self.core == handle, handle != 0 else { return nil }
            var status = ViemBackgroundWorkStatus()
            guard viem_core_service_background_work(handle, &status) == Status.ok else { return nil }
            if status.changed != 0 { self.publishSyntaxChange() }
            if status.diagnostics_changed != 0, !self.isStylePreview { self.refreshSyntaxDiagnostics() }
            return status
        }
    }

    /// Synchronously service already-ready work; ordinary publication arrives
    /// through the core's coalesced wake callback.
    func serviceBackgroundWork() {
        backgroundWork?.serviceNow()
    }

    /// Give newly visible Code one bounded opportunity to acquire its colors
    /// before exporting a frame. The shared core owns the deadline and request
    /// identity, and decides from the view whether it shows highlighted text
    /// (a diff shows a Text buffer as Code); secondary panes and
    /// completion-driven publication never wait again.
    func waitForSyntax(viewID: ViemViewId) throws -> Bool {
        guard core != 0, !isPublishingSyntaxChange else { return false }
        var changed: UInt8 = 0
        EVStartupPerformance.mark("syntax.wait.begin")
        try checked(viem_core_view_wait_for_syntax(core, viewID, &changed), operation: "Prepare syntax paint")
        EVStartupPerformance.mark("syntax.wait.end")
        if changed != 0 { publishSyntaxChange(excluding: viewID) }
        return changed != 0
    }

    private func publishSyntaxChange(excluding viewID: ViemViewId? = nil) {
        isPublishingSyntaxChange = true
        defer { isPublishingSyntaxChange = false }
        // Presentation generations may change; no source transaction or document undo occurs.
        for surface in surfaces.compactMap(\.value) where surface.session?.viewID != viewID {
            surface.refreshPresentation()
        }
        NotificationCenter.default.post(name: .viemCoreSyntaxDidChange, object: self)
    }

    private func refreshSyntaxDiagnostics() {
        guard core != 0 else { return }
        var diagnostics = configurationWarning.map { [$0] } ?? []
        if sourceFormat == .code {
            var required: UInt64 = 0
            let queried = viem_core_copy_syntax_diagnostics(core, nil, 0, &required)
            if (queried == Status.ok || queried == Status.bufferTooSmall), required <= 256 * 1024, required > 0 {
                var bytes = [UInt8](repeating: 0, count: Int(required))
                let copied = bytes.withUnsafeMutableBufferPointer {
                    viem_core_copy_syntax_diagnostics(core, $0.baseAddress, UInt64($0.count), &required)
                }
                if copied == Status.ok { diagnostics += String(decoding: bytes, as: UTF8.self).split(separator: "\n").map(String.init) }
            }
        }
        EVCodePreferences.shared.reportLoadDiagnostics(diagnostics, source: syntaxDiagnosticSource)
    }

    func exportStyleDefaults() throws -> Data {
        let state = try documentState()
        var required: UInt64 = 0
        let first = viem_core_export_style_defaults(core, state.document_revision, nil, 0, &required)
        guard first == Status.ok || first == Status.bufferTooSmall, required <= UInt64(Int.max) else {
            throw EVCoreFrontendError.core(operation: "Read theme styles", status: first)
        }
        var data = Data(count: Int(required))
        let copied = data.withUnsafeMutableBytes { raw in
            viem_core_export_style_defaults(core, state.document_revision,
                raw.bindMemory(to: UInt8.self).baseAddress, UInt64(raw.count), &required)
        }
        try checked(copied, operation: "Read theme styles")
        return data
    }

    private func copySourceBytes(expectedRevision: UInt64) throws -> Data {
        var required: UInt64 = 0
        let query = viem_core_copy_source_bytes(core, expectedRevision, nil, 0, &required)
        guard query == Status.ok || query == Status.bufferTooSmall else {
            throw EVCoreFrontendError.core(operation: "Measure document bytes", status: query)
        }
        guard required <= UInt64(Int.max) else {
            throw EVCoreFrontendError.core(operation: "Measure document bytes", status: Status.lengthOverflow)
        }
        if required == 0 { return Data() }
        var data = Data(count: Int(required))
        var secondRequired: UInt64 = 0
        let copied = data.withUnsafeMutableBytes { raw in
            let output = raw.bindMemory(to: UInt8.self).baseAddress
            return viem_core_copy_source_bytes(core, expectedRevision, output, required, &secondRequired)
        }
        try checked(copied, operation: "Copy document bytes")
        guard secondRequired == required else {
            throw EVCoreFrontendError.core(
                operation: "Copy document bytes",
                status: UInt32(VIEM_STATUS_CORE_FAILURE)
            )
        }
        return data
    }

    private func formattedBytes(
        in utf8Range: Range<UInt64>,
        snapshot: EVFormattedSnapshot
    ) throws -> [UInt8] {
        guard utf8Range.lowerBound <= utf8Range.upperBound,
              utf8Range.upperBound <= snapshot.info.utf8_length
        else {
            throw EVCoreFrontendError.core(
                operation: "Read formatted range",
                status: UInt32(VIEM_STATUS_INVALID_RANGE)
            )
        }

        let requested = utf8Range.upperBound - utf8Range.lowerBound
        formattedAccessCounters.rangeReadCalls &+= 1
        formattedAccessCounters.requestedUTF8Bytes &+= requested
        formattedAccessCounters.maximumRangeReadBytes = max(
            formattedAccessCounters.maximumRangeReadBytes,
            requested
        )
        if snapshot.info.utf8_length > 0,
           utf8Range.lowerBound == 0,
           utf8Range.upperBound == snapshot.info.utf8_length
        {
            formattedAccessCounters.fullRangeReadCalls &+= 1
        }

        var request = ViemFormattedUtf8Range()
        request.identity = snapshot.info.identity
        request.utf8_start = utf8Range.lowerBound
        request.utf8_end = utf8Range.upperBound
        var required: UInt64 = 0
        let query = viem_core_copy_formatted_utf8_range(core, &request, nil, 0, &required)
        guard query == Status.ok || query == Status.bufferTooSmall else {
            throw EVCoreFrontendError.core(operation: "Measure formatted range", status: query)
        }
        guard required == requested, required <= UInt64(Int.max) else {
            throw EVCoreFrontendError.core(
                operation: "Measure formatted range",
                status: Status.lengthOverflow
            )
        }
        if required == 0 { return [] }

        var bytes = Array(repeating: UInt8(0), count: Int(required))
        var copiedRequired: UInt64 = 0
        let copied = bytes.withUnsafeMutableBufferPointer { buffer in
            viem_core_copy_formatted_utf8_range(
                core,
                &request,
                buffer.baseAddress,
                UInt64(buffer.count),
                &copiedRequired
            )
        }
        try checked(copied, operation: "Copy formatted range")
        guard copiedRequired == required else {
            throw EVCoreFrontendError.core(
                operation: "Copy formatted range",
                status: UInt32(VIEM_STATUS_CORE_FAILURE)
            )
        }
        return bytes
    }

    private func mapFormattedOffsets(
        _ offsets: [UInt64],
        snapshot: EVFormattedSnapshot,
        operation: String,
        direction: FormattedOffsetMapDirection
    ) throws -> [UInt64] {
        guard !offsets.isEmpty else { return [] }
        switch direction {
        case .utf8ToUTF16:
            formattedAccessCounters.utf8ToUTF16BatchCalls &+= 1
        case .utf16ToUTF8:
            formattedAccessCounters.utf16ToUTF8BatchCalls &+= 1
        }
        var identity = snapshot.info.identity
        var output = Array(repeating: UInt64(0), count: offsets.count)
        var required: UInt64 = 0
        let status = offsets.withUnsafeBufferPointer { inputBuffer in
            output.withUnsafeMutableBufferPointer { outputBuffer in
                switch direction {
                case .utf8ToUTF16:
                    viem_core_map_formatted_utf8_to_utf16(
                        core,
                        &identity,
                        inputBuffer.baseAddress,
                        UInt64(inputBuffer.count),
                        outputBuffer.baseAddress,
                        UInt64(outputBuffer.count),
                        &required
                    )
                case .utf16ToUTF8:
                    viem_core_map_formatted_utf16_to_utf8(
                        core,
                        &identity,
                        inputBuffer.baseAddress,
                        UInt64(inputBuffer.count),
                        outputBuffer.baseAddress,
                        UInt64(outputBuffer.count),
                        &required
                    )
                }
            }
        }
        try checked(status, operation: operation)
        guard required == UInt64(offsets.count) else {
            throw EVCoreFrontendError.core(
                operation: operation,
                status: UInt32(VIEM_STATUS_CORE_FAILURE)
            )
        }
        return output
    }

    /// Remember the Preview toggle's explicit choice for views and documents
    /// opened later. Only the toggle writes it: never a diff view, a split,
    /// a reload or a language choice.
    func rememberMarkdownPreview(_ enabled: Bool) {
        guard !isStylePreview else { return }
        do { try configuration.setMarkdownFormattedView(enabled) }
        catch {
            let warning = "Could not remember Markdown view. \(error.localizedDescription)"
            configurationWarning = warning
            for surface in surfaces.compactMap(\.value) { surface.showDocumentMessage(warning) }
        }
    }

    /// The effective Code language is Markdown, explicitly or by detection.
    public var codeLanguageIsMarkdown: Bool {
        guard core != 0, let mode: EVDocumentModeState = try? EVDocumentModeJSON.read({
            viem_core_copy_document_mode_json(core, $0, $1, $2)
        }) else { return false }
        return (mode.language ?? mode.detectedLanguage) == "markdown"
    }

    private func installDocumentState(_ state: ViemDocumentState) {
        let oldPersistence = Self.persistenceState(from: currentDocumentState)
        let previousFamily = themeStyleFamily
        let nextFamily = Self.themeStyleFamily(from: state)
        let changedFamily = currentDocumentState.document_id == state.document_id && previousFamily != nextFamily
        currentDocumentState = state
        // A source change refreshes every surface right after installing state.
        if changedFamily {
            applyThemeStyles(changedNames: [(nextFamily ?? .code).defaultStyleName], refreshSurfaces: !isRefreshingSurfaces)
        }
        let newPersistence = Self.persistenceState(from: state)
        if oldPersistence != newPersistence {
            persistenceStateDidChange?(newPersistence)
        }
    }

    private static func persistenceState(from state: ViemDocumentState) -> EVDocumentPersistenceState {
        EVDocumentPersistenceState(
            isDirty: state.flags & UInt32(VIEM_DOCUMENT_STATE_IS_DIRTY) != 0,
            isReadOnly: state.flags & UInt32(VIEM_DOCUMENT_STATE_READ_ONLY) != 0,
            isRecovered: state.flags & UInt32(VIEM_DOCUMENT_STATE_RECOVERED) != 0,
            documentID: state.document_id,
            documentRevision: state.document_revision,
            sourceByteCount: state.source_byte_count
        )
    }

    private func validateSerializationType(
        _ typeName: String,
        currentFormat: EVSourceFormat
    ) throws {
        guard let requestedFormat = EVDocument.sourceFormat(forTypeName: typeName) else {
            throw EVDocumentSerializationError.unsupportedWritableType(typeName)
        }
        guard requestedFormat.hasSameSerialization(as: currentFormat) else {
            throw EVDocumentSerializationError.unsupportedSerializationFormat(
                current: currentFormat,
                requested: requestedFormat
            )
        }
    }

    private static func sourceFormat(from state: ViemDocumentState) -> EVSourceFormat {
        switch state.format {
        case UInt32(VIEM_FORMAT_MARKDOWN): .markdown
        case UInt32(VIEM_FORMAT_CODE): .code
        default: .plainText
        }
    }

    private static func formatOption(typeName: String) -> UInt32 {
        switch EVDocument.sourceFormat(forTypeName: typeName) {
        case .markdown:
            UInt32(VIEM_FORMAT_MARKDOWN)
        case .code:
            UInt32(VIEM_FORMAT_CODE)
        case .plainText, nil:
            UInt32(VIEM_FORMAT_PLAIN_TEXT)
        }
    }
}

@MainActor
final class EVCoreViewSession {
    lazy var backgroundLayout = EVBackgroundLayout(session: self, purpose: .viewport)
    lazy var tableWidthRefinement = EVBackgroundLayout(session: self, purpose: .tableWidths)
    private(set) unowned var document: EVCoreDocumentBackend
    let provider: CoreTextMeasurementProvider
    private nonisolated let coreHandle: ViemCoreHandle
    private(set) var viewID: ViemViewId = 0
    private(set) var lastOutcome = ViemCoreOutcome()
    private(set) var characterContextGeneration: UInt64 = 0
    private var viewportSize = CGSize(width: 1, height: 1)
    private(set) var hasActiveComposition = false
    weak var commandTurnHost: (any EVCommandTurnHost)?
    var hostEffectAccessCounters = EVHostEffectAccessCounters()
    var presentationExportCounters = EVPresentationExportCounters()
    private var cachedLayoutExport: EVLayoutExport?
    var cachedLayoutPaintExport: EVLayoutPaintExport?
    var cachedWhitespaceExport: EVWhitespaceExportCache?

    /// One bounded entry per export; correctness never depends on retention.
    func clearPresentationExportCache() {
        cachedLayoutExport = nil
        cachedLayoutPaintExport = nil
        cachedWhitespaceExport = nil
    }
    var compositionStateDidChange: ((Bool) -> Void)?
    private var mappingTimer: Timer?

    init(document: EVCoreDocumentBackend, width: CGFloat, height: CGFloat,
         margins: EVViewMargins = EVViewMargins(top: 0, left: 0, bottom: 0, right: 0),
         display: EVViewDisplay = .default) throws {
        self.document = document
        coreHandle = document.core
        provider = CoreTextMeasurementProvider(documentImages: document.documentImages)
        EVStartupPerformance.mark("surface.provider.created")
        try attach(width: width, height: height, margins: margins, display: display)
        EVStartupPerformance.mark("surface.view.attached")
    }

    /// The staged core keeps its identity when ownership transfers from the
    /// temporary preparation backend to the live document backend.
    func adoptDocument(_ document: EVCoreDocumentBackend) {
        precondition(document.core == coreHandle)
        self.document = document
    }

    deinit {
        mappingTimer?.invalidate()
        if viewID != 0 {
            _ = viem_core_view_remove(coreHandle, viewID)
        }
        provider.retireResources()
    }

    func detach() {
        backgroundLayout.cancel()
        tableWidthRefinement.cancel()
        clearPresentationExportCache()
        mappingTimer?.invalidate()
        mappingTimer = nil
        if viewID != 0 {
            _ = viem_core_view_remove(coreHandle, viewID)
            viewID = 0
        }
        publishCompositionState(false)
        provider.retireResources()
    }

    func attach(width: CGFloat, height: CGFloat, margins: EVViewMargins, display: EVViewDisplay = .default) throws {
        guard viewID == 0 else { return }
        var options = ViemViewOptions()
        options.display = display.rawValue
        options.execution_context = UInt32(VIEM_LAYOUT_EXECUTION_FRONTEND_MAIN)
        options.width = Float(max(width, 1))
        options.height = Float(max(height, 1))
        options.padding_top = Float(margins.top)
        options.padding_left = Float(margins.left)
        options.padding_bottom = Float(margins.bottom)
        options.padding_right = Float(margins.right)
        var table = provider.makeProviderTable()
        var newView: ViemViewId = 0
        var outcome = ViemCoreOutcome()
        try checked(
            viem_core_view_add(document.core, &options, &table, &newView, &outcome),
            operation: "Attach editor view"
        )
        viewID = newView
        viewportSize = CGSize(width: max(width, 1), height: max(height, 1))
        lastOutcome = outcome
    }

    /// The document state as this view shows it: its projection's revision
    /// and format. Also refreshes the buffer-wide state the backend keeps.
    /// Document-level reads that follow answer for this view.
    func viewDocumentState() throws -> ViemDocumentState {
        _ = try document.documentState()
        var state = ViemDocumentState()
        try checked(viem_core_view_document_state(document.core, viewID, &state), operation: "Read view document state")
        return state
    }

    /// What this view shows of its buffer.
    func display() throws -> EVViewDisplay {
        var value: UInt32 = 0
        try checked(viem_core_view_display(document.core, viewID, &value), operation: "Read view display")
        return EVViewDisplay(rawValue: value) ?? .source
    }

    /// Show Preview, the source or a diff's Code in this view only. Not an
    /// edit: no source, history or other view changes.
    @discardableResult
    func setDisplay(_ display: EVViewDisplay) throws -> ViemCoreOutcome {
        try performCoreOperation("Change view display") { outcome in
            viem_core_view_set_display(document.core, viewID, display.rawValue, outcome)
        }
    }

    /// The document mode as this view shows the buffer.
    func documentModeState() -> EVDocumentModeState? {
        try? EVDocumentModeJSON.read { viem_core_view_copy_document_mode_json(document.core, viewID, $0, $1, $2) }
    }

    func refreshState() throws -> ViemCoreOutcome {
        var outcome = ViemCoreOutcome()
        try checked(viem_core_view_state(document.core, viewID, &outcome), operation: "Read view state")
        lastOutcome = outcome
        return outcome
    }

    @discardableResult
    func readFile(_ bytes: Data, after: UInt64, source: Bool, expected: EVDocumentPersistenceState) throws -> ViemCoreOutcome {
        var outcome = ViemCoreOutcome()
        try bytes.withUnsafeBytes { raw in
            try checked(viem_core_view_read_file(document.core, viewID, expected.documentID,
                expected.documentRevision, source ? 1 : 0, after, raw.bindMemory(to: UInt8.self).baseAddress,
                UInt64(raw.count), &outcome), operation: "Read file into buffer")
        }
        finish(outcome, composition: .cancelIfChanged)
        guard outcome.command_status == UInt32(VIEM_COMMAND_STATUS_NONE)
            || outcome.command_status == UInt32(VIEM_COMMAND_STATUS_COMPLETE) else {
            throw EVCoreFrontendError.command(operation: "Read file into buffer", status: outcome.command_status)
        }
        return outcome
    }

    /// Run one command line as if typed after `:` (Vim script).
    @discardableResult
    func executeCommandLine(_ text: String) throws -> ViemCoreOutcome {
        let data = Data(text.utf8)
        return try performHostEffectTurn("Execute command line") { outcome, effects in
            withCommandTurnContext { context in
                data.withUnsafeBytes { raw in
                    viem_core_view_execute_command_line(document.core, viewID,
                        raw.bindMemory(to: UInt8.self).baseAddress, UInt64(raw.count), context, outcome, effects)
                }
            }
        }
    }

    /// Fire a native lifecycle event through the same effect pipeline as input.
    @discardableResult
    func fireAutocmd(_ event: String, matched: String = "") throws -> ViemCoreOutcome {
        let eventData = Data(event.utf8), matchedData = Data(matched.utf8)
        return try performHostEffectTurn("Run \(event) autocommands") { outcome, effects in
            withCommandTurnContext { context in
                eventData.withUnsafeBytes { eventBytes in
                    matchedData.withUnsafeBytes { matchedBytes in
                        viem_core_view_fire_autocmd(document.core, viewID,
                            eventBytes.bindMemory(to: UInt8.self).baseAddress, UInt64(eventBytes.count),
                            matchedBytes.bindMemory(to: UInt8.self).baseAddress, UInt64(matchedBytes.count),
                            context, outcome, effects)
                    }
                }
            }
        }
    }

    @discardableResult
    func sendText(_ text: String) throws -> ViemCoreOutcome {
        let data = Data(text.utf8)
        return try performHostEffectTurn("Send text input") { outcome, effects in
            withCommandTurnContext { context in
                data.withUnsafeBytes { raw in
                    viem_core_view_send_text_with_host_context(
                        document.core,
                        viewID,
                        raw.bindMemory(to: UInt8.self).baseAddress,
                        UInt64(raw.count),
                        context,
                        outcome,
                        effects
                    )
                }
            }
        }
    }

    @discardableResult
    func sendKey(kind: UInt32, codepoint: UInt32 = 0, modifiers: UInt32 = 0) throws -> ViemCoreOutcome {
        var input = ViemKeyInput()
        input.kind = kind
        input.codepoint = codepoint
        input.modifiers = modifiers
        return try performHostEffectTurn("Send key input") { outcome, effects in
            withCommandTurnContext { context in
                viem_core_view_send_key_with_host_context(
                    document.core,
                    viewID,
                    &input,
                    context,
                    outcome,
                    effects
                )
            }
        }
    }

    /// Commands with host effects keep ownership/release and error precedence
    /// together. The caller still decides whether the turn needs host context.
    func performHostEffectTurn(
        _ operation: String,
        _ body: (UnsafeMutablePointer<ViemCoreOutcome>, UnsafeMutablePointer<ViemEffectBatchHandle>) -> UInt32
    ) throws -> ViemCoreOutcome {
        var outcome = ViemCoreOutcome()
        var effects: ViemEffectBatchHandle = 0
        let status = body(&outcome, &effects)
        try finishHostContextTurn(status: status, outcome: outcome, effectBatch: effects, operation: operation)
        return outcome
    }

    private func finishHostContextTurn(
        status: UInt32,
        outcome: ViemCoreOutcome,
        effectBatch: ViemEffectBatchHandle,
        operation: String
    ) throws {
        defer { scheduleMappingTimeout() }
        var copiedBatch: EVHostEffectBatch?
        var batchError: Error?
        if effectBatch != 0 {
            do {
                copiedBatch = try copyAndReleaseHostEffectBatch(effectBatch)
            } catch {
                batchError = error
            }
        }

        // The C status is the primary result, but an owned batch is copied and
        // released above even on a failing turn.
        try checked(status, operation: operation)
        if let batchError { throw batchError }
        finish(outcome, composition: .cancelIfChanged)
        if let copiedBatch {
            try commandTurnHost?.applyHostEffectBatch(copiedBatch)
        }
        if outcome.command_status == UInt32(VIEM_COMMAND_STATUS_READ_ONLY) {
            throw EVCoreFrontendError.command(operation: operation, status: outcome.command_status)
        }
    }

    func resumeScript(token: UInt64, success: Bool) throws {
        guard viewID != 0, coreHandle == document.core else { return }
        _ = try performHostEffectTurn("Continue Vim script") { outcome, effects in
            withCommandTurnContext { context in
                viem_core_view_resume_script(coreHandle, viewID, token, success ? 1 : 0, context, outcome, effects)
            }
        }
    }

    func takeStartupEffects() throws {
        var outcome = ViemCoreOutcome()
        var effects: ViemEffectBatchHandle = 0
        let status = viem_core_view_take_startup_effects(document.core, viewID, &outcome, &effects)
        var batch: EVHostEffectBatch?
        if effects != 0 { batch = try copyAndReleaseHostEffectBatch(effects) }
        try checked(status, operation: "Apply startup effects")
        guard var batch else { return }
        let options = document.configuration.scriptOptions
        if options.startupApplicationOptionsApplied {
            batch.exEffects.removeAll { $0.flags & UInt32(VIEM_EX_FRONTEND_STARTUP_APPLICATION) != 0 }
        } else { options.startupApplicationOptionsApplied = true }
        try commandTurnHost?.applyHostEffectBatch(batch)
    }

    func hasPendingMapping() throws -> Bool {
        var pending: UInt8 = 0
        try checked(viem_core_view_has_pending_mapping(document.core, viewID, &pending),
                    operation: "Read pending key mapping")
        return pending != 0
    }

    @discardableResult
    func flushMappingPrefix() throws -> ViemCoreOutcome {
        try performHostEffectTurn("Resolve key mapping") { outcome, effects in
            withCommandTurnContext { context in
                viem_core_view_flush_mapping_with_host_context(
                    document.core, viewID, context, outcome, effects)
            }
        }
    }

    private func scheduleMappingTimeout() {
        mappingTimer?.invalidate()
        mappingTimer = nil
        let options = document.configuration.scriptOptions
        guard options.timeout, viewID != 0, (try? hasPendingMapping()) == true else { return }
        let timer = Timer(timeInterval: max(0.001, Double(options.timeoutLength) / 1000), repeats: false) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                if let surface = self.commandTurnHost as? EVEditorSurfaceController {
                    surface.performInput { _ = try self.flushMappingPrefix() }
                } else {
                    _ = try? self.flushMappingPrefix()
                }
            }
        }
        mappingTimer = timer
        RunLoop.main.add(timer, forMode: .common)
    }

    func lineLocation() throws -> ViemViewLineLocation {
        var value = ViemViewLineLocation()
        try checked(viem_core_view_line_location(document.core, viewID, &value), operation: "Read line position")
        return value
    }

    func lineMode() throws -> EVLineMode { try lineModeState().mode }

    /// The view's line mode and whether its format fixes it (Code always uses
    /// physical source lines).
    func lineModeState() throws -> (mode: EVLineMode, isFixed: Bool) {
        var value: UInt32 = 0
        var fixed: UInt32 = 0
        try checked(viem_core_view_line_mode(document.core, viewID, &value, &fixed), operation: "Read line mode")
        return (EVLineMode(rawValue: value) ?? .visual, fixed != 0)
    }

    func defaultColumnWidth() throws -> CGFloat {
        var width: Float = 0
        try checked(viem_core_view_default_column_width(document.core, viewID, &width), operation: "Read default column width")
        return CGFloat(width)
    }

    func defaultLineHeight() throws -> CGFloat {
        var height: Float = 0
        try checked(viem_core_view_default_line_height(document.core, viewID, &height), operation: "Read default line height")
        return CGFloat(height)
    }

    func setLineMode(_ mode: EVLineMode) throws {
        _ = try performCoreOperation("Change line mode") { outcome in
            viem_core_view_set_line_mode(document.core, viewID, mode.rawValue, outcome)
        }
    }

    func setViewMargins(_ padding: EVViewMargins) throws {
        try checked(viem_core_view_set_padding(document.core, viewID, Float(padding.top), Float(padding.left), Float(padding.bottom), Float(padding.right)), operation: "Update view margins")
    }

    func setMarkdownAutodetect(_ enabled: Bool) throws {
        try checked(viem_core_view_set_markdown_autodetect(document.core, viewID, enabled ? 1 : 0), operation: "Update Markdown typing")
    }

    func setSmartHome(_ enabled: Bool) throws {
        try checked(viem_core_view_set_smart_home(document.core, viewID, enabled ? 1 : 0), operation: "Update smart Home")
    }

    func setSmartQuotes(_ enabled: Bool) throws {
        try checked(viem_core_view_set_smart_quotes(document.core, viewID, enabled ? 1 : 0), operation: "Update smart quotes")
    }

    /// Buffer-owned application default; explicit `:set textwidth` survives.
    func setTextWidthDefault(_ width: UInt32) throws {
        try checked(viem_core_set_text_width_default(document.core, width), operation: "Update text width")
    }

    func currentFontEnWidth() throws -> CGFloat {
        var width: Float = 0
        try checked(viem_core_view_font_en_width(document.core, viewID,
            try document.revision(), &width), operation: "Resolve caret font")
        return CGFloat(width)
    }

    @discardableResult
    func resize(width: CGFloat, height: CGFloat) throws -> ViemCoreOutcome {
        var outcome = ViemCoreOutcome()
        try checked(
            viem_core_view_resize(document.core, viewID, Float(max(width, 1)), Float(max(height, 1)), &outcome),
            operation: "Resize editor view"
        )
        viewportSize = CGSize(width: max(width, 1), height: max(height, 1))
        finish(outcome, composition: .cancelIfChanged)
        return outcome
    }

    func adjacentZoomScale(from scale: Float, increasing: Bool) throws -> Float {
        var result: Float = 0
        try checked(viem_core_adjacent_zoom_scale(scale, increasing ? 1 : 0, &result),
                    operation: "Choose adjacent zoom")
        return result
    }

    @discardableResult
    func setScale(_ scale: CGFloat) throws -> ViemCoreOutcome {
        return try performCoreOperation("Change editor zoom") { outcome in
            viem_core_view_set_scale(document.core, viewID, Float(scale), outcome)
        }
    }

    @discardableResult
    func setStrikethrough(_ enabled: Bool,
                         expected selection: ViemLogicalSelectionIdentity) throws -> ViemCoreOutcome {
        var selection = selection
        return try performCoreOperation("Change strikethrough", pendingCharacterSelection: selection) { outcome in
            viem_core_view_set_strikethrough(document.core, viewID, &selection, enabled ? 1 : 0, outcome)
        }
    }

    @discardableResult
    func setInlineProperty(_ property: EVStyleProperty, _ enabled: Bool,
                           expected selection: ViemLogicalSelectionIdentity) throws -> ViemCoreOutcome {
        var selection = selection
        return try performCoreOperation("Change \(property.displayName)", pendingCharacterSelection: selection) { outcome in
            viem_core_view_set_inline_property(document.core, viewID, &selection, property.rawValue, enabled ? 1 : 0, outcome)
        }
    }

    func inlinePropertyState(_ property: EVStyleProperty) throws -> UInt32 {
        var state: UInt32 = 0
        try checked(viem_core_view_inline_property_state(document.core, viewID, property.rawValue, &state), operation: "Read \(property.displayName)")
        return state
    }
    func underlineState() throws -> UInt32 { try inlinePropertyState(.characterUnderline) }
    func superscriptState() throws -> UInt32 { try inlinePropertyState(.characterSuperscript) }
    func subscriptState() throws -> UInt32 { try inlinePropertyState(.characterSubscript) }

    func strikethroughState() throws -> UInt32 {
        var state: UInt32 = 0
        try checked(viem_core_view_strikethrough_state(document.core, viewID, &state),
                    operation: "Read strikethrough state")
        return state
    }

    func semanticStylePresentation(
        _ style: UInt32
    ) throws -> ViemSemanticStylePresentation {
        var value = ViemSemanticStylePresentation()
        try checked(
            viem_core_view_semantic_style_presentation(
                document.core,
                viewID,
                style,
                &value
            ),
            operation: "Read selection semantic style"
        )
        return value
    }

    @discardableResult
    func setSemanticStyle(
        _ style: UInt32,
        enabled: Bool,
        expected selection: ViemLogicalSelectionIdentity
    ) throws -> ViemCoreOutcome {
        var request = ViemSetSemanticStyle()
        request.style = style
        request.enabled = enabled ? 1 : 0
        request.expected_selection = selection
        return try performCoreOperation(enabled ? "Apply selection semantic style" : "Clear selection semantic style",
                                        pendingCharacterSelection: selection) { outcome in
            viem_core_view_set_semantic_style(
                document.core,
                viewID,
                &request,
                outcome
            )
        }
    }

    @discardableResult
    func useSelectionForFind(
        _ selection: ViemVisualSelectionIdentity
    ) throws -> ViemCoreOutcome {
        var expected = selection
        return try performCoreOperation("Use selection for find") { outcome in
            viem_core_view_use_selection_for_find(
                document.core,
                viewID,
                &expected,
                outcome
            )
        }
    }

    @discardableResult
    func revealSelection() throws -> ViemCoreOutcome {
        return try performCoreOperation("Jump to selection") { outcome in
            viem_core_view_reveal_selection(document.core, viewID, outcome)
        }
    }

    @discardableResult
    func setWrap(_ enabled: Bool) throws -> ViemCoreOutcome {
        return try performCoreOperation("Change wrapping") { outcome in
            viem_core_view_set_wrap(document.core, viewID, enabled ? 1 : 0, outcome)
        }
    }

    @discardableResult
    func setFileFormat(
        _ fileFormat: UInt32,
        expected state: ViemDocumentState
    ) throws -> ViemCoreOutcome {
        var request = ViemSetFileFormat()
        request.file_format = fileFormat
        request.document_id = state.document_id
        request.document_revision = state.document_revision
        return try performCoreOperation("Change line endings") { outcome in
            viem_core_view_set_file_format(document.core, viewID, &request, outcome)
        }
    }

    func tableCells(identity: ViemLayoutSnapshotIdentity) throws -> [ViemTableCell] {
        var identity = identity
        return try copyTableCells { output, capacity, required in
            viem_core_view_copy_table_cells(document.core, viewID, &identity, output, capacity, required)
        }
    }

    func tableHeaders(for cell: ViemTableCell, identity: ViemLayoutSnapshotIdentity) throws -> [ViemTableCell] {
        var identity = identity
        return try copyTableCells { output, capacity, required in
            viem_core_view_copy_table_headers(document.core, viewID, &identity, cell.table_id, cell.cell_id, output, capacity, required)
        }
    }

    private func copyTableCells(_ copy: (UnsafeMutablePointer<ViemTableCell>?, UInt64, UnsafeMutablePointer<UInt64>) -> UInt32) throws -> [ViemTableCell] {
        var required: UInt64 = 0
        let status = copy(nil, 0, &required)
        if status != UInt32(VIEM_STATUS_BUFFER_TOO_SMALL) { try checked(status, operation: "Read table geometry") }
        guard required > 0 else { return [] }
        guard required <= UInt64(Int.max) else { throw EVCoreFrontendError.core(operation: "Read table geometry", status: Status.lengthOverflow) }
        var cells = [ViemTableCell](repeating: ViemTableCell(), count: Int(required))
        let capacity = required
        try checked(cells.withUnsafeMutableBufferPointer {
            copy($0.baseAddress, capacity, &required)
        }, operation: "Copy table geometry")
        return cells
    }

    func tableSelection() throws -> ViemTableSelection {
        var selection = ViemTableSelection()
        try checked(viem_core_view_table_selection(document.core, viewID, &selection), operation: "Read cell selection")
        return selection
    }

    func tableSelectionText(_ selection: ViemTableSelection) throws -> String {
        var selection = selection, required: UInt64 = 0
        let status = viem_core_view_copy_table_selection_text(document.core, viewID, &selection, nil, 0, &required)
        if status != UInt32(VIEM_STATUS_BUFFER_TOO_SMALL) { try checked(status, operation: "Read selected table text") }
        guard required <= UInt64(Int.max) else { throw EVCoreFrontendError.core(operation: "Read selected table text", status: Status.lengthOverflow) }
        var bytes = [UInt8](repeating: 0, count: Int(required)); let capacity = required
        try checked(bytes.withUnsafeMutableBufferPointer {
            viem_core_view_copy_table_selection_text(document.core, viewID, &selection, $0.baseAddress, capacity, &required)
        }, operation: "Copy selected table text")
        return String(decoding: bytes, as: UTF8.self)
    }

    func tableSelectionRanges(_ selection: ViemTableSelection) throws -> [Range<Int>] {
        var selection = selection, required: UInt64 = 0
        let status = viem_core_view_copy_table_selection_ranges(document.core, viewID, &selection, nil, 0, &required)
        if status != UInt32(VIEM_STATUS_BUFFER_TOO_SMALL) { try checked(status, operation: "Read selected table ranges") }
        guard required <= UInt64(Int.max) else { throw EVCoreFrontendError.core(operation: "Read selected table ranges", status: Status.lengthOverflow) }
        var ranges = [ViemFormattedUtf8Range](repeating: ViemFormattedUtf8Range(), count: Int(required)); let capacity = required
        try checked(ranges.withUnsafeMutableBufferPointer {
            viem_core_view_copy_table_selection_ranges(document.core, viewID, &selection, $0.baseAddress, capacity, &required)
        }, operation: "Copy selected table ranges")
        return try ranges.map { range in
            guard let start = Int(exactly: range.utf8_start), let end = Int(exactly: range.utf8_end), start <= end else {
                throw EVCoreFrontendError.core(operation: "Read selected table ranges", status: Status.lengthOverflow)
            }
            return start..<end
        }
    }

    @discardableResult
    func selectTableCells(_ selection: ViemTableSelection) throws -> ViemCoreOutcome {
        var selection = selection
        return try performCoreOperation("Select table cells") { outcome in
            viem_core_view_select_table_cells(document.core, viewID, &selection, outcome)
        }
    }

    func tableContext() throws -> ViemTableContext {
        var context = ViemTableContext()
        try checked(viem_core_view_table_context(document.core, viewID, &context), operation: "Read table actions")
        return context
    }

    func tableContext(at offset: UInt64, documentID: UInt64, revision: UInt64, tableID: UInt64 = 0) throws -> ViemTableContext {
        var context = ViemTableContext()
        try checked(viem_core_view_table_context_at(document.core, viewID, documentID, revision, offset, tableID, &context), operation: "Read table cell")
        return context
    }

    @discardableResult
    func insertTable(columns: Int, bodyRows: Int, includeHeader: Bool, expected selection: ViemLogicalSelectionIdentity) throws -> ViemCoreOutcome {
        var request = ViemInsertTable()
        request.expected_selection = selection
        request.columns = UInt32(columns); request.body_rows = UInt32(bodyRows)
        request.include_header = includeHeader ? 1 : 0
        return try performCoreOperation("Insert table") { outcome in
            viem_core_view_insert_table(document.core, viewID, &request, outcome)
        }
    }

    @discardableResult
    func tableAction(_ action: UInt32, alignment: UInt32 = 0, expected context: ViemTableContext) throws -> ViemCoreOutcome {
        var request = ViemTableAction()
        request.action = action; request.alignment = alignment; request.expected = context
        return try performCoreOperation("Edit table") { outcome in
            viem_core_view_table_action(document.core, viewID, &request, outcome)
        }
    }

    func listSelection() throws -> ViemLogicalSelectionIdentity {
        var selection = ViemLogicalSelectionIdentity()
        try checked(viem_core_view_list_selection(document.core, viewID, &selection), operation: "Read list selection")
        return selection
    }

    func listIndentCapabilities(expected selection: ViemLogicalSelectionIdentity) throws -> UInt32 {
        var selection = selection
        var flags: UInt32 = 0
        try checked(viem_core_view_list_indent_capabilities(document.core, viewID, &selection, &flags),
                    operation: "Read list indentation capabilities")
        return flags
    }

    @discardableResult
    func indentList(unindent: Bool, expected selection: ViemLogicalSelectionIdentity) throws -> ViemCoreOutcome {
        var request = ViemListIndent()
        request.unindent = unindent ? 1 : 0
        request.expected_selection = selection
        return try performCoreOperation(unindent ? "Unindent list item" : "Indent list item") { outcome in
            viem_core_view_indent_list(document.core, viewID, &request, outcome)
        }
    }

    @discardableResult
    func insertListParagraph(expected selection: ViemLogicalSelectionIdentity) throws -> ViemCoreOutcome {
        var selection = selection
        return try performCoreOperation("Insert paragraph in list item") { outcome in
            viem_core_view_insert_list_paragraph(document.core, viewID, &selection, outcome)
        }
    }

    @discardableResult
    func setBlockQuote(_ enabled: Bool, expected selection: ViemLogicalSelectionIdentity) throws -> ViemCoreOutcome {
        var request = ViemSetBlockQuote()
        request.enabled = enabled ? 1 : 0
        request.expected_selection = selection
        return try performCoreOperation("Change block quote") { outcome in
            viem_core_view_set_block_quote(document.core, viewID, &request, outcome)
        }
    }

    /// `VIEM_ALERT_NONE` turns selected alerts back into plain quotes.
    @discardableResult
    func setAlert(_ kind: UInt32, expected selection: ViemLogicalSelectionIdentity) throws -> ViemCoreOutcome {
        var request = ViemSetAlert()
        request.kind = kind
        request.expected_selection = selection
        return try performCoreOperation("Change alert") { outcome in
            viem_core_view_set_alert(document.core, viewID, &request, outcome)
        }
    }

    @discardableResult
    func setListStyle(_ style: UInt32, expected selection: ViemLogicalSelectionIdentity) throws -> ViemCoreOutcome {
        var request = ViemSetListStyle()
        request.style = style
        request.expected_selection = selection
        return try performCoreOperation("Change paragraph list") { outcome in
            viem_core_view_set_list_style(document.core, viewID, &request, outcome)
        }
    }

    @discardableResult
    func assignStyle(_ key: EVStyleKey, identity: EVStyleSheetIdentity,
                     expected selection: ViemLogicalSelectionIdentity) throws -> ViemCoreOutcome {
        var request = ViemAssignStyle()
        request.namespace = key.namespace.rawValue
        request.identity = identity.abiValue
        request.expected_selection = selection
        let bytes = Array(key.id.rawValue.utf8)
        return try performCoreOperation("Assign named style",
                                        pendingCharacterSelection: key.namespace == .character ? selection : nil) { outcome in
            bytes.withUnsafeBufferPointer { buffer in
                request.style_id.data = buffer.baseAddress
                request.style_id.length = UInt64(buffer.count)
                return viem_core_view_assign_style(document.core, viewID, &request, outcome)
            }
        }
    }

    @discardableResult
    func setParagraphStyle(level: UInt32, expected selection: ViemLogicalSelectionIdentity) throws -> ViemCoreOutcome {
        var request = ViemSetParagraphStyle()
        request.level = level
        request.expected_selection = selection
        return try performCoreOperation("Change paragraph style") { outcome in
            viem_core_view_set_paragraph_style(document.core, viewID, &request, outcome)
        }
    }

    @discardableResult
    func setDocumentMode(_ choice: EVDocumentModeChoice, expected state: EVDocumentModeState) throws -> ViemCoreOutcome {
        try setDocumentMode(choice, documentID: state.documentId, revision: state.documentRevision)
    }

    /// Markdown Preview on, or off into literal Code with the Markdown language.
    @discardableResult
    func setMarkdownPreview(_ enabled: Bool, expected state: ViemDocumentState) throws -> ViemCoreOutcome {
        try setDocumentMode(enabled ? .markdown : .code("markdown"),
            documentID: state.document_id, revision: state.document_revision)
    }

    private func setDocumentMode(_ choice: EVDocumentModeChoice, documentID: UInt64,
                                 revision: UInt64) throws -> ViemCoreOutcome {
        var request = ViemSetDocumentMode()
        request.mode = choice.code
        request.document_id = documentID
        request.document_revision = revision
        let language = Array(choice.language.utf8)
        return try performHostEffectTurn("Change document mode") { outcome, effects in
            language.withUnsafeBufferPointer {
                viem_core_view_set_document_mode_with_effects(document.core, viewID, &request,
                    $0.baseAddress, UInt64($0.count), outcome, effects)
            }
        }
    }

    @discardableResult
    func setEncoding(_ encoding: UInt32, expected state: ViemDocumentState) throws -> ViemCoreOutcome {
        var request = ViemSetEncoding()
        request.encoding = encoding
        request.document_id = state.document_id
        request.document_revision = state.document_revision
        return try performHostEffectTurn("Change document encoding") { outcome, effects in
            viem_core_view_set_encoding_with_effects(document.core, viewID, &request, outcome, effects)
        }
    }

    @discardableResult
    func undo() throws -> ViemCoreOutcome {
        return try performCoreOperation("Undo") { outcome in
            viem_core_view_undo(document.core, viewID, outcome)
        }
    }

    @discardableResult
    func redo() throws -> ViemCoreOutcome {
        return try performCoreOperation("Redo") { outcome in
            viem_core_view_redo(document.core, viewID, outcome)
        }
    }

    @discardableResult
    func setViewportOrigin(
        left: CGFloat,
        top: CGFloat? = nil,
        expected state: ViemViewportState? = nil
    ) throws -> ViemCoreOutcome {
        var request = ViemViewportOrigin()
        request.flags = top == nil ? 0 : UInt32(VIEM_VIEWPORT_ORIGIN_HAS_TOP)
        request.left = Float(max(left, 0))
        request.top = Float(max(top ?? 0, 0))
        // An omitted expected state means a fresh native scroll request. It
        // must still capture the current identity; zero-filled identities are
        // rejected by core just like any other stale layout.
        let captured: ViemViewportState?
        if top != nil && state == nil {
            try refreshLayoutIfNeeded()
            captured = try viewportState()
        } else { captured = state }
        if let state = captured {
            request.expected_document_id = state.document_id
            request.expected_document_revision = state.document_revision
            request.expected_layout_revision = state.layout_revision
            request.expected_configuration_generation = state.configuration_generation
            request.expected_measurement_environment_id = state.measurement_environment_id
            request.expected_metrics_generation = state.metrics_generation
        }

        return try performCoreOperation(top == nil ? "Scroll editor horizontally" : "Scroll editor vertically") { outcome in
            viem_core_view_set_viewport_origin(document.core, viewID, &request, outcome)
        }
    }

    func restorePosition(from previous: EVCoreViewSession) throws {
        var state = ViemViewRestoration()
        try checked(viem_core_view_capture_restoration(previous.document.core, previous.viewID, &state),
                    operation: "Capture document position")
        let target = try viewDocumentState()
        _ = try performCoreOperation("Restore document position") { outcome in
            viem_core_view_restore(document.core, viewID, target.document_id,
                                   target.document_revision, &state, outcome)
        }
    }

    func viewportState() throws -> ViemViewportState {
        var state = ViemViewportState()
        try checked(
            viem_core_view_viewport_state(document.core, viewID, &state),
            operation: "Read viewport state"
        )
        return state
    }

    func presentation() throws -> ViemViewPresentation {
        var value = ViemViewPresentation()
        try checked(
            viem_core_view_presentation(document.core, viewID, &value),
            operation: "Read view presentation"
        )
        return value
    }

    func layoutSnapshotInfo() throws -> ViemLayoutSnapshotInfo {
        var info = ViemLayoutSnapshotInfo()
        let status = viem_core_view_layout_snapshot_info(document.core, viewID, &info)
        if status == Status.layoutUnavailable { throw EVCoreFrontendError.unavailableLayout }
        try checked(status, operation: "Read layout snapshot")
        return info
    }

    private var cachedLayoutDiagnostics: (identity: ViemLayoutSnapshotIdentity, text: String)?

    /// Optional, read-only UI exports may be omitted for the current frame.
    /// Required source/layout identities are validated by the caller as usual.
    func optionalPresentation<T>(_ name: String, fallback: T, _ operation: () throws -> T) -> T {
        do { return try operation() }
        catch {
            document.noteConfigurationWarning("Could not display \(name). \(error.localizedDescription)")
            return fallback
        }
    }

    func layoutDiagnostics(identity: ViemLayoutSnapshotIdentity) throws -> String {
        if let cachedLayoutDiagnostics, cachedLayoutDiagnostics.identity.isSameLayout(as: identity) {
            return cachedLayoutDiagnostics.text
        }
        var expected = identity
        var required: UInt64 = 0
        let status = viem_core_view_copy_layout_diagnostics(document.core, viewID, &expected, nil, 0, &required)
        if status != Status.bufferTooSmall { try checked(status, operation: "Read layout warnings") }
        guard required <= 8192 else { throw EVCoreFrontendError.unavailableLayout }
        var bytes = [UInt8](repeating: 0, count: Int(required))
        let capacity = required
        try checked(bytes.withUnsafeMutableBufferPointer {
            viem_core_view_copy_layout_diagnostics(document.core, viewID, &expected, $0.baseAddress, capacity, &required)
        }, operation: "Copy layout warnings")
        let text = String(decoding: bytes, as: UTF8.self)
        cachedLayoutDiagnostics = (identity, text)
        return text
    }

    func layoutExport() throws -> EVLayoutExport {
        let info = try layoutSnapshotInfo()
        if var cached = cachedLayoutExport, cached.info.identity.isSameLayout(as: info.identity) {
            // Extent estimates and viewport dimensions are cheap live metadata.
            cached.info = info
            cached.whitespace = optionalPresentation("whitespace markers", fallback: EVWhitespaceMarkerExport(enabled: false)) {
                try whitespaceMarkersExport(identity: info.identity)
            }
            return cached
        }
        guard info.row_count <= UInt64(Int.max),
              info.cluster_count <= UInt64(Int.max),
              info.caret_count <= UInt64(Int.max)
        else {
            throw EVCoreFrontendError.core(operation: "Read layout snapshot", status: Status.lengthOverflow)
        }

        var rows = Array(repeating: ViemVisualRow(), count: Int(info.row_count))
        var clusters = Array(repeating: ViemPositionedCluster(), count: Int(info.cluster_count))
        var carets = Array(repeating: ViemPositionedCaret(), count: Int(info.caret_count))
        var copiedInfo = ViemLayoutSnapshotInfo()
        var identity = info.identity
        let copied = rows.withUnsafeMutableBufferPointer { rowBuffer in
            clusters.withUnsafeMutableBufferPointer { clusterBuffer in
                carets.withUnsafeMutableBufferPointer { caretBuffer in
                    viem_core_view_copy_layout_snapshot(
                        document.core,
                        viewID,
                        &identity,
                        rowBuffer.baseAddress,
                        UInt64(rowBuffer.count),
                        clusterBuffer.baseAddress,
                        UInt64(clusterBuffer.count),
                        caretBuffer.baseAddress,
                        UInt64(caretBuffer.count),
                        &copiedInfo
                    )
                }
            }
        }
        try checked(copied, operation: "Copy layout snapshot")
        let furniture = optionalPresentation("paragraph decorations", fallback: nil as ([ViemLayoutDecoration], [UInt8])?) {
            try layoutDecorationsExport(identity: copiedInfo.identity)
        }
        let cells = optionalPresentation("table controls", fallback: nil as [ViemTableCell]?) {
            try tableCells(identity: copiedInfo.identity)
        }
        let exported = EVLayoutExport(info: copiedInfo, rows: rows, clusters: clusters, carets: carets,
                                      decorations: furniture?.0 ?? [], decorationLabels: furniture?.1 ?? [],
                                      tableCells: cells ?? [],
                                      whitespace: optionalPresentation("whitespace markers", fallback: EVWhitespaceMarkerExport(enabled: false)) {
                                          try whitespaceMarkersExport(identity: copiedInfo.identity)
                                      })
        presentationExportCounters.geometryCopies &+= 1
        // Missing optional data is retried on the next refresh, rather than
        // caching a degraded frame for the lifetime of this layout identity.
        if furniture != nil && cells != nil { cachedLayoutExport = exported }
        return exported
    }

    /// Font registration can retire the presentation while the view is idle.
    /// Refresh through an explicit core presentation event before requesting
    /// a new identity; never reuse an old hit-test identity or replay an edit.
    @discardableResult
    func refreshLayoutIfNeeded() throws -> Bool {
        var info = ViemLayoutSnapshotInfo()
        let status = viem_core_view_layout_snapshot_info(document.core, viewID, &info)
        guard status == Status.layoutUnavailable else {
            try checked(status, operation: "Validate editor layout")
            return false
        }
        _ = try resize(width: viewportSize.width, height: viewportSize.height)
        return true
    }

    func hitTest(_ point: CGPoint, in snapshot: ViemLayoutSnapshotInfo, pointerDown: Bool = false) throws -> ViemLayoutCaretPoint {
        var request = ViemLayoutHitTestRequest()
        request.flags = pointerDown ? UInt32(VIEM_LAYOUT_HIT_TEST_POINTER_DOWN) : 0
        request.identity = snapshot.identity
        request.x = Float(point.x)
        request.y = Float(point.y)
        var result = ViemLayoutCaretPoint()
        try checked(
            viem_core_view_layout_hit_test(document.core, viewID, &request, &result),
            operation: "Hit-test editor"
        )
        return result
    }

    func rowSelectionHitTest(_ point: CGPoint, in snapshot: ViemLayoutSnapshotInfo) throws -> Bool {
        var identity = snapshot.identity
        var hit: UInt32 = 0
        try checked(viem_core_view_row_selection_hit_test(document.core, viewID, &identity,
            Float(point.x), Float(point.y), &hit), operation: "Hit-test row selection margin")
        return hit != 0
    }

    @discardableResult
    func selectPointerRow(y: CGFloat, in snapshot: ViemLayoutSnapshotInfo, extending: Bool) throws -> ViemCoreOutcome {
        var identity = snapshot.identity
        return try performCoreOperation("Select displayed row") { outcome in
            viem_core_view_select_pointer_row(document.core, viewID, &identity, Float(y), extending ? 1 : 0, outcome)
        }
    }

    @discardableResult
    func placeCursor(_ point: ViemLayoutCaretPoint, extendSelection: Bool, wholeWords: Bool = false, beginPointerGesture: Bool = false) throws -> ViemCoreOutcome {
        var request = ViemPlaceCursor()
        request.flags = (extendSelection ? UInt32(VIEM_PLACE_CURSOR_EXTEND_SELECTION) : 0)
            | (wholeWords ? UInt32(VIEM_PLACE_CURSOR_WORD_SELECTION) : 0)
            | (beginPointerGesture ? UInt32(VIEM_PLACE_CURSOR_BEGIN_POINTER_GESTURE) : 0)
        request.document_revision = point.document_revision
        request.text_offset = point.text_offset
        request.affinity = point.affinity
        return try performCoreOperation("Place editor cursor") { outcome in
            viem_core_view_place_cursor(document.core, viewID, &request, outcome)
        }
    }

    @discardableResult
    func goToLine(_ line: UInt64) throws -> ViemCoreOutcome {
        let state = try viewDocumentState()
        return try performCoreOperation("Go to physical line") { outcome in
            viem_core_view_go_to_line(document.core, viewID, state.document_id,
                state.document_revision, line, outcome)
        }
    }

    func navigateToLinkFragment(_ fragment: String) throws -> Bool {
        let state = try viewDocumentState()
        let bytes = Array(fragment.utf8)
        var found: UInt8 = 0
        _ = try bytes.withUnsafeBufferPointer { buffer in
            try performCoreOperation("Navigate to link destination") { outcome in
                viem_core_view_navigate_link_fragment(document.core, viewID, state.document_id,
                    state.document_revision, ViemUtf8Slice(data: buffer.baseAddress, length: UInt64(buffer.count)),
                    &found, outcome)
            }
        }
        return found != 0
    }

    @discardableResult
    func selectAll() throws -> ViemCoreOutcome {
        let state = try viewDocumentState()
        return try performCoreOperation("Select all text") { outcome in
            viem_core_view_select_all(document.core, viewID, state.document_id,
                                      state.document_revision, outcome)
        }
    }

    @discardableResult
    func setSelectionOrigin(_ origin: UInt32, returningTo mode: UInt32 = UInt32(VIEM_MODE_NORMAL)) throws -> ViemCoreOutcome {
        try performCoreOperation("Set selection origin") { outcome in
            viem_core_view_set_selection_origin(document.core, viewID, origin,
                [UInt32(VIEM_MODE_INSERT), UInt32(VIEM_MODE_REPLACE)].contains(mode) ? mode : UInt32(VIEM_MODE_NORMAL), outcome)
        }
    }

    func pointerCaret(_ point: CGPoint, in snapshot: ViemLayoutSnapshotInfo) throws -> ViemPointerCaret {
        var request = ViemLayoutHitTestRequest()
        request.identity = snapshot.identity
        request.x = Float(point.x); request.y = Float(point.y)
        var result = ViemPointerCaret()
        try checked(viem_core_view_pointer_caret(document.core, viewID, &request, &result), operation: "Preview pointer caret")
        return result
    }

    func caretGeometry(
        offset: UInt64,
        affinity: UInt32,
        in snapshot: ViemLayoutSnapshotInfo
    ) throws -> ViemLayoutCaretGeometry {
        var request = ViemLayoutCaretRequest()
        request.affinity = affinity
        request.identity = snapshot.identity
        request.text_offset = offset
        var geometry = ViemLayoutCaretGeometry()
        try checked(
            viem_core_view_caret_geometry(document.core, viewID, &request, &geometry),
            operation: "Read caret geometry"
        )
        return geometry
    }

    @discardableResult
    func beginComposition(replacing range: Range<UInt64>) throws -> ViemCoreOutcome {
        var request = ViemCompositionBegin()
        request.document_revision = try document.revision()
        request.replacement_start = range.lowerBound
        request.replacement_end = range.upperBound
        return try performCoreOperation("Begin marked text", transition: .activate) { outcome in
            viem_core_view_composition_begin(document.core, viewID, &request, outcome)
        }
    }

    @discardableResult
    func updateComposition(_ text: String, selected: Range<UInt64>) throws -> ViemCoreOutcome {
        var request = ViemCompositionUpdate()
        request.document_revision = try document.revision()
        request.selected_start = selected.lowerBound
        request.selected_end = selected.upperBound
        let data = Data(text.utf8)
        return try data.withUnsafeBytes { raw in
            request.marked_text.data = raw.bindMemory(to: UInt8.self).baseAddress
            request.marked_text.length = UInt64(raw.count)
            return try performCoreOperation("Update marked text", transition: .activate) { outcome in
                viem_core_view_composition_update(document.core, viewID, &request, outcome)
            }
        }
    }

    @discardableResult
    func commitComposition(_ text: String) throws -> ViemCoreOutcome {
        var request = ViemCompositionCommit()
        request.document_revision = try document.revision()
        let data = Data(text.utf8)
        return try data.withUnsafeBytes { raw in
            request.committed_text.data = raw.bindMemory(to: UInt8.self).baseAddress
            request.committed_text.length = UInt64(raw.count)
            return try performCoreOperation("Commit marked text", transition: .deactivate) { outcome in
                viem_core_view_composition_commit(document.core, viewID, &request, outcome)
            }
        }
    }

    @discardableResult
    func cancelComposition() throws -> ViemCoreOutcome {
        var request = ViemCompositionCancel()
        request.document_revision = try document.revision()
        return try performCoreOperation("Cancel marked text", transition: .deactivate) { outcome in
            viem_core_view_composition_cancel(document.core, viewID, &request, outcome)
        }
    }

    /// Publish successful native operations through one composition and source
    /// change path; failed C calls never update the session's last outcome.
    func performCoreOperation(
        _ operation: String,
        transition: CompositionTransition = .cancelIfChanged,
        pendingCharacterSelection: ViemLogicalSelectionIdentity? = nil,
        _ body: (UnsafeMutablePointer<ViemCoreOutcome>) -> UInt32
    ) throws -> ViemCoreOutcome {
        var outcome = ViemCoreOutcome()
        try checked(body(&outcome), operation: operation)
        if let pendingCharacterSelection {
            notePendingCharacterContextChange(outcome, expected: pendingCharacterSelection)
        }
        finish(outcome, composition: transition)
        return outcome
    }

    func noteExternalDocumentChange() {
        publishCompositionState(false)
    }

    func finishStyleEdit(_ outcome: ViemCoreOutcome) {
        finish(outcome)
    }

    /// Pending choices have no source revision or caret movement. Publish their
    /// view-local context with the next presentation, without treating unrelated
    /// stylesheet edits or refreshes as a reason to leave a manual inspector choice.
    func notePendingCharacterContextChange(_ outcome: ViemCoreOutcome,
                                           expected selection: ViemLogicalSelectionIdentity) {
        guard selection.kind == UInt32(VIEM_LOGICAL_SELECTION_KIND_NONE),
              selection.text_start == selection.text_end,
              outcome.flags & UInt32(VIEM_OUTCOME_DOCUMENT_CHANGED) == 0 else { return }
        characterContextGeneration += 1
    }

    private func finish(
        _ outcome: ViemCoreOutcome,
        composition transition: CompositionTransition = .cancelIfChanged
    ) {
        lastOutcome = outcome
        switch transition {
        case .activate:
            publishCompositionState(true)
        case .deactivate:
            publishCompositionState(false)
        case .cancelIfChanged:
            if outcome.flags & UInt32(VIEM_OUTCOME_HAS_COMPOSITION_CHANGES) != 0 {
                publishCompositionState(false)
            }
        }
        if outcome.flags & UInt32(VIEM_OUTCOME_DOCUMENT_CHANGED) != 0 {
            document.noteSourceChange(originatingViewID: viewID)
        } else {
            document.notePresentationChange(originatingViewID: viewID)
        }
    }

    private func publishCompositionState(_ isActive: Bool) {
        hasActiveComposition = isActive
        if isActive {
            backgroundLayout.cancel()
            tableWidthRefinement.cancel()
        }
        compositionStateDidChange?(isActive)
    }
}

enum CompositionTransition {
    case activate
    case deactivate
    case cancelIfChanged
}

private enum FormattedOffsetMapDirection {
    case utf8ToUTF16
    case utf16ToUTF8
}

private final class WeakSurface {
    weak var value: EVEditorSurfaceController?

    init(_ value: EVEditorSurfaceController) {
        self.value = value
    }
}

private enum Status {
    static let ok: UInt32 = 0
    static let bufferTooSmall: UInt32 = 9
    static let lengthOverflow: UInt32 = 18
    static let layoutUnavailable: UInt32 = 28
}

private func checked(_ status: UInt32, operation: String) throws {
    guard status == Status.ok else {
        throw EVCoreFrontendError.core(operation: operation, status: status)
    }
}
