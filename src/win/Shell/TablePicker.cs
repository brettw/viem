using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Automation.Peers;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Windows.Foundation;
using Windows.System;

namespace Viem.Windows.Shell;

internal sealed partial class TableInsertButton : Button
{
    internal Action<PointerRoutedEventArgs>? Pressed, Moved, Released, CaptureLost, Canceled;
    protected override void OnPointerPressed(PointerRoutedEventArgs e) {
        if (IsEnabled && e.GetCurrentPoint(this).Properties.IsLeftButtonPressed) { Pressed?.Invoke(e); e.Handled = true; }
        else base.OnPointerPressed(e);
    }
    protected override void OnPointerMoved(PointerRoutedEventArgs e) { Moved?.Invoke(e); if (!e.Handled) base.OnPointerMoved(e); }
    protected override void OnPointerReleased(PointerRoutedEventArgs e) { Released?.Invoke(e); if (!e.Handled) base.OnPointerReleased(e); }
    protected override void OnPointerCaptureLost(PointerRoutedEventArgs e) { CaptureLost?.Invoke(e); base.OnPointerCaptureLost(e); }
    protected override void OnPointerCanceled(PointerRoutedEventArgs e) { Canceled?.Invoke(e); base.OnPointerCanceled(e); }
}

internal sealed class TablePickerState
{
    internal int Columns = 10, Rows = 10, SelectedColumns, SelectedRows;
    internal bool HasSelection => SelectedColumns > 0 && SelectedRows > 0;
    internal void Point(int column, int row, bool growing)
    {
        if (column < 0 || row < 0) { SelectedColumns = SelectedRows = 0; return; }
        int c = Math.Min(20, column + 1), r = Math.Min(50, row + 1);
        if (growing) { Columns = Math.Max(Columns, c); Rows = Math.Max(Rows, r); }
        if (c > Columns || r > Rows) { SelectedColumns = SelectedRows = 0; return; }
        SelectedColumns = c; SelectedRows = r;
    }
    internal void Move(int dx, int dy)
    {
        SelectedColumns = Math.Clamp(Math.Max(1, SelectedColumns) + dx, 1, 20);
        SelectedRows = Math.Clamp(Math.Max(1, SelectedRows) + dy, 1, 50);
        Columns = Math.Max(Columns, SelectedColumns); Rows = Math.Max(Rows, SelectedRows);
    }
}

internal sealed partial class TablePickerGrid : Canvas
{
    protected override AutomationPeer OnCreateAutomationPeer() => new GridPeer(this);
    private sealed partial class GridPeer(TablePickerGrid owner) : FrameworkElementAutomationPeer(owner)
    {
        protected override string GetClassNameCore() => "TableDimensionsPicker";
        protected override AutomationControlType GetAutomationControlTypeCore() => AutomationControlType.Group;
        protected override bool IsKeyboardFocusableCore() => true;
    }
}

/// <summary>Transient native popup state; document edits stay in the core.</summary>
internal sealed class TablePicker
{
    private const double Cell = 21;
    private const double ChromeHeight = 76;
    private static bool includeHeader = true;
    private readonly TableInsertButton button;
    private readonly Popup popup = new() { IsLightDismissEnabled = true };
    private readonly TextBlock title = new() { Text = "Insert Table", FontSize = 14, FontWeight = Microsoft.UI.Text.FontWeights.SemiBold, VerticalAlignment = VerticalAlignment.Center };
    private readonly CheckBox header = new() { Content = "Header", MinHeight = 24, MinWidth = 0, HorizontalAlignment = HorizontalAlignment.Right };
    private readonly TextBlock detail = new() { FontSize = 10, TextWrapping = TextWrapping.Wrap, Margin = new(0, 4, 0, 8) };
    private readonly ScrollViewer scroll = new() { HorizontalScrollBarVisibility = ScrollBarVisibility.Auto, VerticalScrollBarVisibility = ScrollBarVisibility.Auto, HorizontalScrollMode = ScrollMode.Enabled, VerticalScrollMode = ScrollMode.Enabled };
    private readonly TablePickerGrid grid = new() { IsTabStop = true, Background = new SolidColorBrush(Microsoft.UI.Colors.Transparent) };
    private readonly StackPanel content = new() { Padding = new(12) };
    private readonly List<Rectangle> cells = [];
    private readonly Action restoreFocus;
    private Action<uint, uint, bool>? accept;
    private Point press, lastPoint;
    private bool toolbarPress, dragging, releasingCapture;
    private UIElement? captured;
    private Microsoft.UI.Xaml.Input.Pointer? pointer;
    private double availableWidth, availableHeight;
    private readonly Microsoft.UI.Dispatching.DispatcherQueueTimer timer;
    internal TablePickerState State { get; private set; } = new();
    internal bool IsOpen => popup.IsOpen;
    internal event Action? Closed;

    internal TablePicker(TableInsertButton button, Action restoreFocus)
    {
        this.button = button; this.restoreFocus = restoreFocus;
        var heading = new Grid();
        heading.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        heading.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        Grid.SetColumn(header, 1);
        heading.Children.Add(title); heading.Children.Add(header);
        content.Children.Add(heading); content.Children.Add(detail); content.Children.Add(scroll); scroll.Content = grid;
        AutomationProperties.SetName(header, "Header");
        header.Checked += (_, _) => includeHeader = true;
        header.Unchecked += (_, _) => includeHeader = false;
        popup.Child = new Border { Child = content, Background = (Brush)Application.Current.Resources["SolidBackgroundFillColorBaseBrush"], BorderBrush = (Brush)Application.Current.Resources["SurfaceStrokeColorDefaultBrush"], BorderThickness = new(1), CornerRadius = new(8) };
        button.Moved = e => Track(button, e); button.Released = e => Release(button, e);
        button.CaptureLost = e => CaptureLost(button, e);
        button.Canceled = _ => Close();
        grid.PointerPressed += (_, e) => {
            if (!e.GetCurrentPoint(grid).Properties.IsLeftButtonPressed) return;
            toolbarPress = false; dragging = true;
            if (!Capture(grid, e)) { Close(); return; }
            TrackPoint(e, true); e.Handled = true;
        };
        grid.PointerMoved += Track; grid.PointerReleased += Release; grid.PointerCaptureLost += CaptureLost;
        grid.PointerCanceled += (_, _) => Close();
        content.PreviewKeyDown += (_, e) => {
            switch (e.Key) {
                case VirtualKey.Escape: Close(); break;
                case VirtualKey.Enter: Commit(); break;
                case VirtualKey.Tab:
                    if (header.FocusState == FocusState.Unfocused) header.Focus(FocusState.Keyboard);
                    else grid.Focus(FocusState.Keyboard);
                    break;
                case VirtualKey.Left: State.Move(-1, 0); Update(true); break;
                case VirtualKey.Right: State.Move(1, 0); Update(true); break;
                case VirtualKey.Up: State.Move(0, -1); Update(true); break;
                case VirtualKey.Down: State.Move(0, 1); Update(true); break;
                default: return;
            }
            e.Handled = true;
        };
        AutomationProperties.SetName(grid, "Table dimensions");
        AutomationProperties.SetHelpText(grid, "Use arrow keys to choose columns and body rows. Tab switches to Header. Press Enter to insert or Escape to cancel.");
        AutomationProperties.SetLiveSetting(grid, Microsoft.UI.Xaml.Automation.Peers.AutomationLiveSetting.Polite);
        timer = button.DispatcherQueue.CreateTimer(); timer.Interval = TimeSpan.FromMilliseconds(50); timer.IsRepeating = false;
        timer.Tick += (_, _) => Autoscroll();
        // The dimensions are inside a ScrollViewer. Before layout WinUI can
        // redirect focus to the first focusable child (the Header checkbox).
        grid.Loaded += (_, _) => { if (popup.IsOpen) grid.Focus(FocusState.Programmatic); };
        popup.Closed += (_, _) => { timer.Stop(); ReleaseCapture(); accept = null; State = new(); restoreFocus(); Closed?.Invoke(); };
    }
    internal void Open(PointerRoutedEventArgs? e, Action<uint, uint, bool> accept, FrameworkElement? anchor = null)
    {
        if (popup.IsOpen) { Close(); return; }
        this.accept = accept; State = new(); cells.Clear(); grid.Children.Clear();
        header.IsChecked = includeHeader;
        if (e == null) State.Move(0, 0);
        anchor ??= button;
        popup.XamlRoot = anchor.XamlRoot;
        var at = anchor.TransformToVisual(null).TransformPoint(new(0, anchor.ActualHeight + 4));
        var size = anchor.XamlRoot.Size;
        at.X = Math.Clamp(at.X, 4, Math.Max(4, size.Width - 240));
        double initialHeight = State.Rows * Cell + ChromeHeight;
        if (at.Y + initialHeight > size.Height) at.Y = Math.Max(4, at.Y - anchor.ActualHeight - initialHeight - 4);
        popup.HorizontalOffset = at.X; popup.VerticalOffset = at.Y;
        availableWidth = Math.Max(100, size.Width - at.X - 4); availableHeight = Math.Max(100, size.Height - at.Y - 4);
        toolbarPress = e != null; dragging = false;
        Update(); popup.IsOpen = true;
        if (e != null) {
            press = e.GetCurrentPoint(button.XamlRoot.Content).Position;
            if (!Capture(button, e)) { Close(); return; }
        }
    }
    internal void Close() { timer.Stop(); if (popup.IsOpen) popup.IsOpen = false; }
    private void Commit()
    {
        var result = State; var completion = accept; bool withHeader = header.IsChecked == true;
        Close(); if (result.HasSelection) completion?.Invoke((uint)result.SelectedColumns, (uint)result.SelectedRows, withHeader);
    }
    private bool Capture(UIElement element, PointerRoutedEventArgs e) {
        if (!element.CapturePointer(e.Pointer)) return false;
        captured = element; pointer = e.Pointer; return true;
    }
    private void ReleaseCapture()
    {
        timer.Stop();
        releasingCapture = true;
        if (pointer != null) captured?.ReleasePointerCapture(pointer);
        pointer = null; captured = null; dragging = false; releasingCapture = false;
    }
    private void CaptureLost(object sender, PointerRoutedEventArgs e) { if (!releasingCapture && popup.IsOpen) Close(); }
    private bool OverHeader(PointerRoutedEventArgs e) =>
        new Rect(0, 0, header.ActualWidth, header.ActualHeight).Contains(e.GetCurrentPoint(header).Position);
    private void Track(object sender, PointerRoutedEventArgs e)
    {
        if (!popup.IsOpen || ReferenceEquals(sender, button) && captured != button) return;
        if (OverHeader(e)) { timer.Stop(); return; }
        if (toolbarPress && !dragging) {
            var p = e.GetCurrentPoint(button.XamlRoot.Content).Position;
            if (Math.Abs(p.X - press.X) >= 4 || Math.Abs(p.Y - press.Y) >= 4) dragging = true;
        }
        TrackPoint(e, dragging); if (dragging) e.Handled = true;
    }
    private void TrackPoint(PointerRoutedEventArgs e, bool grow)
    {
        lastPoint = e.GetCurrentPoint(scroll).Position;
        PointAt(lastPoint, grow);
        SynchronizeAutoscroll();
    }
    private void PointAt(Point point, bool grow)
    {
        // Popup chrome, including the area above/left, never denotes a cell.
        if (point.X < 0 || point.Y < 0) State.Point(-1, -1, grow);
        else State.Point((int)Math.Floor((point.X + scroll.HorizontalOffset) / Cell), (int)Math.Floor((point.Y + scroll.VerticalOffset) / Cell), grow);
        Update();
    }
    private void Release(object sender, PointerRoutedEventArgs e)
    {
        if (!popup.IsOpen) return;
        // A captured toolbar or grid press released over Header is not a click.
        if (OverHeader(e)) { toolbarPress = false; ReleaseCapture(); }
        else if (dragging) { TrackPoint(e, true); ReleaseCapture(); Commit(); }
        else if (toolbarPress) { toolbarPress = false; ReleaseCapture(); }
        e.Handled = true;
    }
    private void Update(bool reveal = false)
    {
        grid.Width = State.Columns * Cell; grid.Height = State.Rows * Cell;
        double width = Math.Min(availableWidth, Math.Max(234, grid.Width + 24));
        double height = Math.Min(availableHeight, grid.Height + ChromeHeight);
        content.Width = width; scroll.Width = width - 24; scroll.Height = Math.Max(20, height - ChromeHeight);
        var accent = (Brush)Application.Current.Resources["AccentFillColorDefaultBrush"];
        var selectedFill = new SolidColorBrush(((SolidColorBrush)accent).Color) { Opacity = 0.18 };
        var normal = (Brush)Application.Current.Resources["ControlStrokeColorDefaultBrush"];
        int count = State.Columns * State.Rows;
        while (cells.Count < count) { var cell = new Rectangle { Width = Cell - 4, Height = Cell - 4, StrokeThickness = 1, IsHitTestVisible = false }; cells.Add(cell); grid.Children.Add(cell); }
        for (int i = 0; i < cells.Count; i++) {
            int row = i / State.Columns, col = i % State.Columns;
            var cell = cells[i]; Canvas.SetLeft(cell, col * Cell + 2); Canvas.SetTop(cell, row * Cell + 2);
            bool selected = col < State.SelectedColumns && row < State.SelectedRows;
            cell.Stroke = selected ? accent : normal;
            cell.Fill = selected ? selectedFill : null;
        }
        title.Text = State.HasSelection ? $"{State.SelectedColumns} × {State.SelectedRows} Table" : "Insert Table";
        detail.Text = State.HasSelection ? $"{State.SelectedColumns} {(State.SelectedColumns == 1 ? "column" : "columns")}, {State.SelectedRows} body {(State.SelectedRows == 1 ? "row" : "rows")}" : "Choose columns and body rows";
        if (AutomationProperties.GetName(grid) != detail.Text) {
            AutomationProperties.SetName(grid, detail.Text);
            FrameworkElementAutomationPeer.FromElement(grid)?.RaiseAutomationEvent(AutomationEvents.LiveRegionChanged);
        }
        if (reveal) scroll.ChangeView(Math.Max(0, State.SelectedColumns * Cell - scroll.Width), Math.Max(0, State.SelectedRows * Cell - scroll.Height), null, true);
    }
    private (double X, double Y) AutoscrollDelta()
    {
        if (!dragging || !popup.IsOpen) return (0, 0);
        double dx = lastPoint.X > scroll.Width - 12 ? 14 : lastPoint.X < 12 ? -14 : 0;
        double dy = lastPoint.Y > scroll.Height - 12 ? 14 : lastPoint.Y < 12 ? -14 : 0;
        return (Math.Clamp(scroll.HorizontalOffset + dx, 0, Math.Max(0, grid.Width - scroll.Width)) - scroll.HorizontalOffset,
            Math.Clamp(scroll.VerticalOffset + dy, 0, Math.Max(0, grid.Height - scroll.Height)) - scroll.VerticalOffset);
    }
    private void SynchronizeAutoscroll()
    {
        var (dx, dy) = AutoscrollDelta();
        if (dx != 0 || dy != 0) { if (!timer.IsRunning) timer.Start(); }
        else timer.Stop();
    }
    private void Autoscroll()
    {
#if DEBUG
        AutoscrollCallbacksForTesting++;
#endif
        var (dx, dy) = AutoscrollDelta();
        if (dx == 0 && dy == 0) { timer.Stop(); return; }
        scroll.ChangeView(scroll.HorizontalOffset + dx, scroll.VerticalOffset + dy, null, true);
        PointAt(lastPoint, true);
        SynchronizeAutoscroll();
    }
#if DEBUG
    internal CheckBox HeaderForTesting => header;
    internal bool AutoscrollScheduledForTesting => timer.IsRunning;
    internal int AutoscrollCallbacksForTesting { get; private set; }
    internal double VerticalOffsetForTesting => scroll.VerticalOffset;
    internal void TrackForTesting(Point point, bool drag)
    {
        dragging = drag; lastPoint = point; PointAt(point, drag); SynchronizeAutoscroll();
    }
    internal void ReleaseForTesting() => ReleaseCapture();
#endif
}
