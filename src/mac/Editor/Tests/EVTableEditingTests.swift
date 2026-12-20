import AppKit
import CViemCore
import ViemAppShell
import XCTest
@testable import ViemEditor

@MainActor
final class EVTableEditingTests: XCTestCase {
    private final class Pasteboard: EVPasteboardAccess {
        var content: EVClipboardRepresentations?
        var viemGeneration: UInt64 = 1
        var viemIsWritable: Bool { true }
        func viemString() -> String? { content?.plainText }
        func viemCanReadString() -> Bool { content != nil }
        func viemClearContents() -> Int { content = nil; viemGeneration += 1; return Int(viemGeneration) }
        func viemSetString(_ string: String) -> Bool { content = EVClipboardRepresentations(plainText: string); viemGeneration += 1; return true }
        func viemData(forType type: NSPasteboard.PasteboardType) -> Data? {
            type == EVClipboardRepresentations.fragmentType ? content?.fragment : type == .rtf ? content?.richText : nil
        }
        func viemWrite(_ content: EVClipboardRepresentations) -> Bool { self.content = content; viemGeneration += 1; return true }
    }

    private func surface(_ text: String, code: Bool = false) throws -> (EVCoreDocumentBackend, EVEditorSurfaceController, EVCoreViewSession) {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent("viem-tables-\(UUID().uuidString)")
        addTeardownBlock { try? FileManager.default.removeItem(at: directory) }
        let backend = EVCoreDocumentBackend(configuration: EVConfigurationStore(directory: directory))
        try backend.read(source: Data(text.utf8), typeName: code ? EVDocument.codeType : EVDocument.markdownType,
            origin: .file(path: "notes.md", automaticCode: false))
        let surface = try XCTUnwrap(backend.makeEditorSurface() as? EVEditorSurfaceController)
        surface.loadViewIfNeeded(); surface.view.frame = NSRect(x: 0, y: 0, width: 700, height: 400); surface.viewDidLayout()
        return (backend, surface, try XCTUnwrap(surface.session))
    }

    func testInsertTableCountsBodyRowsAndRestoresExactBytesWithUndo() throws {
        let (backend, surface, session) = try surface("Before")
        surface.editorView.setAccessibilitySelectedTextRange(NSRange(location: 6, length: 0))
        let context = try session.tableContext()
        XCTAssertNotEqual(context.flags & UInt32(VIEM_TABLE_CAN_INSERT), 0)
        _ = try session.insertTable(columns: 3, bodyRows: 4, includeHeader: true, expected: context.selection)
        surface.refreshPresentation()
        let after = try session.tableContext()
        XCTAssertEqual(after.columns, 3); XCTAssertEqual(after.rows, 5)
        XCTAssertEqual(after.row, 0); XCTAssertEqual(after.column, 0)
        XCTAssertEqual(surface.viewPresentation.mode, UInt32(VIEM_MODE_INSERT))
        let saved = try backend.serializedSource(typeName: EVDocument.markdownType)
        XCTAssertTrue(String(decoding: saved, as: UTF8.self).contains("| --- | --- | --- |"))
        _ = try session.undo()
        XCTAssertEqual(try backend.serializedSource(typeName: EVDocument.markdownType), Data("Before".utf8))
        _ = try session.redo()
        XCTAssertEqual(try backend.serializedSource(typeName: EVDocument.markdownType), saved)
    }

    func testHeaderlessInsertionMakesFirstRowEditableAndRestoresSource() throws {
        let (backend, surface, session) = try surface("")
        let selection = try session.tableContext().selection
        _ = try session.insertTable(columns: 2, bodyRows: 2, includeHeader: false, expected: selection)
        surface.refreshPresentation()
        let context = try session.tableContext()
        XCTAssertEqual(context.rows, 2)
        XCTAssertEqual(context.columns, 2)
        XCTAssertEqual(context.row, 0)
        XCTAssertEqual(context.flags & UInt32(VIEM_TABLE_HEADER), 0)
        XCTAssertNotEqual(context.flags & UInt32(VIEM_TABLE_HTML), 0)
        let saved = try backend.serializedSource(typeName: EVDocument.markdownType)
        XCTAssertTrue(String(decoding: saved, as: UTF8.self).contains("<td></td>"))
        let key = try XCTUnwrap(NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
            windowNumber: 0, context: nil, characters: "", charactersIgnoringModifiers: "", isARepeat: false, keyCode: 0))
        let menu = try XCTUnwrap(surface.editorView.menu(for: key))
        XCTAssertNotNil(menu.item(withTitle: "Insert row above row 1"))
        XCTAssertNotNil(menu.item(withTitle: "Delete row 1"))
        XCTAssertNotNil(menu.item(withTitle: "Split horizontal"))
        XCTAssertNotNil(menu.item(withTitle: "Split vertical"))
        _ = try session.undo()
        XCTAssertEqual(try backend.serializedSource(typeName: EVDocument.markdownType), Data())
    }

    func testMergeUsesSelectedRectangleInsideButNeverSplitsAnotherCellOutsideIt() throws {
        let text = "| A | B | C |\n| --- | --- | --- |\n| one | two | three |"
        let (backend, surface, session) = try surface(text)
        let editor = surface.editorView
        let snapshot = try XCTUnwrap(surface.layoutSnapshot)
        let cells = snapshot.tableCells.filter { $0.row == 1 }.sorted { $0.column < $1.column }
        XCTAssertEqual(cells.count, 3)
        func menu(_ column: Int) throws -> NSMenu {
            let rect = editor.viewRect(cells[column].rect)
            let point = editor.convert(NSPoint(x: rect.midX, y: rect.midY), to: nil)
            let event = try XCTUnwrap(NSEvent.mouseEvent(with: .rightMouseDown, location: point, modifierFlags: [],
                timestamp: 0, windowNumber: 0, context: nil, eventNumber: 1, clickCount: 1, pressure: 1))
            return try XCTUnwrap(editor.menu(for: event))
        }
        let pointed = try menu(2)
        XCTAssertNotNil(pointed.item(withTitle: "Split horizontal"))
        XCTAssertNotNil(pointed.item(withTitle: "Split vertical"))
        var selection = ViemTableSelection()
        selection.active = 1; selection.table_id = cells[0].table_id
        selection.document_id = snapshot.info.identity.document_id
        selection.document_revision = snapshot.info.identity.document_revision
        selection.anchor_row = 1; selection.active_row = 1; selection.anchor_column = 1; selection.active_column = 0
        _ = try session.selectTableCells(selection)
        surface.refreshPresentation()
        let inside = try menu(1)
        let outside = try menu(2)
        XCTAssertNil(outside.item(withTitle: "Merge cells"))
        for action in ["Split horizontal", "Split vertical"] {
            XCTAssertNil(inside.item(withTitle: action))
            XCTAssertNil(outside.item(withTitle: action))
        }
        XCTAssertEqual(try session.tableSelection().anchor_column, 1)
        let index = try XCTUnwrap(inside.items.firstIndex { $0.title == "Merge cells" })
        inside.performActionForItem(at: index)
        surface.refreshPresentation()
        let merged = try XCTUnwrap(surface.layoutSnapshot?.tableCells.first { $0.row == 1 && $0.column == 0 })
        XCTAssertEqual(merged.column_span, 2)
        XCTAssertEqual(merged.row_span, 1)
        _ = try session.undo()
        XCTAssertEqual(try backend.serializedSource(typeName: EVDocument.markdownType), Data(text.utf8))
    }

    func testBoundaryDeletionStopsAtCellEdgesWithoutEditing() throws {
        let source = "| a | b |\n| - | - |\n| c | d |"
        let (backend, surface, session) = try surface(source)
        surface.performInput { _ = try session.sendText("i") }
        surface.editorView.setAccessibilitySelectedTextRange(NSRange(location: 2, length: 0))
        surface.editorView.doCommand(by: #selector(NSResponder.deleteBackward(_:)))
        XCTAssertEqual(surface.viewPresentation.cursor_utf8_offset, 2)
        XCTAssertEqual(surface.viewPresentation.mode, UInt32(VIEM_MODE_INSERT))
        surface.editorView.setAccessibilitySelectedTextRange(NSRange(location: 1, length: 0))
        surface.editorView.doCommand(by: #selector(NSResponder.deleteForward(_:)))
        XCTAssertEqual(surface.viewPresentation.cursor_utf8_offset, 1)
        XCTAssertEqual(surface.viewPresentation.mode, UInt32(VIEM_MODE_INSERT))
        XCTAssertEqual(try backend.serializedSource(typeName: EVDocument.markdownType), Data(source.utf8))
        XCTAssertFalse(backend.persistenceState.isDirty)
    }

    func testNativeStructuralActionsRetainAlignmentAndUndoExactSpelling() throws {
        let source = "| A | B |\n| :-- | --: |\n| one | two |"
        let (backend, surface, session) = try surface(source)
        let original = try session.tableContext()
        XCTAssertEqual(original.rows, 2); XCTAssertEqual(original.columns, 2)
        XCTAssertNoThrow(try session.tableAction(UInt32(VIEM_TABLE_INSERT_ROW_BELOW), expected: original))
        surface.refreshPresentation()
        XCTAssertEqual(try session.tableContext().rows, 3)
        _ = try session.undo()
        XCTAssertEqual(try backend.serializedSource(typeName: EVDocument.markdownType), Data(source.utf8))
        let context = try session.tableContext()
        XCTAssertNoThrow(try session.tableAction(UInt32(VIEM_TABLE_SET_ALIGNMENT), alignment: UInt32(VIEM_TABLE_ALIGN_CENTER), expected: context))
        XCTAssertEqual(try session.tableContext().alignment, UInt32(VIEM_TABLE_ALIGN_CENTER))
        _ = try session.undo()
        XCTAssertEqual(try backend.serializedSource(typeName: EVDocument.markdownType), Data(source.utf8))
    }

    func testDefaultColumnAlignmentRemovesHTMLAlignmentFromTheContextMenu() throws {
        let source = "<table><tr><td align=\"right\">a</td></tr></table>"
        let (backend, surface, session) = try surface(source)
        let interaction = EVTableInteraction(editor: surface.editorView)
        let event = try XCTUnwrap(NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
            windowNumber: 0, context: nil, characters: "", charactersIgnoringModifiers: "", isARepeat: false, keyCode: 0))
        let menu = NSMenu()
        interaction.appendMenu(to: menu, event: event)
        let align = try XCTUnwrap(menu.items.first { $0.title == "Column 1 alignment" }?.submenu)
        XCTAssertEqual(align.items.first { $0.title == "Right" }?.state, .on)
        align.performActionForItem(at: try XCTUnwrap(align.items.firstIndex { $0.title == "Default" }))
        XCTAssertEqual(try session.tableContext().alignment, UInt32(VIEM_TABLE_ALIGN_UNSPECIFIED))
        XCTAssertEqual(try backend.serializedSource(typeName: EVDocument.markdownType), Data("<table><tr><td>a</td></tr></table>".utf8))
        _ = try session.undo()
        XCTAssertEqual(try backend.serializedSource(typeName: EVDocument.markdownType), Data(source.utf8))
    }

    func testHoverDismissesWhenSelectionChangesAndContextActionsNameTheirTarget() throws {
        let (_, surface, _) = try surface("| Header | Other |\n| --- | --- |\n| body | value |")
        let editor = surface.editorView
        let snapshot = try XCTUnwrap(surface.layoutSnapshot)
        let header = try XCTUnwrap(snapshot.tableCells.first { $0.row == 0 && $0.column == 0 })
        let rect = editor.viewRect(header.rect), table = editor.viewRect(header.table_rect)
        let interaction = EVTableInteraction(editor: editor)
        let widget = try XCTUnwrap(editor.subviews.last as? NSStackView)
        interaction.moved(to: NSPoint(x: rect.midX, y: table.minY))
        XCTAssertFalse(widget.isHidden)
        XCTAssertLessThanOrEqual(widget.frame.minY, rect.maxY + 4, "A flipped widget stays near its cell, even for a long table")
        XCTAssertTrue(widget.arrangedSubviews.contains { $0.accessibilityLabel() == "Column 1 alignment" })
        editor.setAccessibilitySelectedTextRange(NSRange(location: Int(header.text_start), length: 1))
        interaction.invalidate()
        XCTAssertTrue(widget.isHidden, "Caret/selection changes retire the widget's exact expected selection")

        let key = try XCTUnwrap(NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
            windowNumber: 0, context: nil, characters: "", charactersIgnoringModifiers: "", isARepeat: false, keyCode: 0))
        let menu = NSMenu()
        interaction.appendMenu(to: menu, event: key)
        XCTAssertFalse(menu.items.contains { $0.title.hasPrefix("Insert row above") })
        XCTAssertNotNil(menu.item(withTitle: "Delete header row"))
        XCTAssertTrue(menu.items.contains { $0.title == "Insert row below header row" })
        XCTAssertTrue(menu.items.contains { $0.title == "Insert column left of column 1" })
        let align = try XCTUnwrap(menu.items.first { $0.title == "Column 1 alignment" }?.submenu)
        XCTAssertEqual(align.items.map(\.title), ["Default", "Left", "Center", "Right"])
    }

    func testContextMenuDeletesOnlyTheTargetedHTMLHeaderRow() throws {
        let row = "<tr><th>First</th></tr>"
        let source = "<table><thead>\(row)<tr><th>Second</th></tr></thead><tbody><tr><td>Data</td></tr></tbody></table>"
        let (backend, surface, session) = try surface(source)
        let key = try XCTUnwrap(NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
            windowNumber: 0, context: nil, characters: "", charactersIgnoringModifiers: "", isARepeat: false, keyCode: 0))
        let menu = try XCTUnwrap(surface.editorView.menu(for: key))
        menu.performActionForItem(at: try XCTUnwrap(menu.items.firstIndex { $0.title == "Delete row 1" }))
        XCTAssertEqual(try backend.serializedSource(typeName: EVDocument.markdownType),
            Data(source.replacingOccurrences(of: row, with: "").utf8))
        _ = try session.undo()
        XCTAssertEqual(try backend.serializedSource(typeName: EVDocument.markdownType), Data(source.utf8))
    }

    func testSoleHeaderCellHasOneDeleteTableCommand() throws {
        let (backend, surface, _) = try surface("| Header |\n| --- |")
        let key = try XCTUnwrap(NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
            windowNumber: 0, context: nil, characters: "", charactersIgnoringModifiers: "", isARepeat: false, keyCode: 0))
        let menu = try XCTUnwrap(surface.editorView.menu(for: key))
        let deletes = menu.items.indices.filter { menu.items[$0].title == "Delete table" }
        XCTAssertEqual(deletes.count, 1)
        menu.performActionForItem(at: try XCTUnwrap(deletes.first))
        XCTAssertEqual(try backend.serializedSource(typeName: EVDocument.markdownType), Data())
    }

    func testRowHoverWorksOnBothSidesWithoutChangingSelectionAndKeepsItsTargetIntoWidget() throws {
        let text = "| Header | Other |\n| --- | --- |\n| first | one |\n| second | two |\n| third | three |"
        let (backend, surface, session) = try surface(text)
        let editor = surface.editorView
        let snapshot = try XCTUnwrap(surface.layoutSnapshot)
        let rows = snapshot.tableCells.filter { $0.column == 0 }.sorted { $0.row < $1.row }
        XCTAssertEqual(rows.count, 4)
        let selection = try session.listSelection()
        let presentation = surface.viewPresentation
        let interaction = EVTableInteraction(editor: editor)
        let widget = try XCTUnwrap(editor.subviews.last as? NSStackView)
        for right in [false, true] {
            interaction.hide()
            for cell in rows {
                let table = editor.viewRect(cell.table_rect), rect = editor.viewRect(cell.rect)
                let point = NSPoint(x: right ? table.maxX : table.minX, y: rect.midY)
                interaction.moved(to: point)
                XCTAssertFalse(widget.isHidden)
                let labels = widget.arrangedSubviews.compactMap { $0.accessibilityLabel() }
                XCTAssertEqual(labels, cell.row == 0
                    ? ["Delete header row", "Insert row below header row"]
                    : ["Insert row above row \(cell.row + 1)", "Delete row \(cell.row + 1)", "Insert row below row \(cell.row + 1)"])
                if right { XCTAssertGreaterThanOrEqual(widget.frame.minX, table.maxX, "Prefer the side that activated the widget when there is room") }
                // Cross the gap and enter a button without rebuilding or retargeting it.
                let button = try XCTUnwrap(widget.arrangedSubviews.last as? NSButton)
                let entryX = point.x < widget.frame.midX ? widget.frame.minX - 1 : widget.frame.maxX + 1
                interaction.moved(to: NSPoint(x: entryX, y: widget.frame.midY))
                interaction.moved(to: NSPoint(x: widget.frame.midX, y: widget.frame.midY))
                XCTAssertFalse(widget.isHidden)
                XCTAssertTrue(widget.arrangedSubviews.last === button)
                XCTAssertTrue(try session.listSelection().isSameSelection(as: selection))
                XCTAssertEqual(surface.viewPresentation.cursor_utf8_offset, presentation.cursor_utf8_offset)
                XCTAssertEqual(surface.viewPresentation.mode, presentation.mode)
            }
        }
        XCTAssertEqual(try backend.serializedSource(typeName: EVDocument.markdownType), Data(text.utf8))

        interaction.hide()
        let target = try XCTUnwrap(rows.first { $0.row == 1 })
        let rect = editor.viewRect(target.rect), table = editor.viewRect(target.table_rect)
        interaction.moved(to: NSPoint(x: table.maxX + 20, y: rect.midY))
        let insert = try XCTUnwrap(widget.arrangedSubviews.compactMap { $0 as? NSButton }
            .first { $0.accessibilityLabel() == "Insert row below row 2" })
        insert.performClick(nil)
        XCTAssertEqual(try session.tableContext().rows, 5)
        XCTAssertEqual(try session.tableContext().row, 2, "An explicit right-side action affects the hovered row, even when the caret was elsewhere")
        _ = try session.undo()
        XCTAssertEqual(try backend.serializedSource(typeName: EVDocument.markdownType), Data(text.utf8))
    }

    func testHoverInsertionsPlaceTheCaretInTheFirstNewCellWithoutScrolling() async throws {
        let text = String(repeating: "Paragraph.\n\n", count: 80) + "| A | B | C |\n| --- | --- | --- |\n| x | y | z |\n"
            + String(repeating: "\nAfter.\n", count: 40)
        for column in [false, true] {
            let (_, surface, session) = try surface(text)
            let window = EVTestFocusWindow(contentRect: NSRect(x: 100, y: 200, width: 700, height: 400),
                                           styleMask: [.titled], backing: .buffered, defer: false)
            window.isReleasedWhenClosed = false
            window.contentViewController = surface
            window.setKeyWindowForTesting(true)
            defer { window.close() }
            window.makeFirstResponder(surface.editorView)
            func settle() async throws {
                for _ in 0..<500 {
                    if session.backgroundLayout.isIdle && session.tableWidthRefinement.isIdle { return }
                    try await Task.sleep(nanoseconds: 10_000_000)
                }
                XCTFail("background layout did not settle")
            }
            let editor = surface.editorView
            XCTAssertEqual(surface.viewPresentation.cursor_utf8_offset, 0)
            func tableTop() -> CGFloat? {
                surface.layoutSnapshot?.tableCells.first { ($0.row, $0.column) == (0, 0) }.map { editor.viewRect($0.rect).minY }
            }
            var top: CGFloat = 0
            while tableTop().map({ $0 > 120 }) ?? true {
                guard top < 5_000 else { return XCTFail("the table never scrolled into view") }
                top += 40
                surface.requestVerticalViewport(top: top)
            }
            try await settle()
            let interaction = EVTableInteraction(editor: editor)
            let widget = try XCTUnwrap(editor.subviews.last as? NSStackView)
            let cell = try XCTUnwrap(surface.layoutSnapshot?.tableCells.first {
                column ? ($0.row, $0.column) == (0, 1) : ($0.row, $0.column) == (1, 0) })
            let rect = editor.viewRect(cell.rect), table = editor.viewRect(cell.table_rect)
            interaction.moved(to: column ? NSPoint(x: rect.midX, y: table.minY - 1) : NSPoint(x: table.maxX + 20, y: rect.midY))
            let label = column ? "Insert column right of column 2" : "Insert row below row 2"
            let insert = try XCTUnwrap(widget.arrangedSubviews.compactMap { $0 as? NSButton }.first { $0.accessibilityLabel() == label })
            let viewport = surface.viewportState
            let before = try XCTUnwrap(tableTop())
            insert.performClick(nil)
            for settled in [false, true] {
                if settled { try await settle() }
                XCTAssertEqual(surface.viewportState.left, viewport.left, label)
                XCTAssertEqual(try XCTUnwrap(tableTop()), before, accuracy: 0.5, "\(label) keeps the visible table in place")
                let context = try session.tableContext()
                XCTAssertEqual(context.row, column ? 0 : 2, label)
                XCTAssertEqual(context.column, column ? 2 : 0, label)
                XCTAssertEqual(surface.viewPresentation.mode, UInt32(VIEM_MODE_NORMAL), "\(label) leaves Normal mode alone")
            }
        }
    }

    func testRowHoverEdgesCornersAndClippingUseActualTableBoundaries() throws {
        let (_, surface, _) = try surface("| A | B | C |\n| --- | --- | --- |\n| one | two | three |\n| four | five | six |")
        let editor = surface.editorView
        let snapshot = try XCTUnwrap(surface.layoutSnapshot)
        let first = try XCTUnwrap(snapshot.tableCells.first)
        let table = editor.viewRect(first.table_rect)
        let interaction = EVTableInteraction(editor: editor)
        let widget = try XCTUnwrap(editor.subviews.last as? NSStackView)
        func labels(at point: NSPoint) -> [String] {
            interaction.hide(); interaction.moved(to: point)
            return widget.isHidden ? [] : widget.arrangedSubviews.compactMap { $0.accessibilityLabel() }
        }
        XCTAssertTrue(labels(at: NSPoint(x: table.maxX, y: table.minY)).contains("Column 3 alignment"))
        XCTAssertTrue(labels(at: NSPoint(x: table.minX, y: table.minY)).contains("Column 1 alignment"))
        let secondColumn = try XCTUnwrap(snapshot.tableCells.first { $0.row == 0 && $0.column == 1 })
        XCTAssertTrue(labels(at: NSPoint(x: editor.viewRect(secondColumn.rect).minX, y: table.minY)).contains("Column 2 alignment"))
        let secondRow = try XCTUnwrap(snapshot.tableCells.first { $0.row == 1 })
        let secondRect = editor.viewRect(secondRow.rect)
        for x in [table.minX, table.maxX] {
            XCTAssertTrue(labels(at: NSPoint(x: x, y: secondRect.minY)).contains("Delete row 2"))
            XCTAssertTrue(labels(at: NSPoint(x: x, y: table.maxY)).contains("Delete row 3"))
        }
        // Both row zones reach the editor's edges.
        for x in [table.maxX + 21, editor.bounds.maxX - 1, editor.bounds.minX, table.minX] {
            XCTAssertTrue(labels(at: NSPoint(x: x, y: secondRect.midY)).contains("Delete row 2"), "x=\(x)")
            XCTAssertEqual(editor.isRowSelectionPoint(NSPoint(x: x, y: secondRect.midY)), x <= table.minX, "x=\(x)")
        }
        XCTAssertTrue(labels(at: NSPoint(x: table.minX + 2, y: secondRect.midY)).isEmpty)
        XCTAssertTrue(labels(at: NSPoint(x: table.maxX - 2, y: secondRect.midY)).isEmpty)

        let bounds = editor.bounds
        defer { editor.bounds = bounds }
        editor.bounds.size.width = table.maxX + 25
        XCTAssertTrue(labels(at: NSPoint(x: table.maxX, y: secondRect.midY)).contains("Delete row 2"))
        XCTAssertGreaterThanOrEqual(widget.frame.minX, editor.bounds.minX)
        XCTAssertLessThanOrEqual(widget.frame.maxX, editor.bounds.maxX)
        editor.bounds.size.width = table.maxX - 10
        XCTAssertTrue(labels(at: NSPoint(x: editor.bounds.maxX - 1, y: secondRect.midY)).isEmpty,
            "A clipped right edge does not become a hotspot at the viewport boundary")
        XCTAssertTrue(labels(at: NSPoint(x: table.maxX, y: secondRect.midY)).isEmpty,
            "Offscreen table geometry cannot activate a widget")
    }

    private func buttons(_ widget: NSStackView) -> [String] { widget.arrangedSubviews.compactMap { $0.accessibilityLabel() } }
    private func press(_ label: String, in widget: NSStackView) throws {
        try XCTUnwrap(widget.arrangedSubviews.compactMap { $0 as? NSButton }.first { $0.accessibilityLabel() == label }).performClick(nil)
    }

    func testSelectedRowsShowGroupControlsAtTheActiveRowAndInsertionsKeepTheSelection() throws {
        let text = "| A | B |\n| --- | --- |\n| one | 1 |\n| two | 2 |\n| three | 3 |"
        let (backend, surface, session) = try surface(text)
        let editor = surface.editorView
        let snapshot = try XCTUnwrap(surface.layoutSnapshot)
        let interaction = EVTableInteraction(editor: editor)
        let widget = try XCTUnwrap(editor.subviews.last as? NSStackView)
        let first = try XCTUnwrap(snapshot.tableCells.first { $0.row == 1 })
        let second = try XCTUnwrap(snapshot.tableCells.first { $0.row == 2 })
        let margin = NSPoint(x: editor.textViewportRect.minX + 1, y: editor.viewRect(first.rect).midY)
        XCTAssertTrue(editor.isRowSelectionPoint(margin))
        XCTAssertTrue(editor.pointerCursor(at: margin) === EVLineNumberGutter.selectionCursor)
        _ = try session.selectPointerRow(y: CGFloat(first.rect.y + first.rect.height / 2), in: snapshot.info, extending: false)
        _ = try session.selectPointerRow(y: CGFloat(second.rect.y + second.rect.height / 2), in: snapshot.info, extending: true)
        surface.refreshPresentation(); interaction.invalidate()
        XCTAssertFalse(widget.isHidden)
        XCTAssertEqual(buttons(widget), ["Insert row above rows 2–3", "Delete rows 2–3", "Insert row below rows 2–3"])
        XCTAssertEqual(widget.frame.midY, editor.viewRect(second.rect).midY, accuracy: 1, "Controls follow the active row")
        interaction.moved(to: NSPoint(x: margin.x, y: editor.viewRect(snapshot.tableCells.first { $0.row == 3 }!.rect).midY))
        XCTAssertEqual(buttons(widget), ["Insert row above rows 2–3", "Delete rows 2–3", "Insert row below rows 2–3"],
            "Hovering another row keeps the selection's controls")

        try press("Insert row above rows 2–3", in: widget)
        surface.refreshPresentation()
        let selection = try session.tableSelection()
        XCTAssertEqual([selection.anchor_row, selection.active_row].sorted(), [2, 3])
        XCTAssertEqual(surface.viewPresentation.mode, UInt32(VIEM_MODE_VISUAL_LINE))
        XCTAssertEqual(try session.tableContext().rows, 5)
        XCTAssertEqual(buttons(widget), ["Insert row above rows 3–4", "Delete rows 3–4", "Insert row below rows 3–4"])
        try press("Delete rows 3–4", in: widget)
        surface.refreshPresentation()
        XCTAssertEqual(try session.tableSelection().active, 0)
        XCTAssertTrue(widget.isHidden)
        XCTAssertEqual(try backend.serializedSource(typeName: EVDocument.markdownType),
            Data("| A | B |\n| --- | --- |\n|  |  |\n| three | 3 |".utf8))
    }

    func testDeletingSelectedRowsIncludingTheHeaderPreservesRemainingDataInHTML() throws {
        let source = "| A | B |\n| --- | --- |\n| one | 1 |\n| two | 2 |"
        let (backend, surface, session) = try surface(source)
        let editor = surface.editorView
        let snapshot = try XCTUnwrap(surface.layoutSnapshot)
        let interaction = EVTableInteraction(editor: editor)
        let widget = try XCTUnwrap(editor.subviews.last as? NSStackView)
        for (row, y) in [(0, false), (1, true)] {
            let cell = try XCTUnwrap(snapshot.tableCells.first { $0.row == row })
            _ = try session.selectPointerRow(y: CGFloat(cell.rect.y + cell.rect.height / 2), in: snapshot.info, extending: y)
        }
        surface.refreshPresentation(); interaction.invalidate()
        XCTAssertEqual(buttons(widget), ["Delete rows 1–2", "Insert row below rows 1–2"])
        try press("Delete rows 1–2", in: widget)
        XCTAssertEqual(try session.tableSelection().active, 0)
        let context = try session.tableContext()
        XCTAssertEqual(context.rows, 1)
        XCTAssertNotEqual(context.flags & UInt32(VIEM_TABLE_HTML), 0)
        XCTAssertEqual(context.flags & UInt32(VIEM_TABLE_HEADER), 0)
        XCTAssertEqual(try backend.formattedText(), "two\n2")
        _ = try session.undo()
        XCTAssertEqual(try backend.serializedSource(typeName: EVDocument.markdownType), Data(source.utf8))
    }

    func testColumnStripSelectsColumnsAndShowsGroupControlsAtTheLastColumn() throws {
        let text = "Intro\n\nRoom above\n\n| A | B | C |\n| :-- | :-: | --: |\n| one | two | three |\n| four | five | six |"
        let (backend, surface, session) = try surface(text)
        let editor = surface.editorView
        let snapshot = try XCTUnwrap(surface.layoutSnapshot)
        let interaction = EVTableInteraction(editor: editor)
        let widget = try XCTUnwrap(editor.subviews.last as? NSStackView)
        func strip(_ column: UInt64) throws -> NSPoint {
            let cell = try XCTUnwrap(snapshot.tableCells.first { $0.row == 0 && $0.column == column })
            return NSPoint(x: editor.viewRect(cell.rect).midX, y: editor.viewRect(cell.table_rect).minY - 1)
        }
        XCTAssertTrue(editor.pointerCursor(at: try strip(1)) === EVTableInteraction.columnSelectionCursor)
        XCTAssertFalse(editor.pointerCursor(at: NSPoint(x: try strip(1).x, y: try strip(1).y + 8)) === EVTableInteraction.columnSelectionCursor)
        XCTAssertEqual(EVTableInteraction.columnSelectionCursor.hotSpot, NSPoint(x: 7.5, y: 19))

        XCTAssertTrue(interaction.beginColumnSelection(at: try strip(1)))
        interaction.dragColumns(to: try strip(2))
        XCTAssertTrue(widget.isHidden, "Controls wait for the gesture to end")
        interaction.endColumnSelection()
        let selection = try session.tableSelection()
        XCTAssertEqual([selection.anchor_column, selection.active_column], [1, 2])
        XCTAssertEqual([selection.anchor_row, selection.active_row], [0, 2])
        let bottom = try XCTUnwrap(snapshot.tableCells.first { $0.row == 2 && $0.column == 2 })
        XCTAssertEqual(surface.viewPresentation.cursor_utf8_offset, bottom.text_end,
            "Like row selection, a rightward drag puts the caret at the end of the last selected cell")
        XCTAssertEqual(buttons(widget), ["Insert column left of columns 2–3", "Columns 2–3 alignment", "Delete columns 2–3",
            "Insert column right of columns 2–3"])
        let last = try XCTUnwrap(snapshot.tableCells.first { $0.row == 0 && $0.column == 2 })
        XCTAssertEqual(widget.frame.midX, editor.viewRect(last.rect).midX, accuracy: 1)
        XCTAssertLessThanOrEqual(widget.frame.maxY, editor.viewRect(last.table_rect).minY)

        // Alignment applies to every selected column and keeps the selection.
        let key = try XCTUnwrap(NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
            windowNumber: 0, context: nil, characters: "", charactersIgnoringModifiers: "", isARepeat: false, keyCode: 0))
        let menu = NSMenu()
        interaction.appendMenu(to: menu, event: key)
        XCTAssertFalse(menu.items.contains { $0.title.hasPrefix("Delete row") || $0.title.hasPrefix("Insert row") })
        let align = try XCTUnwrap(menu.items.first { $0.title == "Columns 2–3 alignment" }?.submenu)
        XCTAssertEqual(align.items.map(\.state), [.off, .off, .off, .off], "Mixed alignments mark no choice")
        align.performActionForItem(at: try XCTUnwrap(align.items.firstIndex { $0.title == "Center" }))
        surface.refreshPresentation()
        XCTAssertTrue(String(decoding: try backend.serializedSource(typeName: EVDocument.markdownType), as: UTF8.self)
            .contains("| :-- | :-: | :--: |"))
        XCTAssertEqual(try session.tableContext().alignment, UInt32(VIEM_TABLE_ALIGN_CENTER))
        XCTAssertEqual([try session.tableSelection().anchor_column, try session.tableSelection().active_column], [1, 2])
        interaction.invalidate()
        XCTAssertEqual(buttons(widget)[1], "Columns 2–3 alignment")

        try press("Insert column right of columns 2–3", in: widget)
        surface.refreshPresentation()
        XCTAssertEqual(try session.tableContext().columns, 4)
        XCTAssertEqual([try session.tableSelection().anchor_column, try session.tableSelection().active_column], [1, 2])
        try press("Delete columns 2–3", in: widget)
        XCTAssertEqual(try backend.serializedSource(typeName: EVDocument.markdownType),
            Data("Intro\n\nRoom above\n\n| A |   |\n| :-- | :---: |\n| one |   |\n| four |   |".utf8))

        // A single selected column keeps its alignment control.
        _ = try session.undo(); surface.refreshPresentation()
        let current = try XCTUnwrap(surface.layoutSnapshot)
        let header = try XCTUnwrap(current.tableCells.first { $0.row == 0 && $0.column == 0 })
        XCTAssertTrue(interaction.beginColumnSelection(at: NSPoint(x: editor.viewRect(header.rect).midX, y: editor.viewRect(header.table_rect).minY)))
        interaction.endColumnSelection()
        XCTAssertEqual(buttons(widget), ["Insert column left of column 1", "Column 1 alignment", "Delete column 1", "Insert column right of column 1"])

        // A leftward drag puts the caret at the start of the first column's header.
        let third = try XCTUnwrap(current.tableCells.first { $0.row == 0 && $0.column == 2 })
        XCTAssertTrue(interaction.beginColumnSelection(at: NSPoint(x: editor.viewRect(third.rect).midX, y: editor.viewRect(third.table_rect).minY)))
        let second = try XCTUnwrap(current.tableCells.first { $0.row == 0 && $0.column == 1 })
        interaction.dragColumns(to: NSPoint(x: editor.viewRect(second.rect).midX, y: editor.viewRect(second.table_rect).minY))
        interaction.endColumnSelection()
        XCTAssertEqual(surface.viewPresentation.cursor_utf8_offset, second.text_start)
        XCTAssertEqual(buttons(widget).first, "Insert column left of columns 2–3")
    }

    func testRowHoverDoesNotShowWidgetsWithPreviewOff() throws {
        let (_, surface, _) = try surface("| A | B |\n| --- | --- |\n| one | two |")
        let editor = surface.editorView
        let interaction = EVTableInteraction(editor: editor)
        let widget = try XCTUnwrap(editor.subviews.last as? NSStackView)
        let cells = try XCTUnwrap(surface.layoutSnapshot).tableCells
        XCTAssertFalse(cells.isEmpty)
        surface.formattingToolbar.formattedView.performClick(nil)
        for cell in cells {
            let table = editor.viewRect(cell.table_rect), rect = editor.viewRect(cell.rect)
            for x in [table.minX, table.maxX, table.maxX + 10] {
                interaction.moved(to: NSPoint(x: x, y: rect.midY))
                XCTAssertTrue(widget.isHidden)
            }
        }
    }

    func testAccessibleDeleteHeaderRowKeepsBodyAsData() throws {
        let source = "| Head |\n| --- |\n| Body |"
        let (backend, surface, session) = try surface(source)
        let window = EVTestFocusWindow(contentRect: NSRect(x: 100, y: 200, width: 700, height: 400),
                                       styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentViewController = surface
        defer { window.close() }
        surface.refreshPresentation()
        let interaction = EVTableInteraction(editor: surface.editorView)
        let table = try XCTUnwrap(interaction.accessibilityTables().first)
        let rows = try XCTUnwrap(table.accessibilityRows() as? [NSAccessibilityElement])
        let first = try XCTUnwrap(rows.first?.accessibilityChildren() as? [NSAccessibilityElement])
        let actions = try XCTUnwrap(first.first?.accessibilityCustomActions())
        let handler = try XCTUnwrap(actions.first { $0.name == "Delete header row" }?.handler)
        XCTAssertTrue(handler())
        XCTAssertEqual(try backend.formattedText(), "Body")
        let context = try session.tableContext()
        XCTAssertNotEqual(context.flags & UInt32(VIEM_TABLE_HTML), 0)
        XCTAssertEqual(context.flags & UInt32(VIEM_TABLE_HEADER), 0)
        _ = try session.undo()
        XCTAssertEqual(try backend.serializedSource(typeName: EVDocument.markdownType), Data(source.utf8))
    }

    func testAccessibleHeadersUseExplicitIDsAndReuseSpanningOrigins() throws {
        let (_, surface, _) = try surface("""
            <table>
            <tr><th colspan="2" id="a">A</th><th id="b">B</th></tr>
            <tr><th scope="row" id="r">R</th><td headers="r b missing">X</td><td>Y</td></tr>
            </table>
            """)
        let window = EVTestFocusWindow(contentRect: NSRect(x: 100, y: 200, width: 700, height: 400),
                                       styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentViewController = surface
        defer { window.close() }
        surface.refreshPresentation()
        let interaction = EVTableInteraction(editor: surface.editorView)
        let table = try XCTUnwrap(interaction.accessibilityTables().first)
        let rows = try XCTUnwrap(table.accessibilityRows() as? [NSAccessibilityElement])
        let first = try XCTUnwrap(rows.first?.accessibilityChildren() as? [NSAccessibilityElement])
        let second = try XCTUnwrap(rows.last?.accessibilityChildren() as? [NSAccessibilityElement])
        XCTAssertEqual(first.count, 2)
        XCTAssertEqual(first.first?.accessibilityColumnIndexRange(), NSRange(location: 0, length: 2))
        let x = try XCTUnwrap(second.first { ($0.accessibilityValue() as? String) == "X" })
        let rowHeaders = try XCTUnwrap(x.accessibilityRowHeaderUIElements() as? [NSAccessibilityElement])
        let columnHeaders = try XCTUnwrap(x.accessibilityColumnHeaderUIElements() as? [NSAccessibilityElement])
        XCTAssertEqual(rowHeaders.count, 1)
        XCTAssertEqual(columnHeaders.count, 1)
        XCTAssertTrue(rowHeaders.first === second.first)
        XCTAssertTrue(columnHeaders.first === first.last)
    }

    func testTypingInAnAutoSizedCellStaysOnOneLineWithRoomToGrow() throws {
        let row = "<tr><td></td><td></td><td></td><td></td><td></td></tr>"
        let (backend, surface, session) = try surface("<table>\(row)\(row)\(row)</table>")
        try session.setWrap(true)
        try session.setScale(1.15)
        let initial = try session.layoutExport()
        let cell = try XCTUnwrap(initial.tableCells.first { $0.row == 0 && $0.column == 1 })
        var point = ViemLayoutCaretPoint()
        point.document_revision = initial.info.identity.document_revision
        point.text_offset = cell.text_start
        point.affinity = UInt32(VIEM_BOUNDARY_AFFINITY_DOWNSTREAM)
        _ = try session.placeCursor(point, extendSelection: false)
        try session.sendKey(kind: UInt32(VIEM_KEY_CHARACTER), codepoint: 105) // i
        var typed = ""
        for letter in "good men to come to " {
            typed.append(letter)
            try session.sendText(String(letter))
            surface.refreshPresentation()
            let snapshot = try XCTUnwrap(surface.layoutSnapshot)
            let current = try XCTUnwrap(snapshot.tableCells.first { $0.row == 0 && $0.column == 1 })
            XCTAssertEqual(current.text_end - current.text_start, UInt64(typed.utf8.count))
            let lines = snapshot.rows.filter { $0.text_start >= current.text_start && $0.text_start < current.text_end }
            XCTAssertEqual(lines.count, 1, "Unexpected wrap after '\(typed)'")
            XCTAssertFalse(surface.editorView.documentScrollbars.horizontalAvailable)
        }
        XCTAssertTrue(try backend.formattedText().contains(typed))
    }

    func testWrappedBodyCellKeepsOneSelectionAndOneRowControl() throws {
        let prose = String(repeating: "some words ", count: 20)
        let (_, surface, session) = try surface("| A | B |\n| --- | --- |\n| \(prose) | short |")
        surface.performInput { _ = try session.setWrap(true) }
        let editor = surface.editorView
        let snapshot = try XCTUnwrap(surface.layoutSnapshot)
        let bodies = snapshot.tableCells.filter { $0.row == 1 && $0.column == 0 }
        XCTAssertEqual(bodies.count, 1)
        let body = try XCTUnwrap(bodies.first)
        let rect = editor.viewRect(body.rect)
        let header = try XCTUnwrap(snapshot.tableCells.first { $0.row == 0 })
        XCTAssertGreaterThan(rect.height, editor.viewRect(header.rect).height)
        XCTAssertFalse(editor.documentScrollbars.horizontalAvailable)
        let interaction = EVTableInteraction(editor: editor)
        let widget = try XCTUnwrap(editor.subviews.last as? NSStackView)
        interaction.moved(to: NSPoint(x: rect.minX, y: rect.maxY - 2))
        XCTAssertFalse(widget.isHidden)
        XCTAssertTrue(buttons(widget).contains("Delete row 2"))
        XCTAssertEqual(widget.frame.midY, rect.midY, accuracy: 1)

        var selection = ViemTableSelection()
        selection.active = 1; selection.document_id = snapshot.info.identity.document_id
        selection.document_revision = snapshot.info.identity.document_revision; selection.table_id = body.table_id
        selection.anchor_row = 1; selection.active_row = 1
        _ = try session.selectTableCells(selection)
        surface.refreshPresentation()
        XCTAssertEqual(editor.selectionRectsForDrawing(in: try XCTUnwrap(surface.layoutSnapshot)), [rect])
        surface.performInput { _ = try session.setWrap(false) }
        XCTAssertTrue(editor.documentScrollbars.horizontalAvailable)
    }

    func testSpanningEdgeDoesNotHideIndividualRowAndColumnControls() throws {
        let (_, surface, _) = try surface("""
            <table>
            <tr><td colspan="2">above</td></tr>
            <tr><td rowspan="2">left</td><td>middle</td></tr>
            <tr><td>below</td></tr>
            </table>
            """)
        let editor = surface.editorView
        let snapshot = try XCTUnwrap(surface.layoutSnapshot)
        let corner = try XCTUnwrap(snapshot.tableCells.first { $0.row == 2 && $0.column == 1 })
        let rect = editor.viewRect(corner.rect), table = editor.viewRect(corner.table_rect)
        let interaction = EVTableInteraction(editor: editor)
        let widget = try XCTUnwrap(editor.subviews.last as? NSStackView)
        let top = NSPoint(x: rect.midX, y: table.minY)
        XCTAssertEqual(interaction.columnSelectionCell(at: top)?.column, 1)
        interaction.moved(to: top)
        XCTAssertTrue(buttons(widget).contains("Column 2 alignment"))
        interaction.hide()
        interaction.moved(to: NSPoint(x: table.minX, y: rect.midY))
        XCTAssertTrue(buttons(widget).contains("Delete row 3"))
    }

    func testTableGeometryAndCellSelectionRemainPortableAndDisableBlockControls() throws {
        let (_, surface, session) = try surface("| A | B |\n| --- | --- |\n| one | two |")
        let snapshot = try session.layoutExport()
        XCTAssertEqual(snapshot.tableCells.count, 4)
        let first = try XCTUnwrap(snapshot.tableCells.first)
        let second = try XCTUnwrap(snapshot.tableCells.first { $0.row == 0 && $0.column == 1 })
        XCTAssertEqual(first.rect.y, second.rect.y, accuracy: 0.01)
        XCTAssertGreaterThan(second.rect.x, first.rect.x)
        var selection = ViemTableSelection()
        selection.active = 1; selection.document_id = snapshot.info.identity.document_id; selection.document_revision = snapshot.info.identity.document_revision
        selection.table_id = first.table_id; selection.anchor_row = 0; selection.anchor_column = 0; selection.active_row = 1; selection.active_column = 1
        _ = try session.selectTableCells(selection)
        surface.refreshPresentation()
        XCTAssertEqual(try session.tableSelection().active, 1)
        XCTAssertFalse(surface.formattingToolbar.paragraphStyle.isEnabled)
        XCTAssertFalse(surface.formattingToolbar.commandButtons[.bulletedList]?.isEnabled ?? true)
        XCTAssertFalse(surface.formattingToolbar.codeBlock.isHiddenOrHasHiddenAncestor)
        XCTAssertFalse(surface.formattingToolbar.codeBlock.isEnabled)
        selection.anchor_column = 1
        _ = try session.selectTableCells(selection)
        surface.refreshPresentation()
        XCTAssertEqual(surface.editorView.accessibilitySelectedText(), "B\ntwo")
        XCTAssertEqual(surface.editorView.accessibilitySelectedTextRanges()?.count, 2)
        let current = try XCTUnwrap(surface.layoutSnapshot)
        let rectangles = surface.editorView.selectionRectsForDrawing(in: current)
        XCTAssertEqual(rectangles.count, 2)
        for (rect, cell) in zip(rectangles, current.tableCells.filter { $0.column == 1 }) {
            XCTAssertEqual(rect, surface.editorView.viewRect(cell.rect), "Selection damage includes padding and empty cell area")
        }

    }
    func testIdleTableWidthsRefineOnWorkerAndStopWithoutChangingSourceOrCaret() async throws {
        let source = "| A | B |\n| --- | --- |\n" + (0..<2000).map { "| row \($0) | \($0 == 1999 ? String(repeating: "wide ", count: 30) : "small") |" }.joined(separator: "\n")
        let (backend, surface, session) = try surface(source)
        let before = surface.viewPresentation
        for _ in 0..<100 {
            if session.tableWidthRefinement.started > 0 { break }
            await Task.yield()
        }
        // A small viewport change must cancel its captured visible request,
        // then resume discovery rather than treating stale work as a failure.
        _ = try session.setViewportOrigin(left: 0, top: 6)
        surface.refreshPresentation()
        let viewport = surface.viewportState
        for _ in 0..<750 {
            if session.tableWidthRefinement.isIdle && session.tableWidthRefinement.started > 0 { break }
            try await Task.sleep(nanoseconds: 20_000_000)
        }
        XCTAssertTrue(session.tableWidthRefinement.isIdle)
        XCTAssertNil(session.tableWidthRefinement.lastError)
        XCTAssertGreaterThan(session.tableWidthRefinement.installed, 0, "started=\(session.tableWidthRefinement.started), discarded=\(session.tableWidthRefinement.discarded)")
        XCTAssertEqual(surface.viewPresentation.cursor_utf8_offset, before.cursor_utf8_offset)
        XCTAssertEqual(surface.viewportState.top, viewport.top, accuracy: 0.01)
        XCTAssertEqual(try backend.serializedSource(typeName: EVDocument.markdownType), Data(source.utf8))
        let started = session.tableWidthRefinement.started
        surface.refreshPresentation()
        try await Task.sleep(nanoseconds: 50_000_000)
        XCTAssertEqual(session.tableWidthRefinement.started, started, "Idle does not poll or repeat completed discovery")
        session.detach()
    }

    func testNativeCutPasteRoundTripsStyledRectangleWithBreaksAndEmptyCells() throws {
        let text = "# Table interaction test\n\n| Feature | Example | Status |\n| :--- | :---: | ---: |\n| Bold | **bold**<br>Hello, world! | ready |\n| Italic | *italic* | test |\n| Empty | | |\n\nAfter the table.\n"
        for insertMode in [false, true] {
            let (backend, surface, session) = try surface(text)
            let clipboard = Pasteboard(); surface.pasteboard = clipboard
            if insertMode { _ = try session.sendKey(kind: UInt32(VIEM_KEY_CHARACTER), codepoint: 105) }
            let before = try backend.formattedText()
            let snapshot = try session.layoutExport()
            let cell = try XCTUnwrap(snapshot.tableCells.first { $0.row == 1 && $0.column == 1 })
            var selected = ViemTableSelection()
            selected.active = 1; selected.document_id = snapshot.info.identity.document_id; selected.document_revision = snapshot.info.identity.document_revision
            selected.table_id = cell.table_id; selected.anchor_row = 1; selected.anchor_column = 1; selected.active_row = 3; selected.active_column = 2
            _ = try session.selectTableCells(selected); surface.refreshPresentation()
            surface.editorView.cutDocumentSelection(nil)
            XCTAssertEqual(surface.statusBarState.message, "", "cut, insert=\(insertMode)")
            XCTAssertNotNil(clipboard.content?.fragment)
            let payload = try XCTUnwrap(clipboard.content?.fragment)
            let json = try XCTUnwrap(JSONSerialization.jsonObject(with: payload) as? [String: Any])
            XCTAssertEqual(json["plain_text"] as? String, clipboard.content?.plainText)
            let matrix = try XCTUnwrap(json["table_cells"] as? [[[String: Any]]])
            XCTAssertEqual(matrix.count, 3); XCTAssertTrue(matrix.allSatisfy { $0.count == 2 })
            XCTAssertEqual(matrix[0][0]["plain_text"] as? String, "bold\nHello, world!")
            XCTAssertEqual(try session.tableContext().row, 1)
            XCTAssertEqual(try session.tableContext().column, 1)

            XCTAssertFalse(try backend.formattedText().contains("Hello, world!"))
            surface.editorView.pasteIntoDocument(nil)
            XCTAssertEqual(surface.statusBarState.message, "", "paste, insert=\(insertMode)")
            XCTAssertEqual(try backend.formattedText(), before, "insert=\(insertMode)")
            let pastedSource = try backend.serializedSource(typeName: EVDocument.markdownType)
            surface.refreshPresentation()
            let current = try XCTUnwrap(surface.layoutSnapshot)
            let pastedCell = try XCTUnwrap(current.tableCells.first { $0.row == 1 && $0.column == 1 })
            surface.editorView.setAccessibilitySelectedTextRange(NSRange(location: Int(pastedCell.text_start),
                length: Int(pastedCell.text_end - pastedCell.text_start)))
            surface.refreshPresentation()
            XCTAssertEqual(surface.editorView.accessibilitySelectedText(), "bold\nHello, world!",
                "AX selection must target the pasted multiline cell; requested=\(pastedCell.text_start)..<\(pastedCell.text_end), actual=\(surface.selectedUTF8Ranges()), rows=\(current.rows.map { ($0.text_start, $0.text_end, $0.flags) })")
            for (command, style) in [(EVMenuCommand.bold, UInt32(VIEM_SEMANTIC_STYLE_STRONG)),
                                     (.italic, UInt32(VIEM_SEMANTIC_STYLE_EMPHASIS))] {
                surface.editorView.setAccessibilitySelectedTextRange(NSRange(location: Int(pastedCell.text_start),
                    length: Int(pastedCell.text_end - pastedCell.text_start)))
                surface.refreshPresentation()
                let capability = try session.semanticStylePresentation(style)
                XCTAssertNotEqual(capability.flags & UInt32(VIEM_SEMANTIC_STYLE_CAN_SET), 0,
                    "Multiline cell style \(style) must remain available after paste: flags=\(capability.flags), kind=\(capability.selection.kind), range=\(capability.selection.text_start)..<\(capability.selection.text_end)\n\(String(decoding: pastedSource, as: UTF8.self))")
                XCTAssertTrue(surface.presentation(for: command).isEnabled)
                _ = try session.setSemanticStyle(style, enabled: true, expected: capability.selection)
                surface.refreshPresentation()
                let applied = try session.semanticStylePresentation(style)
                let styledSource = try backend.serializedSource(typeName: EVDocument.markdownType)
                XCTAssertEqual(applied.state, UInt32(VIEM_SEMANTIC_STYLE_STATE_ON),
                    "style=\(style), before=\(capability.selection.text_start)..<\(capability.selection.text_end), after=\(applied.selection.text_start)..<\(applied.selection.text_end), selected=\(surface.selectedUTF8Ranges())\n\(String(decoding: styledSource, as: UTF8.self))")
                _ = try session.undo(); surface.refreshPresentation()
                XCTAssertEqual(try backend.serializedSource(typeName: EVDocument.markdownType), pastedSource)
            }
        }
    }

}
