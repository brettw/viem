#if DEBUG
using System.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Viem.Windows.Core;
using Viem.Windows.Editor;
using Viem.Windows.Input;
using Viem.Windows.Rendering;
using Viem.Windows.Shell;
using Windows.Foundation;
using static Viem.Windows.Interop.Native;

namespace Viem.Windows.Diagnostics;

internal static class ImageInteractionTests
{
    private static void Check(bool condition, string name)
    {
        if (!condition) throw new InvalidOperationException(name);
        FrontendSmokeTests.UiChecks.Add(name);
    }

    internal static async Task Run(Preferences preferences)
    {
        await ClipboardSerializationTests.Run();
        Check(ImageLocation.Display("folder%20name/a%2520%23%3F.png") == "folder name/a%2520%23%3F.png",
            "image locations show spaces without decoding reserved punctuation or literal escapes");
        Check(ImageLocation.LocalPreviewPath("https://example.invalid/a.png", null) == null
            && ImageLocation.LocalPreviewPath("file://server/share/a.png", null) == null,
            "image preview resolution rejects web and network file resources before opening them");
        Check(!LocalImagePreview.IsRaster("<svg xmlns='http://www.w3.org/2000/svg'><image href='https://example.invalid'/></svg>"u8),
            "image previews never pass SVG or embedded resource references to a decoder");
        const string source = "![remote](https://example.invalid/a.png)\u0301 tail\n\nplain";
        var document = new CoreDocument(Encoding.UTF8.GetBytes(source), format: VIEM_FORMAT_MARKDOWN);
        var window = new EditorWindow(preferences, document);
        App.Instance.Windows.Add(window);
        window.Activate();
        var pane = window.ActivePane!;
        var view = await pane.Ready;
        string Source() => Encoding.UTF8.GetString(document.Source(document.State.document_revision));
        try
        {
            await InputRoutingTests.Settle();
            view.Place(0, VIEM_BOUNDARY_AFFINITY_DOWNSTREAM, document.State.document_revision);
            Check(!window.Toolbar.InsertImage.IsEnabled && window.Toolbar.InsertImage.IsChecked == true
                && AutomationProperties.GetName(window.Toolbar.InsertImage) == "Insert image",
                "the Normal image caret activates and disables the native image toolbar button");
            var group = VisualTreeHelper.GetParent(window.Toolbar.InsertImage) as StackPanel;
            Check(group != null && group.Children.IndexOf(window.Toolbar.InsertImage) == group.Children.IndexOf(window.Toolbar.Buttons[ToolbarAction.CodeBlock]) + 1,
                "the image toolbar action immediately follows Code Block in its group");
            var cluster = view.Layout().Clusters.Single(c => view.Provider.IsInlineImage(c.render_run));
            Check(cluster.text_start == 0 && cluster.text_end == 3 && cluster.typographic_bounds.height > 0,
                "an image is an atomic layout object even beside a combining mark");
            Check(pane.ImagePopupVisible && !pane.ImageEditorVisible && pane.PendingImageLoads == 0 && pane.LocalImagePreviewCount == 0,
                "remote images display a location popup and placeholder without submitting any resource load");
            int remoteLoads = pane.ImagePreviewLoadAttempts;
            pane.ReloadShownImage();
            Check(pane.ImageReloadVisible && !pane.ImageReloadEnabled && pane.ImagePreviewLoadAttempts == remoteLoads,
                "remote images expose a disabled reload action that never submits a fetch");
            var viewport = view.Viewport;
            Check(pane.SelectInlineImage(new Point(cluster.typographic_bounds.x + cluster.typographic_bounds.width - 2 - viewport.left,
                cluster.typographic_bounds.y + cluster.typographic_bounds.height / 2 - viewport.top)) && view.Presentation.cursor_utf8_offset == 0,
                "clicking the right half of an image selects the object rather than placing the caret beyond it");
            var imageSelection = view.LogicalSelection();
            Check(view.HasSelection && imageSelection.text_start == 0 && imageSelection.text_end == 3 && pane.ImagePopupVisible,
                "an image click selects its complete logical object and retains its location popup");
            await pane.Copy(false);
            var copied = await ClipboardFormats.Read();
            using (var json = System.Text.Json.JsonDocument.Parse(copied.Fragment))
            {
                Check(copied.Text == "![remote](<https://example.invalid/a.png>)" && json.RootElement.GetProperty("plain_text").GetString() == "\uFFFC",
                    "image copy exposes passive Markdown text while retaining the private atomic object payload");
                string html = ClipboardFormats.Html(copied.Fragment);
                Check(!html.Contains("<img", StringComparison.OrdinalIgnoreCase) && !html.Contains('\uFFFC')
                    && html.Contains("&lt;https://example.invalid/a.png&gt;", StringComparison.Ordinal),
                    "image clipboard HTML contains encoded location text and no fetching resource tags");
            }
            // Exercise the core host-write publication without the native
            // Copy helper's representation override as a separate entry path.
            view.CopyOrCut(false);
            var hostCopy = await ClipboardFormats.Read();
            Check(hostCopy.Text == "![remote](<https://example.invalid/a.png>)" && hostCopy.Fragment.Length > 0 && pane.LastError == null,
                "image clipboard host effects publish fallback text without rejecting the private U+FFFC payload");
            pane.ShowInsertImage();
            Check(pane.ImageEditorVisible && pane.ImageApplyLabel == "Apply" && pane.ImageTextValue == "remote" && pane.ImageDestinationValue == "https://example.invalid/a.png",
                "image editing expands into native alt text and location fields");
            pane.ImageDestinationValue = "javascript:alert(1)";
            pane.ApplyImageEditor();
            Check(pane.ImageEditorVisible && Source() == source, "invalid image locations retain the draft without changing source");
            pane.ImageDestinationValue = "missing.png";
            pane.ImageTextValue = "";
            pane.ApplyImageEditor();
            Check(Source().StartsWith("![](<missing.png>)", StringComparison.Ordinal), "an empty image alt text remains empty when editing its location");
            view.Undo();
            Check(Source() == source, "image edit undo restores exact original source spelling");
            view.Place(0, VIEM_BOUNDARY_AFFINITY_DOWNSTREAM, document.State.document_revision);
            var previous = view.ImageContext();
            view.Command("G0");
            bool rejected = false;
            try {
                view.EditImage(previous, "stale", "other.png");
            } catch (InvalidOperationException) {
                rejected = true;
            }
            Check(rejected && Source() == source, "a stale image popup cannot edit a later selection");
            view.Command("gg0");
            view.EditImage(view.ImageContext(), "", "", remove: true);
            Check(!Source().Contains("![", StringComparison.Ordinal) && !Source().Contains("remote", StringComparison.Ordinal),
                "deleting an image removes its source construct and alt text");
            view.Undo();
            Check(Source() == source, "image deletion undo restores the exact source");
            view.Command("G0viw");
            pane.ShowInsertImage();
            Check(pane.ImageTextValue == "plain" && pane.ImageApplyLabel == "Insert", "selected text seeds the inserted image's alt text and Insert action");
            pane.ImageDestinationValue = "https://example.invalid/new.png";
            pane.ApplyImageEditor();
            Check(document.FormattedText().EndsWith("\uFFFC", StringComparison.Ordinal), "inserting an image replaces selected text with one atomic object");
            view.Undo();
            Check(pane.LastError == null, "image interaction diagnostics complete without presentation errors");
        }
        finally {
            await window.ClosePane(pane, force: true);
            App.Instance.Windows.Remove(window);
        }
        PickedLocationPaths();
    }

    private static void PickedLocationPaths()
    {
        const string document = @"C:\project\docs\note.md";
        Check(ImageLocation.PickedDestination(@"C:\project\docs\cat.png", document) == "cat.png"
            && ImageLocation.PickedDestination(@"C:\project\docs\images\cat.png", document) == "images/cat.png"
            && ImageLocation.PickedDestination(@"C:\project\images\cat.png", document) == "../images/cat.png",
            "picked image paths use forward-slash relative locations in the same folder, children and siblings");
        Check(ImageLocation.PickedDestination(@"C:\Project\images\cat.png", @"c:\project\docs\note.md") == "../images/cat.png",
            "picked image path ancestry follows Windows case-insensitive directory semantics");
        foreach (var pair in new[] {
            (File: @"C:\pictures\cat.png", Document: @"C:\docs\note.md"),
            (File: @"D:\project\cat.png", Document: document),
            (File: @"\\server\other\project\cat.png", Document: @"\\server\share\project\note.md"),
            (File: @"\\server\share\pictures\cat.png", Document: @"\\server\share\docs\note.md")
        })
        {
            string value = ImageLocation.PickedDestination(pair.File, pair.Document);
            Check(value.StartsWith("file:", StringComparison.Ordinal)
                && ImageLocation.Resolve(value, pair.Document).LocalPath == pair.File,
                "picked image absolute file URIs retain exact identity across roots: " + pair.File);
        }
        Check(ImageLocation.PickedDestination(@"C:\images\cat.png", @"C:\note.md") == "images/cat.png"
            && ImageLocation.PickedDestination(@"\\server\share\images\cat.png", @"\\server\share\note.md") == "images/cat.png",
            "documents already at a drive or share root can author child paths without ascending through that root");
        Check(ImageLocation.PickedDestination(@"\\server\share\project\images\cat.png", @"\\server\share\project\docs\note.md") == "../images/cat.png",
            "picked images within a UNC share use relative paths only below their shared directory");
        foreach (string file in new[] { @"C:\project\docs\# 100% %2F.png", @"C:\elsewhere\# 100% %2F.png" })
        {
            string value = ImageLocation.PickedDestination(file, document);
            var resolved = LinkDestination.Resolve(value, document);
            Check(resolved.Value == file && resolved.Fragment == "" && !value.Contains('#') && value.Contains("%252F", StringComparison.Ordinal),
                "picked image punctuation is escaped once and resolves as literal filename content");
            string unsaved = ImageLocation.PickedDestination(file, null);
            Check(unsaved.StartsWith("file:", StringComparison.Ordinal) && ImageLocation.Resolve(unsaved, null).LocalPath == file,
                "an unsaved document receives an absolute escaped file URI from its image picker");
        }
        const string unicode = "C:\\elsewhere\\e\u0301 &@().png";
        string escaped = ImageLocation.PickedDestination(unicode, document);
        Check(escaped.Contains("e%CC%81%20%26%40%28%29.png", StringComparison.Ordinal)
            && ImageLocation.Resolve(escaped, document).LocalPath == unicode,
            "absolute picked image paths retain Unicode spelling and encode every reserved filename character");
    }

    internal static async Task LocationPicker(Preferences preferences)
    {
        string directory = Path.Combine(Path.GetTempPath(), "viem-image-picker-" + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(directory);
        string path = Path.Combine(directory, "picked #%.png");
        const string source = "![old](https://example.invalid/old.png)\n\nbody";
        var document = new CoreDocument(Encoding.UTF8.GetBytes(source), Path.Combine(directory, "note.md"), format: VIEM_FORMAT_MARKDOWN);
        var window = new EditorWindow(preferences, document);
        App.Instance.Windows.Add(window);
        window.Activate();
        var pane = window.ActivePane!;
        var view = await pane.Ready;
        EditorWindow? other = null;
        bool closed = false;
        string Source() => Encoding.UTF8.GetString(document.Source(document.State.document_revision));
        try
        {
            await InputRoutingTests.Settle();
            view.Place(0, VIEM_BOUNDARY_AFFINITY_DOWNSTREAM, document.State.document_revision);
            pane.ShowInsertImage();
            pane.ImageTextValue = "draft alt";
            pane.ImageDestinationValue = "draft.png";
            Check(pane.ImageBrowseButton is { } browse && AutomationProperties.GetName(browse) == "Choose image file"
                && browse.Content is FontIcon { Glyph: "\uE8B7" } && Grid.GetColumn(browse) == 1,
                "the image location row has an accessible folder button to the right of its field");
            var selection = view.LogicalSelection();
            ulong revision = document.State.document_revision;
            window.PickImageFileForTesting = suggested => {
                Check(suggested == directory, "the image picker starts in the current document directory");
                return Task.FromResult<string?>(null);
            };
            await pane.BrowseImageLocation();
            Check(pane.ImageEditorVisible && pane.ImageTextValue == "draft alt" && pane.ImageDestinationValue == "draft.png"
                && CoreView.SameSelection(view.LogicalSelection(), selection) && document.State.document_revision == revision && Source() == source,
                "cancelling the image picker retains fields, selection, source and undo revision");

            var choice = new TaskCompletionSource<string?>(TaskCreationOptions.RunContinuationsAsynchronously);
            window.PickImageFileForTesting = _ => choice.Task;
            Task pending = pane.BrowseImageLocation();
            Check(pane.ImageBrowseButton?.IsEnabled == false, "a pending image picker prevents duplicate dialogs");
            other = new EditorWindow(preferences, new CoreDocument("Other"u8.ToArray()));
            App.Instance.Windows.Add(other);
            other.Activate();
            await Task.Delay(100);
            pane.CaretHoverFocusChanged();
            pane.Refresh();
            Check(pane.ImageEditorVisible && pane.ImageTextValue == "draft alt" && pane.ImageDestinationValue == "draft.png",
                "native picker focus and window deactivation preserve the image edit draft");
            window.Activate();
            choice.SetResult(path);
            await pending;
            Check(pane.ImageDestinationValue == "picked %23%25.png" && pane.ImageTextValue == "draft alt"
                && CoreView.SameSelection(view.LogicalSelection(), selection) && document.State.document_revision == revision && Source() == source,
                "choosing an image updates only its escaped relative location draft without changing document or selection");
            await other.ClosePane(other.ActivePane!, force: true);
            App.Instance.Windows.Remove(other);
            other = null;
            pane.ApplyImageEditor();
            Check(Source().Contains("picked%20%23%25.png", StringComparison.Ordinal), "Apply publishes the picked image location through the existing verified source transaction");
            view.Undo();
            Check(Source() == source, "undo restores exact image source after applying a picker choice");

            view.Place(0, VIEM_BOUNDARY_AFFINITY_DOWNSTREAM, document.State.document_revision);
            pane.ShowInsertImage();
            choice = new(TaskCreationOptions.RunContinuationsAsynchronously);
            window.PickImageFileForTesting = _ => choice.Task;
            pending = pane.BrowseImageLocation();
            pane.DismissImagePopup();
            pane.ShowInsertImage();
            pane.ImageTextValue = "new draft";
            pane.ImageDestinationValue = "new.png";
            choice.SetResult(path);
            await pending;
            Check(pane.ImageEditorVisible && pane.ImageTextValue == "new draft" && pane.ImageDestinationValue == "new.png" && Source() == source,
                "a delayed picker result cannot overwrite a cancelled and reopened image draft");

            choice = new(TaskCreationOptions.RunContinuationsAsynchronously);
            window.PickImageFileForTesting = _ => choice.Task;
            pending = pane.BrowseImageLocation();
            string? originalPath = document.FilePath;
            document.FilePath = Path.Combine(directory, "moved", "note.md");
            choice.SetResult(path);
            await pending;
            Check(pane.ImageEditorVisible && pane.ImageDestinationValue == "new.png" && Source() == source,
                "renaming or saving the document under another path rejects a delayed picker result with a different relative base");
            document.FilePath = originalPath;

            choice = new(TaskCreationOptions.RunContinuationsAsynchronously);
            window.PickImageFileForTesting = _ => choice.Task;
            pending = pane.BrowseImageLocation();
            view.Command("G0");
            choice.SetResult(path);
            await pending;
            Check(!pane.ImageEditorVisible && Source() == source, "a changed selection rejects a delayed image picker result");

            view.Command("gg0");
            pane.ShowInsertImage();
            choice = new(TaskCreationOptions.RunContinuationsAsynchronously);
            window.PickImageFileForTesting = _ => choice.Task;
            pending = pane.BrowseImageLocation();
            await window.ClosePane(pane, force: true);
            App.Instance.Windows.Remove(window);
            closed = true;
            choice.SetResult(path);
            await pending;
            Check(pane.LastError == null, "an image picker completion after its view closes is ignored without accessing disposed state");
        }
        finally
        {
            if (other != null) {
                await other.ClosePane(other.ActivePane!, force: true);
                App.Instance.Windows.Remove(other);
            }
            if (!closed) {
                await window.ClosePane(pane, force: true);
                App.Instance.Windows.Remove(window);
            }
            Directory.Delete(directory, recursive: true);
        }
    }

    internal static async Task NestedPopups(Preferences preferences)
    {
        const string source = "[![alt](https://example.invalid/image.png)](https://example.invalid/page)";
        var document = new CoreDocument(Encoding.UTF8.GetBytes(source), format: VIEM_FORMAT_MARKDOWN);
        var window = new EditorWindow(preferences, document);
        App.Instance.Windows.Add(window);
        window.Activate();
        var pane = window.ActivePane!;
        var view = await pane.Ready;
        try
        {
            await InputRoutingTests.Settle();
            view.Place(0, VIEM_BOUNDARY_AFFINITY_DOWNSTREAM, document.State.document_revision);
            Check(pane.ImagePopupVisible && !pane.LinkPopupVisible, "a linked image shows only its image location toolbar");
            pane.ShowInsertImage();
            pane.Refresh();
            Check(pane.ImageEditorVisible && !pane.LinkPopupVisible, "passive link refresh cannot dismiss a linked image's edit draft");
            pane.ShowInsertLink();
            pane.Refresh();
            Check(pane.LinkEditorVisible && !pane.ImagePopupVisible, "an explicitly opened parent link editor survives passive image refresh");
            pane.DismissLinkPopup();
            pane.FocusEditor();
            pane.Refresh();
            Check(pane.ImagePopupVisible && !pane.LinkPopupVisible, "closing parent link editing restores the linked image's passive toolbar");
            Check(Encoding.UTF8.GetString(document.Source(document.State.document_revision)) == source,
                "switching between nested link and image popups does not mutate source");
        }
        finally {
            await window.ClosePane(pane, force: true);
            App.Instance.Windows.Remove(window);
        }
    }

    internal static async Task KeyboardSelection(Preferences preferences)
    {
        const string source = "A![alt](https://example.invalid/image.png)B";
        var document = new CoreDocument(Encoding.UTF8.GetBytes(source), format: VIEM_FORMAT_MARKDOWN);
        var window = new EditorWindow(preferences, document);
        App.Instance.Windows.Add(window);
        window.Activate();
        var pane = window.ActivePane!;
        var view = await pane.Ready;
        string FocusDetails() => $"editor={pane.ImageEditorVisible}, text='{pane.ImageTextValue}', location='{pane.ImageDestinationValue}', "
            + $"focus={FocusManager.GetFocusedElement(pane.XamlRoot)?.GetType().Name}, "
            + $"focusName={(FocusManager.GetFocusedElement(pane.XamlRoot) is DependencyObject focused ? AutomationProperties.GetName(focused) : "none")}, "
            + $"windowActive={window.IsWindowActive}, formatted='{document.FormattedText()}', "
            + $"foregroundOwnsWindow={InputRoutingTests.ForegroundWindowForTesting == window.Hwnd}, "
            + $"foreground={InputRoutingTests.ForegroundWindowForTesting:x}, owner={window.Hwnd:x}, nativeFocus={InputRoutingTests.KeyboardFocusForTesting:x}, "
            + $"transition={pane.PopupFocusDiagnosticForTesting}, error={pane.LastError}";
        try
        {
            await InputRoutingTests.Settle();
            view.Command("i");
            view.Key(VIEM_KEY_RIGHT);
            var selection = view.LogicalSelection();
            Check(view.HasSelection && selection.text_start == 1 && selection.text_end == 4
                && pane.CaretIsOnInlineImage() && pane.ImagePopupVisible
                && window.Toolbar.InsertImage.IsChecked == true && !window.Toolbar.InsertImage.IsEnabled,
                "Insert Right onto an image selects its complete object and displays an outline and location popup");
            view.Key(VIEM_KEY_RIGHT);
            Check(view.Presentation.mode == VIEM_MODE_INSERT && view.Presentation.cursor_utf8_offset == 4
                && !pane.CaretIsOnInlineImage() && window.Toolbar.InsertImage.IsChecked == false && window.Toolbar.InsertImage.IsEnabled,
                "Right past a selected image restores the ordinary Insert caret and insertion toolbar action");
            view.Key(VIEM_KEY_LEFT);
            selection = view.LogicalSelection();
            Check(view.HasSelection && selection.text_start == 1 && selection.text_end == 4 && pane.CaretIsOnInlineImage(),
                "Left onto an image uses its complete selection to suppress the thin caret at either active endpoint");
            view.Text("X");
            Check(document.FormattedText() == "AXB", "typing replaces the keyboard-selected image as one atomic object");
            view.Undo();
            Check(Encoding.UTF8.GetString(document.Source(document.State.document_revision)) == source,
                "undo restores the image's original source after keyboard replacement");
            view.Key(VIEM_KEY_ESCAPE);
            view.Command("gg0i");
            view.Key(VIEM_KEY_RIGHT);
            view.Key(VIEM_KEY_RIGHT);
            var beforeInsert = view.Presentation;
            var insertionContext = view.ImageContext();
            var imageButtonOrigin = window.Toolbar.InsertImage.TransformToVisual(window.Toolbar.Viewport).TransformPoint(new Point());
            bool imageClick = false;
            RoutedEventHandler clicked = (_, _) => imageClick = true;
            window.Toolbar.InsertImage.Click += clicked;
            Check(window.Toolbar.InsertImage.Focus(FocusState.Programmatic), "the image insertion button accepts native keyboard focus");
            var initialFocus = FocusManager.GetFocusedElement(pane.XamlRoot);
            try {
                await InputRoutingTests.Key(global::Windows.System.VirtualKey.Space);
                await InputRoutingTests.Settle();
            }
            finally {
                window.Toolbar.InsertImage.Click -= clicked;
            }
            Check(pane.ImageEditorVisible && pane.ImageTextValue == "" && pane.ImageDestinationValue == "",
                "Insert image opens an empty insertion form beside an existing image "
                + $"(before mode={beforeInsert.mode}, offset={beforeInsert.cursor_utf8_offset}, "
                + $"selection={insertionContext.Selection.text_start}..{insertionContext.Selection.text_end}, canInsert={insertionContext.CanInsert}; "
                + $"click={imageClick}, initialFocus={initialFocus?.GetType().Name}, focus={FocusManager.GetFocusedElement(pane.XamlRoot)?.GetType().Name}, "
                + $"buttonX={imageButtonOrigin.X}, buttonWidth={window.Toolbar.InsertImage.ActualWidth}, viewportWidth={window.Toolbar.Viewport.ActualWidth}, "
                + $"windowActive={window.IsWindowActive}, enabled={window.Toolbar.InsertImage.IsEnabled}, checked={window.Toolbar.InsertImage.IsChecked}, "
                + $"mode={view.Presentation.mode}, offset={view.Presentation.cursor_utf8_offset}, caret={pane.CaretRectangle}, "
                + $"popup={pane.ImagePopupVisible}, editor={pane.ImageEditorVisible}, text='{pane.ImageTextValue}', location='{pane.ImageDestinationValue}', "
                + $"formatted='{document.FormattedText()}', transition={pane.PopupFocusDiagnosticForTesting}, error={pane.LastError})");
            string beforeSpaceTyping = FocusDetails();
            await InputRoutingTests.Text(" new.png");
            string afterSpaceTyping = FocusDetails();
            Check(pane.ImageDestinationValue == " new.png",
                "image keyboard activation preserves subsequent native typing including a genuine leading space (before: " + beforeSpaceTyping + "; after: " + afterSpaceTyping + ")");
            pane.ApplyImageEditor();
            Check(document.FormattedText() == "A\uFFFC\uFFFCB", "Insert image creates a new object at the caret without editing the adjacent image");
            view.Key(VIEM_KEY_ESCAPE);
            view.Undo();
            Check(Encoding.UTF8.GetString(document.Source(document.State.document_revision)) == source,
                "inserting beside an image restores exact original source on undo");
            view.Key(VIEM_KEY_ESCAPE);
            view.Command("gg0i");
            view.Key(VIEM_KEY_RIGHT);
            view.Key(VIEM_KEY_RIGHT);
            Check(window.Toolbar.InsertImage.Focus(FocusState.Programmatic), "image insertion accepts focus for Enter activation");
            await InputRoutingTests.Key(global::Windows.System.VirtualKey.Enter);
            Check(pane.ImageEditorVisible && pane.ImageDestinationValue == "",
                "Enter opens the image form without submitting or populating it (" + FocusDetails() + ")");
            string beforeEnterTyping = FocusDetails();
            await InputRoutingTests.Text(" another.png");
            Check(pane.ImageDestinationValue == " another.png", "Enter image activation preserves subsequent native leading-space input (before: " + beforeEnterTyping + "; after: " + FocusDetails()
                + "; earlier Space before: " + beforeSpaceTyping + "; earlier Space after: " + afterSpaceTyping + ")");
            pane.DismissImagePopup(suppress: false);
            pane.FocusEditor();
            await InputRoutingTests.Drag(window, window.Toolbar.InsertImage, new Point[] { new(.5, .5) }, _ => { }, focusTarget: false);
            Check(pane.ImageEditorVisible && pane.ImageDestinationValue == "", "a direct image toolbar click opens an empty form (" + FocusDetails() + ")");
            string beforePointerTyping = FocusDetails();
            await InputRoutingTests.Text(" clicked.png");
            Check(pane.ImageDestinationValue == " clicked.png", "direct image toolbar clicks preserve subsequent native leading-space input (before: " + beforePointerTyping + "; after: " + FocusDetails() + ")");
            pane.DismissImagePopup(suppress: false);
            pane.FocusEditor();
            Check(window.Toolbar.InsertImage.Focus(FocusState.Programmatic), "image insertion accepts focus for cancellation before deferred field focus");
            pane.ShowInsertImage();
            pane.DismissImagePopup(suppress: false);
            pane.FocusEditor();
            var focusAfterDismissal = FocusManager.GetFocusedElement(pane.XamlRoot);
            await Task.Delay(30);
            Check(!pane.ImageEditorVisible && ReferenceEquals(FocusManager.GetFocusedElement(pane.XamlRoot), focusAfterDismissal)
                && Encoding.UTF8.GetString(document.Source(document.State.document_revision)) == source,
                "dismissing a pending image form cancels deferred focus without source changes or later focus theft");
        }
        finally {
            await window.ClosePane(pane, force: true);
            App.Instance.Windows.Remove(window);
        }
    }

    internal static async Task LocalPreview(Preferences preferences)
    {
        string directory = Path.Combine(Path.GetTempPath(), "viem-image-" + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(directory);
        string path = Path.Combine(directory, "wide.bmp");
        // A deterministic raster fixture needs no system asset or network.
        WriteBitmap(path, 1600, 800);
        const string source = "before ![local](wide.bmp) after";
        var document = new CoreDocument(Encoding.UTF8.GetBytes(source), Path.Combine(directory, "source.md"), VIEM_FORMAT_MARKDOWN);
        var window = new EditorWindow(preferences, document);
        App.Instance.Windows.Add(window);
        window.Activate();
        var pane = window.ActivePane!;
        var view = await pane.Ready;
        EditorPane? copy = null;
        try
        {
            for (int i = 0; i < 100 && pane.LocalImagePreviewCount == 0; i++) await Task.Delay(50);
            Check(pane.LocalImagePreviewCount == 1 && pane.PendingImageLoads == 0, "a relative local raster image decodes within the bounded preview cache");
            var bitmap = pane.SharedImageBitmapForTest("wide.bmp");
            int attempts = pane.ImagePreviewLoadAttempts;
            copy = window.SplitPane(pane, document);
            var copyView = await copy.Ready;
            Check(bitmap != null && ReferenceEquals(bitmap, copy.SharedImageBitmapForTest("wide.bmp"))
                && copy.ImagePreviewLoadAttempts == attempts && copy.PendingImageLoads == 0
                && copyView.Provider.ImageDimensions("wide.bmp") == (1600u, 800u),
                "a split immediately reuses the document bitmap and intrinsic dimensions without decoding again");
            window.FocusPane(pane);
            var image = view.Layout().Clusters.Single(c => view.Provider.IsInlineImage(c.render_run));
            Check(Math.Abs(image.typographic_bounds.height / image.typographic_bounds.width - .5) < .001
                && image.typographic_bounds.width <= view.Layout().Info.viewport_width,
                "local images preserve intrinsic aspect ratio and fit the document width");
            view.Resize(400, 300);
            var narrower = view.Layout().Clusters.Single(c => view.Provider.IsInlineImage(c.render_run));
            Check(narrower.typographic_bounds.width < image.typographic_bounds.width
                && Math.Abs(narrower.typographic_bounds.height / narrower.typographic_bounds.width - .5) < .001,
                "resizing reflows the same cached image without changing its aspect ratio");
            var viewport = view.Viewport;
            pane.SelectInlineImage(new Point(narrower.typographic_bounds.x + 2 - viewport.left, narrower.typographic_bounds.y + 2 - viewport.top));
            Check(pane.ImageReloadVisible && pane.ImageReloadEnabled, "a selected local image exposes Reload immediately before Delete");
            async Task WaitForLoads(int attempts)
            {
                for (int i = 0; i < 200 && (pane.ImagePreviewLoadAttempts < attempts || pane.PendingImageLoads != 0); i++) await Task.Delay(25);
                Check(pane.ImagePreviewLoadAttempts >= attempts && pane.PendingImageLoads == 0, "the requested local image reload completes");
            }
            int reloadAttempt = pane.ImagePreviewLoadAttempts + 1;
            WriteBitmap(path, 80, 120);
            pane.ReloadShownImage();
            await WaitForLoads(reloadAttempt);
            var reloaded = view.Layout().Clusters.Single(c => view.Provider.IsInlineImage(c.render_run));
            Check(Math.Abs(reloaded.typographic_bounds.width - 80 * view.Viewport.scale) < .01
                && Math.Abs(reloaded.typographic_bounds.height - 120 * view.Viewport.scale) < .01,
                "Reload decodes changed file bytes and relayouts the image at its new intrinsic size");
            Check(copyView.Provider.ImageDimensions("wide.bmp") == (80u, 120u)
                && ReferenceEquals(copy.SharedImageBitmapForTest("wide.bmp"), pane.SharedImageBitmapForTest("wide.bmp")),
                "reloading an image publishes the new dimensions and one shared bitmap to both views");
            await window.ClosePane(copy, force: true);
            copy = null;
            Check(pane.LocalImagePreviewCount == 1 && pane.PendingImageLoads == 0,
                "closing one view preserves the surviving view's decoded images");
            float stableHeight = view.Layout().Info.total_height, stableTop = view.Viewport.top;
            ulong stableGeneration = view.Provider.Generation;
            pane.EvictImageBitmapsForTest();
            Check(view.Provider.Generation == stableGeneration, "evicting raster textures preserves independent intrinsic dimensions");
            pane.Refresh();
            var immediate = view.Layout().Clusters.Single(c => view.Provider.IsInlineImage(c.render_run));
            Check(immediate.typographic_bounds.width == reloaded.typographic_bounds.width && immediate.typographic_bounds.height == reloaded.typographic_bounds.height
                && Math.Abs(view.Layout().Info.total_height - stableHeight) < .01 && Math.Abs(view.Viewport.top - stableTop) < .01,
                "revisiting an evicted image synchronously reuses known geometry without scrolling or extent changes");
            await WaitForLoads(reloadAttempt + 1);
            Check(Math.Abs(view.Layout().Info.total_height - stableHeight) < .01 && Math.Abs(view.Viewport.top - stableTop) < .01,
                "a bitmap-only resource refresh preserves measured document extents");
            File.Delete(path);
            pane.ReloadShownImage();
            await WaitForLoads(reloadAttempt + 2);
            Check(pane.ImagePreviewIsBroken("wide.bmp") && pane.LocalImagePreviewCount == 0,
                "reloading a missing local image replaces its raster with the broken-image icon and URL placeholder");
            WriteBitmap(path, 40, 40);
            pane.ReloadShownImage();
            await WaitForLoads(reloadAttempt + 3);
            Check(!pane.ImagePreviewIsBroken("wide.bmp") && pane.LocalImagePreviewCount == 1,
                "Reload recovers a repaired local image after a failed preview");
            Check(!document.IsDirty && Encoding.UTF8.GetString(document.Source(document.State.document_revision)) == source,
                "local image decoding, reloading, and cache eviction never modify document source or dirty state");
        }
        finally
        {
            if (copy != null) await window.ClosePane(copy, force: true);
            await window.ClosePane(pane, force: true);
            App.Instance.Windows.Remove(window);
            Directory.Delete(directory, recursive: true);
        }
        Check(pane.LocalImagePreviewCount == 0 && pane.PendingImageLoads == 0, "closing the document releases decoded images and cancels its preview work");
    }

    // Mirrors the macOS image resource tests: speculative workers measure
    // headers so their geometry is final, a decode with known dimensions only
    // repaints, a placeholder used by layout changes geometry exactly once,
    // admission reaches one screen beyond each edge, and drawing uses
    // bounded copies resampled off the UI thread.
    /// <summary>Local image previews, background dimensions, resampling and limits,
    /// without native keyboard or pointer input.</summary>
    internal static async Task BackgroundImageResources(Preferences preferences)
    {
        string directory = Path.Combine(Path.GetTempPath(), "viem-image-background-" + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(directory);
        WriteBitmap(Path.Combine(directory, "far.bmp"), 80, 40);
        WriteBitmap(Path.Combine(directory, "near.bmp"), 60, 30);
        // Wider than the 1024-DIP display cap, so drawing always downscales it.
        WriteBitmap(Path.Combine(directory, "large.bmp"), 1800, 900);
        string filler = string.Join("\n\n", Enumerable.Repeat("Prose keeps the far image several screens below the first viewport.", 120));
        string source = "![large](large.bmp)\n\n" + string.Join("\n\n", Enumerable.Repeat("A short paragraph.", 6))
            + "\n\n![near](near.bmp)\n\n" + filler + "\n\n![far](far.bmp)\n\nend";
        var document = new CoreDocument(Encoding.UTF8.GetBytes(source), Path.Combine(directory, "source.md"), VIEM_FORMAT_MARKDOWN);
        var window = new EditorWindow(preferences, document);
        App.Instance.Windows.Add(window);
        window.Activate();
        var pane = window.ActivePane!;
        var view = await pane.Ready;
        try
        {
            await BackgroundLayoutTests.Idle(view);
            for (int i = 0; i < 200 && pane.PendingImageLoads != 0; i++) await Task.Delay(25);
            Check(view.Provider.ImageState("far.bmp") == InlineImageState.Measured && view.Provider.ImageDimensionProbes >= 1,
                "speculative layout reads a distant local image's dimensions from its header");
            Check(view.Provider.ImageState("near.bmp") == InlineImageState.Ready && view.Provider.ImageState("far.bmp") != InlineImageState.Ready,
                "bitmap admission includes one screen below the viewport but not distant images");
            int probes = view.Provider.ImageDimensionProbes;
            ulong generation = view.Provider.Generation;
            float extent = view.Viewport.maximum_top;
            view.Command("G");
            pane.Refresh();
            for (int i = 0; i < 200 && (view.Provider.ImageState("far.bmp") != InlineImageState.Ready || pane.PendingImageLoads != 0); i++) await Task.Delay(25);
            var far = view.Layout().Clusters.Single(c => view.Provider.ImageDestination(c.render_run) == "far.bmp");
            Check(view.Provider.ImageState("far.bmp") == InlineImageState.Ready && view.Provider.Generation == generation
                && Math.Abs(view.Viewport.maximum_top - extent) < .01
                && Math.Abs(far.typographic_bounds.width - 80 * view.Viewport.scale) < .01 && view.Provider.ImageDimensionProbes == probes,
                "a decoded bitmap with measured dimensions only repaints, without reshaping, extent changes or another probe");

            // Foreground layout cannot probe: its placeholder changes once.
            {
                var cold = new CoreDocument(Encoding.UTF8.GetBytes("![cold](near.bmp)"), Path.Combine(directory, "cold.md"), VIEM_FORMAT_MARKDOWN);
                var coldPane = window.AddPane(cold);
                var coldView = await coldPane.Ready;
                coldView.BackgroundLayout.Enabled = false;
                for (int i = 0; i < 200 && (coldView.Provider.ImageState("near.bmp") != InlineImageState.Ready || coldPane.PendingImageLoads != 0); i++) await Task.Delay(25);
                var cluster = coldView.Layout().Clusters.Single(c => coldView.Provider.IsInlineImage(c.render_run));
                Check(coldView.Provider.ImageDimensionProbes == 0 && Math.Abs(cluster.typographic_bounds.width - 60 * coldView.Viewport.scale) < .01,
                    "a placeholder used by foreground layout is reshaped once its bitmap reports new dimensions");
                await window.ClosePane(coldPane, force: true);
            }

            // The image can be taller than the pane. Put its top in view
            // independently of where a caret motion reveals the first row.
            view.Scroll(0, 0);
            pane.Refresh();
            for (int i = 0; i < 200 && (view.Provider.ImageState("large.bmp") != InlineImageState.Ready || pane.PendingImageLoads != 0); i++) await Task.Delay(25);
            using var surface = new Microsoft.Graphics.Canvas.CanvasRenderTarget(pane.Canvas.Device, (float)pane.Canvas.ActualWidth, (float)pane.Canvas.ActualHeight, pane.Canvas.Dpi);
            void Draw() {
                using var drawing = surface.CreateDrawingSession();
                pane.Draw(drawing);
            }
            // The pane's own frames have already drawn the visible images. At a
            // nondefault display scale smaller images also get device-size copies.
            for (int i = 0; i < 200 && pane.ImageResamplePending; i++) await Task.Delay(25);
            Check(pane.HasScaledImageForTest("large.bmp") && pane.ScaledImageRenders >= 1,
                $"the pane's frames draw a downscaled image from a background resample ({pane.ImageDrawDiagnosticForTesting("large.bmp")})");
            pane.ClearScaledImagesForTest();
            int renders = pane.ScaledImageRenders;
            // Completion is dispatched to this UI thread, so it cannot arrive
            // before the next await.
            Draw();
            Check(pane.ImageResamplePendingForTest("large.bmp") && pane.ScaledImageCount == 0,
                $"a downscaled image starts one background resample and draws its original meanwhile ({pane.ImageDrawDiagnosticForTesting("large.bmp")})");
            Draw();
            for (int i = 0; i < 200 && pane.ImageResamplePending; i++) await Task.Delay(25);
            int resampled = pane.ScaledImageRenders;
            Draw();
            Draw();
            Check(pane.HasScaledImageForTest("large.bmp") && resampled > renders && pane.ScaledImageRenders == resampled
                && pane.ScaledImageBytes > 0 && !pane.ImageResamplePending,
                "drawing reuses one resampled copy per bitmap and device size");
            Check(pane.LastError == null && !document.IsDirty, "background image resources change no source and report no errors");
        }
        finally
        {
            await window.ClosePane(pane, force: true);
            App.Instance.Windows.Remove(window);
            Directory.Delete(directory, recursive: true);
        }
        Check(pane.ScaledImageCount == 0 && pane.LocalImagePreviewCount == 0, "closing a view releases its decoded and resampled images");
    }

    internal static async Task HtmlImageDimensions(Preferences preferences)
    {
        string directory = Path.Combine(Path.GetTempPath(), "viem-html-image-" + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(directory);
        WriteBitmap(Path.Combine(directory, "sized.bmp"), 120, 60);
        try
        {
            // Each document shares one window; the capped image stays alone so
            // its display-cap height cannot push the others out of preview range.
            foreach (var cases in new[] {
                new[] { ("width='240'", 240f, 120f), ("height='160'", 320f, 160f), ("width='80' height='180'", 80f, 180f) },
                new[] { ("width='1024' height='2048'", 512f, 1024f) },
            })
            {
                string source = string.Join("\n\n", cases.Select(c => "<img src='sized.bmp' " + c.Item1 + " alt='preserved' title='untouched'>"));
                var document = new CoreDocument(Encoding.UTF8.GetBytes(source), Path.Combine(directory, "source.md"), VIEM_FORMAT_MARKDOWN);
                var window = new EditorWindow(preferences, document);
                App.Instance.Windows.Add(window);
                window.Activate();
                var pane = window.ActivePane!;
                var view = await pane.Ready;
                string labels = string.Join(", ", cases.Select(c => c.Item1));
                try
                {
                    view.Zoom(1);
                    for (int i = 0; i < 200 && (pane.LocalImagePreviewCount == 0 || pane.PendingImageLoads != 0); i++) await Task.Delay(25);
                    // Every image names the same file, which decodes once.
                    Check(pane.LocalImagePreviewCount == 1 && pane.PendingImageLoads == 0,
                        "an HTML image uses the existing relative local raster loader: " + labels);
                    view.Resize(650, 500);
                    var images = view.Layout().Clusters.Where(c => view.Provider.IsInlineImage(c.render_run)).OrderBy(c => c.text_start).ToArray();
                    Check(images.Length == cases.Length && cases.Zip(images).All(pair =>
                            Math.Abs(pair.Second.typographic_bounds.width - pair.First.Item2) < .01
                            && Math.Abs(pair.Second.typographic_bounds.height - pair.First.Item3) < .01),
                        "HTML image dimensions scale, preserve one-sided proportions, and obey the display cap: " + labels);
                    Check(images.All(image => view.Provider.ImageDestination(image.render_run) == "sized.bmp"),
                        "HTML images expose the decoded source to existing native image controls");
                    view.SetMarkdownPreview(false);
                    Check(!document.IsDirty && Encoding.UTF8.GetString(document.Source(document.State.document_revision)) == source,
                        "HTML dimensions and unrelated attributes survive native image loading and Markdown Preview off: " + labels);
                }
                finally {
                    await window.ClosePane(pane, force: true);
                    App.Instance.Windows.Remove(window);
                }
            }
        }
        finally {
            Directory.Delete(directory, recursive: true);
        }
    }

    private static void WriteBitmap(string path, int width, int height)
    {
        int stride = (width * 3 + 3) & ~3, bytes = stride * height;
        using var file = File.Create(path);
        using var writer = new BinaryWriter(file);
        writer.Write((ushort)0x4D42);
        writer.Write(54 + bytes);
        writer.Write(0);
        writer.Write(54);
        writer.Write(40);
        writer.Write(width);
        writer.Write(height);
        writer.Write((ushort)1);
        writer.Write((ushort)24);
        writer.Write(0);
        writer.Write(bytes);
        writer.Write(0);
        writer.Write(0);
        writer.Write(0);
        writer.Write(0);
        writer.Write(new byte[bytes]);
    }

    internal static async Task SizeEditor(Preferences preferences)
    {
        ImageSizeDraftRules();
        string directory = Path.Combine(Path.GetTempPath(), "viem-image-size-" + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(directory);
        WriteBitmap(Path.Combine(directory, "sized.bmp"), 120, 60);
        WriteBitmap(Path.Combine(directory, "updated.bmp"), 200, 100);
        WriteBitmap(Path.Combine(directory, "delayed.bmp"), 40, 20);
        const string source = "<img src='sized.bmp' width='80' height='180' alt='original' title='keep'>";
        var document = new CoreDocument(Encoding.UTF8.GetBytes(source), Path.Combine(directory, "source.md"), VIEM_FORMAT_MARKDOWN);
        var window = new EditorWindow(preferences, document);
        App.Instance.Windows.Add(window);
        window.Activate();
        var pane = window.ActivePane!;
        var view = await pane.Ready;
        try
        {
            await EditImageDimensions(pane, view, document, source);
            view.Place(0, VIEM_BOUNDARY_AFFINITY_DOWNSTREAM, document.State.document_revision);
            pane.ShowInsertImage();
            pane.ImageDestinationValue = "updated.bmp";
            pane.ApplyImageEditor();
            await WaitForImage(pane, view, "updated.bmp");
            Check(!File.Exists(Path.Combine(directory, "source.md")), "image location updates render before the document has ever been saved");

            await InsertSizedImage(window, directory);
            Check(pane.LastError == null, "image size interactions finish without native presentation errors");
        }
        finally
        {
            await window.ClosePane(pane, force: true);
            App.Instance.Windows.Remove(window);
            Directory.Delete(directory, recursive: true);
        }
    }

    internal static async Task PreviewLimits(Preferences preferences)
    {
        string directory = Path.Combine(Path.GetTempPath(), "viem-image-limits-" + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(directory);
        string path = Path.Combine(directory, "limit.bmp");
        WriteBitmap(path, 5001, 1);
        const string source = "![](limit.bmp)";
        var document = new CoreDocument(Encoding.UTF8.GetBytes(source), Path.Combine(directory, "source.md"), VIEM_FORMAT_MARKDOWN);
        var window = new EditorWindow(preferences, document);
        App.Instance.Windows.Add(window);
        window.Activate();
        var pane = window.ActivePane!;
        var view = await pane.Ready;
        try
        {
            async Task WaitForLoads(int attempts)
            {
                for (int i = 0; i < 200 && (pane.ImagePreviewLoadAttempts < attempts || pane.PendingImageLoads != 0); i++) await Task.Delay(25);
                Check(pane.ImagePreviewLoadAttempts == attempts && pane.PendingImageLoads == 0, "the image admission-limit fixture finishes its requested decode");
            }
            async Task Reload()
            {
                view.Place(0, VIEM_BOUNDARY_AFFINITY_DOWNSTREAM, document.State.document_revision);
                int attempts = pane.ImagePreviewLoadAttempts + 1;
                pane.ReloadShownImage();
                await WaitForLoads(attempts);
            }
            void CheckLimited(string name) => Check(pane.ImagePreviewIsLimited("limit.bmp")
                && !pane.ImagePreviewIsBroken("limit.bmp") && pane.LocalImagePreviewCount == 0, name);
            void CheckReady(string name) => Check(!pane.ImagePreviewIsLimited("limit.bmp")
                && !pane.ImagePreviewIsBroken("limit.bmp") && pane.LocalImagePreviewCount == 1, name);
            void PadFile(long bytes)
            {
                using var file = new FileStream(path, FileMode.Open, FileAccess.Write);
                file.SetLength(bytes);
                file.Position = 2;
                using var writer = new BinaryWriter(file);
                writer.Write(checked((int)bytes));
            }

            await WaitForLoads(1);
            CheckLimited("a 5001-pixel-wide local image displays the URL without a broken-image icon");
            int attempts = pane.ImagePreviewLoadAttempts;
            pane.EvictImageBitmapsForTest();
            for (int i = 0; i < 10; i++) pane.Refresh();
            await Task.Delay(100);
            Check(pane.ImagePreviewLoadAttempts == attempts && pane.ImagePreviewIsLimited("limit.bmp"),
                "an image rejected by size limits stays terminal after bitmap eviction and passive refresh");

            WriteBitmap(path, 5000, 1);
            await Reload();
            CheckReady("Reload accepts a replacement whose width is exactly 5000 pixels");
            var wide = view.Layout().Clusters.Single(c => view.Provider.IsInlineImage(c.render_run));
            Check(wide.typographic_bounds.width <= 1024.01 && wide.typographic_bounds.height <= 1024.01
                && Math.Abs(wide.typographic_bounds.height / wide.typographic_bounds.width - 1.0 / 5000) < .00001,
                "accepted wide images fit the 1024-DIP display limit while preserving aspect ratio");
            WriteBitmap(path, 1, 5001);
            await Reload();
            CheckLimited("a 5001-pixel-high local image displays the URL without a broken-image icon");
            WriteBitmap(path, 1, 5000);
            await Reload();
            CheckReady("Reload accepts a replacement whose height is exactly 5000 pixels");
            var tall = view.Layout().Clusters.Single(c => view.Provider.IsInlineImage(c.render_run));
            Check(tall.typographic_bounds.width <= 1024.01 && tall.typographic_bounds.height <= 1024.01
                && Math.Abs(tall.typographic_bounds.width / tall.typographic_bounds.height - 1.0 / 5000) < .00001,
                "accepted tall images fit the 1024-DIP display limit while preserving aspect ratio");

            WriteBitmap(path, 1, 1);
            PadFile(10_000_000);
            await Reload();
            CheckReady("a local raster of exactly 10,000,000 bytes is admitted");
            PadFile(10_000_001);
            await Reload();
            CheckLimited("a local file above 10,000,000 bytes displays the URL without a broken-image icon");
            Check(await LocalImagePreview.CanOpenFile(path), "preview limits do not block an explicit Open action on a local raster");
            File.WriteAllText(path, "this is not an image");
            await Reload();
            Check(pane.ImagePreviewIsBroken("limit.bmp") && !pane.ImagePreviewIsLimited("limit.bmp") && pane.LocalImagePreviewCount == 0,
                "a corrupt image remains distinct from size-limited previews and displays the broken-image icon");
            WriteBitmap(path, 40, 40);
            await Reload();
            CheckReady("Reload clears a terminal placeholder after replacing the file with a supported local raster");
            Check(!document.IsDirty && Encoding.UTF8.GetString(document.Source(document.State.document_revision)) == source,
                "image admission limits and explicit reloads preserve document source and dirty state");
        }
        finally
        {
            await window.ClosePane(pane, force: true);
            App.Instance.Windows.Remove(window);
            Directory.Delete(directory, recursive: true);
        }
    }

    internal static async Task ScrollDuringImageReload(Preferences preferences)
    {
        string directory = Path.Combine(Path.GetTempPath(), "viem-image-scroll-" + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(directory);
        string path = Path.Combine(directory, "scroll.bmp");
        WriteBitmap(path, 200, 200);
        string source = "caret stays here\n\n![scroll](scroll.bmp)\n\n"
            + string.Join("\n\n", Enumerable.Repeat("Paragraphs keep the wheel viewport away from the document end.", 100));
        var document = new CoreDocument(Encoding.UTF8.GetBytes(source), Path.Combine(directory, "source.md"), VIEM_FORMAT_MARKDOWN);
        var window = new EditorWindow(preferences, document);
        App.Instance.Windows.Add(window);
        window.Activate();
        var pane = window.ActivePane!;
        var view = await pane.Ready;
        try
        {
            for (int i = 0; i < 200 && (pane.ImagePreviewLoadAttempts == 0 || pane.PendingImageLoads != 0); i++) await Task.Delay(25);
            Check(pane.LocalImagePreviewCount == 1, "the scroll-anchor fixture loads its initial local image");
            var image = view.Layout().Clusters.Single(c => view.Provider.IsInlineImage(c.render_run));
            view.Place(image.text_start, VIEM_BOUNDARY_AFFINITY_DOWNSTREAM, document.State.document_revision);
            WriteBitmap(path, 200, 1000);
            int attempts = pane.ImagePreviewLoadAttempts + 1;
            pane.ReloadShownImage();
            // Move and scroll synchronously before allowing the asynchronous
            // decoder to publish. Its later Resize fallback must retain the
            // wheel viewport rather than reveal this now-offscreen caret.
            view.Place(0, VIEM_BOUNDARY_AFFINITY_DOWNSTREAM, document.State.document_revision);
            view.Scroll(0, image.typographic_bounds.y + 40);
            float top = view.Viewport.top;
            Check(top > image.typographic_bounds.y && view.Presentation.cursor_utf8_offset == 0,
                "the image reload fixture has a wheel viewport inside the image and an offscreen caret");
            for (int i = 0; i < 200 && (pane.ImagePreviewLoadAttempts < attempts || pane.PendingImageLoads != 0); i++) await Task.Delay(25);
            Check(pane.ImagePreviewLoadAttempts == attempts && pane.PendingImageLoads == 0 && pane.LastError == null,
                "the image reload publishes through native resource refresh and layout recovery");
            Check(Math.Abs(view.Viewport.top - top) < .01 && view.Presentation.cursor_utf8_offset == 0,
                "asynchronous image growth preserves the wheel viewport without revealing an offscreen caret");
        }
        finally
        {
            await window.ClosePane(pane, force: true);
            App.Instance.Windows.Remove(window);
            Directory.Delete(directory, recursive: true);
        }
    }

    internal static async Task ImageStyle(Preferences preferences)
    {
        const string source = "![alt](https://example.invalid/style.png)";
        var document = new CoreDocument(Encoding.UTF8.GetBytes(source), format: VIEM_FORMAT_MARKDOWN);
        var window = new EditorWindow(preferences, document);
        App.Instance.Windows.Add(window);
        window.Activate();
        var pane = window.ActivePane!;
        var view = await pane.Ready;
        try
        {
            await InputRoutingTests.Settle();
            var style = view.Styles().Styles.Single(s => s.Id == "Image");
            view.EditStyle(style, VIEM_STYLE_EDIT_SET_DECLARATION, VIEM_STYLE_PROPERTY_CHARACTER_SIZE, CoreView.Number(23));
            var cluster = view.Layout().Clusters.Single(c => view.Provider.IsInlineImage(c.render_run));
            Check(Math.Abs(view.Provider.ImageLocationFontSize(cluster.render_run) - 23 * view.Viewport.scale) < .01,
                "image URL labels inherit the Image style's resolved font rather than a fixed system size");
            Check(Encoding.UTF8.GetString(document.Source(document.State.document_revision)) == source,
                "Image style presentation retains the authored source spelling");
        }
        finally {
            await window.ClosePane(pane, force: true);
            App.Instance.Windows.Remove(window);
        }
    }

    internal static async Task CacheBudgets(Preferences preferences)
    {
        async Task Fixture(int count, int? pixelSize, long? budget, int loaded, int attempts, string label)
        {
            string directory = Path.Combine(Path.GetTempPath(), "viem-image-budget-" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(directory);
            if (pixelSize is int size)
            {
                int stride = (size * 3 + 3) & ~3, bytes = stride * size;
                for (int i = 0; i < count; i++)
                {
                    using var file = File.Create(Path.Combine(directory, "image" + i + ".bmp"));
                    using var writer = new BinaryWriter(file);
                    writer.Write((ushort)0x4D42);
                    writer.Write(54 + bytes);
                    writer.Write(0);
                    writer.Write(54);
                    writer.Write(40);
                    writer.Write(size);
                    writer.Write(size);
                    writer.Write((ushort)1);
                    writer.Write((ushort)24);
                    writer.Write(0);
                    writer.Write(bytes);
                    writer.Write(0);
                    writer.Write(0);
                    writer.Write(0);
                    writer.Write(0);
                    writer.Write(new byte[bytes]);
                }
            }
            string source = string.Join(pixelSize == null ? "\n\n" : " ", Enumerable.Range(0, count).Select(i => "![](image" + i + ".bmp)"));
            var document = new CoreDocument(Encoding.UTF8.GetBytes(source), Path.Combine(directory, "source.md"), VIEM_FORMAT_MARKDOWN);
            var window = new EditorWindow(preferences, document);
            App.Instance.Windows.Add(window);
            window.Activate();
            var pane = window.ActivePane!;
            if (budget is long limit) pane.SetImagePreviewByteBudgetForTest(limit);
            var view = await pane.Ready;
            try
            {
                for (int i = 0; i < 200 && (pane.ImagePreviewLoadAttempts < attempts || pane.PendingImageLoads != 0); i++) await Task.Delay(25);
                Check(pane.ImagePreviewLoadAttempts == attempts && pane.PendingImageLoads == 0 && pane.LocalImagePreviewCount == loaded,
                    label + " settles its bounded image loading work");
                Check(pane.ImagePreviewEntries <= 48 && pane.CompletedImagePreviewEntries == pane.ImagePreviewEntries
                    && pane.ImagePreviewBytes <= (budget ?? 64 * 1024 * 1024),
                    label + " retains only admitted previews and completed placeholders within its budgets");
                ulong generation = view.Provider.Generation;
                for (int i = 0; i < 20; i++) pane.Refresh();
                await Task.Delay(100);
                Check(pane.ImagePreviewLoadAttempts == attempts && pane.PendingImageLoads == 0 && view.Provider.Generation == generation,
                    label + " repeated refreshes neither redecode nor churn image metrics");
                Check(!document.IsDirty && Encoding.UTF8.GetString(document.Source(document.State.document_revision)) == source,
                    label + " leaves source and dirty state untouched");
            }
            finally
            {
                await window.ClosePane(pane, force: true);
                App.Instance.Windows.Remove(window);
                Directory.Delete(directory, recursive: true);
            }
        }
        await Fixture(3, 20, 1600, 1, 3, "a visible set exceeding decoded memory");
        await Fixture(3, null, null, 0, 3, "failed local image requests ahead of a full queue");
    }


    private static void ImageSizeDraftRules()
    {
        var draft = new ImageSizeDraft();
        draft.Reset(200, 101);
        draft.SetNatural(400, 200);
        Check(draft.Locked, "image ratio inference accepts a height within one pixel of its natural proportion");
        draft.Reset(101, 200);
        draft.SetNatural(200, 400);
        Check(draft.Locked, "image ratio inference independently accepts a width within one pixel of its natural proportion");
        draft.Reset(101, 203);
        draft.SetNatural(200, 400);
        Check(draft.Locked, "one-pixel ratio tolerance accepts either direction even when the reverse exceeds one pixel");
        draft.Reset(100, 203);
        draft.SetNatural(200, 400);
        Check(!draft.Locked, "image ratio inference rejects dimensions outside both one-pixel tolerances");
        draft.Reset(80, null);
        draft.SetNatural(120, 60);
        Check(draft.Expanded && draft.Locked && draft.Width == "80" && draft.Height == "40",
            "an image with one authored dimension fills its other dimension using the natural ratio");
        Check(draft.Dimensions() == (80u, 0u), "displaying a derived height leaves a width-only authored image unchanged");
        draft.SetExpanded(false);
        Check(draft.Dimensions() == (80u, 0u), "collapsing the size disclosure preserves authored dimensions");
        draft.Reset(null, 90);
        draft.SetNatural(120, 60);
        Check(draft.Locked && draft.Width == "180" && draft.Height == "90", "height-only sizing retains its authored height");
        draft.Reset(null, null);
        draft.SetExpanded(true);
        draft.SetNatural(120, 60);
        draft.SetLocked(false);
        draft.EditHeight("99");
        draft.EditWidth("50");
        draft.SetLocked(true);
        Check(draft.Width == "50" && draft.Height == "25", "relocking preserves the most recently edited width");
        draft.SetLocked(false);
        draft.EditHeight("40");
        draft.SetLocked(true);
        Check(draft.Width == "80" && draft.Height == "40", "relocking preserves the most recently edited height");
        draft.EditWidth("0");
        bool invalid = false;
        try {
            draft.Dimensions();
        } catch (InvalidOperationException) {
            invalid = true;
        }
        Check(invalid, "zero image dimensions are invalid drafts instead of silent dimension removal");
        draft.EditWidth("");
        draft.EditHeight("");
        draft.SetExpanded(false);
        draft.SetExpanded(true);
        Check(draft.Dimensions() == (0u, 0u) && draft.Width == "" && draft.Height == "",
            "blanking both dimensions explicitly removes sizing and survives reopening the disclosure");
    }

    private static async Task WaitForImage(EditorPane target, CoreView owner, string destination)
    {
        for (int i = 0; i < 200 && (owner.Provider.ImageState(destination) != InlineImageState.Ready || target.PendingImageLoads != 0); i++)
            await Task.Delay(25);
        Check(owner.Provider.ImageState(destination) == InlineImageState.Ready && target.PendingImageLoads == 0,
            "local image insertion or update loads its bitmap without saving or reopening: " + destination);
    }

    private static async Task EditImageDimensions(EditorPane pane, CoreView view, CoreDocument document, string source)
    {
        string Source() => Encoding.UTF8.GetString(document.Source(document.State.document_revision));
        await WaitForImage(pane, view, "sized.bmp");
        view.Place(0, VIEM_BOUNDARY_AFFINITY_DOWNSTREAM, document.State.document_revision);
        pane.ShowInsertImage();
        Check(pane.ImageApplyLabel == "Apply" && pane.ImageSizeExpanded && pane.ImageWidthValue == "80"
            && pane.ImageHeightValue == "180" && !pane.ImageSizeLocked,
            "editing explicit stretched dimensions expands the size controls and starts unlocked");
        pane.ImageHeightValue = "100";
        pane.SetImageSizeLocked(true);
        Check(pane.ImageWidthValue == "200" && pane.ImageHeightValue == "100",
            $"native dimension fields relock around the most recently changed height (natural={pane.ImageSizeNaturalKnown}, width={pane.ImageWidthValue}, height={pane.ImageHeightValue})");
        pane.SetImageSizeLocked(false);
        pane.ImageHeightValue = "200";
        pane.ImageWidthValue = "250";
        pane.SetImageSizeLocked(true);
        Check(pane.ImageWidthValue == "250" && pane.ImageHeightValue == "125",
            "native dimension fields relock around the most recently changed width");
        pane.UseNaturalImageSize();
        Check(pane.ImageWidthValue == "120" && pane.ImageHeightValue == "60", "Use image size restores both intrinsic pixel dimensions");
        pane.DismissImagePopup(suppress: false);
        pane.ShowInsertImage();
        pane.SetImageSizeLocked(true);
        Check(pane.ImageWidthValue == "80" && pane.ImageHeightValue == "40",
            "a reopened image draft forgets prior field history and relocks by preserving width");
        pane.ApplyImageEditor();
        view.Place(0, VIEM_BOUNDARY_AFFINITY_DOWNSTREAM, document.State.document_revision);
        Check(view.ImageContext().Image is { Width: 80, Height: 40 } && Source().Contains("title='keep'", StringComparison.Ordinal),
            "applying image size publishes dimensions while preserving unrelated HTML attributes");
        view.Undo();
        Check(Source() == source, "image sizing undo restores exact HTML source");
        view.Place(0, VIEM_BOUNDARY_AFFINITY_DOWNSTREAM, document.State.document_revision);
        pane.ShowInsertImage();
        pane.ImageWidthValue = "0";
        pane.ApplyImageEditor();
        Check(pane.ImageEditorVisible && Source() == source, "invalid native image sizing keeps the form open and source untouched");
        pane.DismissImagePopup(suppress: false);
        pane.ShowInsertImage();
        pane.SetImageSizeExpanded(false);
        pane.ApplyImageEditor();
        view.Place(0, VIEM_BOUNDARY_AFFINITY_DOWNSTREAM, document.State.document_revision);
        Check(view.ImageContext().Image is { Width: 80, Height: 180 } && Source() == source,
            "collapsing Specify size only hides controls and Apply preserves exact source");
        pane.ShowInsertImage();
        pane.ImageWidthValue = "";
        pane.ImageHeightValue = "";
        pane.ApplyImageEditor();
        view.Place(0, VIEM_BOUNDARY_AFFINITY_DOWNSTREAM, document.State.document_revision);
        Check(view.ImageContext().Image is { Width: null, Height: null }, "blanking both image dimensions removes explicit image sizing");
        view.Undo();
        Check(Source() == source, "clearing image sizing undo restores exact HTML source");
    }

    private static async Task InsertSizedImage(EditorWindow window, string directory)
    {
        var fresh = new CoreDocument("body"u8.ToArray(), Path.Combine(directory, "fresh.md"), VIEM_FORMAT_MARKDOWN);
        var insertPane = window.AddPane(fresh);
        var insertView = await insertPane.Ready;
        try
        {
            insertView.Command("i");
            insertPane.ShowInsertImage();
            Check(insertPane.ImageApplyLabel == "Insert" && !insertPane.ImageSizeExpanded,
                "first image insertion offers Insert and initially collapsed size controls");
            insertPane.ImageDestinationValue = "sized.bmp";
            insertPane.SetImageSizeExpanded(true);
            for (int i = 0; i < 200 && !insertPane.ImageSizeNaturalKnown; i++) await Task.Delay(25);
            Check(insertPane.ImageSizeLocked && insertPane.ImageWidthValue == "120" && insertPane.ImageHeightValue == "60",
                "expanding a new local image size probes its header and populates natural locked dimensions");
            insertPane.ImageWidthValue = "80";
            Check(insertPane.ImageHeightValue == "40", "editing a locked width updates its height proportionally");
            insertPane.ApplyImageEditor();
            await WaitForImage(insertPane, insertView, "sized.bmp");
            var image = insertView.Layout().Clusters.Single(c => insertView.Provider.IsInlineImage(c.render_run));
            Check(Math.Abs(image.typographic_bounds.width - 80 * insertView.Viewport.scale) < .01
                && Math.Abs(image.typographic_bounds.height - 40 * insertView.Viewport.scale) < .01
                && !File.Exists(Path.Combine(directory, "fresh.md")),
                "a newly inserted sized image immediately uses its authored geometry and decoded bitmap without saving");
            insertView.Key(VIEM_KEY_ESCAPE);
            insertView.Undo();
            Check(Encoding.UTF8.GetString(fresh.Source(fresh.State.document_revision)) == "body", "sized image insertion is one exact undo unit");

            insertView.Command("gg0i");
            insertPane.ShowInsertImage();
            insertPane.ImageDestinationValue = "delayed.bmp";
            insertPane.SetImageSizeExpanded(true);
            insertPane.DismissImagePopup(suppress: false);
            insertPane.ShowInsertImage();
            insertPane.ImageDestinationValue = "https://example.invalid/no-fetch.png";
            insertPane.SetImageSizeExpanded(true);
            await Task.Delay(250);
            Check(!insertPane.ImageSizeNaturalKnown && insertPane.ImageWidthValue == "" && insertPane.ImageHeightValue == "",
                "a cancelled size probe cannot populate a reopened remote-image draft");
        }
        finally {
            await window.ClosePane(insertPane, force: true);
        }
    }
}
#endif
