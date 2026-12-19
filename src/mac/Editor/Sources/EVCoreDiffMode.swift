import AppKit
import CViemCore
import ViemAppShell

// Diff mode's editor side: the read-only base buffer and
// the core comparison session between it and the live document.

final class WeakDiffSession {
    weak var value: EVCoreDiffSession?
    init(_ value: EVCoreDiffSession) { self.value = value }
}

private func checkedDiff(_ status: UInt32, operation: String) throws {
    guard status == UInt32(VIEM_STATUS_OK) else {
        throw EVCoreFrontendError.core(operation: operation, status: status)
    }
}

@MainActor
extension EVCoreDocumentBackend: EVDiffBackend {
    public func protectMissingDiffFile() throws -> EVDiffFileProtection {
        if let deletionProtection { return deletionProtection }
        let protected = core
        let restore = try documentState().flags & UInt32(VIEM_DOCUMENT_STATE_MODIFIABLE) != 0
        try checkedDiff(viem_core_set_modifiable(protected, 0), operation: "Protect a deleted file")
        let protection = EVDiffFileProtection { [weak self] in
            // A reload replaces the core and its modifiable policy.
            if restore, self?.core == protected { _ = viem_core_set_modifiable(protected, 1) }
        }
        deletionProtection = protection
        return protection
    }

    public func diffSavedSource() -> Data? {
        guard core != 0 else { return nil }
        var required: UInt64 = 0
        var available: UInt32 = 0
        let status = viem_core_copy_saved_source(core, nil, 0, &required, &available)
        guard available != 0, status == UInt32(VIEM_STATUS_OK) || status == UInt32(VIEM_STATUS_BUFFER_TOO_SMALL) else {
            return nil
        }
        var bytes = Data(count: Int(required))
        let copied = bytes.withUnsafeMutableBytes { buffer in
            viem_core_copy_saved_source(core, buffer.bindMemory(to: UInt8.self).baseAddress,
                                        UInt64(buffer.count), &required, &available)
        }
        return copied == UInt32(VIEM_STATUS_OK) && available != 0 ? bytes : nil
    }

    public func makeDiffBase(source: Data, reusing previous: (any EVDocumentBackend)?) throws -> any EVDocumentBackend {
        // Refilling the previous base replaces its core under the surfaces it
        // already has; its comparison must have ended first.
        let base: EVCoreDocumentBackend
        if let previous = previous as? EVCoreDocumentBackend {
            base = previous
            try base.read(source: source, typeName: EVDocument.codeType,
                          origin: openingFilename.isEmpty ? .untitled : .file(path: openingFilename, automaticCode: true))
        } else {
            base = try EVCoreDocumentBackend(opening: source, typeName: EVDocument.codeType,
                filename: openingFilename, allowAutomaticCode: !openingFilename.isEmpty, configuration: configuration)
        }
        try base.setReadOnly(true)
        try checkedDiff(viem_core_set_modifiable(base.core, 0), operation: "Protect the diff base")
        return base
    }

    public func beginDiff(base: any EVDocumentBackend, baseSurface: any EVEditorSurface,
                          surface: any EVEditorSurface, aligned: Bool, collapsed: Bool,
                          contextLines: Int = 3, editable: Bool) throws -> any EVDiffSessionControlling {
        guard let base = base as? EVCoreDocumentBackend,
              let baseSurface = baseSurface as? EVEditorSurfaceController,
              let surface = surface as? EVEditorSurfaceController,
              let contextLines = UInt32(exactly: contextLines),
              surface.backend === self else {
            throw EVCoreFrontendError.core(operation: "Start diff mode", status: UInt32(VIEM_STATUS_INVALID_ARGUMENT))
        }
        let session = try EVCoreDiffSession(document: self, base: base, baseSurface: baseSurface, surface: surface,
                                            aligned: aligned, collapsed: collapsed, contextLines: contextLines, editable: editable)
        diffSessions.removeAll { $0.value == nil }
        diffSessions.append(WeakDiffSession(session))
        return session
    }
}

/// One comparison between a base buffer and a live document. It shows the
/// document in Code, keeps the core diff current after every source change
/// and every collapsed run a caret or click opens, and mirrors vertical
/// scrolling while the sides are aligned.
@MainActor
final class EVCoreDiffSession: EVDiffSessionControlling {
    private weak var document: EVCoreDocumentBackend?
    /// The base buffer lives exactly as long as the comparison.
    private var base: EVCoreDocumentBackend?
    private weak var baseSurface: EVEditorSurfaceController?
    private weak var surface: EVEditorSurfaceController?
    private var handle: ViemDiffSessionHandle = 0
    private var aligned: Bool
    private var collapsed: Bool
    /// What the live view showed before the comparison, when that was not
    /// already a diff's Code (a window opened for diffing creates it so).
    private var restoreDisplay: EVViewDisplay?
    private var deletionProtection: EVDiffFileProtection?
    private var mirroring = false
    private(set) var lastSync: UInt32 = UInt32(VIEM_DIFF_SYNC_UNCHANGED)
    private(set) var lineTotals: (added: UInt64, removed: UInt64) = (0, 0)
    var lineTotalsDidChange: (() -> Void)?
    /// The layout and extent each side's scrollbar marks were measured with.
    private var markKeys: [ObjectIdentifier: (layout: ViemLayoutSnapshotIdentity, maximum: CGFloat)] = [:]

    init(document: EVCoreDocumentBackend, base: EVCoreDocumentBackend, baseSurface: EVEditorSurfaceController,
         surface: EVEditorSurfaceController, aligned: Bool, collapsed: Bool, contextLines: UInt32, editable: Bool) throws {
        self.document = document
        self.base = base
        self.baseSurface = baseSurface
        self.surface = surface
        self.aligned = aligned
        self.collapsed = collapsed
        try baseSurface.applyZoom(surface.session?.viewportState().scale ?? surface.zoomScale)
        // The live view is compared and edited as Code. That is this view's
        // display only: the buffer and its other views, including one in
        // Preview, are unchanged, and nothing enters history.
        let display = surface.currentDisplay
        if display != .diff {
            restoreDisplay = display
            surface.setDisplay(.diff)
        }
        if !editable {
            deletionProtection = try document.protectMissingDiffFile()
        }
        var handle: ViemDiffSessionHandle = 0
        var flags = (aligned ? UInt32(VIEM_DIFF_SESSION_ALIGNED) : 0) | (collapsed ? UInt32(VIEM_DIFF_SESSION_COLLAPSED) : 0)
        if surface.preserveInitialDiffCaret {
            flags |= UInt32(VIEM_DIFF_SESSION_PRESERVE_LIVE_CARET)
            surface.preserveInitialDiffCaret = false
        }
        EVStartupPerformance.mark("diff.compute.begin")
        try checkedDiff(viem_diff_session_create(base.core, document.core, flags, &handle),
                        operation: "Compare with the diff base")
        EVStartupPerformance.mark("diff.compute.end")
        self.handle = handle
        try checkedDiff(viem_diff_session_set_context_lines(handle, contextLines),
                        operation: "Set diff context lines")
        surface.liveDiffSession = self
        baseSurface.baseDiffSession = self
        surface.diffPresentationDidRefresh = { [weak self] scrolled, afterLiveEdit in
            self?.didRefresh(isNew: true, scrolled: scrolled, afterLiveEdit: afterLiveEdit)
        }
        baseSurface.diffPresentationDidRefresh = { [weak self] scrolled, afterLiveEdit in
            self?.didRefresh(isNew: false, scrolled: scrolled, afterLiveEdit: afterLiveEdit)
        }
        surface.diffOpenCollapsedContext = { [weak self] line in self?.openCollapsedContext(isNew: true, line: line) ?? false }
        baseSurface.diffOpenCollapsedContext = { [weak self] line in
            self?.openCollapsedContext(isNew: false, line: line) ?? false
        }
        // Both sides are Code and share its remembered wrapping; a change on
        // either side applies to the other.
        let wrap = document.configuration.codeWordWrap
        surface.setWordWrap(wrap)
        baseSurface.setWordWrap(wrap)
        surface.codeWordWrapDidChange = { [weak baseSurface] wrap in baseSurface?.setWordWrap(wrap) }
        baseSurface.codeWordWrapDidChange = { [weak surface] wrap in surface?.setWordWrap(wrap) }
        sync(force: true)
        mirror(fromNew: true)
    }

    func recordStartupFrame() {
        guard let baseSurface, let surface else { return }
        func coverage(_ editor: EVEditorSurfaceController) -> EVStartupPerformance.DiffRowCounts {
            guard let layout = editor.layoutSnapshot else { return (0, 0, 0) }
            let runs = editor.layoutPaint?.runs ?? []
            let top = editor.viewportState.top
            let bottom = top + layout.info.viewport_height
            var counts: EVStartupPerformance.DiffRowCounts = (0, 0, 0)
            var index = 0
            for row in layout.rows {
                while index < runs.count, runs[index].text_end <= row.text_start { index += 1 }
                let colored = runs[index...].prefix { $0.text_start < row.text_end }.contains {
                    $0.paint.flags & UInt32(VIEM_TEXT_PAINT_DEFAULT_FOREGROUND) == 0
                }
                if colored { counts.colored += 1 }
                // The snapshot can include an extra screen of offscreen rows.
                if row.text_start < row.text_end, row.y < bottom, row.y + row.line_advance > top {
                    counts.visibleNonempty += 1
                    if colored { counts.visibleColored += 1 }
                }
            }
            return counts
        }
        var info = ViemDiffSessionInfo()
        // The base explicitly follows the live buffer's effective language,
        // including when the live buffer selected it automatically.
        if viem_diff_session_info(handle, &info) == UInt32(VIEM_STATUS_OK),
           let mode = baseSurface.session?.documentModeState(),
           let rows = surface.layoutSnapshot?.rows, let first = rows.first, let last = rows.last {
            EVStartupPerformance.recordDiff(hunks: info.hunk_count,
                collapsed: info.flags & UInt32(VIEM_DIFF_SESSION_COLLAPSED) != 0,
                aligned: info.flags & UInt32(VIEM_DIFF_SESSION_ALIGNED) != 0, language: mode.language,
                rows: rows.count, firstLine: first.hard_line_index + 1, lastLine: last.hard_line_index + 1,
                base: coverage(baseSurface), live: coverage(surface))
        }
    }

    deinit {
        let handle = handle
        if handle != 0 { _ = viem_diff_session_destroy(handle) }
    }

    func setAligned(_ aligned: Bool) {
        guard aligned != self.aligned, handle != 0 else { return }
        self.aligned = aligned
        _ = viem_diff_session_set_aligned(handle, aligned ? 1 : 0)
        sync(force: true)
        if aligned { mirror(fromNew: true) }
    }

    func setZoom(_ scale: Float, from source: EVEditorSurfaceController) throws {
        let fromNew = source === surface
        let wasMirroring = mirroring
        // Let both panes reflow before aligning their scroll positions.
        mirroring = true
        defer {
            mirroring = wasMirroring
            mirror(fromNew: fromNew)
        }
        try source.applyZoom(scale)
        try (fromNew ? baseSurface : surface)?.applyZoom(scale)
    }

    func setCollapsed(_ collapsed: Bool) {
        guard collapsed != self.collapsed, handle != 0 else { return }
        self.collapsed = collapsed
        _ = viem_diff_session_set_collapsed(handle, collapsed ? 1 : 0)
        sync(force: true)
        mirror(fromNew: true)
    }

    func setContextLines(_ lines: Int) {
        guard handle != 0, let lines = UInt32(exactly: lines),
              viem_diff_session_set_context_lines(handle, lines) == UInt32(VIEM_STATUS_OK) else { return }
        if collapsed {
            sync(force: true)
            mirror(fromNew: true)
        }
    }

    /// Open the run containing or bordering `line` on both sides.
    func openCollapsedContext(isNew: Bool, line: UInt64) -> Bool {
        guard handle != 0 else { return false }
        var opened: UInt32 = 0
        guard viem_diff_session_open_collapsed(handle, isNew ? 1 : 0, line, &opened) == UInt32(VIEM_STATUS_OK),
              opened != 0 else { return false }
        sync(force: true)
        mirror(fromNew: isNew)
        return true
    }

    private func didRefresh(isNew: Bool, scrolled: Bool, afterLiveEdit: Bool) {
        mirror(fromNew: afterLiveEdit || (scrolled ? isNew : !isNew))
        updateMarks(isNew: isNew)
        // A caret that entered collapsed context opened it in this view.
        // Sync so the other side opens it in the same turn.
        guard handle != 0, let side = isNew ? surface : baseSurface,
              let core = isNew ? document?.core : base?.core, let view = side.session?.viewID else { return }
        var opened: UInt32 = 0
        guard viem_diff_view_opened_context(core, view, &opened) == UInt32(VIEM_STATUS_OK), opened != 0 else { return }
        let wasMirroring = mirroring
        mirroring = true
        sync()
        if !isNew { surface?.refreshPresentation() }
        mirroring = wasMirroring
        mirror(fromNew: afterLiveEdit || isNew)
    }

    /// Presentation notifications include scrolling. Only refresh the base
    /// when the effective language actually changes.
    func followLanguage() {
        guard handle != 0, let document, let base else { return }
        var changed: UInt32 = 0
        if viem_diff_follow_language(base.core, document.core, &changed) == UInt32(VIEM_STATUS_OK), changed != 0 {
            baseSurface?.refreshPresentation()
        }
    }

    /// Update the diff for the document's current revision and redraw.
    func sync(force: Bool = false, afterLiveEdit: Bool = false) {
        guard handle != 0, let document, let base, let surface, let baseSurface,
              let newView = surface.session?.viewID, let baseView = baseSurface.session?.viewID else { return }
        var result = UInt32(VIEM_DIFF_SYNC_UNCHANGED)
        EVStartupPerformance.mark("diff.sync.begin")
        let status = viem_diff_session_sync(handle, base.core, baseView, document.core, newView, &result)
        EVStartupPerformance.mark("diff.sync.end")
        guard status == UInt32(VIEM_STATUS_OK) else {
            surface.report(EVCoreFrontendError.core(operation: "Update the diff", status: status))
            return
        }
        // Only a successful first sync replaces the fallback presentation.
        // The forced refresh below exports both sides at their split sizes.
        if force {
            surface.deferringInitialDiffPresentation = false
            baseSurface.deferringInitialDiffPresentation = false
        }
        lastSync = result
        var info = ViemDiffSessionInfo()
        if viem_diff_session_info(handle, &info) == UInt32(VIEM_STATUS_OK), lineTotals != (info.added, info.removed) {
            lineTotals = (info.added, info.removed)
            lineTotalsDidChange?()
        }
        // Unaligned insertions may add a scrollbar mark to an otherwise
        // unchanged base. Redraw its editor only when its own frame changed.
        if !aligned { markKeys.removeValue(forKey: ObjectIdentifier(baseSurface)) }
        if force || baseFrameChanged(baseSurface) {
            // Reflowing base filler during a live edit can move its text
            // anchor. Keep the live pane in charge through both refreshes.
            baseSurface.refreshPresentation(afterLiveDiffEdit: afterLiveEdit || result != UInt32(VIEM_DIFF_SYNC_UNCHANGED))
        } else {
            updateMarks(isNew: false)
        }
        if force { surface.refreshPresentation() }
    }

    private func baseFrameChanged(_ surface: EVEditorSurfaceController) -> Bool {
        guard let session = surface.session, let displayed = surface.layoutSnapshot?.info.identity,
              let layout = try? session.layoutSnapshotInfo(), displayed.isSameLayout(as: layout.identity),
              let current = try? session.viewportState() else { return true }
        let previous = surface.viewportState
        return previous.left != current.left || previous.top != current.top
            || previous.maximum_top != current.maximum_top || previous.maximum_left != current.maximum_left
            || previous.flags != current.flags
    }

    /// The installed live view now owns the reloaded core. Sync before its
    /// first presentation, keeping the base view and the same comparison.
    func liveViewDidReload() {
        deletionProtection = nil
        markKeys.removeAll(keepingCapacity: true)
        mirroring = true
        sync()
        mirroring = false
        mirror(fromNew: true)
    }

    /// Move both sides to the next or previous change, wrapping within the
    /// file; beeps when the sides are identical.
    func navigateChange(next: Bool) {
        guard handle != 0, let document, let base, let surface, let baseSurface,
              let newView = surface.session?.viewID, let baseView = baseSurface.session?.viewID else { return }
        var navigation = ViemDiffNavigation()
        let direction = next ? UInt32(VIEM_DIFF_NAVIGATE_NEXT) : UInt32(VIEM_DIFF_NAVIGATE_PREVIOUS)
        let status = viem_diff_session_navigate(handle, base.core, baseView, document.core, newView, direction, &navigation)
        guard status == UInt32(VIEM_STATUS_OK) else {
            surface.report(EVCoreFrontendError.core(operation: "Go to a change", status: status))
            return
        }
        guard navigation.flags & UInt32(VIEM_DIFF_NAVIGATION_FOUND) != 0 else {
            document.configuration.scriptOptions.beep()
            return
        }
        // The core has already positioned both sides.
        mirroring = true
        defer { mirroring = false }
        surface.refreshPresentation()
        baseSurface.refreshPresentation()
    }

    /// Recompute one side's scrollbar marks when its layout or extent moved.
    private func updateMarks(isNew: Bool) {
        guard handle != 0, let side = isNew ? surface : baseSurface, let core = isNew ? document?.core : base?.core,
              let view = side.session?.viewID, let layout = side.layoutSnapshot?.info.identity else { return }
        let scrollbars = side.editorView.documentScrollbars
        let maximum = scrollbars.verticalState.maximum
        let key = ObjectIdentifier(side)
        if let previous = markKeys[key], previous.layout.isSameLayout(as: layout), previous.maximum == maximum { return }
        var count: UInt64 = 0
        var extent: Float = 0
        var status = viem_diff_session_scrollbar_marks(handle, core, view, isNew ? 1 : 0, nil, 0, &count, &extent)
        guard status == UInt32(VIEM_STATUS_OK) || status == UInt32(VIEM_STATUS_BUFFER_TOO_SMALL) else { return }
        var marks = [ViemDiffScrollbarMark](repeating: ViemDiffScrollbarMark(), count: Int(count))
        if count > 0 {
            status = marks.withUnsafeMutableBufferPointer { buffer in
                viem_diff_session_scrollbar_marks(handle, core, view, isNew ? 1 : 0, buffer.baseAddress, count, &count, &extent)
            }
            guard status == UInt32(VIEM_STATUS_OK) else { return }
        }
        var added = ViemRgba()
        var removed = ViemRgba()
        _ = viem_diff_line_colors(&added, &removed)
        func color(_ value: ViemRgba) -> NSColor {
            NSColor(srgbRed: CGFloat(value.red), green: CGFloat(value.green), blue: CGFloat(value.blue), alpha: CGFloat(value.alpha))
        }
        let (addedColor, removedColor) = (color(added), color(removed))
        scrollbars.setChangeMarks(marks.map { mark in
            EVDocumentScrollbars.ChangeMark(top: CGFloat(mark.top), bottom: CGFloat(mark.bottom),
                color: mark.flags & UInt32(VIEM_DIFF_MARK_ADDED) != 0 ? addedColor : removedColor)
        }, extent: CGFloat(extent))
        markKeys[key] = (layout, maximum)
    }

    func end() {
        guard handle != 0 else { return }
        surface?.liveDiffSession = nil
        baseSurface?.baseDiffSession = nil
        surface?.diffPresentationDidRefresh = nil
        baseSurface?.diffPresentationDidRefresh = nil
        surface?.diffOpenCollapsedContext = nil
        baseSurface?.diffOpenCollapsedContext = nil
        surface?.codeWordWrapDidChange = nil
        baseSurface?.codeWordWrapDidChange = nil
        surface?.editorView.documentScrollbars.setChangeMarks([], extent: 0)
        markKeys = [:]
        if let document, let view = surface?.session?.viewID {
            _ = viem_diff_clear_view(document.core, view)
        }
        _ = viem_diff_session_destroy(handle)
        handle = 0
        deletionProtection = nil
        // Only this view changed what it shows; give it back.
        if let restoreDisplay, let surface { surface.setDisplay(restoreDisplay) }
        surface?.refreshPresentation()
        document?.diffSessions.removeAll { $0.value == nil || $0.value === self }
        base = nil
    }

    /// Reconcile both scrollbars after scrolling or layout refinement.
    private func mirror(fromNew: Bool) {
        guard aligned, !mirroring, handle != 0, let document, let base, let surface, let baseSurface,
              let newView = surface.session?.viewID, let baseView = baseSurface.session?.viewID else { return }
        mirroring = true
        defer { mirroring = false }
        // Refreshing a side can publish newly measured row heights.
        for _ in 0..<3 {
            var changed: UInt32 = 0
            let status = viem_diff_session_sync_scroll(handle, base.core, baseView, document.core, newView, fromNew ? 1 : 0, &changed)
            guard status == UInt32(VIEM_STATUS_OK) else {
                surface.report(EVCoreFrontendError.core(operation: "Align diff scroll positions", status: status))
                return
            }
            if changed == 0 { break }
            if changed & UInt32(VIEM_DIFF_SCROLL_BASE_CHANGED) != 0 { baseSurface.refreshPresentation() }
            if changed & UInt32(VIEM_DIFF_SCROLL_NEW_CHANGED) != 0 { surface.refreshPresentation() }
        }
    }
}

@MainActor
extension EVEditorSurfaceController: EVInitialDiffPresentation {
    public func deferInitialDiffPresentation(isBase: Bool, lineNumbers: Bool) {
        deferringInitialDiffPresentation = true
        guard lineNumbers else { return }
        loadViewIfNeeded()
        // The first sync will validate the actual layer, scale and style
        // identity. Leave sizing to it if the initial snapshot is unavailable.
        let layer = UInt32(isBase ? VIEM_LINE_NUMBER_DIFF_REMOVED : VIEM_LINE_NUMBER_DIFF_ADDED)
        _ = try? editorView.synchronizeLineNumberWidth(initialDiffUnderlay: layer)
    }

    public func finishInitialDiffPresentation() {
        guard deferringInitialDiffPresentation else { return }
        deferringInitialDiffPresentation = false
        refreshPresentation()
    }
}

@MainActor
extension EVEditorSurfaceController: EVDiffLineNumberControlling {
    public var showsLineNumbers: Bool { (try? session?.number()) ?? false }

    public func setShowsLineNumbers(_ shows: Bool) {
        guard let session, showsLineNumbers != shows else { return }
        performInput { try session.setNumber(shows) }
    }
}
