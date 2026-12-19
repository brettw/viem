using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Viem.Windows.Core;
using Viem.Windows.Interop;
using Windows.Foundation;
using static Viem.Windows.Interop.Native;

namespace Viem.Windows.Editor;

internal sealed partial class EditorPane
{
    private Border? tableWidget;
    private ViemLayoutSnapshotIdentity? tableWidgetIdentity;
    private ViemLogicalSelectionIdentity? tableWidgetSelection;
    private bool tableContextFromPointer;
    private ViemTableContext? tableContextTarget;
    private Rect tableActivation;
    private TableHoverKind tableWidgetKind;
    private ulong tableWidgetTableId, tableWidgetRow, tableWidgetColumn;
    private Point tableWidgetViewport;
    private bool tablePopupTracking;
    private ViemTableCell? tableDragAnchor;
    private ViemLayoutSnapshotIdentity? tableDragIdentity;
    private bool tableCellDrag;
    private ViemTableSelection tableSelection;
    private (ulong Table, ulong Anchor, ulong Rows)? tableColumnGesture;
    // Whether a selection of every cell shows column rather than row controls.
    private bool tablePrefersColumns;
    private InputCursor? columnCursor;
    private bool pointerOverColumnStrip;

    private bool TableSelectionWidgetVisible => tableWidget?.Visibility == Visibility.Visible
        && tableWidgetKind is TableHoverKind.RowSelection or TableHoverKind.ColumnSelection;

    private void RefreshTableInteraction()
    {
        if (View == null || snapshot == null) return;
        tableSelection = View.TableSelection();
        if (!TableSelectionWidgetVisible) {
            if (tableWidgetIdentity is { } identity && (!CoreView.SameLayout(identity, snapshot.Info.identity) || tableWidgetViewport.X != viewport.left || tableWidgetViewport.Y != viewport.top)) HideTableWidget();
            if (tableWidgetSelection is { } expected && !CoreView.SameSelection(expected, View.LogicalSelection())) HideTableWidget();
        }
        RefreshTableSelectionWidget();
    }
    /// Selected complete rows or columns show their controls at the selection's
    /// active row or column, independent of hovering.
    private void RefreshTableSelectionWidget()
    {
        if (tablePopupTracking || View == null || snapshot == null) return;
        ViemTableContext context = default;
        ViemTableCell? target = null;
        var kind = TableHoverKind.RowSelection;
        uint Span(ViemTableCell cell) => kind == TableHoverKind.RowSelection ? cell.row_span : cell.column_span;
        if (View!.State.format == VIEM_FORMAT_MARKDOWN && !gutterSelectionDragging && tableColumnGesture == null
            && tableSelection.active != 0 && tableSelection.document_revision == snapshot.Info.identity.document_revision) {
            context = View.TableContext();
            bool rows = (context.flags & VIEM_TABLE_ROW_SELECTION) != 0, columns = (context.flags & VIEM_TABLE_COLUMN_SELECTION) != 0;
            if (context.table_id == tableSelection.table_id && EditableTable(context) && (rows || columns)) {
                kind = columns && (!rows || tablePrefersColumns) ? TableHoverKind.ColumnSelection : TableHoverKind.RowSelection;
                foreach (var cell in snapshot.TableCells)
                    if (cell.table_id == tableSelection.table_id
                        && (kind == TableHoverKind.RowSelection
                            ? cell.row <= tableSelection.active_row && tableSelection.active_row < cell.row + cell.row_span
                            : cell.column <= tableSelection.active_column && tableSelection.active_column < cell.column + cell.column_span)
                        && (target == null || Span(cell) < Span(target.Value)
                            || Span(cell) == Span(target.Value) && cell.row < target.Value.row)) target = cell;
            }
        }
        if (target is not { } found) { if (TableSelectionWidgetVisible) DismissTableWidget(); return; }
        if (TableSelectionWidgetVisible && tableWidgetKind == kind && tableWidgetSelection is { } shown && CoreView.SameSelection(shown, context.selection)
            && tableWidgetRow == context.row && tableWidgetColumn == context.column
            && tableWidgetIdentity is { } identity && CoreView.SameLayout(identity, snapshot.Info.identity)
            && tableWidgetViewport.X == viewport.left && tableWidgetViewport.Y == viewport.top) return;
        ShowTableWidget(context, kind, OffsetRect(found.rect, viewport), OffsetRect(found.table_rect, viewport));
    }
    /// Hides hover controls. Controls for selected rows or columns follow the
    /// selection instead.
    private void HideTableWidget()
    {
        if (!TableSelectionWidgetVisible) DismissTableWidget();
    }
    private void DismissTableWidget()
    {
        if (tablePopupTracking) return;
        if (tableWidget != null) tableWidget.Visibility = Visibility.Collapsed;
        tableWidgetIdentity = null;
        tableWidgetSelection = null;
    }
    private Rect TableWidgetRectangle()
    {
        var origin = tableWidget!.TransformToVisual(Canvas).TransformPoint(new Point());
        return new(origin.X, origin.Y, tableWidget.Width, tableWidget.Height);
    }
    private bool TableControlOwnsPointer(Point point)
    {
        if (tableWidget?.Visibility != Visibility.Visible) return false;
        return tablePopupTracking || TableWidgetRectangle().Contains(point);
    }
    // A span at the edge must not hide the individual row or column tracks
    // of the other cells. Look for the least-spanning cell at the pointer.
    private ViemTableCell TableStripTarget(ViemTableCell hit, TableHoverKind kind, Point point, Rect table, Rect visible)
    {
        uint Span(ViemTableCell cell) => kind == TableHoverKind.Column ? cell.column_span : cell.row_span;
        if (snapshot == null || Span(hit) <= 1) return hit;
        foreach (var cell in snapshot.TableCells) {
            if (cell.table_id != hit.table_id || Span(cell) >= Span(hit)) continue;
            if (TableHoverGeometry.Hit(point, OffsetRect(cell.rect, viewport), table, visible) != kind) continue;
            hit = cell;
            if (Span(hit) == 1) break;
        }
        return hit;
    }

    private void TableHover(Point point)
    {
        if (View == null || snapshot == null || View!.State.format != VIEM_FORMAT_MARKDOWN) { HideTableWidget(); return; }
        if (point.X < 0 || point.Y < 0 || point.X >= Canvas.ActualWidth || point.Y >= Canvas.ActualHeight) { HideTableWidget(); return; }
        Rect? retention = null;
        if (tableWidget?.Visibility == Visibility.Visible) {
            var widget = TableWidgetRectangle();
            if (widget.Contains(point) || tablePopupTracking || TableSelectionWidgetVisible) return;
            retention = TableHoverGeometry.RetentionPath(widget, tableActivation);
        }
        var visible = new Rect(0, 0, Canvas.ActualWidth, Canvas.ActualHeight);
        foreach (var hit in snapshot.TableCells) {
            var table = OffsetRect(hit.table_rect, viewport);
            if (TableHoverGeometry.Hit(point, OffsetRect(hit.rect, viewport), table, visible) is not { } kind) continue;
            var cell = TableStripTarget(hit, kind, point, table, visible);
            var rect = OffsetRect(cell.rect, viewport);
            var activation = TableHoverGeometry.Activation(kind, rect, table, visible);
            if (retention != null && kind == tableWidgetKind && activation.Equals(tableActivation)) return;
            // A flipped toolbar's bridge crosses the opposite gutter of the same row.
            if (retention is { } rowPath && rowPath.Contains(point)
                && kind != TableHoverKind.Column && tableWidgetKind != TableHoverKind.Column
                && cell.table_id == tableWidgetTableId && cell.row == tableWidgetRow) return;
            var context = View.TableContextAt(cell.text_start, snapshot.Info.identity.document_id, snapshot.Info.identity.document_revision, cell.table_id);
            if (EditableTable(context)) ShowTableWidget(context, kind, rect, table);
            else HideTableWidget();
            return;
        }
        if (retention is { } path && path.Contains(point)) return;
        HideTableWidget();
    }
    private static bool PipeHeader(ViemTableContext context) => context.row == 0 && (context.flags & VIEM_TABLE_HTML) == 0;
    private static bool EditableTable(ViemTableContext context) =>
        (context.flags & (VIEM_TABLE_IN_TABLE | VIEM_TABLE_READ_ONLY)) == VIEM_TABLE_IN_TABLE;
    private static string TableRowsName(ViemTableContext context) =>
        context.row_end - context.row > 1 ? $"rows {context.row + 1}–{context.row_end}" : PipeHeader(context) ? "header row" : $"row {context.row + 1}";
    private static string TableColumnsName(ViemTableContext context) =>
        context.column_end - context.column > 1 ? $"columns {context.column + 1}–{context.column_end}" : $"column {context.column + 1}";
    // What deleting the context's rows does, named plainly: deleting every
    // row removes the table, and a group with the header clears the header.
    internal static string TableDeleteRowsName(ViemTableContext context) =>
        context.row == 0 && context.row_end >= context.rows ? "Delete table"
        : PipeHeader(context) ? (context.row_end > 1
            ? $"Clear header row, delete {(context.row_end - 1 > 1 ? $"rows 2–{context.row_end}" : "row 2")}" : "Clear header row")
        : $"Delete {TableRowsName(context)}";
    // Deleting every column removes the table.
    internal static string TableDeleteColumnsName(ViemTableContext context) =>
        context.column == 0 && context.column_end >= context.columns ? "Delete table" : $"Delete {TableColumnsName(context)}";
    private static string TableAlignmentName(ViemTableContext context) =>
        string.Concat(char.ToUpperInvariant(TableColumnsName(context)[0]).ToString(), TableColumnsName(context).AsSpan(1), " alignment");

    private void ShowTableWidget(ViemTableContext context, TableHoverKind kind, Rect cell, Rect table)
    {
        if (tableWidget == null) {
            tableWidget = new Border { CornerRadius = new(5), Padding = new(3), HorizontalAlignment = HorizontalAlignment.Left, VerticalAlignment = VerticalAlignment.Top };
            Children.Add(tableWidget);
            tableWidget.PointerExited += (_, e) => TableHover(e.GetCurrentPoint(Canvas).Position);
        }
        var row = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 1 };
        tableWidget.Child = row; tableWidget.Background = (Brush)Application.Current.Resources["SolidBackgroundFillColorBaseBrush"];
        var actions = new List<(string Name, string Icon, uint Action)>();
        string rows = TableRowsName(context), columns = TableColumnsName(context);
        bool header = PipeHeader(context);
        if (kind is TableHoverKind.Column or TableHoverKind.ColumnSelection) {
            actions.Add(($"Insert column left of {columns}", "+←", 4));
            actions.Add((TableAlignmentName(context), context.alignment == 2 ? "\uE8E3" : context.alignment == 3 ? "\uE8E2" : "\uE8E4", 7));
            actions.Add((TableDeleteColumnsName(context), "−", 6));
            actions.Add(($"Insert column right of {columns}", "+→", 5));
        } else if (kind == TableHoverKind.RowSelection) {
            if (!header) actions.Add(($"Insert row above {rows}", "+↑", 1));
            actions.Add((TableDeleteRowsName(context), "−", 3));
            actions.Add(($"Insert row below {rows}", "+↓", 2));
        } else if (header) {
            // The header row can only gain a body row below it.
            actions.Add(("Insert row below header row", "+↓", 2));
        } else {
            actions.Add(($"Insert row above {rows}", "+↑", 1));
            actions.Add((TableDeleteRowsName(context), "−", 3));
            actions.Add(($"Insert row below {rows}", "+↓", 2));
        }
        foreach (var action in actions) {
            var button = new Button { Width = 27, Height = 24, MinWidth = 0, MinHeight = 0, Padding = new(0), AllowFocusOnInteraction = false };
            button.Content = action.Action == 7 ? new FontIcon { Glyph = action.Icon, FontSize = 13 } : new TextBlock { Text = action.Icon, FontSize = 12 };
            AutomationProperties.SetName(button, action.Name); ToolTipService.SetToolTip(button, action.Name);
            if (action.Action == 7) {
                var menu = TableAlignmentMenu(context);
                menu.Opening += (_, _) => tablePopupTracking = true;
                menu.Closed += (_, _) => { tablePopupTracking = false; RefreshTableInteraction(); };
                button.Flyout = menu;
            } else button.Click += (_, _) => PerformTableAction(context, action.Action);
            row.Children.Add(button);
        }
        double width = actions.Count * 28 + 6, height = 30;
        var placement = TableHoverGeometry.Placement(kind, cell, table, new(width, height), new(Canvas.ActualWidth, Canvas.ActualHeight));
        tableWidget.Width = width; tableWidget.Height = height; tableWidget.Margin = new(placement.X, placement.Y, 0, 0); tableWidget.Visibility = Visibility.Visible;
        tableActivation = TableHoverGeometry.Activation(kind, cell, table, new(0, 0, Canvas.ActualWidth, Canvas.ActualHeight)); tableWidgetKind = kind;
        tableWidgetTableId = context.table_id; tableWidgetRow = context.row; tableWidgetColumn = context.column;
        tableWidgetIdentity = snapshot!.Info.identity; tableWidgetViewport = new(viewport.left, viewport.top);
        tableWidgetSelection = context.selection;
    }
#if DEBUG
    internal void HoverTableForTest(Point point) => TableHover(point);
    internal Border? VisibleTableWidgetForTest => tableWidget?.Visibility == Visibility.Visible ? tableWidget : null;
#endif

    private void PerformTableAction(ViemTableContext context, uint action, uint alignment = 0)
    {
        Run(() => View?.TableAction(action, context, alignment)); HideTableWidget(); FocusEditor();
    }
    private MenuFlyout TableAlignmentMenu(ViemTableContext context)
    {
        var menu = new MenuFlyout();
        foreach (var (name, alignment, glyph) in new[] { ("Default", 0u, "\uE7A7"), ("Left", 1u, "\uE8E4"), ("Center", 2u, "\uE8E3"), ("Right", 3u, "\uE8E2") }) {
            // Columns with different alignments check no choice.
            var item = new ToggleMenuFlyoutItem { Text = name, IsChecked = context.alignment == alignment, Icon = new FontIcon { Glyph = glyph } };
            item.Click += (_, _) => PerformTableAction(context, 7, alignment); menu.Items.Add(item);
        }
        return menu;
    }
    private void ConfigureTableContext(MenuFlyout menu)
    {
        int ordinaryItems = menu.Items.Count;
        menu.Opening += (_, _) => {
            while (menu.Items.Count > ordinaryItems) menu.Items.RemoveAt(menu.Items.Count - 1);
            bool pointer = tableContextFromPointer; tableContextFromPointer = false;
            var target = tableContextTarget; tableContextTarget = null;
            if (View == null || View!.State.format != VIEM_FORMAT_MARKDOWN) return;
            var selected = View.TableContext();
            var context = pointer ? target.GetValueOrDefault() : selected;
            if (!EditableTable(context)) return;
            // Merge/split target selected rectangles. Existing commands target
            // selections only when they cover complete rows or columns.
            var cellTarget = CellTarget(context, selected);
            if ((cellTarget.flags & (VIEM_TABLE_ROW_SELECTION | VIEM_TABLE_COLUMN_SELECTION)) != 0) context = cellTarget;
            else if (!pointer && (selected.flags & VIEM_TABLE_CELL_SELECTED) != 0) {
                var cursor = View.Presentation;
                context = View.TableContextAt(cursor.cursor_utf8_offset, cursor.document_id, cursor.document_revision, selected.table_id);
                if (!EditableTable(context)) return;
            }
            var actions = TableCellActions(cellTarget);
            if (actions.Count != 0) {
                menu.Items.Add(new MenuFlyoutSeparator());
                foreach (var (title, action) in actions) {
                    var item = new MenuFlyoutItem { Text = title };
                    item.Click += (_, _) => PerformTableAction(cellTarget, action);
                    menu.Items.Add(item);
                }
            }
            bool rowGroup = (context.flags & VIEM_TABLE_ROW_SELECTION) != 0, columnGroup = (context.flags & VIEM_TABLE_COLUMN_SELECTION) != 0;
            string rows = TableRowsName(context), columns = TableColumnsName(context);
            menu.Items.Add(new MenuFlyoutSeparator());
            void Add(string title, uint action) { var item = new MenuFlyoutItem { Text = title }; item.Click += (_, _) => PerformTableAction(context, action); menu.Items.Add(item); }
            if (rowGroup || !columnGroup) {
                if (!PipeHeader(context)) Add($"Insert row above {rows}", 1);
                Add($"Insert row below {rows}", 2);
                // The header row alone has no delete; a selected group clears it.
                if (rowGroup || !PipeHeader(context)) Add(TableDeleteRowsName(context), 3);
            }
            if (rowGroup && !columnGroup) return;
            Add($"Insert column left of {columns}", 4); Add($"Insert column right of {columns}", 5); Add(TableDeleteColumnsName(context), 6);
            var alignment = new MenuFlyoutSubItem { Text = TableAlignmentName(context) };
            var choices = TableAlignmentMenu(context); while (choices.Items.Count > 0) { var item = choices.Items[0]; choices.Items.RemoveAt(0); alignment.Items.Add(item); }
            menu.Items.Add(alignment);
        };
    }
    internal static ViemTableContext CellTarget(ViemTableContext pointed, ViemTableContext selected) =>
        (selected.flags & VIEM_TABLE_CELL_SELECTED) != 0 && selected.table_id == pointed.table_id
        && pointed.row >= selected.row && pointed.row < selected.row_end
        && pointed.column >= selected.column && pointed.column < selected.column_end
        && CoreView.SameSelection(pointed.selection, selected.selection) ? selected : pointed;

    internal static List<(string Title, uint Action)> TableCellActions(ViemTableContext context)
    {
        var actions = new List<(string, uint)>();
        if ((context.flags & VIEM_TABLE_CAN_MERGE) != 0) actions.Add(("Merge cells", VIEM_TABLE_MERGE));
        if ((context.flags & VIEM_TABLE_CAN_SPLIT_HORIZONTAL) != 0) actions.Add(("Split horizontal", VIEM_TABLE_SPLIT_HORIZONTAL));
        if ((context.flags & VIEM_TABLE_CAN_SPLIT_VERTICAL) != 0) actions.Add(("Split vertical", VIEM_TABLE_SPLIT_VERTICAL));
        return actions;
    }

    private ViemTableCell? InnermostTableCell(Point point)
    {
        ViemTableCell? result = null;
        if (snapshot == null) return null;
        foreach (var cell in snapshot.TableCells) {
            if (!OffsetRect(cell.rect, viewport).Contains(point)) continue;
            if (result is not { } prior || cell.rect.width * cell.rect.height < prior.rect.width * prior.rect.height)
                result = cell;
        }
        return result;
    }

    private void TargetTableContext(Point point)
    {
        tableContextFromPointer = true; tableContextTarget = null;
        if (View == null || snapshot == null || View!.State.format != VIEM_FORMAT_MARKDOWN) return;
        if (InnermostTableCell(point) is { } cell) {
            var target = View.TableContextAt(cell.text_start, snapshot.Info.identity.document_id, snapshot.Info.identity.document_revision, cell.table_id);
            if (target.table_id == cell.table_id) tableContextTarget = target;
        }
    }
    /// The table cell whose column owns the strip along the table's top edge.
    private ViemTableCell? TableColumnStripCell(Point point)
    {
        if (snapshot == null || View!.State.format != VIEM_FORMAT_MARKDOWN) return null;
        if (tableWidget?.Visibility == Visibility.Visible && TableWidgetRectangle().Contains(point)) return null;
        var visible = new Rect(0, 0, Canvas.ActualWidth, Canvas.ActualHeight);
        foreach (var cell in snapshot.TableCells) {
            var table = OffsetRect(cell.table_rect, viewport);
            if (TableHoverGeometry.Hit(point, OffsetRect(cell.rect, viewport), table, visible) == TableHoverKind.Column)
                return TableStripTarget(cell, TableHoverKind.Column, point, table, visible);
        }
        return null;
    }
    /// Begins selecting complete columns, like the row-selection margin does
    /// for rows. Returns false when the point is not in a column strip.
    private bool BeginTableColumnSelection(Point point)
    {
        if (View == null || snapshot == null || TableColumnStripCell(point) is not { } cell) return false;
        var context = View.TableContextAt(cell.text_start, snapshot.Info.identity.document_id, snapshot.Info.identity.document_revision, cell.table_id);
        if ((context.flags & VIEM_TABLE_IN_TABLE) == 0 || context.rows == 0) return false;
        tableCellDrag = false; tableDragAnchor = null; tableDragIdentity = null;
        DismissTableWidget();
        tableColumnGesture = (cell.table_id, cell.column, context.rows);
        tablePrefersColumns = true;
        SelectTableColumns(cell.column);
        return true;
    }
    private void DragTableColumns(Point point)
    {
        if (snapshot == null || tableColumnGesture is not { } gesture) return;
        ViemTableCell? nearest = null; double best = double.MaxValue;
        foreach (var cell in snapshot.TableCells) {
            if (cell.table_id != gesture.Table) continue;
            var rect = OffsetRect(cell.rect, viewport);
            double distance = Math.Max(Math.Max(rect.Left - point.X, 0), point.X - rect.Right);
            if (distance < best || distance == best && nearest is { } current
                && (cell.column_span < current.column_span || cell.column_span == current.column_span && cell.column > current.column)) {
                best = distance; nearest = cell;
            }
        }
        if (nearest is { } found) SelectTableColumns(found.column);
    }
    private void SelectTableColumns(ulong column)
    {
        if (View == null || snapshot == null || tableColumnGesture is not { } gesture) return;
        // Like row selection, the caret ends the selection in the drag's
        // direction: at the end of the last column's final cell, or at the
        // start of the first column's header cell.
        bool forward = column >= gesture.Anchor;
        ulong anchorRow = forward ? 0 : gesture.Rows - 1, activeRow = forward ? gesture.Rows - 1 : 0;
        var current = View.TableSelection();
        if (current.active != 0 && current.table_id == gesture.Table && current.anchor_row == anchorRow
            && current.anchor_column == gesture.Anchor && current.active_row == activeRow && current.active_column == column) return;
        var selection = new Interop.ViemTableSelection(); selection.active = 1;
        selection.document_id = snapshot.Info.identity.document_id; selection.document_revision = snapshot.Info.identity.document_revision;
        selection.table_id = gesture.Table; selection.anchor_row = anchorRow; selection.anchor_column = gesture.Anchor;
        selection.active_row = activeRow; selection.active_column = column;
        View.SelectTableCells(selection);
    }
    private void EndTableColumnSelection()
    {
        tableColumnGesture = null;
        try { RefreshTableInteraction(); }
        catch (CoreException error) { PresentationWarning("table controls", error); }
    }
#if DEBUG
    internal bool BeginTableColumnSelectionForTest(Point point) => BeginTableColumnSelection(point);
    internal void DragTableColumnsForTest(Point point) => DragTableColumns(point);
    internal void EndTableColumnSelectionForTest() => EndTableColumnSelection();
    internal void RefreshTableInteractionForTest() => RefreshTableInteraction();
    internal bool ColumnStripForTest(Point point) => TableColumnStripCell(point) != null;
#endif

    private void BeginTableDrag(Point point)
    {
        tableCellDrag = false; tableDragAnchor = null; tableDragIdentity = null;
        if (snapshot == null || View!.State.format != VIEM_FORMAT_MARKDOWN) return;
        if (InnermostTableCell(point) is { } cell) { tableDragAnchor = cell; tableDragIdentity = snapshot.Info.identity; }
    }
    private bool DragTableCells(Point point)
    {
        if (View == null || snapshot == null || tableDragAnchor is not { } anchor || tableDragIdentity is not { } identity || snapshot.Info.identity.document_revision != identity.document_revision || snapshot.Info.identity.document_id != identity.document_id) return false;
        var cells = snapshot.TableCells.Where(c => c.table_id == anchor.table_id).ToArray(); if (cells.Length == 0) return false;
        double Distance(ViemTableCell c) { var r = OffsetRect(c.rect, viewport); double x = Math.Max(Math.Max(r.Left - point.X, 0), point.X - r.Right), y = Math.Max(Math.Max(r.Top - point.Y, 0), point.Y - r.Bottom); return x * x + y * y; }
        var destination = cells.OrderBy(Distance).ThenByDescending(c => c.row).ThenByDescending(c => c.column).First();
        if (destination.cell_id != anchor.cell_id || anchor.text_start == anchor.text_end) tableCellDrag = true;
        // Past the end of the anchor cell's text, a drag selects the cell. The
        // test needs that caret and its row in the snapshot; without them the
        // drag stays a text selection, as on macOS.
        var ends = snapshot.Carets.Where(c => c.text_offset == anchor.text_end).ToArray();
        if (!tableCellDrag && ends.Length > 0) {
            var end = ends[^1];
            var lines = snapshot.Rows.Where(r => r.row_index == end.row_index).Take(1).ToArray();
            if (lines.Length > 0) {
                var line = lines[0];
                var previous = snapshot.Carets.LastOrDefault(c => c.row_index == end.row_index && c.text_offset < anchor.text_end);
                double x = end.x - viewport.left, y = line.y - viewport.top;
                if (point.Y >= y && point.Y < y + line.line_advance && (previous.x > end.x ? point.X < x - 4 : point.X > x + 4) && OffsetRect(anchor.rect, viewport).Contains(point)) tableCellDrag = true;
            }
        }
        if (!tableCellDrag) return false;
        var selection = new Interop.ViemTableSelection(); selection.active = 1;
        selection.document_id = identity.document_id; selection.document_revision = identity.document_revision; selection.table_id = anchor.table_id;
        selection.anchor_row = anchor.row; selection.anchor_column = anchor.column; selection.active_row = destination.row; selection.active_column = destination.column;
        View.SelectTableCells(selection); return true;
    }
    private void DrawTableSelection(Microsoft.Graphics.Canvas.CanvasDrawingSession drawing, global::Windows.UI.Color color)
    {
        if (snapshot == null || tableSelection.active == 0 || tableSelection.document_revision != snapshot.Info.identity.document_revision) return;
        foreach (var cell in snapshot.TableCells) if (cell.table_id == tableSelection.table_id && cell.row >= Math.Min(tableSelection.anchor_row, tableSelection.active_row) && cell.row <= Math.Max(tableSelection.anchor_row, tableSelection.active_row) && cell.column >= Math.Min(tableSelection.anchor_column, tableSelection.active_column) && cell.column <= Math.Max(tableSelection.anchor_column, tableSelection.active_column)) drawing.FillRectangle(OffsetRect(cell.rect, viewport), color);
    }
}
