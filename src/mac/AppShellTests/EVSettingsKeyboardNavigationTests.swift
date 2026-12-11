import AppKit
import XCTest
@testable import ViemAppShell

@MainActor
final class EVSettingsKeyboardNavigationTests: XCTestCase {
  func testSettingsRemembersTheCategoryOnlyForThisRun() throws {
    let configuration = configuration()
    let app = EVApplicationDelegate(configuration: configuration)
    defer { app.settingsWindowController?.close() }
    app.showSettings(nil)
    let sidebar = try XCTUnwrap(app.settingsWindowController?.window?.initialFirstResponder as? NSTableView)
    XCTAssertEqual(sidebar.selectedRow, EVSettingsWindowController.Category.general.rawValue)
    let config = configuration.directory.appendingPathComponent("config.json")
    let before = try Data(contentsOf: config)
    sidebar.selectRowIndexes(IndexSet(integer: EVSettingsWindowController.Category.editing.rawValue),
      byExtendingSelection: false)
    app.settingsWindowController?.close()
    app.showSettings(nil)
    let reopened = try XCTUnwrap(app.settingsWindowController?.window?.initialFirstResponder as? NSTableView)
    XCTAssertEqual(reopened.selectedRow, EVSettingsWindowController.Category.editing.rawValue)
    XCTAssertEqual(try Data(contentsOf: config), before)
    app.showThemeSettings(nil)
    XCTAssertEqual(reopened.selectedRow, EVSettingsWindowController.Category.theme.rawValue)
    app.settingsWindowController?.close()
    let next = EVApplicationDelegate(configuration: EVConfigurationStore(directory: configuration.directory))
    defer { next.settingsWindowController?.close() }
    next.showSettings(nil)
    let fresh = try XCTUnwrap(next.settingsWindowController?.window?.initialFirstResponder as? NSTableView)
    XCTAssertEqual(fresh.selectedRow, EVSettingsWindowController.Category.general.rawValue)
  }

  func testEditingOffersEnabledMarkdownAutodetectionAndPersistsClick() throws {
    let configuration = configuration()
    let settings = settings(configuration)
    defer { settings.close() }
    settings.showWindow(nil)
    let window = try XCTUnwrap(settings.window)
    let sidebar = try XCTUnwrap(descendants(window.contentView).compactMap { $0 as? NSTableView }.first)
    sidebar.selectRowIndexes(IndexSet(integer: EVSettingsWindowController.Category.editing.rawValue), byExtendingSelection: false)
    let checkbox = try XCTUnwrap(descendants(window.contentView).compactMap { $0 as? NSButton }
      .first { $0.title == "Automatically format typed Markdown" })
    XCTAssertEqual(checkbox.state, .on)
    checkbox.performClick(nil)
    XCTAssertFalse(configuration.markdownAutodetect)
    XCTAssertFalse(EVConfigurationStore(directory: configuration.directory).markdownAutodetect)
  }
  private func configuration() -> EVConfigurationStore {
    let directory = FileManager.default.temporaryDirectory.appendingPathComponent("viem-settings-keyboard-\(UUID().uuidString)")
    addTeardownBlock { try? FileManager.default.removeItem(at: directory) }
    return EVConfigurationStore(directory: directory)
  }

  private func settings(_ configuration: EVConfigurationStore) -> EVSettingsWindowController {
    EVSettingsWindowController(store: EVThemeStore(configuration: configuration),
      editingPreferences: EVEditingPreferences(configuration: configuration),
      viewPreferences: EVViewPreferences(configuration: configuration))
  }

  func testMarginTabAndBacktabCommitValuesInDisplayedOrder() throws {
    let configuration = configuration()
    let settings = settings(configuration)
    defer { settings.close() }
    settings.showWindow(nil)
    settings.showViewCategoryForTesting()
    let window = try XCTUnwrap(settings.window)
    window.makeKeyAndOrderFront(nil)
    let fields = try ["top", "left", "bottom", "right"].map { side in
      try field("View \(side) margin", in: window)
    }
    XCTAssertTrue(window.makeFirstResponder(fields[0]))
    for index in 0..<3 {
      let editor = try XCTUnwrap(fields[index].currentEditor() as? NSTextView)
      editor.selectAll(nil)
      editor.insertText(String(20 + index), replacementRange: editor.selectedRange())
      editor.insertTab(nil)
      XCTAssertTrue(fields[index + 1].currentEditor() === window.firstResponder)
    }
    let rightEditor = try XCTUnwrap(fields[3].currentEditor() as? NSTextView)
    rightEditor.selectAll(nil)
    rightEditor.insertText("23", replacementRange: rightEditor.selectedRange())
    for index in stride(from: 3, through: 1, by: -1) {
      let editor = try XCTUnwrap(fields[index].currentEditor() as? NSTextView)
      editor.insertBacktab(nil)
      XCTAssertTrue(fields[index - 1].currentEditor() === window.firstResponder)
    }
    XCTAssertEqual(EVConfigurationStore(directory: configuration.directory).viewMargins,
      EVViewMargins(top: 20, left: 21, bottom: 22, right: 23))
  }

  func testInvalidMarginRevertsAndTabStillAdvances() throws {
    let configuration = configuration()
    let settings = settings(configuration)
    defer { settings.close() }
    settings.showWindow(nil)
    settings.showViewCategoryForTesting()
    let window = try XCTUnwrap(settings.window)
    window.makeKeyAndOrderFront(nil)
    let top = try field("View top margin", in: window)
    let left = try field("View left margin", in: window)
    XCTAssertTrue(window.makeFirstResponder(top))
    let editor = try XCTUnwrap(top.currentEditor() as? NSTextView)
    editor.selectAll(nil)
    editor.insertText("invalid", replacementRange: editor.selectedRange())
    editor.insertTab(nil)
    XCTAssertEqual(top.doubleValue, configuration.viewMargins.top)
    XCTAssertTrue(left.currentEditor() === window.firstResponder)
  }

  func testCategoryChangeCommitsPendingEditAndRebuildsNativeKeyLoop() throws {
    let configuration = configuration()
    let settings = settings(configuration)
    defer { settings.close() }
    settings.showWindow(nil)
    settings.showViewCategoryForTesting()
    let window = try XCTUnwrap(settings.window)
    window.makeKeyAndOrderFront(nil)
    let top = try field("View top margin", in: window)
    XCTAssertTrue(window.makeFirstResponder(top))
    let editor = try XCTUnwrap(top.currentEditor() as? NSTextView)
    editor.selectAll(nil)
    editor.insertText("37", replacementRange: editor.selectedRange())
    let sidebar = try XCTUnwrap(descendants(window.contentView).compactMap { $0 as? NSTableView }.first)
    XCTAssertEqual(sidebar.numberOfRows, 4)
    sidebar.selectRowIndexes(IndexSet(integer: EVSettingsWindowController.Category.editing.rawValue), byExtendingSelection: false)
    XCTAssertEqual(configuration.viewMargins.top, 37)
    let width = try field("Text width (columns)", in: window)
    let autoselect = try XCTUnwrap(descendants(window.contentView).compactMap { $0 as? NSButton }
      .first { $0.accessibilityLabel() == "Allow selection in insert mode" })
    let shiftselect = try XCTUnwrap(descendants(window.contentView).compactMap { $0 as? NSButton }
      .first { $0.accessibilityLabel() == "Use shift-arrow keys to start selection" })
    let smartHome = try XCTUnwrap(descendants(window.contentView).compactMap { $0 as? NSButton }
      .first { $0.accessibilityLabel() == "Smart Home" })
    let tabstop = try field("Indentation tabstop", in: window)
    let shiftwidth = try field("Indentation shiftwidth", in: window)
    XCTAssertEqual(smartHome.state, .on)
    XCTAssertTrue(width.nextKeyView === autoselect)
    XCTAssertTrue(autoselect.nextKeyView === shiftselect)
    XCTAssertTrue(shiftselect.nextKeyView === smartHome)
    XCTAssertTrue(smartHome.nextKeyView === tabstop)
    XCTAssertTrue(tabstop.nextKeyView === shiftwidth)
    XCTAssertTrue(window.makeFirstResponder(width))
    let widthEditor = try XCTUnwrap(width.currentEditor() as? NSTextView)
    widthEditor.selectAll(nil)
    widthEditor.insertText("96", replacementRange: widthEditor.selectedRange())
    widthEditor.insertTab(nil)
    // Checkboxes take focus only when keyboard navigation is enabled in System Settings.
    if autoselect.canBecomeKeyView { XCTAssertTrue(window.firstResponder === autoselect) }
    else { XCTAssertTrue(tabstop.currentEditor() === window.firstResponder) }
    XCTAssertEqual(configuration.textWidth, 96)
    settings.showViewCategoryForTesting()
    let newTop = try field("View top margin", in: window)
    XCTAssertFalse(newTop === top)
    XCTAssertTrue(sidebar.nextKeyView === newTop)
    XCTAssertEqual(newTop.doubleValue, 37)
  }

  private func field(_ label: String, in window: NSWindow) throws -> NSTextField {
    try XCTUnwrap(descendants(window.contentView).compactMap { $0 as? NSTextField }
      .first { $0.accessibilityLabel() == label })
  }

  private func descendants(_ view: NSView?) -> [NSView] {
    guard let view else { return [] }
    return [view] + view.subviews.flatMap { descendants($0) }
  }
}
