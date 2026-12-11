import AppKit
import XCTest

@testable import ViemAppShell

@MainActor
final class EVEditingPreferencesTests: XCTestCase {
  func testSelectionCheckboxesDefaultOnAndPersistIndependently() throws {
    let directory = FileManager.default.temporaryDirectory.appendingPathComponent("viem-selection-settings-\(UUID().uuidString)")
    addTeardownBlock { try? FileManager.default.removeItem(at: directory) }
    let configuration = EVConfigurationStore(directory: directory)
    let preferences = EVEditingPreferences(configuration: configuration)
    let settings = EVSettingsWindowController(store: EVThemeStore(configuration: configuration), editingPreferences: preferences)
    defer { settings.close() }
    settings.showWindow(nil)
    let window = try XCTUnwrap(settings.window)
    let sidebar = try XCTUnwrap(descendants(window.contentView).first { $0 is NSTableView } as? NSTableView)
    sidebar.selectRowIndexes(IndexSet(integer: EVSettingsWindowController.Category.editing.rawValue), byExtendingSelection: false)
    let insert = try XCTUnwrap(descendants(window.contentView).first { $0.accessibilityLabel() == "Allow selection in insert mode" } as? NSButton)
    let shift = try XCTUnwrap(descendants(window.contentView).first { $0.accessibilityLabel() == "Use shift-arrow keys to start selection" } as? NSButton)
    XCTAssertEqual(insert.state, .on)
    XCTAssertEqual(shift.state, .on)
    insert.performClick(nil)
    XCTAssertFalse(preferences.autoselect)
    XCTAssertTrue(preferences.shiftselect)
    XCTAssertFalse(EVConfigurationStore(directory: directory).autoselect)
    XCTAssertTrue(EVConfigurationStore(directory: directory).shiftselect)
    shift.performClick(nil)
    XCTAssertFalse(preferences.shiftselect)
    XCTAssertFalse(EVConfigurationStore(directory: directory).shiftselect)
    preferences.setAutoselect(true)
    XCTAssertEqual(insert.state, .on)
    XCTAssertEqual(shift.state, .off)
    preferences.setShiftselect(true)
    XCTAssertEqual(shift.state, .on)
    XCTAssertTrue(EVConfigurationStore(directory: directory).autoselect)
    XCTAssertTrue(EVConfigurationStore(directory: directory).shiftselect)
  }

  func testCaretHoverDefaultsOnPersistsAndTracksSettingsCheckbox() throws {
    let directory = FileManager.default.temporaryDirectory.appendingPathComponent("viem-hover-settings-\(UUID().uuidString)")
    addTeardownBlock { try? FileManager.default.removeItem(at: directory) }
    let configuration = EVConfigurationStore(directory: directory)
    let preferences = EVEditingPreferences(configuration: configuration)
    XCTAssertTrue(preferences.caretHoverEffect)
    let settings = EVSettingsWindowController(store: EVThemeStore(configuration: configuration), editingPreferences: preferences)
    defer { settings.close() }
    settings.showWindow(nil)
    let window = try XCTUnwrap(settings.window)
    let sidebar = try XCTUnwrap(descendants(window.contentView).first { $0 is NSTableView } as? NSTableView)
    sidebar.selectRowIndexes(IndexSet(integer: EVSettingsWindowController.Category.editing.rawValue), byExtendingSelection: false)
    let checkbox = try XCTUnwrap(descendants(window.contentView).first { $0.accessibilityLabel() == "Caret hover effect" } as? NSButton)
    XCTAssertEqual(checkbox.state, .on)
    checkbox.performClick(nil)
    XCTAssertFalse(preferences.caretHoverEffect)
    XCTAssertFalse(EVConfigurationStore(directory: directory).caretHoverEffect)
    preferences.setCaretHoverEffect(true)
    XCTAssertEqual(checkbox.state, .on)
    XCTAssertTrue(EVConfigurationStore(directory: directory).caretHoverEffect)
  }

  func testSmartQuotesDefaultsOnPersistsAndNotifiesOnlyOnChanges() throws {
    let suite = "viem-editing-test-\(UUID().uuidString)"
    let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
    let configDirectory = FileManager.default.temporaryDirectory.appendingPathComponent("viem-config-test-\(UUID().uuidString)")
    addTeardownBlock { try? FileManager.default.removeItem(at: configDirectory) }
    let configuration = EVConfigurationStore(directory: configDirectory, legacyDefaults: defaults)
    defer { defaults.removePersistentDomain(forName: suite) }
    let center = NotificationCenter()
    let preferences = EVEditingPreferences(configuration: configuration, center: center)
    var changes = 0
    let observer = center.addObserver(
      forName: .viemEditingPreferencesDidChange, object: nil, queue: .main
    ) { _ in changes += 1 }
    defer { center.removeObserver(observer) }
    XCTAssertTrue(preferences.smartQuotes)
    preferences.setSmartQuotes(false)
    XCTAssertFalse(EVEditingPreferences(configuration: EVConfigurationStore(directory: configDirectory, legacyDefaults: defaults)).smartQuotes)
    XCTAssertEqual(changes, 1)
    preferences.setSmartQuotes(false)
    XCTAssertEqual(changes, 1)
    preferences.setSmartQuotes(true)
    XCTAssertTrue(EVEditingPreferences(configuration: EVConfigurationStore(directory: configDirectory, legacyDefaults: defaults)).smartQuotes)
    XCTAssertEqual(changes, 2)
  }

  func testEditingCategoryCheckboxUpdatesPreferenceWithoutChangingTheme() throws {
    let suite = "viem-editing-settings-\(UUID().uuidString)"
    let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
    let configDirectory = FileManager.default.temporaryDirectory.appendingPathComponent("viem-config-test-\(UUID().uuidString)")
    addTeardownBlock { try? FileManager.default.removeItem(at: configDirectory) }
    let configuration = EVConfigurationStore(directory: configDirectory, legacyDefaults: defaults)
    defer { defaults.removePersistentDomain(forName: suite) }
    let preferences = EVEditingPreferences(configuration: configuration)
    let theme = EVThemeStore(configuration: configuration)
    let settings = EVSettingsWindowController(store: theme, editingPreferences: preferences)
    defer { settings.close() }
    settings.showWindow(nil)
    let window = try XCTUnwrap(settings.window)
    let sidebar = try XCTUnwrap(
      descendants(window.contentView).first { $0 is NSTableView } as? NSTableView)
    XCTAssertEqual(sidebar.numberOfRows, 4)
    sidebar.selectRowIndexes(IndexSet(integer: EVSettingsWindowController.Category.editing.rawValue), byExtendingSelection: false)
    let checkbox = try XCTUnwrap(
      descendants(window.contentView).first { $0.accessibilityLabel() == "Use smart quotes" }
        as? NSButton)
    XCTAssertEqual(checkbox.state, .on)
    checkbox.performClick(nil)
    XCTAssertFalse(preferences.smartQuotes)
    XCTAssertEqual(checkbox.state, .off)
    preferences.setSmartQuotes(true)
    XCTAssertEqual(checkbox.state, .on)
    XCTAssertEqual(theme.theme, .midnight)
    window.contentView?.layoutSubtreeIfNeeded()
    XCTAssertTrue(window.contentLayoutRect.contains(checkbox.convert(checkbox.bounds, to: nil)))
  }

  func testTextWidthDefaultsToEightyPersistsRejectsZeroAndNotifiesOnlyOnChanges() throws {
    let suite = "viem-editing-width-\(UUID().uuidString)"
    let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
    let configDirectory = FileManager.default.temporaryDirectory.appendingPathComponent("viem-config-test-\(UUID().uuidString)")
    addTeardownBlock { try? FileManager.default.removeItem(at: configDirectory) }
    let configuration = EVConfigurationStore(directory: configDirectory, legacyDefaults: defaults)
    defer { defaults.removePersistentDomain(forName: suite) }
    let center = NotificationCenter()
    let preferences = EVEditingPreferences(configuration: configuration, center: center)
    var changes = 0
    let observer = center.addObserver(
      forName: .viemEditingPreferencesDidChange, object: nil, queue: .main
    ) { _ in changes += 1 }
    defer { center.removeObserver(observer) }
    XCTAssertEqual(preferences.textWidth, 80)
    XCTAssertTrue(preferences.setTextWidth(72))
    XCTAssertEqual(changes, 1)
    XCTAssertTrue(preferences.setTextWidth(72))
    XCTAssertEqual(changes, 1)
    XCTAssertFalse(preferences.setTextWidth(0))
    XCTAssertEqual(preferences.textWidth, 72)
    XCTAssertEqual(changes, 1)
    XCTAssertEqual(EVEditingPreferences(configuration: EVConfigurationStore(directory: configDirectory, legacyDefaults: defaults)).textWidth, 72)
    XCTAssertTrue(preferences.smartQuotes)
  }

  func testEditingCategoryTextWidthFieldValidatesAndFollowsPreference() throws {
    let suite = "viem-editing-width-settings-\(UUID().uuidString)"
    let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
    let configDirectory = FileManager.default.temporaryDirectory.appendingPathComponent("viem-config-test-\(UUID().uuidString)")
    addTeardownBlock { try? FileManager.default.removeItem(at: configDirectory) }
    let configuration = EVConfigurationStore(directory: configDirectory, legacyDefaults: defaults)
    defer { defaults.removePersistentDomain(forName: suite) }
    let preferences = EVEditingPreferences(configuration: configuration)
    let theme = EVThemeStore(configuration: configuration)
    let settings = EVSettingsWindowController(store: theme, editingPreferences: preferences)
    defer { settings.close() }
    settings.showWindow(nil)
    let window = try XCTUnwrap(settings.window)
    let sidebar = try XCTUnwrap(
      descendants(window.contentView).first { $0 is NSTableView } as? NSTableView)
    sidebar.selectRowIndexes(IndexSet(integer: EVSettingsWindowController.Category.editing.rawValue), byExtendingSelection: false)
    let field = try XCTUnwrap(
      descendants(window.contentView).first { $0.accessibilityLabel() == "Text width (columns)" }
        as? NSTextField)
    XCTAssertEqual(field.stringValue, "80")
    field.stringValue = "72"
    XCTAssertTrue(field.sendAction(field.action, to: field.target))
    XCTAssertEqual(preferences.textWidth, 72)
    XCTAssertEqual(configuration.textWidth, 72)
    for invalid in ["0", "-5", "1.5", "abc", "", "4294967296"] {
      field.stringValue = invalid
      XCTAssertTrue(field.sendAction(field.action, to: field.target))
      XCTAssertEqual(preferences.textWidth, 72, invalid)
      XCTAssertEqual(field.stringValue, "72", invalid)
    }
    preferences.setTextWidth(60)
    XCTAssertEqual(field.stringValue, "60")
    XCTAssertTrue(preferences.smartQuotes)
    XCTAssertEqual(theme.theme, .midnight)
  }

  private func descendants(_ view: NSView?) -> [NSView] {
    guard let view else { return [] }
    return [view] + view.subviews.flatMap { descendants($0) }
  }
}
