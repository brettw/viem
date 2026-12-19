using System.Numerics;
using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Graphics.Canvas;
using Microsoft.Graphics.Canvas.UI.Xaml;
using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Viem.Windows.Core;
using Viem.Windows.Input;
using Viem.Windows.Interop;
using Viem.Windows.Shell;
using Windows.ApplicationModel.DataTransfer;
using Windows.Foundation;
using Windows.System;
using Windows.UI;
using Windows.UI.Core;
using static Viem.Windows.Interop.Native;

namespace Viem.Windows.Editor;

internal sealed partial class EditorPane : Grid, IDisposable
{
    public CoreDocument Document { get; private set; }
    public CoreView? View { get; private set; }
    internal ulong RememberedArgument { get; set; } = ulong.MaxValue;
    /// <summary>The file this pane showed before its current document (Ctrl-^).</summary>
    private string? alternatePath;
    internal string? AlternatePath { get => alternatePath; set { alternatePath = value; View?.SetHostRegister(35, value ?? ""); } }
    internal ulong? InitialHeightLines { get; set; }
    internal bool InitialVerticalSplit { get; set; }
    internal uint? InitialDisplay { get; set; }
    internal bool? InitialNumber { get; set; }
    internal Point WindowFocusPoint { get { try { if (View != null) { var caret = View.CaretGeometry(); var viewport = View.Viewport; return new(caret.rect.x - viewport.left + GutterWidth, caret.rect.y - viewport.top); } } catch { } return new(ActualWidth / 2, ActualHeight / 2); } }
    private readonly EditorWindow window;
    private readonly Preferences preferences;
    internal CanvasControl Canvas { get; } = new() { UseSharedDevice = true };
    private readonly TextBox input;
    private static TextBox CreateInput() => new() { Width = 2, Height = 24, MinWidth = 0, MinHeight = 0, Opacity = 0.01, AcceptsReturn = true, IsSpellCheckEnabled = false, IsTextPredictionEnabled = false, Padding = new(0), BorderThickness = new(0) };
    private readonly Canvas inputLayer = new() { IsHitTestVisible = false };
    private readonly ScrollBar vertical;
    private static ScrollBar CreateVertical() => new() { Orientation = Orientation.Vertical, Width = 14, SmallChange = 30 };
    internal sealed class LaunchControls
    {
        internal readonly TextBox Input = CreateInput();
        internal readonly ScrollBar Vertical = CreateVertical();

        internal LaunchControls()
        {
            // Implicit styles only resolve after attachment. Apply WinUI's
            // own scrollbar template now, leaving actual sizing to the pane.
            if (Application.Current.Resources.TryGetValue("DefaultScrollBarStyle", out var value) && value is Style style) {
                Vertical.Style = style;
                Vertical.ApplyTemplate();
            }
        }
    }
    private readonly ScrollBar horizontal = new() { Orientation = Orientation.Horizontal, Height = 14, SmallChange = 30, Visibility = Visibility.Collapsed };
    private readonly DragCursorGrid status = new() { Height = 28, ColumnSpacing = 5 };
    private readonly TextBlock mode = new() { VerticalAlignment = VerticalAlignment.Center, FontSize = 12 };
    private readonly TextBlock location = new() { VerticalAlignment = VerticalAlignment.Center, FontSize = 12 };
    private readonly TextBlock message = new() { VerticalAlignment = VerticalAlignment.Center, FontSize = 12, TextTrimming = TextTrimming.CharacterEllipsis };
    private readonly CommandPrompt prompt;
    private readonly ListView completionList = new() { MaxHeight = 220, Width = 280, IsItemClickEnabled = true, IsTabStop = false };
    private readonly Border completionBorder = new() { Visibility = Visibility.Collapsed, BorderThickness = new(1), CornerRadius = new(4) };
    private CompletionState? completion;
    private WhitespaceExport? whitespace;
    internal bool WhitespaceEnabled => whitespace?.Enabled ?? true;
    internal bool AlignIndentsToPreviousLine => whitespace?.AlignIndentsToPreviousLine ?? false;
    private (string Text, string Fragment)? clipboardOverride;
    private readonly DispatcherTimer blink = new();
    private readonly DispatcherTimer dragScroll = new() { Interval = TimeSpan.FromMilliseconds(40) };
    private readonly DispatcherTimer mapping = new() { Interval = TimeSpan.FromSeconds(1) };
    private bool disposed, refreshing, scrollUpdating, inputUpdating, textCaptureQueued, composing, compositionRejected, dragging, wordSelectionDragging, caretVisible = true;
    private bool refreshPending, preparingSyntax, syntaxDrawPending;
    private bool caretBlinkEnabled;
    private bool gutterSelectionDragging, pointerOverText, pointerOverGutter, pointerOverCheckbox;
    private readonly InputCursor textArrowCursor = InputSystemCursor.Create(InputSystemCursorShape.Arrow);
    private readonly InputCursor textInsertionCursor = InputSystemCursor.Create(InputSystemCursorShape.IBeam);
    private InputCursor? gutterCursor;

    private void UpdatePointerCursor()
    {
        if (disposed) return;
        ProtectedCursor = gutterSelectionDragging ? gutterCursor ??= GutterCursor.Create()
            : tableColumnGesture != null ? columnCursor ??= GutterCursor.CreateColumnSelection()
            : checkboxPress != null ? textArrowCursor
            : pressedPointer != null ? textInsertionCursor
            : pointerOverCheckbox ? textArrowCursor
            : pointerOverGutter ? gutterCursor ??= GutterCursor.Create()
            : pointerOverColumnStrip ? columnCursor ??= GutterCursor.CreateColumnSelection()
            : pointerOverText && (presentation.mode == VIEM_MODE_INSERT || CoreView.IsTextSelectionMode(presentation.mode)) ? textInsertionCursor : textArrowCursor;
    }

    private bool IsRowSelectionPoint(Point point)
    {
        if (View == null || snapshot == null || TableControlOwnsPointer(point)) return false;
        return View.RowSelectionHitTest(snapshot.Info.identity, (float)point.X, (float)point.Y);
    }
    private void UpdatePointerRegion(Point point)
    {
        if (disposed) return;
        pointerOverText = point.X >= 0 && point.X < Canvas.ActualWidth && point.Y >= 0 && point.Y < Canvas.ActualHeight;
        pointerOverGutter = point.X >= -GutterWidth && point.X < 0 && point.Y >= 0 && point.Y < Canvas.ActualHeight;
        pointerOverColumnStrip = false;
        pointerOverCheckbox = pointerOverText && CheckboxAt(point) != null;
        if (pointerOverText && !pointerOverCheckbox) {
            try { pointerOverGutter = IsRowSelectionPoint(point); pointerOverColumnStrip = !pointerOverGutter && TableColumnStripCell(point) != null; }
            catch (CoreException) { pointerOverGutter = false; } // Stale hover geometry cannot start an edit.
        }
        UpdatePointerCursor();
    }
#if DEBUG
    internal ulong PaintedDocumentForTesting { get; private set; }
    internal ulong PaintedRevisionForTesting { get; private set; }
    internal string PointerCursorForTesting => ReferenceEquals(ProtectedCursor, gutterCursor) ? "row"
        : ReferenceEquals(ProtectedCursor, columnCursor) ? "column"
        : ReferenceEquals(ProtectedCursor, textInsertionCursor) ? "text" : "arrow";
    internal bool RowSelectionPointForTesting(Point point) => IsRowSelectionPoint(point);
    internal bool PointerSelectionActiveForTesting => pressedPointer != null || gutterSelectionDragging || dragging;
#endif

    private bool active;
    public bool IsActive { get => active; set { active = value; if (!value) { pointerClickCount = 0; CancelPointerSelection(); DismissLinkPopup(suppress: false); DismissImagePopup(suppress: false); } SynchronizeBlink(); Canvas.Invalidate(); } }
    private LayoutSnapshot? snapshot;
    private ViemViewPresentation presentation;
    private ViemViewportState viewport;
    private Rect caretRect;
    private const double MinimumDragDistance = 4;
    private Point? caretHoverLocation, caretHoverSuppressedAt;
    internal Rect? CaretHoverRectangle { get; private set; }
    private uint caretHoverMode;

    private Point dragPoint, pointerPress;
    private uint? pressedPointer;
    private Task inputQueue = Task.CompletedTask;
    public event Action<EditorPane>? Focused;
    internal Exception? LastError { get; private set; }
    private string lastLayoutWarning = "";
    private string lastConfigurationWarning = "";
    private readonly HashSet<string> optionalPresentationWarnings = [];
    private readonly TaskCompletionSource<CoreView> ready = new(TaskCreationOptions.RunContinuationsAsynchronously);
#if DEBUG
    internal int InitialRefreshesForTesting { get; private set; }
#endif
    internal Task<CoreView> Ready => View is { } current ? Task.FromResult(current) : ready.Task;
    [DllImport("user32.dll")] private static extern uint GetCaretBlinkTime();
    [StructLayout(LayoutKind.Sequential)] private struct PointerScreenPoint { public int X, Y; }
    [DllImport("user32.dll")] private static extern bool GetCursorPos(out PointerScreenPoint point);
    [DllImport("user32.dll")] private static extern bool ScreenToClient(nint hwnd, ref PointerScreenPoint point);
    private Point? CurrentPointerLocation()
    {
        if (!GetCursorPos(out var point) || !ScreenToClient(window.Hwnd, ref point)) return null;
        double scale = Canvas.XamlRoot?.RasterizationScale ?? 1;
        return window.Content.TransformToVisual(Canvas).TransformPoint(new Point(point.X / scale, point.Y / scale));
    }

    private readonly bool diffBasePane;
    internal bool DeferringDiffPresentation { get; private set; }
    internal void PresentDiff()
    {
        DeferringDiffPresentation = false;
        Refresh();
    }
    public EditorPane(EditorWindow window, CoreDocument document, Preferences preferences, LaunchControls? controls = null, bool diffBasePane = false)
    {
        using var startup = Diagnostics.StartupPerformance.Measure("pane.initialize");
        this.window = window; Document = document; this.preferences = preferences;
        input = controls?.Input ?? CreateInput();
        vertical = controls?.Vertical ?? CreateVertical();
        // A lone live pane sits at the bottom. Fit adjusts this for splits.
        hidesStatusBottomBorder = !diffBasePane;
        this.diffBasePane = diffBasePane;
        DeferringDiffPresentation = diffBasePane || window.HoldingDiffContent;
        prompt = new(this, preferences) { Visibility = Visibility.Collapsed };
        RowDefinitions.Add(new() { Height = new(1, GridUnitType.Star) }); RowDefinitions.Add(new() { Height = GridLength.Auto });
        ColumnDefinitions.Add(new() { Width = GridLength.Auto }); ColumnDefinitions.Add(new() { Width = new(1, GridUnitType.Star) }); ColumnDefinitions.Add(new() { Width = GridLength.Auto });
        BuildLineNumbers();
        Children.Add(Canvas); SetColumn(Canvas, 1); Children.Add(inputLayer); SetColumn(inputLayer, 1); inputLayer.Children.Add(input);
        completionBorder.Child = completionList; inputLayer.Children.Add(completionBorder);
        completionList.ItemClick += (_, e) => { if (View != null && completion != null) { int index = Array.IndexOf(completion.Items, (string)e.ClickedItem); Run(() => View.AcceptCompletion(completion, index)); FocusEditor(); } };
        BuildScrollbars();
        Children.Add(status); SetRow(status, 1); SetColumnSpan(status, 3);
        BuildStatus();
        AutomationProperties.SetName(input, "Viem document input"); AutomationProperties.SetName(Canvas, "Document");
        AutomationProperties.SetName(vertical, "Vertical document scroll"); AutomationProperties.SetName(horizontal, "Horizontal document scroll");
        inputLayer.IsHitTestVisible = true; input.IsHitTestVisible = false;
        Canvas.CreateResources += (_, _) => { try { Attach(); } catch (Exception error) { ready.TrySetException(error); Report(error); } };
        Canvas.Draw += (_, args) => Run(() => {
            syntaxDrawPending = false;
            if (disposed || DeferringDiffPresentation) return;
            using (Diagnostics.StartupPerformance.Measure("editor.draw")) Draw(args.DrawingSession);
            scrollbarPaint.Invalidate();
#if DEBUG
            PaintedDocumentForTesting = snapshot?.Info.identity.document_id ?? 0;
            PaintedRevisionForTesting = snapshot?.Info.identity.document_revision ?? 0;
#endif
            if (snapshot != null && View is { } currentView && Diagnostics.StartupPerformance.Enabled)
                Diagnostics.StartupPerformance.FirstDraw(DispatcherQueue, Document.FilePath, new() {
                    width = Canvas.ActualWidth, height = Canvas.ActualHeight, top = viewport.top,
                    firstBaseline = snapshot.Rows.FirstOrDefault().baseline - viewport.top,
                    canvasY = Canvas.TransformToVisual(null).TransformPoint(new Point()).Y,
                    revision = viewport.layout_revision, configuration = viewport.configuration_generation,
                    shaped = currentView.Provider.ShapedCharacters,
                    fontMetadataReads = currentView.Provider.FontMetadataReads,
                    glyphBoundsQueries = currentView.Provider.GlyphBoundsQueries, glyphBoundsHits = currentView.Provider.GlyphBoundsHits });
        });
        Canvas.SizeChanged += (_, _) => { if (View != null) Run(() => { using var timing = Diagnostics.StartupPerformance.Measure("editor.resize"); View.Resize((float)Canvas.ActualWidth, (float)Canvas.ActualHeight); }); };
        Canvas.PointerPressed += OnPointerPressed;
        Canvas.PointerMoved += OnPointerMoved;
        Canvas.PointerEntered += (_, e) => { UpdatePointerRegion(e.GetCurrentPoint(Canvas).Position); MoveCodeBlockLanguageHover(e.GetCurrentPoint(Canvas).Position); };
        Canvas.PointerExited += (_, _) => { pointerOverText = pointerOverGutter = pointerOverColumnStrip = pointerOverCheckbox = false; UpdatePointerCursor(); MoveCodeBlockLanguageHover(null); caretHoverLocation = null; SetCaretHover(null); };
        Canvas.PointerReleased += (_, e) => {
            if (pressedPointer != e.Pointer.PointerId) return;
            EndPointerSelection(Canvas, e);
        };
        Canvas.PointerCaptureLost += (_, e) => {
            if (pressedPointer == e.Pointer.PointerId) EndPointerSelection(Canvas, e);
        };
        Canvas.DoubleTapped += (_, e) => Run(() => {
            var p = e.GetPosition(Canvas);
            if (pointerClickCount >= 3) { e.Handled = true; return; }
            if (gutterSelectionDragging || tableColumnGesture != null || IsRowSelectionPoint(p) || TableColumnStripCell(p) != null) { e.Handled = true; return; }
            if (SelectInlineImage(p)) { e.Handled = true; return; }
            View?.Place((float)p.X, (float)p.Y, wholeWords: true);
            wordSelectionDragging = true; e.Handled = true;
        });
        Canvas.PointerWheelChanged += (_, e) => {
            if (View == null) return; var p = e.GetCurrentPoint(Canvas); bool ctrl = Down(VirtualKey.Control);
            Run(() => { if (ctrl) View.StepZoom(p.Properties.MouseWheelDelta > 0); else { RefreshScrollGeometry(); var v = View.Viewport; float delta = -p.Properties.MouseWheelDelta / 120f * 60; View.Scroll(v.left + ((p.Properties.IsHorizontalMouseWheel || Down(VirtualKey.Shift)) ? delta : 0), v.top + ((!p.Properties.IsHorizontalMouseWheel && !Down(VirtualKey.Shift)) ? delta : 0)); } }); e.Handled = true;
        };
        Canvas.AllowDrop = true;
        Canvas.DragOver += (_, e) => { if (e.DataView.Contains(StandardDataFormats.StorageItems) || e.DataView.Contains(StandardDataFormats.Text)) e.AcceptedOperation = DataPackageOperation.Copy; };
        Canvas.Drop += async (_, e) => { try { if (e.DataView.Contains(StandardDataFormats.StorageItems)) { var items = await e.DataView.GetStorageItemsAsync(); foreach (var item in items) if (File.Exists(item.Path)) await window.OpenNative(item.Path); } else if (e.DataView.Contains(StandardDataFormats.Text)) { var origin = View; var text = await e.DataView.GetTextAsync(); if (View == origin) origin?.DropText(text); } } catch (Exception error) { Report(error); } };
        input.GotFocus += (_, _) => {
            // WinUI queues focus events. A previous pane can receive GotFocus
            // after native focus already belongs to a newer pane or control.
            if (disposed || input.XamlRoot is not { } root
                || !ReferenceEquals(FocusManager.GetFocusedElement(root), input)) return;
            outputHadFocus = false; Focused?.Invoke(this); ResetBlink(); _ = RefreshClipboard(false);
            Run(() => { RefreshLinkPopup(); RefreshImagePopup(); });
        };
        LostFocus += (_, _) => DispatcherQueue.TryEnqueue(() => { DismissLinkPopupIfFocusLeft(); DismissImagePopupIfFocusLeft(); });
        input.LostFocus += (_, _) => { caretVisible = true; SynchronizeBlink(); SetCaretHover(null); Canvas.Invalidate(); };
        input.PreviewKeyDown += OnKey;
        // TextChanging reliably signals input even for this nearly invisible
        // IME host. Drain after the native callback, coalescing a burst of text
        // without clearing the TextBox inside its own edit notification.
        input.TextChanging += (_, _) => {
            if (inputUpdating || composing || View == null || input.Text.Length == 0 || textCaptureQueued) return;
            textCaptureQueued = true;
            DispatcherQueue.TryEnqueue(CaptureCommittedText);
        };
        input.TextCompositionStarted += (_, _) => {
            SuppressCaretHoverForInput();
            composing = true; compositionRejected = false;
            if (View is { } view && (view.Presentation.mode is VIEM_MODE_INSERT or VIEM_MODE_REPLACE || view.IsTextSelection))
                Run(() => { try { view.BeginComposition(); } catch { compositionRejected = true; throw; } });
        };
        input.TextCompositionChanged += (_, _) => { if (View?.Composing == true) Run(() => View.UpdateComposition(input.Text, input.SelectionStart, input.SelectionLength)); };
        input.TextCompositionEnded += (_, _) => {
            string text = input.Text; bool rejected = compositionRejected;
            composing = false; compositionRejected = false; ClearInput();
            if (rejected) return;
            Enqueue(() => { if (View?.Composing == true) View.CommitComposition(text); else DeliverText(text); return Task.CompletedTask; });
        };
        vertical.Scroll += (_, e) => ScrollVerticallyFromScrollbar(e.NewValue);
        horizontal.Scroll += (_, _) => { if (!scrollUpdating && View != null) Run(() => { RefreshScrollGeometry(); View.Scroll((float)horizontal.Value, View.Viewport.top); }); };
        uint blinkMs = GetCaretBlinkTime();
        blink.Interval = TimeSpan.FromMilliseconds(blinkMs is 0 or uint.MaxValue ? 530 : Math.Max(100, blinkMs));
        caretBlinkEnabled = blinkMs != uint.MaxValue;
        blink.Tick += (_, _) => { SynchronizeBlink(); if (blink.IsEnabled) { caretVisible = !caretVisible; Canvas.Invalidate(); prompt.Blink(caretVisible); } };
        dragScroll.Tick += (_, _) => Run(AdvanceDragScroll);
        mapping.Tick += (_, _) => { mapping.Stop(); if (View?.HasPendingMapping == true) Run(() => View.FlushMapping()); };
        preferences.Changed += PreferencesChanged; Document.Changed += DocumentChanged;
        ClipboardFormats.ContentChanged += ClipboardChanged;
        var context = new MenuFlyout();
        foreach (var (title, action) in new (string, Func<Task>)[] { ("Cut", () => Copy(true)), ("Copy", () => Copy(false)), ("Copy Source", CopySource), ("Paste", () => Paste()), ("Paste and Match Style", () => Paste(true)), ("Select All", () => { SelectAll(); return Task.CompletedTask; }) })
        { var item = new MenuFlyoutItem { Text = title }; item.Click += (_, _) => Enqueue(action); context.Items.Add(item); }
        ConfigureTableContext(context);
        Canvas.ContextFlyout = context;
        Canvas.ContextRequested += (_, e) => {
            if (!e.TryGetPosition(Canvas, out var point)) return;
            e.Handled = true;
            Run(() => { TargetTableContext(point); context.ShowAt(Canvas, new Microsoft.UI.Xaml.Controls.Primitives.FlyoutShowOptions { Position = point }); });
        };
        ApplyTheme();
    }
    private uint NewDisplay(CoreDocument document) => diffBasePane || window.IsDiffWindow
        ? VIEM_VIEW_DISPLAY_DIFF : preferences.InitialDisplay(document);
    internal void SetMarkdownPreview(bool enabled)
    {
        if (View is not { } view) return;
        uint previous = view.State.format;
        view.SetMarkdownPreview(enabled);
        if (view.State.format != previous) preferences.RememberMarkdownPreview(enabled);
    }
    private void Attach()
    {
        using var startup = Diagnostics.StartupPerformance.Measure("editor.attach");
        InvalidateDrawingCache();
        if (View != null) { ResetImagePreviews(); View.Provider.ResetDevice(Canvas.Device); View.Resize((float)Canvas.ActualWidth, (float)Canvas.ActualHeight); return; }
        var padding = new ViemLayoutInsets { top = preferences.Margin("top"), left = preferences.Margin("left"), bottom = preferences.Margin("bottom"), right = preferences.Margin("right") };
        // With a script, capture its actual prose wrapping before applying
        // Code preferences. Otherwise the first layout can already use them.
        bool unwrappedCode = preferences.StartupCommands.Length == 0 && !preferences.CodeWordWrap;
        using (Diagnostics.StartupPerformance.Measure("editor.createView"))
            View = new(Document, Canvas.Device, DispatcherQueue, (float)Canvas.ActualWidth, (float)Canvas.ActualHeight,
                padding, InitialDisplay ?? NewDisplay(Document), preferences.ZoomScale, unwrappedCode);
        View.SetHostRegister(35, AlternatePath ?? "");
        View.Changed += Refresh; View.Effects += ApplyEffects; View.ZoomChanged += RememberZoom; View.BackgroundWorkFailed += Report;
        // Startup effects still run in order. Coalesce the resulting view
        // notifications until the first snapshot can include every setting.
        installingDocument = true;
        try {
            if (InitialNumber is { } number) { View.Number(number); InitialNumber = null; keepsInheritedNumbers = true; }
            viewport = View.Viewport;
            FollowCodeWordWrap(unwrappedCode);
            bool applyStartup = !preferences.StartupApplicationOptionsApplied;
            preferences.StartupApplicationOptionsApplied = true;
            Run(() => View.TakeStartupEffects(applyStartup));
            ApplyPreferences();
        } finally { installingDocument = false; }
        if (DeferringDiffPresentation) ReserveDiffGutter();
        else Refresh();
        if (IsActive) FocusEditor();
        ready.TrySetResult(View);
        if (!diffBasePane) window.PaneReady(this);
    }
    internal CoreView? PrepareReplacement(CoreDocument document, bool newFile = false)
    {
        if (View == null) return null;
        var padding = new ViemLayoutInsets { top = preferences.Margin("top"), left = preferences.Margin("left"), bottom = preferences.Margin("bottom"), right = preferences.Margin("right") };
        var prepared = new CoreView(document, Canvas.Device, DispatcherQueue, (float)Canvas.ActualWidth, (float)Canvas.ActualHeight, padding, newFile ? NewDisplay(document) : View.Display);
        try
        {
            var viewport = View.Viewport;
            if (!newFile) prepared.Wrap((viewport.flags & VIEM_VIEWPORT_STATE_WRAP) != 0);
            float scale = newFile ? preferences.ZoomScale : viewport.scale;
            if (scale != prepared.Viewport.scale) prepared.SetScale(scale);
            if (!newFile) {
                if (!prepared.LineModeState.Fixed) prepared.LineMode(View.CurrentLineMode);
                prepared.Number(View.NumberEnabled);
            } else if (preferences.ScriptScrollOff is { } rows) {
                float margin = Math.Min(1000, rows * prepared.DefaultLineHeight);
                prepared.Padding(margin, padding.left, margin, padding.right);
            }
            prepared.MarkdownAutodetect(preferences.MarkdownAutodetect);
            prepared.SmartQuotes(preferences.SmartQuotes);
            prepared.SmartHome(preferences.SmartHome);
            prepared.ClipboardText = View.ClipboardText;
            prepared.ClipboardFragment = View.ClipboardFragment;
            prepared.ClipboardGeneration = View.ClipboardGeneration;
            if (!newFile) prepared.RestorePosition(View);
            return prepared;
        }
        catch { prepared.Dispose(); throw; }
    }
    private bool installingDocument;
    internal void InstallReplacement(CoreDocument document, CoreView? prepared, bool deferPresentation = false)
    {
        installingDocument = true;
        DismissCodeBlockLanguageMenu();
        DismissLinkPopup(suppress: false); DismissImagePopup(suppress: false); ResetImagePreviews();
        DismissCommandOutput(restoreFocus: false);
        CancelPointerSelection();
        Document.Changed -= DocumentChanged;
        if (View != null) { View.Changed -= Refresh; View.Effects -= ApplyEffects; View.ZoomChanged -= RememberZoom; View.BackgroundWorkFailed -= Report; View.Dispose(); }
        Document = document; View = prepared; View?.SetHostRegister(35, AlternatePath ?? "");
        Document.Changed += DocumentChanged;
        if (View != null) { View.Changed += Refresh; View.Effects += ApplyEffects; View.ZoomChanged += RememberZoom; View.BackgroundWorkFailed += Report; }
        mapping.Stop(); compositionRejected = composing; composing = false; ClearInput();
        snapshot = null; lineNumbers = null; InvalidateDrawingCache();
        if (!deferPresentation) FinishReplacement();
    }
    internal void FinishReplacement()
    {
        if (View != null) Run(() => View.TakeStartupEffects(false));
        installingDocument = false;
        Refresh();
    }
    private void DocumentChanged()
    {
        // WaitForSyntax publishes synchronously while Refresh is preparing the
        // latest snapshot. That refresh already consumes the new colors; other
        // panes still receive the document notification normally.
        if (preparingSyntax && Document.IsPublishingSyntaxChange) return;
        if (View != null) Run(() => {
            if (Document.IsPublishingSyntaxChange && !refreshing && !installingDocument && !DeferringDiffPresentation
                && snapshot is { } previous) {
                try {
                    if (View.RefreshSyntax(previous, viewport, out var current, out bool repaint) is { } next) {
                        snapshot = next;
                        viewport = current;
                        if (!ReferenceEquals(next, previous) && lineNumbers is { Enabled: true } numbers) {
                            // Syntax retained the rows. Reuse their gutter bands only
                            // if the core also confirms the viewport and numbering.
                            var info = numbers.Info;
                            info.identity = next.Info.identity;
                            if (CoreView.SameLayout(numbers.Info.identity, previous.Info.identity) && View.LineNumbersAreCurrent(info))
                                lineNumbers = numbers with { Info = info };
                            else RefreshLineNumbers();
                        }
                        if (!repaint && ReferenceEquals(drawnLayout, previous)) drawnLayout = next;
                        // Keep input identities current immediately. Win2D consumes
                        // the latest colors once at the next draw, even in a burst.
                        if (repaint && !syntaxDrawPending) {
                            Canvas.Invalidate();
                            syntaxDrawPending = true;
                        }
                        View.BackgroundLayout.Update();
                        return;
                    }
                }
                catch (CoreException) { /* Retry through the full refresh and its optional paint fallback. */ }
            }
            View.Refresh();
        });
    }
    private void RememberZoom(float scale)
    {
        window.SyncDiffZoom(this, scale);
        try { preferences.SetZoomScale(scale); }
        catch (Exception error) { SetMessage("Unable to save editor zoom: " + error.Message); }
    }
    private void PreferencesChanged() { ApplyTheme(); if (View != null) Run(ApplyPreferences); UpdateCaretHover(); }
    private void ApplyPreferences()
    {
        Document.ConfigureEditingDefaults(preferences.Indentation, preferences.Whitespace, preferences.TextWidth, preferences.Associations);
        float top = preferences.Margin("top"), bottom = preferences.Margin("bottom");
        if (preferences.ScriptScrollOff is { } rows) top = bottom = Math.Min(1000, rows * View!.DefaultLineHeight);
        View!.Padding(top, preferences.Margin("left"), bottom, preferences.Margin("right")); View.SmartQuotes(preferences.SmartQuotes); View.SmartHome(preferences.SmartHome); View.MarkdownAutodetect(preferences.MarkdownAutodetect);
    }
    private void ApplyTheme()
    {
        InvalidateDrawingCache();
        var theme = preferences.Theme;
        Background = new SolidColorBrush(theme.Background);
        ApplyStatusTheme();
        Canvas.Invalidate();
    }
    public void FocusEditor() { if (!disposed) input.Focus(FocusState.Programmatic); }
    public void Report(Exception error) { LastError = error; Diagnostics.StartupPerformance.Failed(error); ShowCommandOutput(
        error is CoreException core && core.Status == VIEM_STATUS_PROVIDER_FAILURE && View?.Provider.LastError is string detail
            ? error.Message + Environment.NewLine + detail : error.Message); }
    public void Run(Action action) { try { action(); } catch (Exception e) { Report(e); } }
    public void SetMessage(string text) { ShowCommandOutput(text); }
    private void SynchronizeBlink()
    {
        bool enabled = !disposed && caretBlinkEnabled && active && window.IsWindowActive && input.FocusState != FocusState.Unfocused;
        if (enabled) { if (!blink.IsEnabled) blink.Start(); }
        else { blink.Stop(); caretVisible = true; }
    }
    private void ResetBlink() { caretVisible = true; blink.Stop(); SynchronizeBlink(); Canvas.Invalidate(); prompt.Blink(true); }
    private void ClearInput() { inputUpdating = true; input.Text = ""; inputUpdating = false; }
    private void CaptureCommittedText()
    {
        textCaptureQueued = false;
        if (disposed || inputUpdating || composing || View == null || input.Text.Length == 0) return;
        string text = input.Text;
        // WM_CHAR delivers supplementary characters as two UTF-16 messages.
        // Keep an unfinished pair in the input host until its low surrogate.
        if (char.IsHighSurrogate(text[^1])) return;
        ClearInput();
        Enqueue(() => { DeliverText(text); return Task.CompletedTask; });
    }
    private static bool Down(VirtualKey key) => (InputKeyboardSource.GetKeyStateForCurrentThread(key) & CoreVirtualKeyStates.Down) != 0;
    private void DeliverText(string text)
    {
        SuppressCaretHoverForInput();
        if (View == null) return;
        uint mode = View.Presentation.mode;
        if (mode is VIEM_MODE_INSERT or VIEM_MODE_REPLACE or VIEM_MODE_COMMAND_LINE || CoreView.IsTextSelectionMode(mode)) View.Text(text);
        else foreach (var rune in text.EnumerateRunes()) View.Key(VIEM_KEY_CHARACTER, (uint)rune.Value);
    }
    private void OnKey(object sender, KeyRoutedEventArgs e)
    {
        SuppressCaretHoverForInput();
        if (View == null) return;
        var key = e.Key; bool control = Down(VirtualKey.Control), shift = Down(VirtualKey.Shift), alt = Down(VirtualKey.Menu);
        bool extended = e.KeyStatus.IsExtendedKey;
        var route = EditorKeyRoute(key, control, shift, alt, extended);
        if (composing && route.Action == NativeAction.None) return; // Native IME owns composition navigation/commit.
        bool formattingCandidate = KeyPolicy.IsFormattingAction(KeyPolicy.Route(key, control, shift, alt, formatting: true).Action);
        if (route.Kind == 0 && route.Action == NativeAction.None && !formattingCandidate) return;
        e.Handled = true;
        // Commit earlier characters before Escape, Backspace, Enter, etc.
        CaptureCommittedText();
        Enqueue(async () => {
            // Drain preceding text/keys before deciding whether the chord is
            // formatting or belongs to a pending Vim command/literal input.
            route = EditorKeyRoute(key, control, shift, alt, extended);
            switch (route.Action)
            {
                case NativeAction.Copy: await Copy(false); break;
                case NativeAction.Cut: await Copy(true); break;
                case NativeAction.Paste: case NativeAction.PastePlain: await Paste(route.Action == NativeAction.PastePlain); break;
                case NativeAction.Undo: View.Undo(); break;
                case NativeAction.Redo: View.Redo(); break;
                case NativeAction.ZoomIn: View.StepZoom(true); break;
                case NativeAction.ZoomOut: View.StepZoom(false); break;
                case NativeAction.Styles: window.ShowStyles(); break;
                case NativeAction.ContextMenu:
                    Canvas.ContextFlyout?.ShowAt(Canvas, new Microsoft.UI.Xaml.Controls.Primitives.FlyoutShowOptions {
                        Position = new Point(Math.Clamp(caretRect.X, 0, Math.Max(0, Canvas.ActualWidth)),
                            Math.Clamp(caretRect.Bottom, 0, Math.Max(0, Canvas.ActualHeight)))
                    });
                    break;
                case NativeAction.Save: if (!diffBasePane) await window.Save(this); break;
                case NativeAction.SaveAs: if (!diffBasePane) await window.Save(this, true); break;
                case NativeAction.Heading: View.SetParagraph(route.Codepoint); break;
                case NativeAction.CharacterCode: window.ExecuteFormattingAction(ToolbarAction.CharacterCode); break;
                case NativeAction.Strikethrough: window.ExecuteFormattingAction(ToolbarAction.Strikethrough); break;
                case NativeAction.Superscript: window.ExecuteFormattingAction(ToolbarAction.Superscript); break;
                case NativeAction.Subscript: window.ExecuteFormattingAction(ToolbarAction.Subscript); break;
                case NativeAction.Bullets: window.ExecuteFormattingAction(ToolbarAction.Bullets); break;
                case NativeAction.Numbers: window.ExecuteFormattingAction(ToolbarAction.Numbers); break;
                case NativeAction.Link: PresentInsertLink(insertOnly: false); break;
                default: if (route.Kind != 0) View.Key(route.Kind, route.Codepoint, route.Modifiers); break;
            }
            if (key == VirtualKey.Escape) { DismissLinkPopup(); DismissImagePopup(); }
        });
    }
    internal KeyRoute EditorKeyRoute(VirtualKey key, bool control, bool shift, bool alt, bool? extended = null)
    {
        if (View is not { } view) return KeyPolicy.Route(key, control, shift, alt, extended: extended);
        var state = view.Presentation;
        bool formatting = KeyPolicy.IsFormattingAction(KeyPolicy.Route(key, control, shift, alt, formatting: true).Action)
            && CanUseFormattingCommands;
        return KeyPolicy.Route(key, control, shift, alt,
            literal: (state.flags & VIEM_VIEW_PRESENTATION_LITERAL_INPUT_PENDING) != 0, formatting: formatting, extended: extended);
    }
    internal bool CanUseFormattingCommands => IsActive && !composing && View is { } view && !view.Composing
        && CoreDocument.IsMarkdown(View!.State.format) && view.HasFormattingSelection
        && (view.Presentation.flags & (VIEM_VIEW_PRESENTATION_COMMAND_INPUT_PENDING | VIEM_VIEW_PRESENTATION_HAS_COMMAND_LINE)) == 0;
    private void Enqueue(Func<Task> action)
    {
        var origin = View;
        async Task Next(Task previous)
        {
            await previous;
            if (disposed || View != origin) return;
            try { message.Text = ""; DismissCommandOutput(false); await action(); ResetBlink(); if (View?.HasPendingMapping == true) { mapping.Stop(); if (preferences.ScriptTimeout) { mapping.Interval = TimeSpan.FromMilliseconds(Math.Max(1, preferences.ScriptTimeoutLength)); mapping.Start(); } } }
            catch (Exception e) { Report(e); }
        }
        inputQueue = Next(inputQueue);
    }
#if DEBUG
    internal void HoldInputForTest(Task gate) => Enqueue(() => gate);
#endif
    private async void ClipboardChanged(object? sender, object e) { await RefreshClipboard(false); }
    private async Task<bool> RefreshClipboard(bool reportFailure = true)
    {
        if (View is not { } origin) return false;
        try {
            var data = await ClipboardFormats.Read();
            if (View != origin) return false; View.ClipboardText = data.Text; View.ClipboardFragment = data.Fragment; View.ClipboardGeneration++;
            return true;
        } catch (Exception e) { if (reportFailure) SetMessage("Clipboard unavailable: " + e.Message); return false; }
    }
    public Task Copy(bool cut)
    {
        if (OutputIsActionTarget) { if (!cut && outputText.SelectedText.Length > 0) ClipboardFormats.Write(outputText.SelectedText, ""); return Task.CompletedTask; }
        if (View == null) return Task.CompletedTask;
        if (View.Presentation.mode == VIEM_MODE_COMMAND_LINE)
        {
            var p = View.Prompt(); ulong start = Math.Min(p.Anchor, p.Active), end = Math.Max(p.Anchor, p.Active);
            if (start != end) { byte[] bytes = Encoding.UTF8.GetBytes(p.Text); ClipboardFormats.Write(Encoding.UTF8.GetString(bytes, (int)start, (int)(end - start)), ""); if (cut) View.EditPrompt(p, start, end, ""); }
        }
        else if (View.HasSelection)
        {
            var selection = View.Selection();
            if (View.TableSelection().active == 0 && selection.Segments.Length == 1)
            {
                var segment = selection.Segments[0]; string fragment = Encoding.UTF8.GetString(View.ClipboardJson(segment.text_start, segment.text_end));
                using var json = System.Text.Json.JsonDocument.Parse(fragment);
                clipboardOverride = (ClipboardFormats.PlainText(json.RootElement), fragment);
            }
            try { View.CopyOrCut(cut); } finally { clipboardOverride = null; }
        }
        return Task.CompletedTask;
    }
    public bool CanCopy => OutputIsActionTarget ? outputText.SelectedText.Length > 0 : View?.HasSelection == true || View?.Presentation.mode == VIEM_MODE_COMMAND_LINE && View.Prompt() is var p && p.Anchor != p.Active;
    public bool CanCut => !OutputIsActionTarget && CanCopy;
    public void SelectAll()
    {
        if (OutputIsActionTarget) { outputText.Focus(FocusState.Programmatic); outputText.SelectAll(); return; }
        if (View?.Presentation.mode == VIEM_MODE_COMMAND_LINE) { var p = View.Prompt(); View.EditPrompt(p, 0, (ulong)Encoding.UTF8.GetByteCount(p.Text)); }
        else View?.SelectAll();
        FocusEditor();
    }
    public Task CopySource()
    {
        if (OutputIsActionTarget) return Copy(false);
        if (View?.Presentation.mode == VIEM_MODE_COMMAND_LINE) return Copy(false);
        if (View?.HasSelection != true) return Task.CompletedTask;
        var fragments = new List<string>(); var selection = View.Selection();
        var cells = View.TableSelection();
        var ranges = cells.active != 0
            ? View.TableSelectionRanges(cells).Select(range => (Start: range.utf8_start, End: range.utf8_end))
            : selection.Segments.Select(range => (Start: range.text_start, End: range.text_end));
        foreach (var range in ranges)
        {
            using var value = System.Text.Json.JsonDocument.Parse(View.ClipboardJson(range.Start, range.End));
            var root = value.RootElement; string source = root.GetProperty("source_text").GetString()!;
            if (source.Length == 0 && root.GetProperty("plain_text").GetString()!.Length > 0) throw new InvalidOperationException("The selection has no editable source fragment.");
            fragments.Add(source);
        }
        ClipboardFormats.Write(string.Join(selection.Info.identity.kind == VIEM_VISUAL_SELECTION_KIND_BLOCK ? "\n" : "", fragments), "");
        return Task.CompletedTask;
    }
    public async Task Paste(bool plain = false) { if (await RefreshClipboard()) View?.Paste(plain); }
    private void ApplyEffects(HostEffects effects)
    {
        bool failed = false;
        foreach (var write in effects.Clipboard)
        {
            var data = clipboardOverride ?? (write.Text, write.Fragment);
            try {
                ClipboardFormats.Write(data.Text, data.Fragment);
                View!.ClipboardText = data.Text; View.ClipboardFragment = data.Fragment; View.ClipboardGeneration++;
            } catch (Exception error) {
                // Core may already have committed the command. Keep its undo
                // and finish publishing the new frame; never replay the input.
                failed = true; Report(error);
            }
        }
        if (failed && effects.Requests.LastOrDefault(request => request.Value.kind == VIEM_EX_FRONTEND_SCRIPT_CONTINUATION) is { } continuation) {
            View?.ResumeScript(continuation.Value.window_count, false); return;
        }
        if (diffBasePane) {
            if (effects.Output.Length > 0) ShowCommandOutput(string.Join("\n", effects.Output));
            if (effects.Requests.Length > 0) SetMessage("Window and file commands are unavailable in the diff base.");
        } else _ = window.ApplyEffects(this, effects);
    }
    private ulong? CollapsedDividerAt(Point point)
    {
        if (snapshot == null) return null;
        foreach (var decoration in snapshot.Decorations) {
            if ((decoration.flags & VIEM_LAYOUT_DECORATION_COLLAPSED_CONTEXT) == 0
                || !OffsetRect(decoration.typographic_bounds, viewport).Contains(point)) continue;
            foreach (var row in snapshot.Rows)
                if (row.row_index == decoration.row_index)
                    // A single changed line can border two different runs.
                    return decoration.typographic_bounds.y < row.y ? 0UL : row.hard_line_index + 1;
        }
        return null;
    }

    private void OnPointerPressed(object sender, PointerRoutedEventArgs e)
    {
        if (View == null) return;
        var pointer = e.GetCurrentPoint(Canvas);
        if (pointer.Properties.PointerUpdateKind == PointerUpdateKind.MiddleButtonPressed) {
            e.Handled = true;
            if (!diffBasePane) {
                var origin = View;
                var position = pointer.Position;
                Run(() => {
                    var target = origin.PointerHitRequest((float)position.X, (float)position.Y);
                    Enqueue(async () => {
                        if (View != origin || !await RefreshClipboard() || View != origin) return;
                        FocusEditor();
                        origin.PasteAtPointer(target);
                    });
                });
            }
            return;
        }
        if (!pointer.Properties.IsLeftButtonPressed) return;
        checkboxPress = null;
        if (ToggleCheckboxAt(e.GetCurrentPoint(Canvas).Position)) {
            // Capture so a drag that leaves the box can select from the press.
            pointerPress = dragPoint = e.GetCurrentPoint(Canvas).Position; dragging = false;
            pressedPointer = Canvas.CapturePointer(e.Pointer) ? e.Pointer.PointerId : null;
            UpdatePointerCursor();
            e.Handled = true; return;
        }
        var point = e.GetCurrentPoint(Canvas).Position;
        if (CollapsedDividerAt(point) is { } line) {
            // A divider is presentation only. Recheck the hit before opening
            // it, without starting selection or accepting a text completion.
            Run(() => {
                Refresh();
                if (CollapsedDividerAt(point) == line && window.OpenCollapsedContext(this, line)) FocusEditor();
            });
            pointerClickCount = 0;
            e.Handled = true;
            return;
        }
        if (ShowCodeBlockLanguageMenu(point)) { e.Handled = true; return; }
        DismissLinkPopup(suppress: false); DismissImagePopup(suppress: false);
        caretHoverLocation = null; SetCaretHover(null);
        DismissCommandOutput(false);
        wordSelectionDragging = false;
        FocusEditor();
        Run(() => {
            if (composing) { compositionRejected = true; ClearInput(); }
            View.PreparePointerSelection(); Refresh();
            // Classify only after completion/composition has published its geometry.
            if (snapshot == null) return;
            if (IsRowSelectionPoint(point)) { BeginGutterSelection(Canvas, e); return; }
            if (BeginTableColumnSelection(point)) {
                pointerClickCount = 0; pressedPointer = e.Pointer.PointerId; dragPoint = point; dragging = true;
                if (!Canvas.CapturePointer(e.Pointer)) { pressedPointer = null; dragging = false; EndTableColumnSelection(); }
                UpdatePointerCursor(); return;
            }
            int clicks = TrackPointerClick(e, point);
            if (clicks >= 3) {
                // Normalization precedes the hit test: Escape from Insert can
                // otherwise shift the selected line onto the previous grapheme.
                if (View.Presentation.mode is VIEM_MODE_INSERT or VIEM_MODE_REPLACE) View.Key(VIEM_KEY_ESCAPE);
                View.Place((float)point.X, (float)point.Y);
                View.NativeAction(VIEM_NATIVE_SELECT_LINE, VIEM_SELECTION_ORIGIN_MOUSE, pointerClickReturnMode);
            }
            else if (Down(VirtualKey.Shift) || !SelectInlineImage(point)) View.Place((float)point.X, (float)point.Y, Down(VirtualKey.Shift));
            BeginTableDrag(point);
            pointerPress = dragPoint = point; pressedPointer = e.Pointer.PointerId; dragging = false;
            if (!Canvas.CapturePointer(e.Pointer)) pressedPointer = null;
            UpdatePointerCursor();
        });
        e.Handled = true; ResetBlink();
    }
    private void OnPointerMoved(object sender, PointerRoutedEventArgs e)
    {
        if (pressedPointer != e.Pointer.PointerId || View == null) {
            var location = e.GetCurrentPoint(Canvas).Position;
            TableHover(location); UpdatePointerRegion(location);
            MoveCodeBlockLanguageHover(location);
            if (pointerOverGutter || pointerOverColumnStrip || pointerOverCheckbox) { caretHoverLocation = null; SetCaretHover(null); }
            else MoveCaretHover(location);
            return;
        }
        UpdatePointerCursor();
        var point = e.GetCurrentPoint(Canvas);
        if (!point.Properties.IsLeftButtonPressed)
        {
            EndPointerSelection(Canvas, e); return;
        }
        dragPoint = point.Position;
        SynchronizeDragScroll();
        if (gutterSelectionDragging) { ContinueGutterSelection(e); return; }
        if (tableColumnGesture != null) { Run(() => DragTableColumns(dragPoint)); e.Handled = true; return; }
        if (!LeaveCheckboxPress(dragPoint)) { e.Handled = true; return; }
        if (!dragging)
        {
            // WinUI can report movement at the press point. Match the pane-bar
            // drag threshold so a click or small jitter keeps the editing mode.
            if (Math.Abs(dragPoint.X - pointerPress.X) < MinimumDragDistance && Math.Abs(dragPoint.Y - pointerPress.Y) < MinimumDragDistance) return;
            dragging = true;
            pointerClickCount = 0;
        }
        SynchronizeDragScroll();
        Run(() => { if (wordSelectionDragging || !DragTableCells(dragPoint)) View.Place((float)Math.Clamp(dragPoint.X, 0, Canvas.ActualWidth), (float)Math.Clamp(dragPoint.Y, 0, Canvas.ActualHeight), true, wordSelectionDragging); });
        e.Handled = true;
    }
    internal ScrollBar VerticalScrollControl => vertical;
    internal ScrollBar HorizontalScrollControl => horizontal;
    internal Rect CaretRectangle => caretRect;

    private void RefreshScrollGeometry()
    {
        if (View == null) return;
        try { _ = View.LayoutInfo(); }
        catch (CoreException e) when (e.Status == VIEM_STATUS_LAYOUT_UNAVAILABLE) {
            View.Resize((float)Canvas.ActualWidth, (float)Canvas.ActualHeight);
        }
    }

    internal void ScrollVerticallyFromScrollbar(double value)
    {
        if (scrollUpdating || View == null) return;
        // Estimated document heights cannot identify the actual last row.
        // Let core materialize and clamp at the real end when the thumb reaches it.
        float top = vertical.Maximum > 0 && value >= vertical.Maximum ? float.MaxValue : (float)value;
        Run(() => {
            RefreshScrollGeometry();
            View.Scroll(View.Viewport.left, top);
            // Publishing the aligned peer can measure more wrapped rows and
            // extend both ranges. Honor an end drag once against that new bound.
            if (top == float.MaxValue && window.IsDiffWindow) {
                var aligned = View.Viewport;
                if (aligned.top < aligned.maximum_top) View.Scroll(aligned.left, top);
            }
        });
    }

    public void Refresh() => Refresh(afterLiveEdit: false);

    private void Refresh(bool afterLiveEdit)
    {
        using var measurement = Diagnostics.InputPerformance.Measure("refresh");
        if (View == null || disposed || installingDocument || DeferringDiffPresentation) return;
        if (refreshing) { refreshPending = true; return; }
#if DEBUG
        if (!ready.Task.IsCompleted) InitialRefreshesForTesting++;
#endif
        refreshing = true;
        float previousTop = viewport.top;
        bool installed = false;
        try
        {
            using var bodyTiming = Diagnostics.InputPerformance.Measure("refresh.body");
            afterLiveEdit |= window.BeforeDiffLayout(this);
            // The command/status surface must update even when document
            // geometry is temporarily unavailable (for example after scrolling).
            if (!StringComparer.OrdinalIgnoreCase.Equals(imageDocumentPath, Document.FilePath)) ResetImagePreviews();
            presentation = View.Presentation; UpdatePointerCursor();
            viewport = View.Viewport;
            try { message.Text = View.SubstitutePrompt(); if (message.Text.Length == 0) message.Text = CoreView.PendingCommand(presentation); }
            catch (CoreException error) { message.Text = ""; PresentationWarning("substitute prompt", error); }
            try { UpdateStatusPresentation(); }
            catch (CoreException error) { prompt.ClearPresentation(); PresentationWarning("command line", error); }
            // Materialize the requested viewport before waiting, then export
            // its geometry and colors together after syntax publication.
            // This refresh publishes the rebuilt snapshot itself. Suppress a
            // second Changed notification from its same-size layout repair.
            try { _ = View.LayoutInfo(); }
            catch (CoreException e) when (e.Status == VIEM_STATUS_LAYOUT_UNAVAILABLE) { View.Resize((float)Canvas.ActualWidth, (float)Canvas.ActualHeight, notify: false); }
            try {
                preparingSyntax = true;
                using (Diagnostics.InputPerformance.Measure("syntax.wait")) View.WaitForSyntax();
            }
            catch (CoreException error) { PresentationWarning("syntax highlighting", error); }
            finally { preparingSyntax = false; }
            try { using var layoutMeasurement = Diagnostics.InputPerformance.Measure("layout.export"); snapshot = View.Layout(); }
            catch (CoreException e) when (e.Status == VIEM_STATUS_LAYOUT_UNAVAILABLE) { View.Resize((float)Canvas.ActualWidth, (float)Canvas.ActualHeight, notify: false); snapshot = View.Layout(); }
            presentation = View.Presentation; UpdatePointerCursor(); viewport = View.Viewport;
            bool? previousNumbers = lineNumbers?.Enabled;
            try { RefreshLineNumbers(); }
            catch (CoreException error) { lineNumbers = null; lineNumberCanvas.Invalidate(); PresentationWarning("line numbers", error); }
            try { using var timing = Diagnostics.InputPerformance.Measure("refresh.images"); RefreshImagePreviews(); }
            catch (CoreException error) { PresentationWarning("image previews", error); }
            try { RefreshTableInteraction(); }
            catch (CoreException error) { PresentationWarning("table controls", error); }
            if (CurrentPointerLocation() is { } pointer) UpdatePointerRegion(pointer);
            mode.Text = diffBasePane && diffBaseTitle != null ? diffBaseTitle
                : presentation.recording_register != 0 ? $"Recording @{char.ConvertFromUtf32((int)presentation.recording_register)}" : presentation.mode switch {
                VIEM_MODE_INSERT => "INSERT", VIEM_MODE_REPLACE => "REPLACE",
                VIEM_MODE_VISUAL_CHARACTER => "VISUAL", VIEM_MODE_VISUAL_LINE => "V-LINE", VIEM_MODE_VISUAL_BLOCK => "V-BLOCK",
                VIEM_MODE_SELECTION_CHARACTER or VIEM_MODE_SELECTION_LINE or VIEM_MODE_SELECTION_BLOCK => "SELECTION",
                VIEM_MODE_SELECT_CHARACTER => "SELECT", VIEM_MODE_SELECT_LINE => "S-LINE", VIEM_MODE_SELECT_BLOCK => "S-BLOCK",
                VIEM_MODE_COMMAND_LINE => "COMMAND", _ => "NORMAL"
            };
            UpdateLocation();
            scrollUpdating = true;
            vertical.Maximum = viewport.maximum_top; vertical.ViewportSize = Math.Max(1, snapshot.Info.viewport_height); vertical.LargeChange = Math.Max(1, snapshot.Info.viewport_height * .9); vertical.Value = viewport.top;
            horizontal.Maximum = viewport.maximum_left; horizontal.ViewportSize = Math.Max(1, Canvas.ActualWidth); horizontal.Value = viewport.left;
            horizontal.Visibility = viewport.maximum_left > 0 ? Visibility.Visible : Visibility.Collapsed;
            UpdateScrollbarIndicators();
            scrollUpdating = false;
            try { caretRect = CalculateCaret(); }
            catch (CoreException error) { caretRect = new(); PresentationWarning("caret", error); }
            try { RefreshLinkPopup(); }
            catch (CoreException error) { DismissLinkPopup(suppress: false); PresentationWarning("link popup", error); }
            try { RefreshImagePopup(); }
            catch (CoreException error) { DismissImagePopup(suppress: false); PresentationWarning("image popup", error); }
            UpdateCaretHover();
            UpdateCodeBlockLanguageHover();
            try { using (Diagnostics.InputPerformance.Measure("whitespace.export")) whitespace = View.Whitespace(snapshot.Info); }
            catch (CoreException error) { whitespace = null; PresentationWarning("whitespace markers", error); }
            try { RefreshCompletion(); }
            catch (CoreException error) { completion = null; completionBorder.Visibility = Visibility.Collapsed; PresentationWarning("completion popup", error); }
            Microsoft.UI.Xaml.Controls.Canvas.SetLeft(input, Math.Clamp(caretRect.X, 0, Math.Max(0, Canvas.ActualWidth - 2)));
            Microsoft.UI.Xaml.Controls.Canvas.SetTop(input, Math.Clamp(caretRect.Y, 0, Math.Max(0, Canvas.ActualHeight - 24)));
            input.Height = Math.Max(16, caretRect.Height);
            Canvas.Invalidate();
            // PaneReady synchronizes the title and formatting toolbar after
            // the first refresh. Later refreshes must update them immediately.
            if (ready.Task.IsCompleted || diffBasePane) window.UpdateTitle();
            installed = true;
            if (previousNumbers is { } prior && lineNumbers is { } current && prior != current.Enabled)
                window.DiffNumbersChanged(this, current.Enabled);
            if (snapshot.Diagnostics != lastLayoutWarning) {
                lastLayoutWarning = snapshot.Diagnostics;
                if (lastLayoutWarning.Length > 0) SetMessage(lastLayoutWarning);
            }
            if (Document.ConfigurationDiagnostics != lastConfigurationWarning) {
                lastConfigurationWarning = Document.ConfigurationDiagnostics;
                if (lastConfigurationWarning.Length > 0) SetMessage(lastConfigurationWarning);
            }
        }
        catch (Exception e) {
            // Retain geometry only when core still attests to every identity.
            // Keep the current viewport and input mode independently of paint.
            try {
                presentation = View.Presentation; UpdatePointerCursor(); viewport = View.Viewport;
                if (snapshot == null || !CoreView.SameLayout(snapshot.Info.identity, View.LayoutInfo().identity)) snapshot = null;
            } catch { snapshot = null; }
            lineNumbers = null; whitespace = null; caretRect = new(); SetCaretHover(null); DismissLinkPopup(suppress: false); DismissImagePopup(suppress: false);
            InvalidateDrawingCache(); Canvas.Invalidate(); lineNumberCanvas.Invalidate(); Report(e);
        }
        finally {
            refreshing = false; scrollUpdating = false;
            if (refreshPending) { refreshPending = false; DispatcherQueue.TryEnqueue(Refresh); }
        }
        // Mirroring can refine this pane's range as well as its peer's.
        // Both can now publish the refined values in the same UI event.
        if (installed) {
            try { window.DiffLayoutUpdated(this, previousTop != viewport.top, afterLiveEdit); }
            catch (Exception error) { Report(error); }
        }
        FollowCodeWordWrap();
    }

    // Code views share one remembered word-wrap choice with diff mode, off
    // until first set: a view takes it when it starts showing Code, and its
    // changes there become the choice. Text and Markdown keep this view's
    // own wrapping, which resumes when the view leaves Code. Line numbers
    // follow the remembered choice the same way, once one is remembered,
    // except that a split first shows the line numbers it copied from its
    // source view.
    private bool? presentedCode;
    private bool presentedWrap = true, proseWrap = true, proseNumbers, keepsInheritedNumbers;
    private void FollowCodeWordWrap(bool initiallyUnwrappedCode = false)
    {
        if (View == null || disposed) return;
        bool code = View!.State.format == VIEM_FORMAT_CODE;
        bool wrap = (viewport.flags & VIEM_VIEWPORT_STATE_WRAP) != 0;
        bool? previous = presentedCode;
        bool before = presentedWrap;
        bool keepsNumbers = previous == null && keepsInheritedNumbers;
        keepsInheritedNumbers = false;
        presentedCode = code;
        presentedWrap = wrap;
        bool target;
        if (previous == true && code) {
            if (wrap == before) return;
            try { preferences.SetCodeWordWrap(wrap); } catch (Exception error) { SetMessage("Could not remember word wrap. " + error.Message); }
            window.DiffWrapChanged(this, wrap);
            return;
        }
        if (previous == true) {
            target = proseWrap;
            if (View.NumberEnabled != proseNumbers) Run(() => View!.Number(proseNumbers));
        }
        else if (code) {
            proseWrap = initiallyUnwrappedCode || wrap; proseNumbers = View.NumberEnabled; target = preferences.CodeWordWrap;
            bool numbers = diffBasePane || window.IsDiffWindow
                ? preferences.Get("diff", "lineNumbers", true)
                : preferences.Get("code", "lineNumbers", View.NumberEnabled);
            if (!keepsNumbers && View.NumberEnabled != numbers) Run(() => View.Number(numbers));
        }
        else { proseWrap = wrap; return; }
        if (target != wrap) Run(() => {
            View!.Wrap(target);
            // A held view skips the Changed refresh that would normally
            // record this choice. Don't mirror it back as a user change.
            if (installingDocument || DeferringDiffPresentation) presentedWrap = target;
        });
    }

    /// Give this view `wrap`; in Code, that is also the remembered choice.
    internal void SetWordWrap(bool wrap)
    {
        if (View == null || ((viewport.flags & VIEM_VIEWPORT_STATE_WRAP) != 0) == wrap) return;
        Run(() => View!.Wrap(wrap));
    }
    private void PresentationWarning(string name, CoreException error)
    {
        string warning = $"Could not display {name}. {error.Message}";
        if (optionalPresentationWarnings.Count >= 8) optionalPresentationWarnings.Clear();
        if (optionalPresentationWarnings.Add(warning)) SetMessage(warning);
    }
    private void RefreshCompletion()
    {
        var next = View!.Completion();
        completionBorder.Visibility = (next.Info.flags & (VIEM_COMPLETION_ACTIVE | VIEM_COMPLETION_HAS_ANCHOR)) == (VIEM_COMPLETION_ACTIVE | VIEM_COMPLETION_HAS_ANCHOR) ? Visibility.Visible : Visibility.Collapsed;
        if (completionBorder.Visibility == Visibility.Collapsed) { completion = null; return; }
        if (completion == null || completion.Info.generation != next.Info.generation) completionList.ItemsSource = next.Items;
        completionList.SelectedIndex = (int)next.Info.selected_index;
        completion = next;
        var anchor = next.Info.anchor_rect;
        completionBorder.Background = new SolidColorBrush(preferences.Theme.StatusBackground); completionBorder.BorderBrush = new SolidColorBrush(preferences.Theme.StatusForeground);
        Microsoft.UI.Xaml.Controls.Canvas.SetLeft(completionBorder, Math.Clamp(anchor.x - viewport.left, 0, Math.Max(0, Canvas.ActualWidth - 280)));
        double y = anchor.y + anchor.height - viewport.top;
        if (y + 220 > Canvas.ActualHeight) y = Math.Max(0, anchor.y - viewport.top - 220);
        Microsoft.UI.Xaml.Controls.Canvas.SetTop(completionBorder, y);
    }
    private Rect CalculateCaret() => CalculateCaret(presentation.mode, presentation.caret_shape, presentation.caret_utf8_start,
        () => View!.CaretGeometry(), View?.Composing == true);
    private Rect CalculateCaret(uint mode, uint shape, ulong offset, Func<ViemLayoutCaretGeometry> geometry, bool composing = false, float? fontEnWidth = null)
    {
        if (View == null || snapshot == null) return new();
        bool thin = composing || mode == VIEM_MODE_INSERT || CoreView.IsTextSelectionMode(mode);
        if (!thin && shape == VIEM_CARET_SHAPE_CELL)
        {
            var cluster = snapshot.Clusters.FirstOrDefault(c => c.text_start <= offset && c.text_end > offset);
            if (cluster.text_end > cluster.text_start) return OffsetRect(cluster.typographic_bounds, viewport);
        }
        try
        {
            var caret = geometry(); var rect = OffsetRect(caret.rect, viewport);
            // Boundary identifies occupancy, not the native caret form. An
            // empty Normal/Visual cell still has the typing font's half-em.
            double width = thin ? 2 : Math.Ceiling(Math.Max(1,
                (fontEnWidth ?? View.FontEnWidth(snapshot.Info.identity.document_revision)) * viewport.scale));
            return new(rect.X, rect.Y, width, Math.Max(1, rect.Height));
        }
        catch (CoreException error) when (error.Status == VIEM_STATUS_OUTSIDE_LAYOUT_COVERAGE)
        { return new(); } // A manually scrolled viewport need not contain the caret.
    }
    internal void CaretHoverFocusChanged()
    {
        SynchronizeBlink();
        if (!window.IsWindowActive) { CancelPointerSelection(); pointerClickCount = 0; caretHoverLocation = null; SetCaretHover(null); DismissLinkPopup(suppress: false); if (!PickingImageLocation) DismissImagePopup(suppress: false); }
        else if (View != null) Run(() => { RefreshLinkPopup(); RefreshImagePopup(); });
    }
    internal void MoveCaretHover(Point point)
    {
        caretHoverLocation = point;
        if (caretHoverSuppressedAt is Point origin
            && Math.Max(Math.Abs(point.X - origin.X), Math.Abs(point.Y - origin.Y)) > MinimumDragDistance)
            caretHoverSuppressedAt = null;
        UpdateCaretHover();
    }
    internal void SuppressCaretHoverForInput()
    {
        pointerClickCount = 0;
        // If no hover event arrived yet, remember the live pointer position so
        // the first imperceptible move after typing cannot show the preview.
        caretHoverSuppressedAt = caretHoverLocation ?? CurrentPointerLocation();
        SetCaretHover(null);
    }
    private void SetCaretHover(Rect? rect)
    {
        if (CaretHoverRectangle == rect) return;
        CaretHoverRectangle = rect; Canvas.Invalidate();
    }
    private void UpdateCaretHover()
    {
        if (!preferences.CaretHoverEffect || caretHoverSuppressedAt != null || pressedPointer != null
            || composing || View == null || View.Composing || snapshot == null || !window.IsWindowActive
            || completionBorder.Visibility == Visibility.Visible || caretHoverLocation is not Point point
            || point.X < 0 || point.Y < 0 || point.X >= Canvas.ActualWidth || point.Y >= Canvas.ActualHeight)
        { SetCaretHover(null); return; }
        try {
            var preview = View.PointerCaret((float)point.X + viewport.left, (float)point.Y + viewport.top, snapshot.Info);
            if ((preview.flags & VIEM_POINTER_CARET_CURRENT) != 0) { SetCaretHover(null); return; }
            var rect = CalculateCaret(preview.mode, preview.caret_shape, preview.text_start,
                () => View.CaretGeometryAt(preview.text_start, preview.affinity, snapshot.Info), fontEnWidth: preview.font_en_width);
            caretHoverMode = preview.mode;
            if (preview.mode == VIEM_MODE_INSERT) rect = new(rect.X, rect.Y, 2, rect.Height);
            else if (preview.mode == VIEM_MODE_REPLACE) rect = new(rect.X, rect.Bottom - 2, Math.Max(6, rect.Width), 2);
            SetCaretHover(rect.Height > 0 ? rect : null);
        } catch (CoreException) { SetCaretHover(null); } // Await the next exact presentation.
    }
    private static Color Color(ViemRgba c) => global::Windows.UI.Color.FromArgb((byte)Math.Clamp(c.alpha * 255, 0, 255), (byte)Math.Clamp(c.red * 255, 0, 255), (byte)Math.Clamp(c.green * 255, 0, 255), (byte)Math.Clamp(c.blue * 255, 0, 255));
    private static Rect OffsetRect(ViemLayoutRect r, ViemViewportState v) => new(r.x - v.left, r.y - v.top, Math.Max(0, r.width), Math.Max(0, r.height));
    private void ClearCanvasBackground(CanvasDrawingSession drawing) => drawing.Clear(
        snapshot != null && (snapshot.Paint.flags & VIEM_LAYOUT_PAINT_DEFAULT_CANVAS) == 0
            ? Color(snapshot.Paint.canvas_background) : preferences.Theme.Background);
    internal void Draw(CanvasDrawingSession drawing)
    {
        using var measurement = Diagnostics.InputPerformance.Measure(diffBasePane ? "draw.base" : "draw");
        var theme = preferences.Theme;
        ClearCanvasBackground(drawing);
        if (snapshot == null || View == null) return;
        using var viewportClip = drawing.CreateLayer(1, new Rect(0, 0, PaintViewportWidth, Canvas.ActualHeight));
        EnsureDrawingCache();
        // Source highlights, selection, then text: preserve the original layering.
        var scrollOffset = new System.Numerics.Vector2(drawnViewport.left - viewport.left, drawnViewport.top - viewport.top);
        drawing.DrawImage(cachedBackground, scrollOffset);
        DrawCodeBlockLanguages(drawing);
        if (tableSelection.active == 0) foreach (var rectangle in snapshot.Selection) drawing.FillRectangle(OffsetRect(rectangle.rect, viewport), theme.Selection);
        DrawTableSelection(drawing, theme.Selection);
        drawing.DrawImage(cachedText, scrollOffset);
        DrawCheckboxes(drawing);
        DrawAlerts(drawing);
        DrawInlineImages(drawing);
        if (CaretHoverRectangle is Rect hover && window.IsWindowActive) {
            var color = theme.Caret; color.A = (byte)Math.Round(color.A * .2);
            if (caretHoverMode is VIEM_MODE_INSERT or VIEM_MODE_REPLACE) drawing.FillRectangle(hover, color);
            else drawing.DrawRectangle(new Rect(hover.X + .5, hover.Y + .5, Math.Max(0, hover.Width - 1), Math.Max(0, hover.Height - 1)), color, 1);
        }
        bool focused = active && window.IsWindowActive && input.FocusState != FocusState.Unfocused;
        if (caretRect.Height > 0 && !CaretIsOnInlineImage() && presentation.mode != VIEM_MODE_COMMAND_LINE && (!focused || caretVisible))
        {
            Rect caret = caretRect;
            if (presentation.mode == VIEM_MODE_REPLACE && !View.Composing) caret = new(caret.X, caret.Bottom - 2, Math.Max(6, caret.Width), 2);
            if (!focused) { var color = theme.Caret; color.A = 191; drawing.DrawRectangle(caret, color, 1); }
            else if (View.Composing || presentation.caret_shape == VIEM_CARET_SHAPE_BOUNDARY || presentation.mode == VIEM_MODE_REPLACE) drawing.FillRectangle(caret, theme.Caret);
            else if (snapshot.Clusters.Any(c => c.text_start < presentation.caret_utf8_end && c.text_end > presentation.caret_utf8_start && View.Provider.IsColorGlyph(c.render_run)))
            {
                var translucent = theme.Caret; translucent.A = 85; drawing.FillRectangle(caret, translucent); drawing.DrawRectangle(caret, theme.Caret, 1);
            }
            else
            {
                drawing.FillRectangle(caret, theme.Caret);
                using var clip = drawing.CreateLayer(1, caret);
                double L(byte b) { double v = b / 255.0; return v <= .04045 ? v / 12.92 : Math.Pow((v + .055) / 1.055, 2.4); }
                double luminance = .2126 * L(theme.Caret.R) + .7152 * L(theme.Caret.G) + .0722 * L(theme.Caret.B);
                var contrast = (luminance + .05) / .05 >= 1.05 / (luminance + .05) ? Microsoft.UI.Colors.Black : Microsoft.UI.Colors.White;
                foreach (var c in snapshot.Clusters)
                {
                    var ink = OffsetRect(c.ink_bounds, viewport);
                    if (ink.Right < caret.X - 1 || ink.X > caret.Right + 1 || ink.Bottom < caret.Y - 1 || ink.Y > caret.Bottom + 1) continue;
                    var row = snapshot.Rows.First(r => r.row_index == c.row_index);
                    View.Provider.Draw(drawing, c.render_run, new(c.x - viewport.left, row.baseline - viewport.top), contrast);
                }
            }
        }
    }
    private ViemTextPaint PaintFor(ulong offset)
    {
        var runs = snapshot!.PaintRuns;
        int lo = 0, hi = runs.Length;
        while (lo < hi) { int mid = lo + (hi - lo) / 2; if (runs[mid].text_start <= offset) lo = mid + 1; else hi = mid; }
        return lo > 0 && runs[lo - 1].text_end > offset ? runs[lo - 1].paint : snapshot.Paint.default_paint;
    }
    private (double X, double Y) DragScrollDelta()
    {
        if (disposed || View == null || !active || !window.IsWindowActive || !dragging) return (0, 0);
        double dy = dragPoint.Y < 0 ? Math.Max(-60, dragPoint.Y) : dragPoint.Y > Canvas.ActualHeight ? Math.Min(60, dragPoint.Y - Canvas.ActualHeight) : 0;
        double dx = gutterSelectionDragging ? 0 : dragPoint.X < 0 ? Math.Max(-60, dragPoint.X) : dragPoint.X > Canvas.ActualWidth ? Math.Min(60, dragPoint.X - Canvas.ActualWidth) : 0;
        return (dx, dy);
    }
    private void SynchronizeDragScroll()
    {
        var delta = DragScrollDelta();
        if (delta.X != 0 || delta.Y != 0) { if (!dragScroll.IsEnabled) dragScroll.Start(); }
        else dragScroll.Stop();
    }
    private void AdvanceDragScroll()
    {
#if DEBUG
        DragScrollCallbacksForTesting++;
#endif
        var (dx, dy) = DragScrollDelta();
        if (dx == 0 && dy == 0 || View == null) { dragScroll.Stop(); return; }
        try {
            RefreshScrollGeometry();
            View.Scroll(View.Viewport.left + (float)dx, View.Viewport.top + (float)dy);
            if (gutterSelectionDragging) View.SelectPointerRow((float)Math.Clamp(dragPoint.Y, 0, Math.Max(0, Canvas.ActualHeight - 0.5)), true);
            else if (tableColumnGesture != null) DragTableColumns(dragPoint);
            else if (wordSelectionDragging || !DragTableCells(dragPoint)) View.Place((float)Math.Clamp(dragPoint.X, 0, Canvas.ActualWidth), (float)Math.Clamp(dragPoint.Y, 0, Canvas.ActualHeight), true, wordSelectionDragging);
            SynchronizeDragScroll();
        }
        catch { CancelPointerSelection(); throw; }
    }
#if DEBUG
    internal bool DragScrollScheduledForTesting => dragScroll.IsEnabled;
    internal int DragScrollCallbacksForTesting { get; private set; }
    internal bool CaretBlinkScheduledForTesting => blink.IsEnabled;
    internal void SetDragScrollForTesting(Point point, bool rows = false)
    {
        dragging = true; gutterSelectionDragging = rows; dragPoint = point;
        SynchronizeDragScroll();
    }
    internal void CancelPointerSelectionForTesting() => CancelPointerSelection();
#endif
    public void Dispose()
    {
        if (disposed) return; disposed = true; ready.TrySetCanceled(); blink.Stop(); mapping.Stop(); dragScroll.Stop(); outputTimer.Stop();
        DismissCodeBlockLanguageMenu();
        DismissLinkPopup(suppress: false); DismissImagePopup(suppress: false);
        ResetImagePreviews();
        preferences.Changed -= PreferencesChanged; Document.Changed -= DocumentChanged; ClipboardFormats.ContentChanged -= ClipboardChanged;
        if (View != null) View.ZoomChanged -= RememberZoom;
        if (OperatingSystem.IsWindowsVersionAtLeast(10, 0, 18362)) scrollbarSettings.AutoHideScrollBarsChanged -= ScrollBarPreferenceChanged;
        InvalidateDrawingCache();
        CancelPointerSelection();
        statusPointer = null; statusPointerSource = null; statusDragging = statusSelectingOutput = false;
        statusDragTarget = null; statusDragNeedsSplit = false;
        status.ReleasePointerCaptures();
        ProtectedCursor = null; gutterCursor?.Dispose(); columnCursor?.Dispose(); textArrowCursor.Dispose(); textInsertionCursor.Dispose();
        ClearNumberLayouts(); ClearStatusText(); View?.Dispose(); View = null; prompt.Dispose(); status.Dispose(); statusBox.RemoveFromVisualTree(); statusTextCanvas.RemoveFromVisualTree(); lineNumberCanvas.RemoveFromVisualTree(); scrollbarPaint.RemoveFromVisualTree(); Canvas.RemoveFromVisualTree();
    }
}
