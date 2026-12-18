using Microsoft.Graphics.Canvas;
using Microsoft.Graphics.Canvas.UI.Xaml;
using Microsoft.Graphics.Canvas.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Input;
using Viem.Windows.Core;
using Windows.Foundation;

namespace Viem.Windows.Editor;

internal sealed partial class EditorPane
{
    private readonly CanvasControl lineNumberCanvas = new() { Width = 0, Visibility = Visibility.Collapsed };
    private LineNumberSnapshot? lineNumbers;
    private ChromeStyle? lineNumberStyle, currentLineNumberStyle;
    private ChromeStyle? diffNumberStyle, currentDiffNumberStyle;
    private sealed record NumeralMeasurement(ChromeStyle Style, float Width);
    private readonly NumeralMeasurement?[] numberMeasurements = new NumeralMeasurement?[4];
    private readonly record struct GutterStyleKey(ulong Document, ulong StyleRevision, ulong Environment, ulong Metrics,
        float Scale, uint Underlay, int Digits, global::Windows.UI.Color Foreground, global::Windows.UI.Color Background);
    private GutterStyleKey? gutterStyleKey;
    private (ulong Environment, ulong Generation) numberMetrics;
    private sealed record NumberGlyphLayout(CanvasTextLayout Layout, float FontSize);
    private readonly Dictionary<(ulong Line, uint StyleFlags, float Height), NumberGlyphLayout> numberLayouts = [];
    private const uint DiffMask = Interop.Native.VIEM_LINE_NUMBER_DIFF_ADDED | Interop.Native.VIEM_LINE_NUMBER_DIFF_REMOVED;
    internal double GutterWidth => lineNumberCanvas.Width;
#if DEBUG
    internal ulong PaintedNumberDocumentForTesting { get; private set; }
    internal int NumeralMeasurements { get; private set; }
    internal int GutterStyleResolutions { get; private set; }
    internal LineNumberSnapshot? LineNumbersForTesting => lineNumbers;
    internal readonly record struct DrawnLineNumber(ulong Line, Rect Available, Rect Text, float FontSize);
    internal List<DrawnLineNumber> DrawnLineNumbers { get; } = [];
    internal void DrawLineNumbersForTesting(CanvasDrawingSession drawing) => DrawLineNumbers(drawing);
    internal static void DrawLineNumberBoxesForTesting(CanvasDrawingSession drawing, double width, double height,
        float viewportTop, Viem.Windows.Interop.ViemLineNumberRegion[] regions, ChromeStyle normal, ChromeStyle current)
    {
        drawing.Clear(Microsoft.UI.Colors.Transparent);
        PaintNumberBoxes(drawing, width, height, viewportTop, regions, normal, current);
    }
#endif

    private void BuildLineNumbers()
    {
        Children.Add(lineNumberCanvas);
        AutomationProperties.SetName(lineNumberCanvas, "Physical source line numbers");
        lineNumberCanvas.Draw += (_, args) => Run(() => DrawLineNumbers(args.DrawingSession));
        lineNumberCanvas.CreateResources += (_, _) => {
            Array.Clear(numberMeasurements);
            gutterStyleKey = null;
            ClearNumberLayouts();
            if (View != null) Run(Refresh);
        };
        lineNumberCanvas.PointerEntered += (_, _) => { pointerOverGutter = true; pointerOverText = false; UpdatePointerCursor(); };
        lineNumberCanvas.PointerExited += (_, _) => { pointerOverGutter = false; UpdatePointerCursor(); };
        lineNumberCanvas.PointerPressed += (_, args) => {
            if (View == null || !args.GetCurrentPoint(lineNumberCanvas).Properties.IsLeftButtonPressed) return;
            Run(() => BeginGutterSelection(lineNumberCanvas, args));
        };
        lineNumberCanvas.PointerMoved += (_, args) => ContinueGutterSelection(args);
        lineNumberCanvas.PointerReleased += (_, args) => {
            if (pressedPointer == args.Pointer.PointerId) EndPointerSelection(lineNumberCanvas, args);
        };
        lineNumberCanvas.PointerCaptureLost += (_, args) => {
            if (pressedPointer == args.Pointer.PointerId) EndPointerSelection(lineNumberCanvas, args);
        };
        lineNumberCanvas.PointerWheelChanged += (_, args) => {
            if (View == null) return;
            var point = args.GetCurrentPoint(lineNumberCanvas);
            Run(() => { RefreshScrollGeometry(); View.Scroll(View.Viewport.left, View.Viewport.top - point.Properties.MouseWheelDelta / 120f * 60); });
            args.Handled = true;
        };
    }

    private void BeginGutterSelection(UIElement owner, PointerRoutedEventArgs args)
    {
        if (View == null) return;
        pointerClickCount = 0;
        DismissLinkPopup(suppress: false); DismissImagePopup(suppress: false); DismissCommandOutput(false);
        caretHoverLocation = null; SetCaretHover(null); MoveCodeBlockLanguageHover(null);
        if (composing) { compositionRejected = true; ClearInput(); }
        tableCellDrag = false; tableDragAnchor = null; tableDragIdentity = null;
        tablePrefersColumns = false; DismissTableWidget(); FocusEditor();
        dragPoint = args.GetCurrentPoint(Canvas).Position;
        View.SelectPointerRow((float)dragPoint.Y);
        wordSelectionDragging = false;
        gutterSelectionDragging = dragging = true;
        pressedPointer = args.Pointer.PointerId;
        if (!owner.CapturePointer(args.Pointer)) { pressedPointer = null; gutterSelectionDragging = dragging = false; }
        SynchronizeDragScroll();
        UpdatePointerCursor(); args.Handled = true; ResetBlink();
    }
    private void ContinueGutterSelection(PointerRoutedEventArgs args)
    {
        if (!gutterSelectionDragging || pressedPointer != args.Pointer.PointerId || View == null) return;
        var point = args.GetCurrentPoint(Canvas);
        if (!point.Properties.IsLeftButtonPressed) {
            EndPointerSelection(Canvas, args); lineNumberCanvas.ReleasePointerCapture(args.Pointer); return;
        }
        dragPoint = point.Position;
        SynchronizeDragScroll();
        Run(() => View.SelectPointerRow((float)Math.Clamp(dragPoint.Y, 0, Math.Max(0, Canvas.ActualHeight - 0.5)), true));
        UpdatePointerCursor(); args.Handled = true;
    }
    private void EndPointerSelection(UIElement owner, PointerRoutedEventArgs args)
    {
        bool selectedRowsOrColumns = gutterSelectionDragging || tableColumnGesture != null;
        pressedPointer = null; checkboxPress = null; gutterSelectionDragging = dragging = wordSelectionDragging = false;
        dragScroll.Stop();
        owner.ReleasePointerCapture(args.Pointer);
        // Controls for selected rows or columns appear once the gesture ends.
        if (selectedRowsOrColumns) EndTableColumnSelection();
        UpdatePointerRegion(args.GetCurrentPoint(Canvas).Position); args.Handled = true;
    }

    private void CancelPointerSelection()
    {
        // Activation and replacement must retire the gesture immediately,
        // even if the native capture-lost notification has not arrived yet.
        pressedPointer = null; checkboxPress = null;
        gutterSelectionDragging = dragging = wordSelectionDragging = false;
        tableColumnGesture = null; tableCellDrag = false;
        tableDragAnchor = null; tableDragIdentity = null;
        dragScroll.Stop();
        Canvas.ReleasePointerCaptures(); lineNumberCanvas.ReleasePointerCaptures();
        UpdatePointerCursor();
    }

    private void RefreshLineNumbers()
    {
        if (View == null || snapshot == null) return;
        lineNumbers = View.LineNumbers(snapshot.Info.identity);
        if (!lineNumbers.Enabled) { gutterStyleKey = null; SetGutterWidth(0); return; }
        SizeGutter(lineNumbers.Info, lineNumbers.Info.flags & DiffMask, viewport.scale);
    }

    // Before sync there are no diff bands yet. Measure the two styles
    // for this side and validate the actual underlay on the first refresh.
    private void ReserveDiffGutter()
    {
        if (View == null || !View.NumberEnabled) return;
        uint side = diffBasePane ? Interop.Native.VIEM_LINE_NUMBER_DIFF_REMOVED : Interop.Native.VIEM_LINE_NUMBER_DIFF_ADDED;
        try { SizeGutter(View.LineNumberInfo(), side, View.Viewport.scale); }
        catch (Interop.CoreException) { /* The first refresh retries with the synchronized geometry. */ }
    }

    private void SizeGutter(Interop.ViemLineNumberSnapshotInfo info, uint side, float scale)
    {
        if (View == null) return;
        var identity = View.StyleIdentity();
        var theme = preferences.Theme;
        int digits = DecimalDigits(info.source_line_count);
        ulong environment = info.identity.measurement_environment_id, metrics = View.Provider.Generation;
        var key = new GutterStyleKey(identity.document_id, identity.style_sheet_revision, environment, metrics,
            scale, side, digits, theme.Foreground, theme.Background);
        if (gutterStyleKey == key) { lineNumberCanvas.Invalidate(); return; }

#if DEBUG
        GutterStyleResolutions++;
#endif
        var sheet = View.Styles(identity, gutterUnderlay: Interop.Native.VIEM_LINE_NUMBER_PLAIN);
        var fallback = ChromeStyle.Fallback(theme.Foreground, theme.Background);
        var normal = ChromeStyle.ResolveLineNumber(sheet, current: false, fallback);
        var current = ChromeStyle.ResolveLineNumber(sheet, current: true, normal);
        lineNumberStyle = normal.Scaled(scale);
        currentLineNumberStyle = current.Scaled(scale);
        diffNumberStyle = currentDiffNumberStyle = null;
        if (side != 0) {
            var diffSheet = View.Styles(sheet.Identity, gutterUnderlay: side);
            var changed = ChromeStyle.ResolveLineNumber(diffSheet, current: false, fallback);
            diffNumberStyle = changed.Scaled(scale);
            currentDiffNumberStyle = ChromeStyle.ResolveLineNumber(diffSheet, current: true, changed).Scaled(scale);
        }
        if (numberMetrics != (environment, metrics)) {
            Array.Clear(numberMeasurements);
            numberMetrics = (environment, metrics);
        }
        float Width(ChromeStyle? style, int slot) {
            if (style == null) return 0;
            var measurement = numberMeasurements[slot];
            if (measurement == null || measurement.Style.FontIdentity != style.FontIdentity) {
                ClearNumberLayouts();
                measurement = Array.Find(numberMeasurements, m => m?.Style.FontIdentity == style.FontIdentity)
                    ?? new NumeralMeasurement(style, MaxNumeralWidth(style));
                numberMeasurements[slot] = measurement;
            }
            return digits * measurement.Width + style.Margin.Horizontal + style.Padding.Horizontal + style.Border.Horizontal;
        }
        SetGutterWidth(Math.Ceiling(Math.Max(Math.Max(Width(lineNumberStyle, 0), Width(currentLineNumberStyle, 1)),
            Math.Max(Width(diffNumberStyle, 2), Width(currentDiffNumberStyle, 3)))));
        gutterStyleKey = key;
        lineNumberCanvas.Invalidate();
    }

    internal static int DecimalDigits(ulong lineCount)
    {
        int count = 1;
        while (lineCount >= 10) { lineCount /= 10; count++; }
        return count;
    }

    private float MaxNumeralWidth(ChromeStyle style)
    {
#if DEBUG
        NumeralMeasurements++;
#endif
        float width = 0;
        for (char digit = '0'; digit <= '9'; digit++) {
            using var layout = style.Layout(Canvas.Device, digit.ToString());
            width = Math.Max(width, (float)layout.LayoutBounds.Width);
        }
        return width;
    }

    private void SetGutterWidth(double width)
    {
        if (lineNumberCanvas.Width == width) return;
        double old = lineNumberCanvas.Width;
        if (window.AdjustForGutter(this, width - old) && !ready.Task.IsCompleted) {
            // The native window has already grown, but XAML can arrange
            // the new gutter once against the old client width. Keep the
            // measured canvas until that resize reaches the dispatcher.
            Canvas.MinWidth = Canvas.ActualWidth;
            if (!DispatcherQueue.TryEnqueue(Microsoft.UI.Dispatching.DispatcherQueuePriority.Low,
                () => { if (!disposed) Canvas.MinWidth = 0; })) Canvas.MinWidth = 0;
        }
        lineNumberCanvas.Width = width;
        lineNumberCanvas.Visibility = width > 0 ? Visibility.Visible : Visibility.Collapsed;
        InvalidateMeasure();
    }

    private void DrawLineNumbers(CanvasDrawingSession drawing)
    {
#if DEBUG
        PaintedNumberDocumentForTesting = 0;
        DrawnLineNumbers.Clear();
#endif
        drawing.Clear(Microsoft.UI.Colors.Transparent);
        if (lineNumbers?.Enabled != true || lineNumberStyle == null || currentLineNumberStyle == null || View == null
            || !View.LineNumbersAreCurrent(lineNumbers.Info)) return;
        PaintNumberBoxes(drawing, GutterWidth, lineNumberCanvas.ActualHeight, lineNumbers.Info.viewport.y,
            lineNumbers.Regions, lineNumberStyle, currentLineNumberStyle, diffNumberStyle, currentDiffNumberStyle);
        foreach (var region in lineNumbers.Regions) {
            var style = NumberStyle(region, lineNumberStyle, currentLineNumberStyle, diffNumberStyle, currentDiffNumberStyle);
            // Typography uses the exact full physical band, independently of the
            // paint-only pixel partition used for backgrounds and borders.
            var bounds = NumberBox(region, style, GutterWidth, lineNumbers.Info.viewport.y);
            if (bounds.Height <= 0 || bounds.Width <= 0) continue;
            double availableHeight = Math.Max(0, bounds.Height - style.Border.Vertical - style.Padding.Vertical);
            double availableWidth = Math.Max(0, bounds.Width - style.Border.Horizontal - style.Padding.Horizontal);
            if (availableHeight <= 0 || availableWidth <= 0) continue;
            var glyph = NumberLayout(region.source_line, region.flags & (Interop.Native.VIEM_LINE_NUMBER_REGION_CURRENT | DiffMask), style, (float)availableHeight);
            var layout = glyph.Layout;
            double textWidth = layout.LayoutBounds.Width;
            double left = bounds.X + style.Border.Left + style.Padding.Left;
            uint alignment = style.BaseDirection == Viem.Windows.Interop.Native.VIEM_TEXT_DIRECTION_RIGHT_TO_LEFT
                ? style.Alignment switch { 1 => 2u, 2 => 1u, _ => style.Alignment } : style.Alignment;
            left += alignment switch { 2 => Math.Max(0, availableWidth - textWidth), 3 => Math.Max(0, (availableWidth - textWidth) / 2), _ => 0 };
            double y = bounds.Y + style.Border.Top + style.Padding.Top + (availableHeight - layout.LayoutBounds.Height) / 2;
            using var clip = drawing.CreateLayer(1, NumberPaintBounds(bounds, drawing.Dpi, GutterWidth, lineNumberCanvas.ActualHeight));
            using var textClip = drawing.CreateLayer(1, new Rect(bounds.X + style.Border.Left + style.Padding.Left,
                bounds.Y + style.Border.Top + style.Padding.Top, availableWidth, availableHeight));
            drawing.DrawTextLayout(layout, (float)(left - layout.LayoutBounds.X), (float)(y - layout.LayoutBounds.Y), style.Foreground);
#if DEBUG
            PaintedNumberDocumentForTesting = lineNumbers.Info.identity.document_id;
            DrawnLineNumbers.Add(new(region.source_line,
                new(bounds.X + style.Border.Left + style.Padding.Left, bounds.Y + style.Border.Top + style.Padding.Top, availableWidth, availableHeight),
                new(left, y, textWidth, layout.LayoutBounds.Height), glyph.FontSize));
#endif
        }
    }

    private static void PaintNumberBoxes(CanvasDrawingSession drawing, double width, double height, float viewportTop,
        IReadOnlyList<Viem.Windows.Interop.ViemLineNumberRegion> regions, ChromeStyle normal, ChromeStyle current,
        ChromeStyle? diffNormal = null, ChromeStyle? diffCurrent = null)
    {
        // Fill the ordinary column through the gaps, then each line box once.
        // Partition on one device-pixel grid before subtraction, clipping, or
        // filling. Independently antialiased adjacent edges lose coverage and
        // leave seams, particularly when scrolling at fractional DPI or zoom.
        var rawBaseBox = new Rect(normal.Margin.Left, 0, Math.Max(0, width - normal.Margin.Horizontal), height);
        var baseBox = NumberPaintBounds(rawBaseBox, drawing.Dpi, width, height);
        var gaps = new List<Rect> { baseBox };
        var boxes = new List<(ChromeStyle Style, Rect Raw, Rect Paint)>(regions.Count);
        foreach (var region in regions) {
            var style = NumberStyle(region, normal, current, diffNormal, diffCurrent);
            var raw = NumberBox(region, style, width, viewportTop);
            var hole = NumberPaintBounds(raw, drawing.Dpi, width, height);
            boxes.Add((style, raw, hole));
            for (int index = gaps.Count - 1; index >= 0; index--) {
                var area = gaps[index];
                double left = Math.Max(area.Left, hole.Left), right = Math.Min(area.Right, hole.Right);
                double top = Math.Max(area.Top, hole.Top), bottom = Math.Min(area.Bottom, hole.Bottom);
                if (right <= left || bottom <= top) continue;
                gaps.RemoveAt(index);
                if (top > area.Top) gaps.Add(new(area.Left, area.Top, area.Width, top - area.Top));
                if (bottom < area.Bottom) gaps.Add(new(area.Left, bottom, area.Width, area.Bottom - bottom));
                if (left > area.Left) gaps.Add(new(area.Left, top, left - area.Left, bottom - top));
                if (right < area.Right) gaps.Add(new(right, top, area.Right - right, bottom - top));
            }
        }
        var antialiasing = drawing.Antialiasing;
        drawing.Antialiasing = CanvasAntialiasing.Aliased;
        try {
            var gapStyle = normal with { Border = normal.Border with { Top = 0, Bottom = 0 } };
            foreach (var gap in gaps) {
                if (gap.Width <= 0 || gap.Height <= 0) continue;
                using var gapClip = drawing.CreateLayer(1, gap);
                PaintNumberBox(drawing, rawBaseBox, baseBox, gapStyle);
            }
            foreach (var box in boxes) {
                if (box.Paint.Width <= 0 || box.Paint.Height <= 0) continue;
                PaintNumberBox(drawing, box.Raw, box.Paint, box.Style);
            }
        } finally { drawing.Antialiasing = antialiasing; }
    }

    private static Rect NumberBox(Viem.Windows.Interop.ViemLineNumberRegion region, ChromeStyle style, double width, float viewportTop)
    {
        double top = (double)region.top - viewportTop + style.Margin.Top;
        double bottom = (double)region.bottom - viewportTop - style.Margin.Bottom;
        return new(style.Margin.Left, top, Math.Max(0, width - style.Margin.Horizontal), Math.Max(0, bottom - top));
    }

    private static bool IsCurrentNumber(Viem.Windows.Interop.ViemLineNumberRegion region)
        => (region.flags & Viem.Windows.Interop.Native.VIEM_LINE_NUMBER_REGION_CURRENT) != 0;

    private static ChromeStyle NumberStyle(Interop.ViemLineNumberRegion region, ChromeStyle normal, ChromeStyle current,
        ChromeStyle? diffNormal, ChromeStyle? diffCurrent) => (region.flags & DiffMask) == 0
        ? (IsCurrentNumber(region) ? current : normal)
        : (IsCurrentNumber(region) ? diffCurrent ?? current : diffNormal ?? normal);

    private static double NumberPaintEdge(double value, float dpi)
        => Math.Round(value * dpi / 96, MidpointRounding.AwayFromZero) * 96 / dpi;

    internal static Rect NumberPaintBounds(Rect raw, float dpi, double? canvasWidth = null, double? canvasHeight = null)
    {
        // Every side sharing an outer canvas edge uses its enclosing pixel.
        // Rounding only a preceding box's bottom/right upward would overlap a
        // following box whose top/left names that very same boundary.
        double Edge(double value, double? extent) => extent == value
            ? Math.Ceiling(value * dpi / 96) * 96 / dpi : NumberPaintEdge(value, dpi);
        double left = Edge(raw.Left, canvasWidth), top = Edge(raw.Top, canvasHeight);
        if (raw.Width <= 0 || raw.Height <= 0) return new(left, top, 0, 0);
        double right = Edge(raw.Right, canvasWidth), bottom = Edge(raw.Bottom, canvasHeight);
        // The control may end partway through its last physical pixel. Include
        // that pixel at the outer canvas edge, while authored margin edges keep
        // the ordinary nearest-pixel policy used by the interior partition.
        return new(left, top, Math.Max(0, right - left), Math.Max(0, bottom - top));
    }

    private static void PaintNumberBox(CanvasDrawingSession drawing, Rect raw, Rect bounds, ChromeStyle style)
    {
        if (style.Background.A > 0) drawing.FillRectangle(bounds, style.Background);
        double left = style.Border.Left > 0 ? Math.Clamp(NumberPaintEdge(raw.Left + style.Border.Left, drawing.Dpi), bounds.Left, bounds.Right) : bounds.Left;
        double right = style.Border.Right > 0 ? Math.Clamp(NumberPaintEdge(raw.Right - style.Border.Right, drawing.Dpi), left, bounds.Right) : bounds.Right;
        double top = style.Border.Top > 0 ? Math.Clamp(NumberPaintEdge(raw.Top + style.Border.Top, drawing.Dpi), bounds.Top, bounds.Bottom) : bounds.Top;
        double bottom = style.Border.Bottom > 0 ? Math.Clamp(NumberPaintEdge(raw.Bottom - style.Border.Bottom, drawing.Dpi), top, bounds.Bottom) : bounds.Bottom;
        // Vertical edges own corners. The horizontal center strips complete one
        // partition, even when a short box cannot fit all declared border widths.
        if (style.Border.Left > 0 && left > bounds.Left)
            drawing.FillRectangle(new Rect(bounds.Left, bounds.Top, left - bounds.Left, bounds.Height), style.LeftBorder);
        if (style.Border.Right > 0 && right < bounds.Right)
            drawing.FillRectangle(new Rect(right, bounds.Top, bounds.Right - right, bounds.Height), style.RightBorder);
        if (style.Border.Top > 0 && top > bounds.Top && right > left)
            drawing.FillRectangle(new Rect(left, bounds.Top, right - left, top - bounds.Top), style.TopBorder);
        if (style.Border.Bottom > 0 && bottom < bounds.Bottom && right > left)
            drawing.FillRectangle(new Rect(left, bottom, right - left, bounds.Bottom - bottom), style.BottomBorder);
    }

    private NumberGlyphLayout NumberLayout(ulong line, uint styleFlags, ChromeStyle style, float height)
    {
        var key = (line, styleFlags, height);
        if (numberLayouts.TryGetValue(key, out var retained)) return retained;
        if (numberLayouts.Count >= 512) ClearNumberLayouts();
        string text = line.ToString(System.Globalization.CultureInfo.InvariantCulture);
        var layout = style.Layout(lineNumberCanvas.Device, text);
        float fontSize = style.Size;
        for (int attempt = 0; attempt < 4 && layout.LayoutBounds.Height > height + .001; attempt++) {
            fontSize = Math.Max(.001f, fontSize * height / Math.Max(.001f, (float)layout.LayoutBounds.Height) * .999f);
            layout.Dispose(); layout = style.Layout(lineNumberCanvas.Device, text, fontSize);
        }
        var glyph = new NumberGlyphLayout(layout, fontSize);
        numberLayouts.Add(key, glyph);
        return glyph;
    }

    private void ClearNumberLayouts()
    {
        foreach (var glyph in numberLayouts.Values) glyph.Layout.Dispose();
        numberLayouts.Clear();
    }
}
