#if DEBUG
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation.Peers;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Viem.Windows.Editor;
using Viem.Windows.Input;
using Viem.Windows.Shell;
using Windows.System;
using static Viem.Windows.Interop.Native;

namespace Viem.Windows.Diagnostics;

internal static class SelectionInputTests
{
    private static void Check(bool value, string name)
    {
        if (!value) throw new InvalidOperationException(name);
        FrontendSmokeTests.UiChecks.Add(name);
    }
    private static async Task CheckMarginDragging(EditorPane pane)
    {
        var view = pane.View!;
        var window = App.Instance.Windows.Single(w => w.Panes.Contains(pane));
        var preferences = App.Instance.Preferences;
        bool numbered = view.NumberEnabled;
        view.Padding(20, 40, 20, 20);
        view.Number(false);
        try {
            pane.UpdateLayout();
            var rows = view.Layout().Rows;
            double firstY = rows[0].baseline - view.Viewport.top - 3;
            double secondY = rows[1].baseline - view.Viewport.top - 3;
            double contentX = rows[0].paragraph_content_x - view.Viewport.left;
            global::Windows.Foundation.Point Fraction(double x, double y) => new(x / pane.Canvas.ActualWidth, y / pane.Canvas.ActualHeight);
            Check(pane.RowSelectionPointForTesting(new(contentX - 3, firstY))
                && !pane.RowSelectionPointForTesting(new(contentX - 2, firstY))
                && !pane.RowSelectionPointForTesting(new(contentX - 1, firstY)),
                "document margin selects rows while the final two DIPs retain text placement");
            // Consecutive presses here are far apart, so none can form a double click.
            await InputRoutingTests.Drag(window, pane.Canvas,
                new[] { Fraction(4, firstY), Fraction(contentX + 45, secondY), Fraction(contentX + 20, firstY) }, step => {
                    Check(pane.PointerCursorForTesting == "row", "margin row drag keeps the mirrored cursor over text");
                    var range = view.LogicalSelection();
                    Check(range.text_start == 0 && range.text_end == (step == 1 ? 22ul : 11ul),
                        $"margin drag retains its original complete row when extending and reversing (step={step}, range={range.text_start}..{range.text_end}, rows={rows[0].text_start}..{rows[0].text_end}/{rows[1].text_start}..{rows[1].text_end}, viewport={view.Viewport.top}, text={pane.Document.FormattedText().Replace("\n", "\\n")})");
                });
            view.Key(VIEM_KEY_ESCAPE);
            view.Command("gg");
            await InputRoutingTests.Drag(window, pane.Canvas,
                new[] { Fraction(contentX + 25, firstY), Fraction(4, secondY), Fraction(contentX + 50, firstY) }, _ => {
                    Check(pane.PointerCursorForTesting == "text", "ordinary drag keeps the I-beam over row-selection margins");
                });
            view.Key(VIEM_KEY_ESCAPE);
            view.Command("gg");
            await InputRoutingTests.Drag(window, pane.Canvas,
                new[] { Fraction(4, firstY), Fraction(contentX + 45, secondY) }, step => {
                    if (step != 1) return;
                    pane.Canvas.ReleasePointerCaptures();
                    Check(!pane.PointerSelectionActiveForTesting, "capture loss ends row-selection cursor locks");
                });
            Check(pane.Document.FormattedText() == "alpha beta\nsecond line", "margin and text drags preserve document contents");
        } finally {
            view.Key(VIEM_KEY_ESCAPE);
            view.Command("gg");
            view.Number(numbered);
            view.Padding(preferences.Margin("top"), preferences.Margin("left"), preferences.Margin("bottom"), preferences.Margin("right"));
        }
    }
    internal static async Task RunPointerPlacement(EditorPane pane)
    {
        var view = pane.View!;
        var window = App.Instance.Windows.Single(w => w.Panes.Contains(pane));
        const string original = "alpha beta\nsecond line";
        Check(pane.Document.Source(pane.Document.State.document_revision).Length == 0,
            "pointer fixture begins with an empty source artifact");
        view.Ex("set autoselect shiftselect keymodel= selectmode=");
        view.Command("i");
        view.Text(original);
        view.Key(VIEM_KEY_ESCAPE);
        Check(pane.Document.Source(pane.Document.State.document_revision).AsSpan().SequenceEqual("alpha beta\nsecond line"u8),
            "pointer fixture batch insertion retains its exact unterminated source");
        window.Activate();
        pane.FocusEditor();
        try
        {
            await CheckMarginDragging(pane);
            global::Windows.Foundation.Point PointAt(ulong offset, double fraction = .1)
            {
                var layout = view.Layout();
                var viewport = view.Viewport;
                var cluster = layout.Clusters.First(c => c.text_start == offset);
                var row = layout.Rows.First(r => r.row_index == cluster.row_index);
                return new((cluster.x + cluster.advance * fraction - viewport.left) / pane.Canvas.ActualWidth,
                    (row.baseline - viewport.top - 3) / pane.Canvas.ActualHeight);
            }
            foreach (var (command, mode, label, jitter) in new[] {
                ("", VIEM_MODE_NORMAL, "Normal", true), ("i", VIEM_MODE_INSERT, "Insert", false), ("R", VIEM_MODE_REPLACE, "Replace", true) })
            {
                view.Key(VIEM_KEY_ESCAPE);
                view.Place(0, VIEM_BOUNDARY_AFFINITY_DOWNSTREAM, pane.Document.State.document_revision);
                view.Command(command);
                // Separate repeated clicks so Windows does not recognize a double-tap.
                if (command.Length > 0) await Task.Delay(TimeSpan.FromMilliseconds(InputRoutingTests.GetDoubleClickTime() + 50));
                var point = PointAt(6);
                var points = jitter ? new[] { point,
                    new global::Windows.Foundation.Point(point.X + 1 / pane.Canvas.ActualWidth, point.Y + 1 / pane.Canvas.ActualHeight), point }
                    : new[] { point };
                // Drag emits a move at the press point even for a single point.
                await InputRoutingTests.Drag(window, pane.Canvas, points, _ => { });
                Check(view.Presentation.mode == mode && view.Presentation.cursor_utf8_offset == 6 && !view.HasSelection,
                    $"native click {(jitter ? "with jitter " : "")}preserves {label} mode and places the caret");
                Check(pane.Document.FormattedText() == original, $"native {label} click preserves source bytes");
                await InputRoutingTests.Text(mode == VIEM_MODE_NORMAL ? "h" : "Z");
                string expected = mode == VIEM_MODE_INSERT ? "alpha Zbeta\nsecond line"
                    : mode == VIEM_MODE_REPLACE ? "alpha Zeta\nsecond line" : original;
                Check(view.Presentation.mode == mode && pane.Document.FormattedText() == expected
                    && (mode != VIEM_MODE_NORMAL || view.Presentation.cursor_utf8_offset == 5),
                    $"native input after a {label} click retains its command or typing behavior");
                if (mode != VIEM_MODE_NORMAL) view.Undo();
            }
            var preferences = App.Instance.Preferences;
            bool hoverEnabled = preferences.CaretHoverEffect;
            try {
                preferences.Set("editing", "caretHoverEffect", true);
                view.Key(VIEM_KEY_ESCAPE);
                view.Place(0, VIEM_BOUNDARY_AFFINITY_DOWNSTREAM, pane.Document.State.document_revision);
                var fraction = PointAt(6, .9);
                var hoverPoint = new global::Windows.Foundation.Point(fraction.X * pane.Canvas.ActualWidth, fraction.Y * pane.Canvas.ActualHeight);
                pane.MoveCaretHover(hoverPoint);
                Check(pane.CaretHoverRectangle != null && view.Presentation.cursor_utf8_offset == 0, "Hover previews without moving the caret");
                var expected = pane.CaretHoverRectangle;
                view.Place((float)hoverPoint.X, (float)hoverPoint.Y);
                Check(expected == pane.CaretRectangle, "Hover geometry matches a normal-mode click");
                pane.MoveCaretHover(hoverPoint);
                Check(pane.CaretHoverRectangle == null, "Hover at the current caret is hidden");
                view.Place(0, VIEM_BOUNDARY_AFFINITY_DOWNSTREAM, pane.Document.State.document_revision);
                pane.MoveCaretHover(hoverPoint);
                await InputRoutingTests.Text("i");
                Check(pane.CaretHoverRectangle == null, "Typing hides the hover caret");
                for (int dx = 0; dx <= 4; dx++) {
                    pane.MoveCaretHover(new(hoverPoint.X + dx, hoverPoint.Y));
                    Check(pane.CaretHoverRectangle == null, "Sub-threshold pointer jitter keeps the hover hidden");
                }
                pane.MoveCaretHover(new(hoverPoint.X + 5, hoverPoint.Y));
                Check(pane.CaretHoverRectangle is { Width: 2 }, "Movement beyond the threshold restores the 2-DIP insertion preview");
                preferences.Set("editing", "caretHoverEffect", false);
                Check(pane.CaretHoverRectangle == null, "Disabling the setting immediately removes the hover");
            } finally {
                preferences.Set("editing", "caretHoverEffect", hoverEnabled);
                view.Key(VIEM_KEY_ESCAPE);
            }
            // The right half is the case where a click could choose the next boundary.
            view.Key(VIEM_KEY_ESCAPE);
            await Task.Delay(TimeSpan.FromMilliseconds(InputRoutingTests.GetDoubleClickTime() + 50));
            await InputRoutingTests.Drag(window, pane.Canvas, new[] { PointAt(6, .9) }, _ => { });
            Check(view.Presentation.cursor_utf8_offset == 6, "Both halves of a normal-mode cell select that character");
            await Task.Delay(TimeSpan.FromMilliseconds(InputRoutingTests.GetDoubleClickTime() + 50));
            await InputRoutingTests.Drag(window, pane.Canvas, new[] { PointAt(6, .9), PointAt(2), PointAt(9), PointAt(6) }, step => {
                if (step == 0) return;
                var range = view.LogicalSelection();
                var expected = step == 1 ? (2ul, 7ul) : step == 2 ? (6ul, 10ul) : (6ul, 7ul);
                Check(view.Presentation.mode == VIEM_MODE_VISUAL_CHARACTER && range.text_start == expected.Item1 && range.text_end == expected.Item2,
                    "Normal-mode dragging includes the clicked character through direction changes");
            });
            view.Key(VIEM_KEY_ESCAPE);
            view.Command("i");
            await Task.Delay(TimeSpan.FromMilliseconds(InputRoutingTests.GetDoubleClickTime() + 50));
            await InputRoutingTests.Drag(window, pane.Canvas, new[] { PointAt(6, .9) }, _ => { });
            Check(view.Presentation.mode == VIEM_MODE_INSERT && view.Presentation.cursor_utf8_offset == 7,
                "Insert-mode clicks still choose the nearest boundary on a character's right half");
            view.Key(VIEM_KEY_ESCAPE);
            view.Command("i");
            await InputRoutingTests.Drag(window, pane.Canvas, new[] { PointAt(0), PointAt(6), PointAt(3) }, _ => { });
            var selection = view.LogicalSelection();
            Check(view.Presentation.mode == VIEM_MODE_SELECTION_CHARACTER && selection.text_start == 0 && selection.text_end == 3,
                "native dragging beyond the click threshold preserves its anchor while reversing");
            Check(pane.Document.FormattedText() == original && pane.LastError == null,
                "native pointer placement and dragging preserve source without routing errors");
            foreach (string command in new[] { "", "i" })
            {
                view.Key(VIEM_KEY_ESCAPE);
                view.Command(command);
                if (command.Length > 0) await Task.Delay(TimeSpan.FromMilliseconds(InputRoutingTests.GetDoubleClickTime() + 50));
                var expected = new[] { (6ul, 10ul), (6ul, 17ul), (0ul, 10ul), (6ul, 10ul) };
                await InputRoutingTests.Drag(window, pane.Canvas,
                    new[] { PointAt(7), PointAt(13), PointAt(2), PointAt(7) }, step => {
                        var selected = view.LogicalSelection();
                        Check(selected.text_start == expected[step].Item1 && selected.text_end == expected[step].Item2,
                            $"native double-click drag retains whole words after reversal ({command}, step {step})");
                    }, doubleClick: true);
                Check(view.Presentation.mode == (command == "i" ? VIEM_MODE_SELECTION_CHARACTER : VIEM_MODE_VISUAL_CHARACTER),
                    "double-click selection follows the originating Insert or Normal mode");
                if (command.Length == 0) await InputRoutingTests.Text("c");
                await InputRoutingTests.Text("Z");
                Check(pane.Document.FormattedText() == "alpha Z\nsecond line", "typing replaces the complete dragged word");
                view.Undo();
                Check(pane.Document.FormattedText() == original, "undo restores word-drag replacement exactly");
            }
        }
        finally {
            view.Key(VIEM_KEY_ESCAPE);
            view.Ex("%d");
            pane.FocusEditor();
        }
        await TripleClickSelectionTests.Run(pane);
    }
    private static async Task CheckSelectionSettingsControls(EditorPane pane)
    {
        string directory = Path.Combine(Path.GetTempPath(), "viem-selection-settings-" + Guid.NewGuid().ToString("N"));
        var preferences = new Preferences(directory);
        var settings = new SettingsWindow(preferences);
        static IEnumerable<CheckBox> Checkboxes(DependencyObject root)
        {
            if (root is CheckBox checkbox) yield return checkbox;
            for (int i = 0; i < VisualTreeHelper.GetChildrenCount(root); i++)
                foreach (var child in Checkboxes(VisualTreeHelper.GetChild(root, i))) yield return child;
        }
        try
        {
            settings.Categories.SelectedIndex = (int)SettingsWindow.Category.Editing;
            settings.Activate();
            await SelfTestRunner.Until(() => settings.RootControl.IsLoaded);
            var insert = Checkboxes(settings.RootControl).Single(box => box.Content as string == "Allow selection in insert mode");
            var shift = Checkboxes(settings.RootControl).Single(box => box.Content as string == "Use shift-arrow keys to start selection");
            Check(insert.IsChecked == true && shift.IsChecked == true, "Editing exposes both independent selection settings enabled by default");
            Check(insert.Focus(FocusState.Programmatic), "Insert selection checkbox accepts keyboard focus");
            await InputRoutingTests.Key(VirtualKey.Space);
            Check(!preferences.Autoselect && preferences.Shiftselect && shift.IsChecked == true
                && !new Preferences(directory).Autoselect, "Insert selection checkbox persists without changing Shift-arrow selection");
            Check(shift.Focus(FocusState.Programmatic), "Shift-arrow selection checkbox accepts keyboard focus");
            await InputRoutingTests.Key(VirtualKey.Space);
            Check(!preferences.Autoselect && !preferences.Shiftselect && insert.IsChecked == false
                && !new Preferences(directory).Shiftselect, "Shift-arrow checkbox persists without changing Insert selection");
        }
        finally
        {
            settings.Close();
            Directory.Delete(directory, recursive: true);
            var window = App.Instance.Windows.Single(w => w.Panes.Contains(pane));
            window.Activate(); pane.FocusEditor();
        }
    }

    internal static async Task Run(EditorPane pane, bool pointerPlacement = true)
    {
        await CheckSelectionSettingsControls(pane);
        if (pointerPlacement) await RunPointerPlacement(pane);
        var fixture = new KeyboardFixture(pane);
        try
        {
            await fixture.SeedNativeText();
            await fixture.ReplaceShiftSelection();
            await fixture.WordAndLineNavigation();
            await fixture.ParagraphNavigation();
            await fixture.ResumeInsertAfterSelection();
            await fixture.ClipboardRoundTrips();
            await fixture.DeleteFromMenu();
            await fixture.PointerSelection();
            await fixture.SelectionOptions();
            await fixture.IndependentSelectionSettingsAndMappings();
        }
        finally {
            fixture.Reset();
        }
    }

    private sealed class KeyboardFixture
    {
        private const string original = "alpha beta\nsecond line\nthird\n";
        private readonly EditorPane pane;
        private readonly Viem.Windows.Core.CoreView view;
        private readonly Viem.Windows.Shell.EditorWindow window;

        internal KeyboardFixture(EditorPane pane)
        {
            this.pane = pane;
            view = pane.View!;
            window = App.Instance.Windows.Single(w => w.Panes.Contains(pane));
        }

        private async Task Start(uint offset = 0, bool insert = false)
        {
            await InputRoutingTests.Key(VirtualKey.Escape);
            view.Place(offset, VIEM_BOUNDARY_AFFINITY_DOWNSTREAM, pane.Document.State.document_revision);
            pane.FocusEditor();
            if (insert) await InputRoutingTests.Text("i");
        }

        private async Task SelectTwo(bool insert = true)
        {
            await Start(insert: insert);
            await InputRoutingTests.Key(VirtualKey.Right, shift: true);
            await InputRoutingTests.Key(VirtualKey.Right, shift: true);
        }

        internal void Reset()
        {
            view.Key(VIEM_KEY_ESCAPE);
            view.Ex("set autoselect& shiftselect& keymodel& selectmode&");
            view.Ex("%d");
            pane.FocusEditor();
        }

        internal async Task SeedNativeText()
        {
            view.Ex("set autoselect shiftselect keymodel= selectmode=");
            pane.FocusEditor();
            await InputRoutingTests.Text("ialpha beta");
            await InputRoutingTests.Key(VirtualKey.Enter);
            await InputRoutingTests.Text("second line");
            await InputRoutingTests.Key(VirtualKey.Enter);
            await InputRoutingTests.Text("third");
            await Start();
            Check(pane.Document.Source(pane.Document.State.document_revision).AsSpan().SequenceEqual("alpha beta\nsecond line\nthird\n"u8),
                "native selection fixture retains the EOF Enter supporting terminator");
        }

        internal async Task ReplaceShiftSelection()
        {
            await SelectTwo();
            var selection = view.LogicalSelection();
            Check(view.Presentation.mode == VIEM_MODE_SELECTION_CHARACTER && selection.text_start == 0 && selection.text_end == 2,
                "native Shift+Right selects exactly the traversed characters");
            Check(pane.ModeControl.Text == "SELECTION" && view.Presentation.caret_shape == VIEM_CARET_SHAPE_BOUNDARY
                && pane.CanCopy && pane.CanCut && view.Selection().Rectangles.Length > 0,
                "Select mode has a native status label, thin caret, selection paint and clipboard actions");
            await InputRoutingTests.Text("Q👩‍💻");
            Check(pane.Document.FormattedText() == "Q👩‍💻pha beta\nsecond line\nthird\n" && view.Presentation.mode == VIEM_MODE_INSERT,
                "native Unicode text replaces Select mode as one committed text input");
            await InputRoutingTests.Key(VirtualKey.Z, control: true);
            Check(pane.Document.FormattedText() == original, "one native undo restores selection replacement and subsequent text");
        }

        internal async Task WordAndLineNavigation()
        {
            await Start(insert: true);
            await InputRoutingTests.Key(VirtualKey.Right, control: true, shift: true);
            var selection = view.LogicalSelection();
            Check(selection.text_start == 0 && selection.text_end == 6, "native Ctrl+Shift+Right extends by a whole word");
            await InputRoutingTests.Key(VirtualKey.Left);
            Check(!view.HasSelection, "unshifted navigation ends selection when keymodel includes stopsel");
            await Start(3, insert: true);
            await InputRoutingTests.Key(VirtualKey.Home, shift: true);
            selection = view.LogicalSelection();
            Check(selection.text_start == 0 && selection.text_end == 3, "native Shift+Home extends to the line start");
            await Start(3, insert: true);
            await InputRoutingTests.Key(VirtualKey.End, shift: true);
            selection = view.LogicalSelection();
            Check(selection.text_start == 3 && selection.text_end == 10, "native Shift+End extends through the line end");
            await Start(12, insert: true);
            await InputRoutingTests.Key(VirtualKey.Home, control: true, shift: true);
            selection = view.LogicalSelection();
            Check(selection.text_start == 0 && selection.text_end == 12, $"native Ctrl+Shift+Home selects to the document start (range={selection.text_start}..{selection.text_end}, mode={view.Presentation.mode}, error={pane.LastError})");
            await Start(3, insert: true);
            await InputRoutingTests.Key(VirtualKey.End, control: true, shift: true);
            selection = view.LogicalSelection();
            Check(selection.text_start == 3 && selection.text_end == (ulong)original.Length, "native Ctrl+Shift+End selects through EOF");
        }

        internal async Task ParagraphNavigation()
        {
            await Start(insert: true);
            await InputRoutingTests.Key(VirtualKey.Down, shift: true);
            Check(view.IsTextSelection && view.LogicalSelection().text_end > 10, "native Shift+Down extends to the next row");
            await Start(3, insert: true);
            await InputRoutingTests.Key(VirtualKey.Down, control: true);
            Check(view.Presentation.cursor_utf8_offset == 11, "Ctrl+Down moves to the next paragraph start");
            await InputRoutingTests.Key(VirtualKey.Down, control: true);
            Check(view.Presentation.cursor_utf8_offset == 23, "repeated Ctrl+Down advances another paragraph");
            await InputRoutingTests.Key(VirtualKey.Up, control: true);
            Check(view.Presentation.cursor_utf8_offset == 11, "Ctrl+Up at a paragraph start moves to the preceding start");
            await Start(3, insert: true);
            await InputRoutingTests.Key(VirtualKey.Down, control: true, shift: true);
            var selection = view.LogicalSelection();
            Check(selection.text_start == 3 && selection.text_end == 11, "Ctrl+Shift+Down extends through a paragraph boundary");
            await InputRoutingTests.Key(VirtualKey.Up, control: true, shift: true);
            selection = view.LogicalSelection();
            Check(selection.text_start == 0 && selection.text_end == 3, "Ctrl+Shift+Up reverses paragraph selection around its anchor");
        }

        internal async Task ResumeInsertAfterSelection()
        {
            await Start();
            await InputRoutingTests.Text("i");
            await InputRoutingTests.Key(VirtualKey.Right, shift: true);
            await InputRoutingTests.Key(VirtualKey.Left);
            Check(view.Presentation.mode == VIEM_MODE_INSERT, "ending a native selection returns to its originating Insert mode");
            await InputRoutingTests.Text("Z");
            await InputRoutingTests.Key(VirtualKey.Z, control: true);
            Check(pane.Document.FormattedText() == original, "typing after a collapsed Insert selection retains normal undo grouping");
        }

        internal async Task ClipboardRoundTrips()
        {
            await SelectTwo();
            await InputRoutingTests.Key(VirtualKey.C, control: true);
            var nativeCopy = await ClipboardFormats.Read();
            Check(nativeCopy.Text == "al" && nativeCopy.Fragment.Length > 0 && pane.Document.FormattedText() == original
                && view.IsTextSelection && view.LogicalSelection().text_start == 0 && view.LogicalSelection().text_end == 2,
                "native Copy writes plain and private system clipboard formats while retaining the exact Select range");
            await Start();
            view.Command("\"*yy");
            var linewiseCopy = await ClipboardFormats.Read();
            Check(linewiseCopy.Text == "alpha beta\n", "linewise Vim yank exposes its terminating newline on the Windows clipboard");
            view.Command("p");
            Check(pane.Document.FormattedText() == "alpha beta\nalpha beta\nsecond line\nthird\n",
                "bare put after a Windows clipboard yank retains the unnamed linewise register");
            view.Undo();
            await Start();
            view.ClipboardText = linewiseCopy.Text;
            view.ClipboardFragment = linewiseCopy.Fragment;
            view.ClipboardGeneration++;
            view.Command("j\"*p");
            Check(pane.Document.FormattedText() == "alpha beta\nsecond line\nalpha beta\nthird\n",
                "Windows clipboard round trip retains linewise Vim put semantics");
            view.Undo();
            await SelectTwo();
            await InputRoutingTests.Key(VirtualKey.X, control: true);
            Check(pane.Document.FormattedText() == "pha beta\nsecond line\nthird\n", "native Cut deletes a Select selection");
            view.Undo();
            await SelectTwo();
            ClipboardFormats.Write("PASTE", "");
            await InputRoutingTests.Key(VirtualKey.V, control: true);
            Check(pane.Document.FormattedText() == "PASTEpha beta\nsecond line\nthird\n", "native Paste replaces a Select selection");
        }

        internal async Task DeleteFromMenu()
        {
            view.Undo();
            await SelectTwo();
            var edit = window.Menu.Items.Single(item => item.Title == "Edit");
            var peer = new MenuBarItemAutomationPeer(edit);
            peer.Expand();
            await Task.Delay(60);
            var delete = edit.Items.OfType<MenuFlyoutItem>().Single(item => item.Text == "Delete");
            Check(delete.IsEnabled, "Edit Delete is enabled for Select mode");
            new MenuFlyoutItemAutomationPeer(delete).Invoke();
            await Task.Delay(80);
            Check(pane.Document.FormattedText() == "pha beta\nsecond line\nthird\n" && view.Presentation.mode == VIEM_MODE_INSERT,
                "Edit Delete removes Select text and enters Insert like the physical Delete key");
            pane.FocusEditor();
            await InputRoutingTests.Text("Q");
            Check(pane.Document.FormattedText() == "Qpha beta\nsecond line\nthird\n", "typing continues after Edit Delete");
            view.Undo();
            Check(pane.Document.FormattedText() == original, "one undo restores Edit Delete and subsequent typing");

            await Start();
            await InputRoutingTests.Text("vl");
            peer.Expand();
            await Task.Delay(60);
            new MenuFlyoutItemAutomationPeer(delete).Invoke();
            await Task.Delay(80);
            Check(pane.Document.FormattedText() == "pha beta\nsecond line\nthird\n" && view.Presentation.mode == VIEM_MODE_NORMAL,
                "Edit Delete retains Visual mode's delete command behavior");
            view.Undo();
        }

        internal async Task PointerSelection()
        {
            await Start(insert: true);
            window.Activate();
            var layout = view.Layout();
            var viewport = view.Viewport;
            var first = layout.Clusters.First(c => c.text_start == 0);
            var last = layout.Clusters.First(c => c.text_start == 4);
            double y = (layout.Rows.First().baseline - viewport.top - 3) / pane.Canvas.ActualHeight;
            var points = new[] {
                new global::Windows.Foundation.Point((first.x + first.advance * .1 - viewport.left) / pane.Canvas.ActualWidth, y),
                new global::Windows.Foundation.Point((last.x + last.advance * .9 - viewport.left) / pane.Canvas.ActualWidth, y)
            };
            foreach (bool autoselect in new[] { false, true })
            {
                view.Ex($"set {(autoselect ? "" : "no")}autoselect noshiftselect keymodel= selectmode=");
                foreach (bool insert in new[] { false, true })
                {
                    await Start(insert: insert);
                    await Task.Delay(TimeSpan.FromMilliseconds(InputRoutingTests.GetDoubleClickTime() + 50));
                    await InputRoutingTests.Drag(window, pane.Canvas, points, _ => { });
                    uint expected = insert && autoselect ? VIEM_MODE_SELECTION_CHARACTER : VIEM_MODE_VISUAL_CHARACTER;
                    Check(view.Presentation.mode == expected && pane.CanCopy && view.Selection().Rectangles.Length > 0,
                        $"mouse selection follows Insert selection permission independently of Shift-arrow selection ({autoselect}, {insert})");
                    Check(pane.Document.FormattedText() == original, "changing pointer selection policy leaves source unchanged");
                }
            }
        }

        internal async Task IndependentSelectionSettingsAndMappings()
        {
            foreach (bool autoselect in new[] { false, true })
                foreach (bool shiftselect in new[] { false, true })
                {
                    view.Ex($"set {(autoselect ? "" : "no")}autoselect {(shiftselect ? "" : "no")}shiftselect keymodel= selectmode=");
                    foreach (bool insert in new[] { false, true })
                    {
                        await Start(insert: insert);
                        await InputRoutingTests.Key(VirtualKey.Right, shift: true);
                        uint expected = shiftselect ? (insert ? VIEM_MODE_SELECTION_CHARACTER : VIEM_MODE_VISUAL_CHARACTER)
                            : (insert ? VIEM_MODE_INSERT : VIEM_MODE_NORMAL);
                        Check(view.Presentation.mode == expected,
                            $"Shift-arrow selection is independent of Insert selection permission ({autoselect}, {shiftselect}, {insert})");
                        if (!shiftselect) Check(!view.HasSelection && view.Presentation.cursor_utf8_offset == 6,
                            "disabled Shift-arrow selection retains Vim word motion");
                    }
                }
            view.Ex("set autoselect shiftselect keymodel= selectmode=");
            view.Ex("nnoremap <S-Right> l");
            view.Ex("inoremap <S-Right> <Left>");
            try
            {
                await Start();
                await InputRoutingTests.Key(VirtualKey.Right, shift: true);
                Check(view.Presentation.mode == VIEM_MODE_NORMAL && view.Presentation.cursor_utf8_offset == 1 && !view.HasSelection,
                    "an explicit Normal Shift-arrow mapping overrides selection settings");
                await Start(2, insert: true);
                await InputRoutingTests.Key(VirtualKey.Right, shift: true);
                Check(view.Presentation.mode == VIEM_MODE_INSERT && view.Presentation.cursor_utf8_offset == 1 && !view.HasSelection,
                    "an explicit Insert Shift-arrow mapping overrides selection settings");
            }
            finally { view.Ex("nunmap <S-Right>"); view.Ex("iunmap <S-Right>"); }
            view.Ex("inoremap <S-Left> <Esc>");
            try
            {
                await Start(insert: true);
                await InputRoutingTests.Key(VirtualKey.Right, shift: true);
                Check(view.Presentation.mode == VIEM_MODE_SELECTION_CHARACTER, "unmapped Shift-arrow starts Insert selection");
                await InputRoutingTests.Key(VirtualKey.Left, shift: true);
                Check(view.Presentation.mode == VIEM_MODE_NORMAL && !view.HasSelection,
                    "an explicit Insert Shift-arrow mapping also overrides selection extension");
            }
            finally { view.Ex("iunmap <S-Left>"); }
            Check(pane.Document.FormattedText() == original, "selection settings and mapped navigation preserve source");
        }

        internal async Task SelectionOptions()
        {
            view.Ex("set noautoselect noshiftselect keymodel=startsel selectmode=key");
            await SelectTwo(insert: false);
            await InputRoutingTests.Key(VirtualKey.Right);
            Check(view.IsTextSelection, "omitting stopsel keeps unshifted navigation inside the selection");
            view.Ex("set keymodel= selectmode=");
            await Start();
            await InputRoutingTests.Key(VirtualKey.Right, shift: true);
            Check(!view.HasSelection, "empty keymodel preserves Vim navigation without starting a selection");
            view.Ex("set keymodel=startsel,stopsel selectmode=");
            await SelectTwo(insert: false);
            Check(view.IsVisual && !view.IsTextSelection, "empty selectmode starts Visual mode from Shift navigation");
            view.Ex("set selectmode=cmd");
            await Start();
            await InputRoutingTests.Text("v");
            Check(view.IsTextSelection, "selectmode=cmd makes the v command enter Select mode");
            await InputRoutingTests.Key(VirtualKey.G, control: true);
            Check(view.IsVisual, "Ctrl+G switches Select mode back to Visual mode");
            await InputRoutingTests.Key(VirtualKey.G, control: true);
            Check(view.IsTextSelection, "Ctrl+G switches Visual mode back to Select mode");
            await Start();
            await InputRoutingTests.Text("V");
            Check(view.Presentation.mode == VIEM_MODE_SELECT_LINE && pane.ModeControl.Text == "S-LINE" && pane.CanCopy,
                $"Select Line mode exposes its selection and status to the Windows frontend (mode={view.Presentation.mode}, status={pane.ModeControl.Text}, copy={pane.CanCopy}, cursor={view.Presentation.cursor_utf8_offset}, error={pane.LastError})");
            var lineSelection = view.LogicalSelection();
            await InputRoutingTests.Key(VirtualKey.C, control: true);
            Check(view.Presentation.mode == VIEM_MODE_SELECT_LINE && view.LogicalSelection().Equals(lineSelection),
                "native Copy retains Select Line extent and mode");
            await Start();
            await InputRoutingTests.Key(VirtualKey.Q, control: true);
            Check(view.Presentation.mode == VIEM_MODE_SELECT_BLOCK && pane.ModeControl.Text == "S-BLOCK" && pane.CanCopy,
                $"Select Block mode keeps the Windows Ctrl+Q entry and clipboard availability (mode={view.Presentation.mode}, status={pane.ModeControl.Text}, copy={pane.CanCopy}, cursor={view.Presentation.cursor_utf8_offset}, error={pane.LastError})");
            var blockSelection = view.Selection();
            await InputRoutingTests.Key(VirtualKey.C, control: true);
            var copiedBlock = view.Selection();
            Check(view.Presentation.mode == VIEM_MODE_SELECT_BLOCK
                && copiedBlock.Info.identity.Equals(blockSelection.Info.identity)
                && copiedBlock.Segments.SequenceEqual(blockSelection.Segments)
                && copiedBlock.Rectangles.SequenceEqual(blockSelection.Rectangles),
                "native Copy retains the exact Select Block geometry and mode");
            bool compositionRejected = false;
            try {
                view.BeginComposition();
            } catch (InvalidOperationException) {
                compositionRejected = true;
            }
            var rejectedBlock = view.Selection();
            Check(compositionRejected && !view.Composing && pane.Document.FormattedText() == original
                && rejectedBlock.Info.identity.Equals(copiedBlock.Info.identity)
                && rejectedBlock.Segments.SequenceEqual(copiedBlock.Segments)
                && rejectedBlock.Rectangles.SequenceEqual(copiedBlock.Rectangles),
                "unsupported rectangular IME composition cannot delete the selection's bounding text");
            Check(pane.Document.FormattedText() == original && pane.LastError == null, "selection options and native navigation preserve source bytes");
        }

    }
}
#endif
