#if DEBUG
using System.Diagnostics;
using Microsoft.Graphics.Canvas;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Automation.Peers;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Documents;
using Microsoft.UI.Xaml.Media;
using Viem.Windows.Core;
using Viem.Windows.Diagnostics;
using Viem.Windows.Editor;
using static Viem.Windows.Interop.Native;

namespace Viem.Windows.Shell;

internal sealed partial class EditorWindow
{
    private static void CheckDiff(bool condition, string name)
    {
        if (!condition) throw new InvalidOperationException(name);
        FrontendSmokeTests.UiChecks.Add(name);
    }

    private static async Task TestCollapsedDiff(Preferences preferences)
    {
        var profile = new Preferences(Path.Combine(preferences.DirectoryPath, "collapsed-diff"));
        var lines = Enumerable.Range(0, 40).Select(n => $"line {n}").ToList();
        string basePath = Path.Combine(profile.DirectoryPath, "base.txt");
        await File.WriteAllTextAsync(basePath, string.Join("\n", lines));
        lines[30] = "replaced";
        lines.Insert(10, "inserted");
        string source = string.Join("\n", lines);
        await using var editor = await TestEditor.Open(profile, source, VIEM_FORMAT_CODE);
        var window = editor.Window;
        await window.EnableDiff();
        await window.ChooseDiffBase(new(VIEM_DIFF_BASE_FILE, basePath));
        var left = window.diffLeft!;
        var live = editor.Pane;
        var button = window.diffToolbar!.Collapse;
        const uint band = VIEM_LAYOUT_DECORATION_COLLAPSED_CONTEXT | VIEM_LAYOUT_DECORATION_BLOCK_BACKGROUND;
        static bool Shown(EditorPane pane, ulong line) => pane.View!.Layout().Rows.Any(r => r.hard_line_index == line);
        static bool HasDivider(EditorPane pane) => pane.View!.Layout().Decorations.Any(d => (d.flags & band) == band);
        async Task ClickMiddleDivider(EditorPane pane, ulong ownerLine) {
            var layout = pane.View!.Layout();
            var row = layout.Rows.Single(r => r.hard_line_index == ownerLine);
            var box = layout.Decorations.Single(d => d.row_index == row.row_index && (d.flags & band) == band).typographic_bounds;
            var viewport = pane.View.Viewport;
            var point = new global::Windows.Foundation.Point((box.x + box.width / 2 - viewport.left) / pane.Canvas.ActualWidth,
                (box.y + box.height / 2 - viewport.top) / pane.Canvas.ActualHeight);
            await InputRoutingTests.Drag(window, pane.Canvas, new[] { point }, _ => { }, focusTarget: false);
        }

        CheckDiff(button.IsChecked == true && AutomationProperties.GetName(button) == "Collapse Context"
            && Equals(ToolTipService.GetToolTip(button), "Collapse Context"), "Collapse Context starts checked and names its toolbar icon");
        var face = (ContentPresenter)VisualTreeHelper.GetChild(button, 0);
        var checkedFill = ((SolidColorBrush)face.Background).Color;
        var glyph = (Microsoft.UI.Xaml.Shapes.Path)((Canvas)button.Content).Children.Single();
        CheckDiff(glyph.Stroke == face.Foreground && checkedFill.A == 255
            && checkedFill != ((SolidColorBrush)face.Foreground).Color, "Checked Collapse Context has a solid fill and contrasting icon");
        await WindowCapture.SaveElement(button, live.Canvas.Device, FrontendSmokeTests.ReportPath + ".collapse-on.png");
        CheckDiff(Shown(left, 7) && Shown(live, 7) && !Shown(left, 0) && !Shown(live, 0)
            && Shown(left, 12) && Shown(live, 13) && !Shown(left, 14) && !Shown(live, 15),
            "The initial diff hides leading and middle context on both sides of an insertion");
        foreach (var (pane, line) in new[] { (left, 12UL), (live, 13UL) }) {
            if (pane == live) pane.View!.Command("i");
            ulong caret = pane.View!.Presentation.cursor_utf8_offset;
            uint mode = pane.View.Presentation.mode;
            await ClickMiddleDivider(pane, line);
            CheckDiff(Shown(left, 14) && Shown(live, 15) && !Shown(left, 0) && !Shown(live, 0)
                && pane.View.Presentation.cursor_utf8_offset == caret && pane.View.Presentation.mode == mode && editor.Source == source,
                $"Clicking the {(pane == left ? "base" : "live")} divider opens only its region on both sides and preserves the caret, mode and source");
            if (pane == live) pane.View.Key(VIEM_KEY_ESCAPE);
            await window.RefreshDiff();
            CheckDiff(!Shown(left, 14) && !Shown(live, 15), "Refreshing the base closes manually opened context");
        }
        window.SetDiffAlignment(false);
        left.View!.Ex("16");
        CheckDiff(Shown(left, 15) && Shown(live, 16), "A base caret entering hidden context opens the live side while unaligned");
        live.View!.Command("gg");
        CheckDiff(Shown(left, 0) && Shown(live, 0), "A live caret entering hidden context opens the base side while unaligned");
        var menu = window.Menu.Items.Single(m => m.Title == "Diff");
        var item = menu.Items.OfType<ToggleMenuFlyoutItem>().Single(i => i.Text == "Collapse Context");
        var peer = new MenuBarItemAutomationPeer(menu);
        await MenuTestHelpers.Transition(true, () => { peer.Expand(); return Task.CompletedTask; }, item);
        CheckDiff(item.IsChecked && item.Focus(FocusState.Programmatic), "The Diff menu reflects the collapse toggle");
        await InputRoutingTests.Key(global::Windows.System.VirtualKey.Space);
        CheckDiff(button.IsChecked == false && !HasDivider(left) && !HasDivider(live)
            && !new Preferences(profile.DirectoryPath).Get("diff", "collapseContext", true), "The menu expands both sides and saves the choice");
        CheckDiff(((SolidColorBrush)face.Background).Color != checkedFill && glyph.Stroke == face.Foreground
            && ((SolidColorBrush)glyph.Stroke).Color.A != 0, "Turning collapse off keeps the icon visible on the neutral background");
        await WindowCapture.SaveElement(button, live.Canvas.Device, FrontendSmokeTests.ReportPath + ".collapse-off.png");
        window.EndDiff();
        await window.EnableDiff();
        await window.ChooseDiffBase(new(VIEM_DIFF_BASE_FILE, basePath));
        CheckDiff(button.IsChecked == false && !HasDivider(window.diffLeft!) && Shown(live, 15),
            "A new comparison starts expanded after saving that choice");
        button.Focus(FocusState.Programmatic);
        await InputRoutingTests.Key(global::Windows.System.VirtualKey.Space);
        CheckDiff(button.IsChecked == true && HasDivider(window.diffLeft!) && HasDivider(live)
            && !Shown(live, 0) && Shown(live, 7) && !Shown(live, 15), "The toolbar recollapses context and moves the caret beside its hidden region");
    }

    private static async Task TestDiffWrite(Preferences preferences)
    {
        var profile = new Preferences(Path.Combine(preferences.DirectoryPath, "diff-write"));
        string path = Path.Combine(profile.DirectoryPath, "draft.md");
        await File.WriteAllTextAsync(path, "# Original\r\n");
        await using var editor = await TestEditor.Open(profile, "", VIEM_FORMAT_PLAIN_TEXT);
        var ordinary = editor.Window;
        await ordinary.OpenPath(path);
        var preview = await ordinary.ActivePane!.Ready;
        await ordinary.DiffCurrentFile();
        var diff = App.Instance.Windows.Single(window => window.diffEnabled
            && window.ActivePane?.Document == preview.Document);
        try {
            var pane = diff.ActivePane!;
            var view = await pane.Ready;
            CheckDiff(preview.State.format == VIEM_FORMAT_MARKDOWN && view.Display == VIEM_VIEW_DISPLAY_DIFF,
                "The diff and Preview show the same Markdown buffer");
            view.Command("A"); view.Text(" revised");
            view.Ex("w");
            await diff.PendingEffectsForTesting;
            byte[] saved = await File.ReadAllBytesAsync(path);
            CheckDiff(saved.AsSpan().SequenceEqual("# Original revised\r\n"u8)
                && !pane.Document.IsDirty && pane.LastError == null,
                $":w from the diff saves the edited Markdown source and clears the dirty flag (error={pane.LastError})");
        } finally { diff.closing = true; diff.Close(); }
    }

    private static async Task TestDiffSaveNavigation(Preferences preferences)
    {
        string directory = Path.Combine(preferences.DirectoryPath, "diff-save-navigation");
        Directory.CreateDirectory(directory);
        var profile = new Preferences(Path.Combine(directory, "profile"));
        async Task Git(params string[] arguments) {
            var start = new ProcessStartInfo("git") { WorkingDirectory = directory, UseShellExecute = false,
                CreateNoWindow = true, RedirectStandardError = true };
            foreach (var argument in arguments) start.ArgumentList.Add(argument);
            using var process = Process.Start(start)!;
            string error = await process.StandardError.ReadToEndAsync();
            await process.WaitForExitAsync();
            if (process.ExitCode != 0) throw new InvalidOperationException(error);
        }
        await Git("init", "-q", "-b", "main");
        string a = Path.Combine(directory, "a.md"), b = Path.Combine(directory, "b.txt");
        await File.WriteAllTextAsync(a, "# Original\n");
        await File.WriteAllTextAsync(b, "Original\n");
        await Git("add", "a.md", "b.txt");
        await Git("-c", "user.name=Test", "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false", "commit", "-qm", "base");
        await File.WriteAllTextAsync(a, "# Changed\n");
        await File.WriteAllTextAsync(b, "Changed\n");
        await using var editor = await TestEditor.Open(profile, "", VIEM_FORMAT_PLAIN_TEXT);
        var window = editor.Window;
        await window.DiffFolder(directory);
        async Task Decide(Task navigation, string buttonName) {
            using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(15));
            ContentDialog? dialog = null;
            try {
                while (dialog == null) {
                    dialog = VisualTreeHelper.GetOpenPopupsForXamlRoot(window.root.XamlRoot)
                        .Where(p => p.Child != null).SelectMany(p => FormattingToolbarTests.Descendants<ContentDialog>(p.Child)).FirstOrDefault();
                    if (dialog == null) await Task.Delay(20, timeout.Token);
                }
                Button? button = null;
                while (button?.IsLoaded != true) {
                    button = FormattingToolbarTests.Descendants<Button>(dialog).FirstOrDefault(item => item.Name == buttonName);
                    if (button?.IsLoaded != true) await Task.Delay(20, timeout.Token);
                }
                if (dialog.Content is ScrollViewer scroll) {
                    VisualStateManager.GoToState(scroll, "NoIndicator", false);
                    window.root.UpdateLayout();
                    double height = scroll.ActualHeight;
                    VisualStateManager.GoToState(scroll, "MouseIndicatorFull", false);
                    window.root.UpdateLayout();
                    CheckDiff(Math.Abs(scroll.ActualHeight - height) < .1,
                        $"message height stays fixed across scrollbar hover states (before={height}, after={scroll.ActualHeight}, horizontal={scroll.HorizontalScrollBarVisibility}, vertical={scroll.VerticalScrollBarVisibility})");
                    if (Equals(dialog.Title, "Long message")) {
                        CheckDiff(scroll.ScrollableHeight > 0 && scroll.ComputedVerticalScrollBarVisibility == Visibility.Visible,
                            "long confirmation messages retain a visible vertical scrollbar");
                        scroll.ChangeView(null, scroll.ScrollableHeight, null, disableAnimation: true);
                        while (scroll.VerticalOffset == 0) await Task.Delay(20, timeout.Token);
                        CheckDiff(scroll.VerticalOffset > 0, "long confirmation messages can scroll to their remaining text");
                    } else CheckDiff(scroll.ComputedVerticalScrollBarVisibility == Visibility.Collapsed,
                        "short confirmation messages have no scrollbar that can change their height");
                }
                new ButtonAutomationPeer(button).Invoke();
                await navigation.WaitAsync(timeout.Token);
            } finally { dialog?.Hide(); }
        }
        foreach (var (target, insert) in new[] { (a, false), (a, true), (b, false), (b, true) }) {
            if (!SamePath(target, window.ActivePane!.Document.FilePath)) await window.MoveDiffFile(1);
            var pane = window.ActivePane!;
            var document = pane.Document;
            var ordinary = window.NewWindow(document);
            await ordinary.ActivePane!.Ready;
            window.Activate();
            try {
                string path = document.FilePath!;
                string disk = await File.ReadAllTextAsync(path);
                pane.View!.Command("ggi"); pane.View.Text("edit ");
                if (!insert) pane.View.Key(VIEM_KEY_ESCAPE);
                string expected = System.Text.Encoding.UTF8.GetString(document.Source(document.State.document_revision));
                await Decide(window.MoveDiffFile(1), "CloseButton");
                CheckDiff(pane.Document == document && document.IsDirty && await File.ReadAllTextAsync(path) == disk,
                    $"Cancel keeps the edited {(insert ? "Insert" : "Normal")}-mode file and leaves disk unchanged");
                await Decide(window.MoveDiffFile(1), "PrimaryButton");
                CheckDiff(await File.ReadAllTextAsync(path) == expected && pane.Document != document
                    && SamePath(pane.Document.FilePath!, SamePath(path, a) ? b : a),
                    $"Save writes the exact {(insert ? "Insert" : "Normal")}-mode source and advances to the next diff file"
                    + $" (path={pane.Document.FilePath}, dirty={pane.Document.IsDirty}, error={pane.LastError})");
            } finally { ordinary.closing = true; ordinary.Close(); }
        }
        await Decide(window.Dialog("Long message", string.Join("\n", Enumerable.Repeat("A long confirmation message.", 200))), "PrimaryButton");
    }

    private static async Task TestCollapseExpandedDiff(Preferences preferences)
    {
        var profile = new Preferences(Path.Combine(preferences.DirectoryPath, "collapse-expanded-diff"));
        profile.Set("diff", "collapseContext", false);
        var lines = Enumerable.Range(0, 600).Select(n => $"line {n}").ToArray();
        string basePath = Path.Combine(profile.DirectoryPath, "base.txt");
        await File.WriteAllTextAsync(basePath, string.Join("\n", lines));
        lines[500] = "changed";
        string source = string.Join("\n", lines);
        await using var editor = await TestEditor.Open(profile, source, VIEM_FORMAT_CODE);
        var window = editor.Window;
        await window.EnableDiff();
        await window.ChooseDiffBase(new(VIEM_DIFF_BASE_FILE, basePath));
        var live = editor.Pane;
        var left = window.diffLeft!;
        await BackgroundLayoutTests.Idle(live.View!);
        await BackgroundLayoutTests.Idle(left.View!);
        double expanded = live.VerticalScrollControl.Maximum;
        CheckDiff(window.diffToolbar!.Collapse.IsChecked == false && live.View!.Presentation.cursor_utf8_offset == 0,
            "the comparison starts expanded with the caret in its long leading context");
        // Exercise the shell action used by both toolbar and menu without
        // requiring global pointer ownership on the test desktop.
        window.SetDiffCollapsed(true);
        foreach (var pane in new[] { left, live }) {
            var layout = pane.View!.Layout();
            CheckDiff(layout.Rows.Any(row => row.hard_line_index == 497) && !layout.Rows.Any(row => row.hard_line_index == 0)
                && pane.View.Presentation.cursor_utf8_offset > 0 && pane.VerticalScrollControl.Maximum < expanded,
                $"explicit collapse immediately hides leading context and updates the {(pane == left ? "base" : "live")} caret and scrollbar");
        }
        CheckDiff(window.diffToolbar.Collapse.IsChecked == true && editor.Source == source
            && new Preferences(profile.DirectoryPath).Get("diff", "collapseContext", false),
            "collapse updates the toolbar and saved choice without editing the source or switching files");
        var context = window.diffToolbar.ContextLines;
        CheckDiff(context.Items.Cast<string>().SequenceEqual(new[] { "0", "1", "2", "3", "6", "12", "24" })
            && context.SelectedIndex == 3, "context choices default to three lines");
        context.SelectedIndex = 0;
        foreach (var pane in new[] { left, live }) {
            var rows = pane.View!.Layout().Rows;
            CheckDiff(rows.Length > 0 && rows.All(row => row.hard_line_index == 500),
                "zero context shows only the changed line in both panes");
        }
        CheckDiff(new Preferences(profile.DirectoryPath).Get("diff", "contextLines", -1) == 0
            && editor.Source == source, "context size persists without editing the source");
    }

    private static async Task TestAlignedDiffScroll(Preferences preferences)
    {
        var profile = new Preferences(Path.Combine(preferences.DirectoryPath, "aligned-scroll"));
        string basePath = Path.Combine(profile.DirectoryPath, "short.md");
        await File.WriteAllTextAsync(basePath, "common\nshort");
        string live = "common\n" + string.Join("\n", Enumerable.Range(1, 96)
            .Select(n => $"{n} " + string.Concat(Enumerable.Repeat("a long wrapped addition ", 12))));
        await using var editor = await TestEditor.Open(profile, live, VIEM_FORMAT_CODE);
        var window = editor.Window;
        await window.EnableDiff();
        await window.ChooseDiffBase(new(VIEM_DIFF_BASE_FILE, basePath));
        window.SetDiffAlignment(true);
        var left = window.diffLeft!;
        var right = editor.Pane;
        right.SetWordWrap(true);
        window.root.UpdateLayout();
        await InputRoutingTests.Settle();
        void CheckPair(double fraction, EditorPane driver) {
            double maximum = driver.VerticalScrollControl.Maximum;
            CheckDiff(maximum > driver.Canvas.ActualHeight, "The aligned track includes the long addition");
            driver.ScrollVerticallyFromScrollbar(fraction * maximum);
            var a = left.View!.Viewport;
            var b = right.View!.Viewport;
            double expected = fraction == 1 ? a.maximum_top : Math.Min(fraction * maximum, a.maximum_top);
            CheckDiff(Math.Abs(a.top - expected) < .1 && a.top == b.top && a.maximum_top == b.maximum_top
                && left.VerticalScrollControl.Maximum == a.maximum_top && right.VerticalScrollControl.Maximum == b.maximum_top
                && left.VerticalScrollControl.Value == a.top && right.VerticalScrollControl.Value == b.top,
                $"Dragging the {(driver == left ? "base" : "live")} thumb to {fraction:P0} synchronizes both ranges, origins and thumbs"
                + $" (expected {expected:F1}, base {a.top:F1}/{a.maximum_top:F1}, live {b.top:F1}/{b.maximum_top:F1},"
                + $" thumbs {left.VerticalScrollControl.Value:F1}/{left.VerticalScrollControl.Maximum:F1}"
                + $" and {right.VerticalScrollControl.Value:F1}/{right.VerticalScrollControl.Maximum:F1})");
        }
        CheckPair(.55, left);
        CheckPair(.72, right);
        CheckPair(1, left);
        CheckPair(.95, left);
        CheckPair(.4, right);
        CheckPair(0, left);
        right.SetWordWrap(false);
        right.View!.Command("46Gzt2j");
        var anchor = right.View.Layout().Rows.Single(row => row.hard_line_index == 45);
        right.ScrollVerticallyFromScrollbar(anchor.y + anchor.line_advance / 4);
        var beforeTop = right.View.Viewport.top;
        var screenY = anchor.y - beforeTop;
        right.View.Command("dd");
        await InputRoutingTests.Settle();
        CheckDiff(editor.Source == string.Join("\n", live.Split('\n').Where((_, index) => index != 47)),
            "Normal dd removes the selected added line");
        void CheckEditViewport(string operation) {
            var anchorRow = right.View.Layout().Rows.Single(row => row.hard_line_index == 45);
            CheckDiff(Math.Abs(anchorRow.y - right.View.Viewport.top - screenY) < .1
                && Math.Abs(right.View.Viewport.top - beforeTop) < .1
                && Math.Abs(left.VerticalScrollControl.Value - beforeTop) < .1
                && Math.Abs(right.VerticalScrollControl.Value - beforeTop) < .1,
                $"{operation} preserves the anchor's screen position and both scrollbar values");
        }
        CheckEditViewport("Deleting a visible added line");
        right.View.Undo();
        CheckDiff(editor.Source == live, "Native undo restores the deleted line in the live comparison");
        CheckEditViewport("Undoing the deletion");
        right.View.Command("qadduq");
        ulong revision = right.Document.State.document_revision;
        right.View.Command("@a");
        var restored = right.View.Layout();
        var addedRow = restored.Rows.Single(row => row.hard_line_index == 47);
        CheckDiff(right.Document.State.document_revision == revision && editor.Source == live
            && restored.Decorations.Any(d => d.row_index == addedRow.row_index
                && (d.flags & VIEM_LAYOUT_DECORATION_BLOCK_BACKGROUND) != 0),
            "A macro that deletes and undoes reinstalls added-line styling at the original revision");
        CheckEditViewport("Deleting and undoing in one macro");
        window.SetDiffAlignment(false);
        CheckDiff(left.VerticalScrollControl.Maximum == 0 && right.VerticalScrollControl.Maximum > right.Canvas.ActualHeight,
            "Disabling alignment restores the short and long files' independent scroll ranges");
    }

    private static async Task TestDiffZoom(Preferences preferences)
    {
        var profile = new Preferences(Path.Combine(preferences.DirectoryPath, "diff-zoom"));
        await using var editor = await TestEditor.Open(profile, "common\nnew\n", VIEM_FORMAT_CODE);
        var window = editor.Window;
        var live = editor.View;
        live.StepZoom(true);
        profile.SetZoomScale(1.5f);
        await window.EnableDiff();
        var reference = window.diffLeft!.View!;
        CheckDiff(live.Viewport.scale == 1.1f && reference.Viewport.scale == 1.1f && profile.ZoomScale == 1.5f,
            "opening a comparison uses the live pane's scale and preserves the remembered default");

        window.SetDiffAlignment(true);
        live.StepZoom(true);
        CheckDiff(live.Viewport.scale == 1.25f && reference.Viewport.scale == 1.25f,
            "zooming in from the live pane scales both aligned panes");

        window.SetDiffAlignment(false);
        reference.StepZoom(false);
        CheckDiff(live.Viewport.scale == 1.1f && reference.Viewport.scale == 1.1f && profile.ZoomScale == 1.1f,
            "zooming out from the base scales both unaligned panes and saves the choice");

        reference.Zoom(1);
        CheckDiff(live.Viewport.scale == 1 && reference.Viewport.scale == 1,
            "Actual Size from the base resets both panes");
    }

    private static async Task TestDiffMode(Preferences preferences)
    {
        static void Check(bool condition, string name) => CheckDiff(condition, name);
        static async Task WaitFor(Func<bool> predicate) {
            using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(12));
            while (!predicate()) await Task.Delay(25, timeout.Token);
        }
        static async Task<(ToggleMenuFlyoutItem File, ToggleMenuFlyoutItem Folder)> OpenScopeMenu(EditorWindow window) {
            window.Activate();
            var menu = window.Menu.Items.Single(m => m.Title == "Diff");
            var file = (ToggleMenuFlyoutItem)menu.Items[0];
            var folder = (ToggleMenuFlyoutItem)menu.Items[1];
            var peer = new MenuBarItemAutomationPeer(menu);
            await MenuTestHelpers.Transition(true, () => { peer.Expand(); return Task.CompletedTask; }, file, folder);
            return (file, folder);
        }
        string directory = Path.Combine(preferences.DirectoryPath, "diff " + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(directory);
        preferences = new Preferences(Path.Combine(directory, "profile"));
        var placement = new DocumentWindowPlacement(preferences);
        async Task Git(params string[] arguments) {
            var start = new ProcessStartInfo("git") { WorkingDirectory = directory, UseShellExecute = false,
                CreateNoWindow = true, RedirectStandardError = true };
            foreach (var argument in arguments) start.ArgumentList.Add(argument);
            using var process = Process.Start(start)!;
            string error = await process.StandardError.ReadToEndAsync();
            await process.WaitForExitAsync();
            if (process.ExitCode != 0) throw new InvalidOperationException(error);
        }
        var existingWindows = App.Instance.Windows.ToHashSet();
        var firstFrame = new EditorWindow(preferences, placement: placement, diffWindow: true);
        try {
            Check(firstFrame.diffEnabled && firstFrame.diffStarting && firstFrame.diffToolbar?.Visibility == Visibility.Visible
                && firstFrame.Panes.Count == 0 && firstFrame.diffSplitter != null && firstFrame.root.ColumnDefinitions[0].Width.IsStar
                && !firstFrame.AppWindow.IsVisible,
                "A new diff window has its toolbar and split without a placeholder editor before activation");
            var timer = firstFrame.diffRevealTimer!;
            timer.Stop();
            firstFrame.Activate();
            var waiting = firstFrame.AddPane(firstFrame.NewDocument("slow base"u8.ToArray()));
            await waiting.Ready;
            Check(waiting.DeferringDiffPresentation && waiting.DrawingCacheBuilds == 0,
                "The live canvas can become ready without waiting for a diff base or drawing alone");
            timer.Interval = TimeSpan.FromMilliseconds(1);
            timer.Start();
            await WaitFor(() => waiting.PaintedDocumentForTesting == waiting.Document.State.document_id);
            Check(firstFrame.comparison == null && !waiting.DeferringDiffPresentation && firstFrame.root.Opacity == 1,
                "The slow-base deadline makes the live editor usable before Git finishes");
        } finally { firstFrame.closing = true; firstFrame.Close(); }
        try {
            string original = "# Heading\n\n" + string.Join("\n", Enumerable.Range(1, 110).Select(n => $"Line {n}")) + "\n";
            await using (var editor = await TestEditor.Open(preferences, original, placement: placement)) {
                var ordinary = editor.Window;
                var window = ordinary;
                var menu = window.Menu.Items.Single(m => m.Title == "Diff");
                var (file, folderChoice) = await OpenScopeMenu(window);
                Check(file.Text == "Diff Untitled" && !file.IsChecked && !folderChoice.IsChecked
                    && menu.Items[2] is MenuFlyoutItem { Text: "Diff Folder…" } && menu.Items[3] is MenuFlyoutSeparator
                    && window.Menu.Items[window.Menu.Items.IndexOf(menu) - 1].Title == "File",
                    "The Diff menu leads with the unchecked file and directory choices without a separator between them");
                file.Focus(FocusState.Programmatic);
                bool shownAlone = false;
                var revealTimeout = EditorWindow.DiffRevealTimeout;
                EditorWindow.DiffRevealTimeout = TimeSpan.FromSeconds(30);
                try {
                    await InputRoutingTests.Key(global::Windows.System.VirtualKey.Space);
                    await WaitFor(() => {
                        foreach (var w in App.Instance.Windows)
                            if (w.IsDiffWindow && !existingWindows.Contains(w) && w.comparison == null && w.root.Opacity != 0) shownAlone = true;
                        return App.Instance.Windows.Any(w => w != ordinary && w.comparison != null);
                    });
                } finally { EditorWindow.DiffRevealTimeout = revealTimeout; }
                window = App.Instance.Windows.Single(w => w != ordinary && w.comparison != null);
                Check(!shownAlone && window.root.Opacity == 1 && !window.HoldingDiffContent,
                    "A new diff window shows its content only once both sides are installed");
                var livePane = window.ActivePane!;
                var liveView = livePane.View!;
                Check(ordinary.View!.State.format == VIEM_FORMAT_MARKDOWN && ordinary.comparison == null
                    && livePane.Document == editor.Document && liveView.Display == VIEM_VIEW_DISPLAY_DIFF,
                    "Diff Mode creates a separate Code window and preserves the original Preview");
                var left = window.diffLeft!;
                Check(window.diffBase.Kind == VIEM_DIFF_BASE_LAST_SAVED && liveView.State.format == VIEM_FORMAT_CODE
                    && left.Document.Source(left.Document.State.document_revision).AsSpan().SequenceEqual(System.Text.Encoding.UTF8.GetBytes(original)),
                    "Diff menu opens an untitled Markdown document beside its saved source in Code");
                Check(preferences.MarkdownFormattedView, "Comparing Markdown preserves the opening preference for other files");
                await WaitFor(() => left.ActualWidth > 0 && window.diffSplitter?.ActualWidth > 0);
                var splitter = window.diffSplitter!;
                double available = window.root.ActualWidth - DiffSplitterWidth;
                bool Near(double actual, double expected) => Math.Abs(actual - expected) < 1;
                Check(Grid.GetColumn(splitter) == 1 && Near(splitter.ActualWidth, DiffSplitterWidth) && Near(left.ActualWidth, available / 2)
                    && AutomationProperties.GetName(splitter) == "Resize views horizontally",
                    "The pane splitter divides the two sides of a diff evenly");
                window.DragDiffSplitter(60); window.root.UpdateLayout();
                Check(Near(left.ActualWidth, available / 2 + 60), "Dragging the diff splitter moves the boundary between the sides");
                window.DragDiffSplitter(-available); window.root.UpdateLayout();
                Check(Near(left.ActualWidth, DiffMinimumWidth), "The diff splitter stops at the base side's minimum width");
                window.DragDiffSplitter(40); window.root.UpdateLayout();
                Check(Near(left.ActualWidth, DiffMinimumWidth + 40), "Reversing a blocked diff splitter drag moves the boundary at once");
                window.diffSplitFraction = .5; window.ApplyDiffSplit(); window.root.UpdateLayout();
                var source = left.Document.Source(left.Document.State.document_revision);
                try { left.View!.Ex("1delete"); } catch (InvalidOperationException) { }
                Check(left.Document.Source(left.Document.State.document_revision).SequenceEqual(source) && !left.Document.IsDirty,
                    "The diff base rejects a line deletion and stays clean");
                liveView.Command("i"); liveView.Text("cha");
                int gutterStyles = livePane.GutterStyleResolutions;
                int baseExports = 0;
                left.View!.BeforePresentationExport = _ => ++baseExports;
                try { liveView.Text("nged "); } finally { left.View.BeforePresentationExport = null; }
                Check(baseExports == 0, "Extending an insertion keeps the current base frame without exporting it again");
                Check(livePane.GutterStyleResolutions == gutterStyles, "Typing reuses the live gutter's normal and diff styles");
                liveView.Key(VIEM_KEY_ESCAPE);
                Check(window.comparison!.Marks(true).Marks.Length > 0 && window.comparison.Marks(false).Marks.Length > 0,
                    "Typing updates both sides' change marks");
                window.NavigateChange(true);
                Check(liveView.Layout().Decorations.Any(d => (d.flags & VIEM_LAYOUT_DECORATION_BLOCK_BACKGROUND) != 0),
                    "The live layout paints changed lines after navigating");
                var toolbar = window.diffToolbar!;
                Check(toolbar.AddedLines.Text == "+1" && toolbar.RemovedLines.Text == "–1"
                    && ((UIElement)toolbar.FileCount.Parent).Visibility == Visibility.Collapsed,
                    "A live single-file edit shows one addition and one removal without a file count");
                var align = toolbar.Align;
                var markdownToggle = ordinary.Toolbar.FormattedView;
                Check(toolbar.ActualHeight == ordinary.Toolbar.Height && align.ActualWidth == markdownToggle.Width
                    && align.ActualHeight == markdownToggle.Height && align.Content is Canvas
                    && AutomationProperties.GetName(align) == "Align Sides" && Equals(ToolTipService.GetToolTip(align), "Align Sides"),
                    "Diff uses Markdown toolbar dimensions and exposes the alignment icon as a named toggle");
                window.SetDiffAlignment(true);
                // The scroll tests need the unchanged lines to extend beyond the viewport.
                window.SetDiffCollapsed(false);
                liveView.Scroll(0, 300);
                Check(left.View!.Viewport.top > 0, "Scrolling the aligned live side moves the base");
                Check(align.IsChecked == true && align.Focus(FocusState.Programmatic), "Align Sides reflects the menu state and takes keyboard focus");
                await InputRoutingTests.Key(global::Windows.System.VirtualKey.Space);
                await WaitFor(() => align.IsChecked == false && !window.diffAligned);
                Check(!preferences.Get("diff", "alignSides", true), "The alignment icon toggles and persists the setting from the keyboard");
                float top = left.View.Viewport.top;
                liveView.Scroll(0, 500);
                Check(left.View.Viewport.top == top, "Unaligned diff panes scroll independently");
                window.SetLineNumbers(false);
                Check(!left.View.NumberEnabled && !liveView.NumberEnabled, "The diff line-number choice reaches both views");
                liveView.Undo();
                Check(editor.Source == original && window.comparison.Marks(true).Marks.Length == 0, "Undo restores the exact source and clears diff marks");
                Check(toolbar.AddedLines.Text == "+0" && toolbar.RemovedLines.Text == "–0", "Undo restores the live line totals");
                ordinary.ActivePane!.SetMarkdownPreview(false);
                ordinary.ActivePane.SetMarkdownPreview(true);
                Check(liveView.Display == VIEM_VIEW_DISPLAY_DIFF && liveView.State.format == VIEM_FORMAT_CODE,
                    "Preview toggles in the ordinary window leave the diff literal");
                ordinary.View!.Command("ggi"); ordinary.View.Text("Preview edit "); ordinary.View.Key(VIEM_KEY_ESCAPE);
                Check(window.comparison.LineTotals == (1UL, 1UL) && liveView.State.format == VIEM_FORMAT_CODE,
                    "An edit through Preview updates the shared literal comparison");
                ordinary.View.Undo();
                Check(editor.Source == original && window.comparison.LineTotals == (0UL, 0UL),
                    "Undo through Preview restores the diff's exact source and pairing");
                foreach (var visible in new[] { ordinary.ActivePane, livePane }) {
                    using var pixels = new CanvasRenderTarget(visible.Canvas.Device,
                        (float)visible.Canvas.ActualWidth, (float)visible.Canvas.ActualHeight, visible.Canvas.Dpi);
                    byte[] Draw() { using (var drawing = pixels.CreateDrawingSession()) visible.Draw(drawing); return pixels.GetPixelBytes(); }
                    var cached = Draw(); visible.InvalidateDrawingCache();
                    Check(cached.AsSpan().SequenceEqual(Draw()), "Mixed Preview and diff drawing matches a fresh recording: " + visible.View!.State.format);
                }
                ulong beforeExit = editor.Document.State.document_revision;
                var (checkedFile, directoryChoice) = await OpenScopeMenu(window);
                Check(checkedFile.Text == "Diff Untitled" && checkedFile.IsChecked && !directoryChoice.IsChecked,
                    "A file comparison checks only the file choice");
                checkedFile.Focus(FocusState.Programmatic);
                await InputRoutingTests.Key(global::Windows.System.VirtualKey.Space);
                await WaitFor(() => window.closed);
                Check(editor.Document.State.document_revision == beforeExit, "Leaving diff creates no source or history revision");
                Check(editor.Document.State.format == VIEM_FORMAT_MARKDOWN && editor.Source == original && window.diffLeft == null && window.closed && !ordinary.closed,
                    "Leaving diff closes its window and reuses the unchanged ordinary Preview");
            }

            await Git("init", "-q", "-b", "main");
            string scoped = Path.Combine(directory, "sub");
            Directory.CreateDirectory(scoped);
            string a = Path.Combine(scoped, "a"), b = Path.Combine(scoped, "b");
            await File.WriteAllTextAsync(a, "old a"); await File.WriteAllTextAsync(b, "old b");
            await File.WriteAllTextAsync(Path.Combine(directory, "outside"), "old");
            string stagedFolder = Directory.CreateDirectory(Path.Combine(directory, "staged")).FullName;
            string stagedFile = Path.Combine(stagedFolder, "first");
            await File.WriteAllTextAsync(stagedFile, "committed");
            string syntaxFolder = Directory.CreateDirectory(Path.Combine(directory, "syntax")).FullName;
            string code = Path.Combine(syntaxFolder, "first.cpp");
            // Stay just above the full-document highlighting threshold. With
            // no views, only the launch request can produce syntax here.
            string originalCode = "int value = 1;\n".PadRight(256 * 1024 + 1);
            await File.WriteAllTextAsync(code, originalCode);
            await Git("add", "sub", "outside", "staged/first", "syntax/first.cpp");
            await Git("-c", "user.name=Test", "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false", "commit", "-qm", "base");
            foreach (bool folderLaunch in new[] { false, true }) {
                await File.WriteAllTextAsync(code, originalCode.Replace("1;", "2;"));
                var invocation = new OpenInvocation(folderLaunch ? ["--diff"] : ["--diff", "first.cpp"], syntaxFolder);
                using var launch = new LaunchPreparation(invocation, preferences);
                var live = (await launch.FileForTesting!)!.PendingForTesting!;
                var basis = (await launch.GitForTesting!)!.Base.PendingForTesting!;
                Check(live.FilePath == code && basis.FilePath == code,
                    $"Both diff cores use the resolved path for the nested file (folder={folderLaunch})");
                Check(await SelfTestRunner.Until(() => {
                    live.ServiceBackgroundWork();
                    basis.ServiceBackgroundWork();
                    return live.SyntaxStyleNames().Length > 0 && basis.SyntaxStyleNames().Length > 0;
                }, 10_000), $"Both diff cores prepare syntax before either has a view (folder={folderLaunch})");
                await File.WriteAllTextAsync(code, originalCode);
                Check(await launch.FileFor(code, CancellationToken.None) == null && live.Handle == 0,
                    $"Changing the first diff file discards its prepared syntax (folder={folderLaunch})");
            }
            await File.WriteAllTextAsync(stagedFile, "old index");
            await Git("add", "staged/first");
            await File.WriteAllTextAsync(stagedFile, "staged edit");
            var namedRequest = new OpenInvocation(["--diff", "first"], stagedFolder);
            using (var launch = new LaunchPreparation(namedRequest, preferences)) {
                var prepared = (await launch.GitForTesting!)!;
                await Git("restore", "--staged", "--", "staged/first");
                await using var opened = await TestEditor.Open(preferences, "", VIEM_FORMAT_PLAIN_TEXT, placement);
                await opened.Window.OpenArguments(namedRequest, launch);
                Check(opened.Window.diffFiles.SequenceEqual(prepared.Files)
                    && opened.Window.diffLeft!.Document.FormattedText() == "committed"
                    && opened.Window.ActivePane!.Document.FormattedText() == "staged edit",
                    "A changed index replaces the prepared base even when the live file and listing are unchanged");
            }
            var stagedRequest = new OpenInvocation(["--diff"], stagedFolder);
            using (var launch = new LaunchPreparation(stagedRequest, preferences)) {
                var prepared = (await launch.GitForTesting!)!;
                await Git("add", "staged/first");
                await using var opened = await TestEditor.Open(preferences, "", VIEM_FORMAT_PLAIN_TEXT, placement);
                await opened.Window.OpenArguments(stagedRequest, launch);
                Check(prepared.Files.Length == 1 && opened.Window.diffFiles.Length == 0
                    && opened.Window.ActivePane!.Document.FilePath == null,
                    "A fully staged folder discards the prepared listing and its first file");
            }
            await using (var stagedEditor = await TestEditor.Open(preferences, "", VIEM_FORMAT_PLAIN_TEXT, placement)) {
                var staged = stagedEditor.Window;
                await staged.DiffFolder(stagedFolder);
                var pane = staged.ActivePane!;
                var placeholder = pane.Document;
                var initialComparison = staged.comparison;
                var initialBase = staged.diffLeft!.Document;
                Check(staged.diffFiles.Length == 0 && placeholder.FilePath == null, "A fully staged folder opens on its untitled Unstaged comparison");
                pane.View!.Command("i"); pane.View.Text("keep"); pane.View.Key(VIEM_KEY_ESCAPE);
                int reviews = 0;
                staged.CloseReviewDecisionForTesting = document => {
                    Check(document == placeholder, "The new base reviews the document it would replace");
                    ++reviews;
                    if (reviews == 2) {
                        pane.View.Command("A"); pane.View.Text(" editing"); pane.View.Key(VIEM_KEY_ESCAPE);
                    }
                    return Task.FromResult(reviews == 1 ? ContentDialogResult.None : ContentDialogResult.Secondary);
                };
                await staged.ChooseDiffBase(new(VIEM_DIFF_BASE_HEAD));
                Check(reviews == 1 && staged.diffBase.Kind == VIEM_DIFF_BASE_UNSTAGED && staged.diffFiles.Length == 0
                    && pane.Document == placeholder && placeholder.IsDirty && placeholder.FormattedText() == "keep"
                    && staged.comparison == initialComparison && staged.diffLeft.Document == initialBase,
                    "Cancel keeps the dirty untitled file, file set, base and comparison");
                await staged.ChooseDiffBase(new(VIEM_DIFF_BASE_HEAD));
                Check(reviews == 2 && staged.comparison == initialComparison && pane.Document == placeholder
                    && placeholder.FormattedText() == "keep editing", "Discard cannot abandon edits made while the save prompt was open");
                await staged.ChooseDiffBase(new(VIEM_DIFF_BASE_HEAD));
                Check(reviews == 3 && staged.diffBase.Kind == VIEM_DIFF_BASE_HEAD && staged.CurrentDiffFile == 0
                    && SamePath(stagedFile, pane.Document.FilePath) && pane.Document.FormattedText() == "staged edit"
                    && staged.diffLeft.Document.FormattedText() == "committed", "After discard the first file opens with the selected base");
                var (file, scopedFolderItem) = await OpenScopeMenu(staged);
                string folderTitle = "Diff " + (stagedFolder.Length <= 40 ? stagedFolder : "…" + stagedFolder[^39..]);
                Check(staged.diffFiles.Length == 1 && file.Text == "Diff first" && !file.IsChecked
                    && scopedFolderItem.Text == folderTitle && scopedFolderItem.IsChecked,
                    "A folder comparison checks its scoped directory even when it lists one changed file");
                var current = pane.Document;
                scopedFolderItem.Focus(FocusState.Programmatic);
                await InputRoutingTests.Key(global::Windows.System.VirtualKey.Space);
                await WaitFor(() => staged.closed);
                var returned = App.Instance.Windows.SingleOrDefault(w => !w.IsDiffWindow && w.ActivePane?.Document == current);
                Check(returned != null,
                    "Selecting the checked directory returns the current file to an ordinary editor");
                await returned!.ClosePane(returned.ActivePane!, force: true);
            }
            await Git("restore", "--source=HEAD", "--staged", "--worktree", "--", "staged/first");
            string deletedFolder = Directory.CreateDirectory(Path.Combine(directory, "deletion")).FullName;
            string deletedPath = Path.Combine(deletedFolder, "first.md");
            await File.WriteAllTextAsync(deletedPath, "# Deleted");
            await Git("add", "deletion/first.md");
            File.Delete(deletedPath);
            foreach (bool fail in new[] { false, true }) {
                var target = new EditorWindow(preferences, placement: placement, diffWindow: true);
                App.Instance.Windows.Add(target);
                try {
                    target.Activate();
                    bool blocked = false;
                    var failure = new IOException("Test base failure");
                    target.BeforeFolderBaseForTesting = pane => {
                        target.RevealDiffContent();
                        try { pane.View!.Command("o"); }
                        catch (InvalidOperationException error) when (error.Message.Contains("E21")) { blocked = true; }
                        Check(blocked && !pane.Document.IsDirty && !pane.DeferringDiffPresentation && target.comparison == null,
                            "A deleted first file refuses edits when a slow base reveals its live pane");
                        if (fail) throw failure;
                    };
                    try { await target.DiffFolder(deletedFolder); }
                    catch (IOException error) when (error == failure) { }
                    var live = target.ActivePane!;
                    if (!fail) {
                        Check(blocked && target.deletedSide && target.comparison != null
                            && target.diffLeft!.Document.FormattedText() == "# Deleted",
                            "The installed comparison keeps the initial deletion protected");
                        target.EndDiff();
                    }
                    Check(blocked && !target.IsDiffWindow && !target.diffEnabled && target.diffSplitter == null
                        && target.diffLeft == null && target.diffToolbar?.Visibility == Visibility.Collapsed
                        && live.View!.Display == VIEM_VIEW_DISPLAY_PREVIEW && SamePath(deletedPath, live.Document.FilePath),
                        $"Leaving the first folder comparison restores the ordinary Markdown editor (failure={fail})");
                    live.View!.Command("i"); live.View.Text("editable"); live.View.Key(VIEM_KEY_ESCAPE);
                    Check(live.Document.IsDirty && live.Document.FormattedText() == "editable",
                        $"The initial deletion protection is released exactly once (failure={fail})");
                } finally {
                    target.closing = true;
                    target.Close();
                    App.Instance.Windows.Remove(target);
                }
            }
            await Git("restore", "--staged", "--", "deletion/first.md");
            await File.WriteAllTextAsync(a, "index a"); await Git("add", "sub/a");
            await File.WriteAllTextAsync(a, "live a"); File.Delete(b);
            await File.WriteAllTextAsync(Path.Combine(directory, "outside"), "modified");
            var request = new OpenInvocation(["--diff", "sub/a"], directory);
            await CheckInitialDiff(request, a, "file");
            await CheckInitialDiff(new(["--diff"], scoped), a, "folder");
            async Task CheckInitialDiff(OpenInvocation invocation, string expected, string kind) {
                string profilePath = Directory.CreateDirectory(Path.Combine(preferences.DirectoryPath, "initial-" + kind)).FullName;
                await File.WriteAllTextAsync(Path.Combine(profilePath, "startup.viem"),
                    "set timeoutlen=123\nautocmd VimEnter * set scrolloff=2\nautocmd VimEnter * set syntax=cpp\nautocmd GUIEnter * set syntax=rust\n");
                var profile = new Preferences(profilePath);
                using var launch = new LaunchPreparation(invocation, profile);
                var preparedLive = (await launch.FileForTesting!)!.PendingForTesting!;
                var preparedBase = (await launch.GitForTesting!)!.Base.PendingForTesting!;
                bool entered = CoreView.EnteredGuiForTesting;
                var timeout = DiffRevealTimeout;
                DiffRevealTimeout = TimeSpan.FromSeconds(30);
                var target = new EditorWindow(profile, placement: placement, launch: launch, diffWindow: true);
                DiffRevealTimeout = timeout;
                App.Instance.Windows.Add(target);
                try {
                    var split = target.diffSplitter;
                    var liveControls = target.launchControls;
                    var baseControls = target.launchBaseControls;
                    bool deferred = false;
                    target.BeforeDiffSyncForTesting = (live, basis) => {
                        deferred = target.HoldingDiffContent && target.diffSplitter == split
                            && new[] { live, basis }.All(p => p.View?.Display == VIEM_VIEW_DISPLAY_DIFF
                                && p.DeferringDiffPresentation && p.DrawingCacheBuilds == 0
                                && p.LineNumbersForTesting == null && p.GutterWidth > 0);
                    };
                    CoreView.EnteredGuiForTesting = false;
                    target.Activate();
                    await target.OpenArguments(invocation, launch);
                    Check(deferred, $"A {kind} diff sizes both gutters without presenting either pane before sync");
                    var live = target.ActivePane!;
                    var basis = target.diffLeft!;
                    Check(liveControls?.Vertical == live.VerticalScrollControl && baseControls?.Vertical == basis.VerticalScrollControl
                        && target.launchControls == null && target.launchBaseControls == null,
                        $"A {kind} diff consumes the two prepared sets of controls in their respective panes");
                    Check(live.Document == preparedLive && basis.Document == preparedBase,
                        $"A {kind} diff adopts both prepared cores for its first comparison");
                    Check(launch.DrawingForTesting is { } warmup && await warmup is { } drawing
                        && drawing.Device == live.Canvas.Device && drawing.Device == basis.Canvas.Device
                        && target.PreparedStatus(drawing.Device, profile.StatusStyles.Status) == drawing.Metrics,
                        $"Both panes of a {kind} diff share the prepared device and can reuse its status measurements");
                    var liveLanguage = DocumentModes.Read(live.View!).Language;
                    var baseLanguage = DocumentModes.Read(basis.View!).Language;
                    Check(profile.ScriptTimeoutLength == 123 && profile.ScriptScrollOff == 2
                        && SamePath(expected, live.Document.FilePath) && liveLanguage == "rust" && baseLanguage == "rust",
                        $"A {kind} diff applies startup options, VimEnter and GUIEnter in order to the real live file before language sync");
                    await WaitFor(() => live.PaintedDocumentForTesting == live.Document.State.document_id
                        && basis.PaintedDocumentForTesting == basis.Document.State.document_id);
                    Check(!target.HoldingDiffContent && target.root.Opacity == 1 && basis.Opacity == 1
                        && target.comparison != null && target.diffSplitter == split,
                        $"The first {kind} comparison paints both documents in the original split");
                } finally {
                    CoreView.EnteredGuiForTesting = entered;
                    target.closing = true;
                    target.Close();
                    App.Instance.Windows.Remove(target);
                }
            }
            using (var launch = new LaunchPreparation(request, preferences)) {
                var live = (await launch.FileForTesting!)!.PendingForTesting!;
                var basis = (await launch.GitForTesting!)!.Base.PendingForTesting!;
                await using var launched = await TestEditor.Open(preferences, "", VIEM_FORMAT_PLAIN_TEXT, placement);
                var opening = launched.Window.OpenArguments(request, launch);
                // A CLI window can receive focus as the live canvas attaches.
                launched.Window.FocusPane(launched.Pane);
                await opening;
                Check(launched.Pane.Document == live && launched.Window.diffLeft?.Document == basis
                    && launched.Window.diffGeneration == 1 && launched.Window.diffFiles.Length == 1 && launched.Window.comparison != null
                    && live.FormattedText() == "live a" && basis.FormattedText() == "index a",
                    "Focusing a launching diff adopts both prepared cores with one request limited to the first path");
            }
            await using var empty = await TestEditor.Open(preferences, "", VIEM_FORMAT_PLAIN_TEXT, placement);
            var folder = empty.Window;
            var folderRequest = new OpenInvocation(["--diff"], scoped);
            using (var launch = new LaunchPreparation(folderRequest, preferences)) {
                var listing = await launch.GitForTesting!;
                await folder.OpenArguments(folderRequest, launch);
                Check(listing != null && folder.diffFiles == listing.Files,
                    "A diff with no operands reuses the startup listing scoped to the caller's directory");
            }
            Check(folder.diffFiles.Length == 2 && SamePath(folder.ActivePane!.Document.FilePath!, a)
                && folder.diffLeft?.Document.FormattedText() == "index a", "Folder diff reuses a pristine window, scopes the file list, and reads the Git index");
            var (currentFile, _) = await OpenScopeMenu(folder);
            var liveDocument = folder.ActivePane!.Document;
            currentFile.Focus(FocusState.Programmatic);
            await InputRoutingTests.Key(global::Windows.System.VirtualKey.Space);
            EditorWindow? single = null;
            await WaitFor(() => (single = App.Instance.Windows.FirstOrDefault(w => w != folder && w.comparison != null
                && w.ActivePane?.Document == liveDocument)) != null);
            Check(single!.diffScope == null && single.diffFiles.Length == 1 && SamePath(single.diffFiles[0].Path, a)
                && single.diffLeft?.Document.FormattedText() == "index a" && folder.diffFiles.Length == 2,
                "Selecting the unchecked file choice opens a separate comparison scoped to the named file");
            single.closing = true;
            single.Close();
            folder.Activate();
            var folderToolbar = folder.diffToolbar!;
            string cwd = Environment.CurrentDirectory;
            int windowCount = App.Instance.Windows.Count;
            var openFile = FormattingToolbarTests.Descendants<Button>(folderToolbar).Single(button => AutomationProperties.GetName(button) == "Open File");
            bool openCalled = false;
            folder.OpenDialogForTesting = () => { openCalled = true; return Task.CompletedTask; };
            ((Microsoft.UI.Xaml.Automation.Provider.IInvokeProvider)new ButtonAutomationPeer(openFile)).Invoke();
            Check(openCalled, "Open File uses the normal native open flow");
            folder.OpenDialogForTesting = null;
            var openFolder = FormattingToolbarTests.Descendants<Button>(folderToolbar).Single(button => AutomationProperties.GetName(button) == "Open Folder");
            folder.PickDiffDirectoryForTesting = () => Task.FromResult<string?>(directory);
            ((Microsoft.UI.Xaml.Automation.Provider.IInvokeProvider)new ButtonAutomationPeer(openFolder)).Invoke();
            await WaitFor(() => folder.DiffDirectory == directory && folder.diffFiles.Length == 3);
            folder.PickDiffDirectoryForTesting = () => Task.FromResult<string?>(null);
            await folder.ChooseDiffDirectory();
            Check(App.Instance.Windows.Count == windowCount && folder.diffFiles.Length == 3
                && Environment.CurrentDirectory == cwd && folder.DiffDirectory == directory,
                "Changing the diff directory keeps the window and application cwd while listing the selected repository");
            var filePicker = FormattingToolbarTests.Descendants<ComboBox>(folderToolbar).Single(box => AutomationProperties.GetName(box) == "Files in this diff");
            Check(filePicker.Items.Cast<object>().OfType<string>().Contains(Path.GetRelativePath(cwd, a)),
                "Diff file labels remain relative to the application cwd after changing the Git directory");
            await folder.SetDiffDirectory(scoped);
            string noRepo = Directory.CreateDirectory(Path.Combine(Path.GetTempPath(), "viem-no-repo-" + Guid.NewGuid().ToString("N"))).FullName;
            try {
                folder.View!.Command("i"); folder.View.Text("unsaved"); folder.View.Key(VIEM_KEY_ESCAPE);
                var retained = folder.ActivePane!.Document;
                var retainedBytes = retained.Source(retained.State.document_revision);
                folder.CloseReviewDecisionForTesting = _ => Task.FromResult(ContentDialogResult.None);
                await folder.SetDiffDirectory(noRepo);
                Check(folder.DiffDirectory == scoped && folder.ActivePane.Document == retained && folder.diffFiles.Length == 2
                    && retained.Source(retained.State.document_revision).AsSpan().SequenceEqual(retainedBytes),
                    "Canceling the save review retains the directory, source and file list");
                folder.View.Undo();
                folder.CloseReviewDecisionForTesting = null;
                await folder.SetDiffDirectory(noRepo);
                Check(folder.diffFiles.Length == 0 && folder.ActivePane!.Document.FilePath == null && !folder.diffGit
                    && filePicker.PlaceholderText == DiffToolbar.NoChangesTitle && Environment.CurrentDirectory == cwd,
                    "A non-repository directory replaces the current diff with no changes without changing cwd");
                await folder.RefreshDiff();
                Check(folder.diffBase.IsGit && folder.diffFiles.Length == 0 && !folder.diffGit,
                    "Refreshing a non-repository folder retains the empty Git comparison");
            } finally { Directory.Delete(noRepo); }
            await folder.SetDiffDirectory(scoped);
            Check(folderToolbar.FileCount.Text == "2" && ((UIElement)folderToolbar.FileCount.Parent).Visibility == Visibility.Visible
                && folderToolbar.AddedLines.Text == "+1" && folderToolbar.RemovedLines.Text == "–2",
                "Bare --diff shows totals for all changes under the launch working directory");
            folder.SetLineNumbers(true);
            foreach (var (pane, underlay, styleId) in new[] {
                (folder.diffLeft!, VIEM_LINE_NUMBER_DIFF_REMOVED, "Builtin diff removed line"),
                (folder.ActivePane!, VIEM_LINE_NUMBER_DIFF_ADDED, "Builtin diff added line") }) {
                await WaitFor(() => pane.DrawnLineNumbers.Any(n => n.Line == 1));
                var gutterView = pane.View!;
                var plainNumbers = gutterView.Styles(gutterUnderlay: VIEM_LINE_NUMBER_PLAIN);
                var changedNumbers = gutterView.Styles(plainNumbers.Identity, underlay);
                var catalogue = gutterView.Styles(plainNumbers.Identity);
                Check(plainNumbers.Styles.Length == 2 && changedNumbers.Styles.Length == 2 && catalogue.Styles.Length > 2
                    && !ReferenceEquals(plainNumbers, changedNumbers)
                    && ReferenceEquals(plainNumbers, gutterView.Styles(catalogue.Identity, VIEM_LINE_NUMBER_PLAIN))
                    && ReferenceEquals(changedNumbers, gutterView.Styles(catalogue.Identity, underlay)),
                    "Each diff side caches both gutter layers independently of the full style sheet");
                var lineStyle = ChromeStyle.Resolve(catalogue, styleId,
                    ChromeStyle.Fallback(preferences.Theme.Foreground, preferences.Theme.Background));
                var band = pane.LineNumbersForTesting!.Regions[0];
                int y = (int)((band.top + band.bottom) / 2 - pane.LineNumbersForTesting.Info.viewport.y);
                using var target = new CanvasRenderTarget(pane.Canvas.Device, (float)pane.GutterWidth, y + 2, 96);
                using (var drawing = target.CreateDrawingSession()) pane.DrawLineNumbersForTesting(drawing);
                byte[] pixel = target.GetPixelBytes(1, y, 1, 1);
                var color = lineStyle.Background;
                Check((band.flags & underlay) != 0 && pixel[3] == color.A && color.A > 0
                    && Math.Abs(pixel[2] - color.R * color.A / 255f) <= 1 && Math.Abs(pixel[1] - color.G * color.A / 255f) <= 1
                    && Math.Abs(pixel[0] - color.B * color.A / 255f) <= 1,
                    $"{styleId} colors the displayed number on its side of the comparison");
            }
            var priorWindows = App.Instance.Windows.ToHashSet();
            try {
                string? launchError = null;
                try { await folder.OpenArgumentsForTesting(new(["--diff", ".git", "outside", "sub/a", "sub", "."], directory)); }
                catch (IOException error) { launchError = error.Message; }
                Check(launchError == null, "A directory outside the working tree opens without an error");
                var opened = App.Instance.Windows.Where(w => !priorWindows.Contains(w)).ToArray();
                var fileWindows = opened.Where(w => w.singleFileDiff).ToArray();
                Check(opened.Length == 5 && opened.All(w => w.comparison != null)
                    && fileWindows.Length == 2 && fileWindows.All(w => w.diffFiles.Length == 1
                        && ((UIElement)w.diffToolbar!.FileCount.Parent).Visibility == Visibility.Collapsed
                        && w.diffToolbar.AddedLines.Text == "+1" && w.diffToolbar.RemovedLines.Text == "–1")
                    && fileWindows.Any(w => SamePath(w.diffFiles[0].Path, a))
                    && fileWindows.Any(w => SamePath(w.diffFiles[0].Path, Path.Combine(directory, "outside")))
                    && opened.Any(w => w.diffScope != null && SamePath(w.diffScope, scoped) && w.diffFiles.Length == 2)
                    && opened.Any(w => w.diffScope != null && SamePath(w.diffScope, directory) && w.diffFiles.Length == 3),
                    "Mixed --diff arguments open two single-file windows and three independently scoped folder windows");
            } finally {
                foreach (var w in App.Instance.Windows.Where(w => !priorWindows.Contains(w)).ToArray())
                    await w.ClosePane(w.ActivePane!, force: true);
                folder.Activate();
            }
            await WindowCapture.SaveElement(folder.diffToolbar!, folder.ActivePane!.Canvas.Device, FrontendSmokeTests.ReportPath + ".diff-toolbar.png");
            await folder.ChooseDiffBase(new(VIEM_DIFF_BASE_HEAD));
            Check(folder.diffLeft?.Document.FormattedText() == "old a" && folder.diffFiles.Length == 2,
                "HEAD uses committed bytes and retains the folder scope");
            await folder.ChooseDiffBase(new(VIEM_DIFF_BASE_BRANCH, "main"));
            Check(folder.diffLeft?.Document.FormattedText() == "old a", "A branch base reads its tip");
            var bases = FormattingToolbarTests.Descendants<ComboBox>(folderToolbar).Single(box => AutomationProperties.GetName(box) == "Diff base");
            var files = FormattingToolbarTests.Descendants<ComboBox>(folderToolbar).Single(box => AutomationProperties.GetName(box) == "Files in this diff");
            var arrows = FormattingToolbarTests.Descendants<Button>(folderToolbar)
                .Where(button => AutomationProperties.GetName(button) is "Previous File" or "Next File")
                .ToDictionary(AutomationProperties.GetName);
            double Left(FrameworkElement control) => control.TransformToVisual(folderToolbar).TransformPoint(default).X;
            var previousFile = arrows["Previous File"];
            var nextFile = arrows["Next File"];
            var open = FormattingToolbarTests.Descendants<Button>(folderToolbar)
                .Single(button => AutomationProperties.GetName(button) == "Open in New Editor Window");
            var previousWindows = App.Instance.Windows.ToHashSet();
            new ButtonAutomationPeer(open).Invoke();
            await WaitFor(() => App.Instance.Windows.Any(w => !previousWindows.Contains(w)));
            var regular = App.Instance.Windows.Single(w => !previousWindows.Contains(w));
            try {
                await regular.ActivePane!.Ready;
                Check(!regular.diffEnabled && regular.ActivePane.Document == folder.ActivePane!.Document && folder.comparison != null,
                    "Open in New Editor Window shares the live document and keeps its comparison open");
            } finally {
                await regular.ClosePane(regular.ActivePane!, force: true);
                folder.Activate();
            }
            var fileMenu = folder.Menu.Items.Single(m => m.Title == "Diff").Items.OfType<MenuFlyoutItem>();
            foreach (var (button, name, command) in new[] { (previousFile, "Previous File", ":N"), (nextFile, "Next File", ":n") }) {
                var menuItem = fileMenu.Single(item => item.Text == name);
                Check(Equals(ToolTipService.GetToolTip(button), $"{name} ({command})")
                    && menuItem.KeyboardAcceleratorTextOverride == command && menuItem.KeyboardAccelerators.Count == 0,
                    $"{name} displays {command} as a hint without registering a keyboard accelerator");
            }
            folder.root.UpdateLayout();
            double previousX = Left(previousFile), nextX = Left(nextFile), pickerWidth = files.ActualWidth;
            Check(Math.Abs(folderToolbar.ActualWidth - Left(open) - open.ActualWidth - 10) < 1,
                "Open in New Editor Window is pinned to the toolbar's right inset");
            string oldDirectory = Environment.CurrentDirectory;
            try {
                folder.ChangeDirectory(folder.ActivePane!, directory);
                Check(Equals(files.SelectedItem, Path.Combine("sub", "a")) && files.Items.Contains(Path.Combine("sub", "b") + " (deleted)"),
                    "Changing working directory updates full relative paths, including the selected file and deleted entries");
            } finally { folder.ChangeDirectory(folder.ActivePane!, oldDirectory); }
            files.Width = pickerWidth < files.MaxWidth - 50 ? pickerWidth + 50 : pickerWidth - 50;
            folder.root.UpdateLayout();
            Check(previousX + previousFile.ActualWidth <= nextX && nextX + nextFile.ActualWidth <= Left(files)
                && Math.Abs(files.ActualWidth - pickerWidth) > 45 && Left(previousFile) == previousX && Left(nextFile) == nextX,
                "Both file arrows stay in place before the picker when its width changes");
            files.ClearValue(FrameworkElement.WidthProperty);
            var recent = await Task.Run(() => DiffSources.Commits(scoped, null, CancellationToken.None));
            var commit = recent.Single();
            Check(commit.Title == "base" && (string)bases.Items[^2] == "Commit…" && (string)bases.Items[^1] == "Choose File…",
                "Choose File… follows Commit… at the bottom of the base picker");
            ContentDialog? CommitDialog() => VisualTreeHelper.GetOpenPopupsForXamlRoot(folder.root.XamlRoot)
                .Where(p => p.Child != null).SelectMany(p => FormattingToolbarTests.Descendants<ContentDialog>(p.Child)).FirstOrDefault();
            for (int pass = 0; pass < 2; pass++) {
                bases.SelectedIndex = bases.Items.IndexOf("Commit…");
                await WaitFor(() => CommitDialog() != null);
                var dialog = CommitDialog()!;
                var content = (StackPanel)dialog.Content;
                var list = content.Children.OfType<ListBox>().Single();
                var input = content.Children.OfType<TextBox>().Single();
                Button? CompareButton() => FormattingToolbarTests.Descendants<Button>(dialog).FirstOrDefault(button => button.Name == "PrimaryButton");
                await WaitFor(() => CompareButton()?.IsLoaded == true);
                var compare = CompareButton()!;
                if (pass == 0) {
                    list.SelectedIndex = 0;
                    var runs = ((TextBlock)list.Items[0]).Inlines.Cast<Run>().ToArray();
                    Check(runs[0].Text == commit.Short && runs[0].FontFamily.Source == input.FontFamily.Source
                        && runs[1].Text == "  base" && runs[1].ReadLocalValue(Run.FontFamilyProperty) == DependencyProperty.UnsetValue
                        && input.Text == commit.Hash, "Commit rows use the hash field's monospace font and the list's title font, and select the full hash");
                } else {
                    input.Text = "--all";
                    await WaitFor(() => compare.IsEnabled);
                    new ButtonAutomationPeer(compare).Invoke();
                    await WaitFor(() => FormattingToolbarTests.Descendants<TextBlock>(dialog).Any(block => block.Text.Contains("hexadecimal")));
                    Check(folder.diffBase.Kind == VIEM_DIFF_BASE_HEAD, "An invalid pasted commit keeps the previous comparison and picker");
                    input.Text = commit.Short;
                }
                await WaitFor(() => compare.IsEnabled);
                new ButtonAutomationPeer(compare).Invoke();
                await WaitFor(() => folder.diffBase.Kind == VIEM_DIFF_BASE_COMMIT && CommitDialog() == null);
                Check(folder.diffBase.Argument == commit.Hash && Equals(bases.SelectedItem, $"Commit {commit.Short}")
                    && folder.diffLeft!.Document.FormattedText() == "old a" && folder.diffFiles.Length == 2,
                    $"The {(pass == 0 ? "listed" : "pasted")} commit compares against the pinned tree under the folder");
                if (pass == 0) await folder.ChooseDiffBase(new(VIEM_DIFF_BASE_HEAD));
            }
            var first = folder.ActivePane!;
            first.View!.Command("i"); first.View.Text("edit "); first.View.Key(VIEM_KEY_ESCAPE);
            folder.CloseReviewDecisionForTesting = _ => Task.FromResult(ContentDialogResult.None);
            await folder.MoveDiffFile(1);
            Check(folder.ActivePane == first && first.Document.IsDirty, "Cancelling review keeps the unsaved file and comparison");
            folder.CloseReviewDecisionForTesting = _ => Task.FromResult(ContentDialogResult.Secondary);
            await folder.MoveDiffFile(1);
            await WaitFor(() => folder.comparison != null);
            Check(SamePath(folder.ActivePane!.Document.FilePath!, b) && folder.deletedSide && folder.diffLeft!.Document.FormattedText() == "old b",
                "Next File opens a deleted file with a protected empty live side");
            Check(folderToolbar.AddedLines.Text == "+1" && folderToolbar.RemovedLines.Text == "–2",
                "Navigating to a deletion preserves the full patch totals");
            await folder.MoveDiffFile(1);
            await WaitFor(() => folder.comparison != null);
            Check(SamePath(folder.ActivePane!.Document.FilePath!, a), "Next File wraps from the last file to the first");
            folder.SetLineNumbers(true);
            string rust = string.Join("\n", Enumerable.Range(0, 650).Select(n => $"pub fn value_{n}() -> usize {{ {n} }}"));
            string[] names = ["c.rs", "d.rs", "e.md"];
            foreach (string name in names) {
                string path = Path.Combine(scoped, name);
                await File.WriteAllTextAsync(path, name.EndsWith(".md") ? "# Heading\n\n" + rust : rust);
                await Git("add", "sub/" + name);
                await File.WriteAllTextAsync(path, "// changed " + name + "\n" + (name.EndsWith(".md") ? "# Heading\n\n" : "") + rust);
            }
            await folder.ChooseDiffBase(new(VIEM_DIFF_BASE_UNSTAGED));
            folder.SetDiffCollapsed(true);
            var times = new List<string>();
            for (int pass = 0; pass < 2; ++pass) {
                foreach (string name in names) {
                    int index = Array.FindIndex(folder.diffFiles, file => Path.GetFileName(file.Path) == name);
                    var timer = Stopwatch.StartNew();
                    var livePane = folder.ActivePane!;
                    var basePane = folder.diffLeft!;
                    bool complete = false;
                    string? partialFrame = null;
                    void Frame(object? sender, object args) {
                        if (!SamePath(livePane.Document.FilePath!, folder.diffFiles[index].Path)) return;
                        ulong liveId = livePane.Document.State.document_id, baseId = basePane.Document.State.document_id;
                        bool text = livePane.PaintedDocumentForTesting == liveId, numbers = livePane.PaintedNumberDocumentForTesting == liveId;
                        bool baseText = basePane.PaintedDocumentForTesting == baseId, baseNumbers = basePane.PaintedNumberDocumentForTesting == baseId;
                        complete = text && numbers && baseText && baseNumbers;
                        if (text && livePane.View!.State.format != VIEM_FORMAT_CODE) partialFrame ??= "live pane showed Preview";
                        if (!complete && (text || numbers || baseText || baseNumbers))
                            partialFrame ??= $"live text={text}, numbers={numbers}, base text={baseText}, numbers={baseNumbers}";
                    }
                    Microsoft.UI.Xaml.Media.CompositionTarget.Rendered += Frame;
                    try {
                        await folder.SelectDiffFile(index);
                        Check(livePane == folder.ActivePane && basePane == folder.diffLeft && folder.comparison != null
                            && livePane.LineNumbersForTesting?.Enabled == true && basePane.LineNumbersForTesting?.Enabled == true
                            && livePane.View!.Display == VIEM_VIEW_DISPLAY_DIFF && livePane.View.State.format == VIEM_FORMAT_CODE,
                            $"{name} installs both numbered views and the comparison before file navigation returns");
                        Check(livePane.View!.Layout().Decorations.Any(d => (d.flags & VIEM_LAYOUT_DECORATION_COLLAPSED_CONTEXT) != 0)
                            && basePane.View!.Layout().Decorations.Any(d => (d.flags & VIEM_LAYOUT_DECORATION_COLLAPSED_CONTEXT) != 0),
                            $"{name} opens with unchanged context collapsed on both sides");
                        await WaitFor(() => complete);
                        times.Add($"{pass + 1} {name} {timer.Elapsed.TotalMilliseconds:F1}");
                        Check(partialFrame == null, $"{name} first appears with both text surfaces and both gutters in the same frame {partialFrame}");
                    } finally { Microsoft.UI.Xaml.Media.CompositionTarget.Rendered -= Frame; }
                }
            }
            File.WriteAllLines(FrontendSmokeTests.ReportPath + ".diff-switch-ms.txt", times);
            // Hold an open just before publication. The old pair must remain
            // usable, and a later selection must win even if the old load finishes last.
            var paused = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            var resume = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            var previous = folder.ActivePane!.Document;
            var previousBase = folder.diffLeft!.Document;
            folder.BeforePublishOpenForTesting = async () => {
                folder.BeforePublishOpenForTesting = null;
                paused.SetResult(); await resume.Task;
            };
            var superseded = folder.SelectDiffFile(0);
            try {
                await paused.Task.WaitAsync(TimeSpan.FromSeconds(10));
                Check(folder.ActivePane.Document == previous && folder.diffLeft.Document == previousBase
                    && folder.comparison != null, "A pending file keeps the previous comparison visible and editable");
                await folder.SelectDiffFile(1);
            } finally { resume.TrySetResult(); }
            try { await superseded; } catch (OperationCanceledException) { }
            Check(SamePath(folder.ActivePane.Document.FilePath!, b) && folder.deletedSide
                && folder.diffLeft.Document.FormattedText() == "old b", "An older file switch cannot replace the newer comparison");
            string chosen = Path.Combine(directory, ".basis");
            int extra = 256 - folder.diffFiles.Length;
            for (int i = 0; i < extra; i++) File.WriteAllText(Path.Combine(scoped, $"z{i:D3}"), "new");
            await Git("add", "--", "sub/z*");
            await folder.ChooseDiffBase(new(VIEM_DIFF_BASE_HEAD));
            Check(files.Items.Count == 256 && folder.diffFiles.Length == 256 && files.Items[^1] is string, "Exactly 256 files fit without a clipping notice");
            File.WriteAllText(Path.Combine(scoped, "zzz"), "last");
            await Git("add", "sub/zzz");
            await folder.RefreshDiff();
            Check(files.Items.Count == 257 && files.Items[^1] is ComboBoxItem { IsEnabled: false, Content: "1 files clipped" }
                && folderToolbar.FileCount.Text == "257", "The disabled footer counts omitted files while totals cover the set");
            await folder.SelectDiffFile(255);
            await folder.MoveDiffFile(1);
            string lastPath = Path.GetRelativePath(Environment.CurrentDirectory, Path.Combine(scoped, "zzz"));
            Check(files.SelectedIndex == 255 && Equals(files.SelectedItem, lastPath + " (added)")
                && SamePath(folder.ActivePane!.Document.FilePath!, Path.Combine(scoped, "zzz")),
                "Next File reaches the clipped file and the capped popup names it");
            await File.WriteAllTextAsync(chosen, "chosen");
            var comparedDocument = folder.ActivePane!.Document;
            int picks = 0;
            folder.PickDiffBaseFileForTesting = () => Task.FromResult(++picks == 1 ? null : chosen);
            bases.SelectedIndex = bases.Items.Count - 1;
            await WaitFor(() => picks == 1 && Equals(bases.SelectedItem, "HEAD"));
            Check(folder.diffFiles.Length == 257 && folder.diffScope == scoped && folder.ActivePane.Document == comparedDocument,
                "Canceling Choose File… preserves the folder comparison and current file");
            bases.SelectedIndex = bases.Items.Count - 1;
            await WaitFor(() => folder.diffBase.Argument == chosen);
            folder.PickDiffBaseFileForTesting = null;
            Check(folder.diffScope == null && folder.diffFiles.Length == 0 && !files.IsEnabled && files.PlaceholderText == lastPath
                && folder.ActivePane.Document == comparedDocument && folder.diffLeft!.Document.FormattedText() == "chosen",
                "Choosing a dotfile as base compares it with the current document and clears folder navigation");
            await File.WriteAllTextAsync(chosen, "refreshed");
            var liveBeforeReload = folder.ActivePane;
            var leftBeforeReload = folder.diffLeft;
            var baseViewBeforeReload = leftBeforeReload!.View;
            var splitterBeforeReload = folder.diffSplitter;
            var comparisonBeforeReload = folder.comparison;
            File.WriteAllText(comparedDocument.FilePath!, "chosen");
            await folder.Reload(liveBeforeReload!, force: true);
            comparedDocument = liveBeforeReload!.Document;
            Check(folder.diffLive == liveBeforeReload && folder.diffLeft == leftBeforeReload &&
                leftBeforeReload.View == baseViewBeforeReload && folder.diffSplitter == splitterBeforeReload &&
                folder.comparison == comparisonBeforeReload && folder.comparison!.LineTotals == (0UL, 0UL) &&
                leftBeforeReload.Document.FormattedText() == "chosen" && comparedDocument.FormattedText() == "chosen",
                "Reload updates the live comparison in place while both panes, the splitter and the chosen base stay installed");
            await folder.RefreshDiff();
            Check(folder.diffLeft!.Document.FormattedText() == "refreshed", "Refresh reloads the chosen file from disk");
            try { await folder.ChooseDiffBase(new(VIEM_DIFF_BASE_FILE, scoped)); }
            catch (IOException) { }
            Check(folder.diffBase.Argument == chosen && folder.comparison != null && folder.diffLeft.Document.FormattedText() == "refreshed",
                "A failed base load retains the current file and comparison");
            await folder.ChooseDiffBase(new(VIEM_DIFF_BASE_HEAD));
            Check(folder.diffFiles.Length == 1 && SamePath(folder.diffFiles[0].Path, comparedDocument.FilePath),
                "Returning to a Git base keeps the comparison scoped to the current file");
            var pending = folder.ChooseDiffBase(new(VIEM_DIFF_BASE_HEAD));
            await folder.DiffCurrentFile();
            await pending;
            Check(folder.diffLeft == null && !folder.diffEnabled, "A pending Git load cannot reopen a closed comparison");
        } finally {
            foreach (var extra in App.Instance.Windows.Where(w => !existingWindows.Contains(w)).ToArray()) { extra.closing = true; extra.Close(); }
            foreach (var file in Directory.EnumerateFiles(directory, "*", SearchOption.AllDirectories)) File.SetAttributes(file, FileAttributes.Normal);
            Directory.Delete(directory, recursive: true);
        }
    }
}
#endif
