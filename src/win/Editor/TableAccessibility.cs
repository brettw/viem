using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Automation.Peers;
using Microsoft.UI.Xaml.Automation.Provider;
using Viem.Windows.Core;
using Viem.Windows.Interop;
using Windows.Foundation;
using static Viem.Windows.Interop.Native;

namespace Viem.Windows.Editor;

internal sealed partial class EditorPane
{
    protected override AutomationPeer OnCreateAutomationPeer() => new TableEditorPeer(this);

    /// <summary>Table nodes are views of the exact materialized core snapshot.</summary>
    private sealed partial class TableEditorPeer(EditorPane pane) : FrameworkElementAutomationPeer(pane)
    {
        protected override string GetClassNameCore() => nameof(EditorPane);
        protected override IList<AutomationPeer> GetChildrenCore()
        {
            var children = base.GetChildrenCore() ?? new List<AutomationPeer>();
            if (pane.View == null || pane.snapshot == null || pane.View.State.format != VIEM_FORMAT_MARKDOWN) return children;
            foreach (var cells in pane.snapshot.TableCells.GroupBy(c => c.table_id)) {
                var first = cells.First();
                var context = pane.View.TableContextAt(first.text_start, pane.snapshot.Info.identity.document_id, pane.snapshot.Info.identity.document_revision, first.table_id);
                children.Add(new TablePeer(pane, context, pane.snapshot.Info.identity, cells.ToArray()));
            }
            return children;
        }
    }
    private sealed partial class TablePeer : FrameworkElementAutomationPeer, IGridProvider, ITableProvider, ISelectionProvider
    {
        internal readonly EditorPane Pane;
        internal readonly ViemTableContext Context;
        internal readonly ViemLayoutSnapshotIdentity Identity;
        private readonly CellPeer[] cells;
        private readonly Dictionary<ulong, CellPeer> origins;
        internal TablePeer(EditorPane pane, ViemTableContext context, ViemLayoutSnapshotIdentity identity, ViemTableCell[] source) : base(pane)
        {
            Pane = pane; Context = context; Identity = identity;
            cells = source.Select(c => new CellPeer(this, c)).ToArray();
            origins = cells.ToDictionary(c => c.Geometry.cell_id);
        }
        internal bool Current => Pane.snapshot != null && CoreView.SameLayout(Identity, Pane.snapshot.Info.identity);
        protected override object GetPatternCore(PatternInterface pattern) => pattern is PatternInterface.Grid or PatternInterface.Table or PatternInterface.Selection ? this : base.GetPatternCore(pattern);
        protected override string GetClassNameCore() => "MarkdownTable";
        protected override string GetNameCore() => $"Table, {ColumnCount} columns, {RowCount} rows";
        protected override AutomationControlType GetAutomationControlTypeCore() => AutomationControlType.Table;
        protected override IList<AutomationPeer> GetChildrenCore() => cells.Cast<AutomationPeer>().ToList();
        internal Rect ScreenBounds(ViemLayoutRect rectangle)
        {
            var paneBounds = base.GetBoundingRectangleCore();
            var origin = Pane.Canvas.TransformToVisual(Pane).TransformPoint(new Point());
            var local = OffsetRect(rectangle, Pane.viewport);
            double scale = Pane.XamlRoot?.RasterizationScale ?? 1;
            return new Rect(paneBounds.X + (origin.X + local.X) * scale,
                paneBounds.Y + (origin.Y + local.Y) * scale, local.Width * scale, local.Height * scale);
        }
        protected override Rect GetBoundingRectangleCore() => cells.Length == 0 ? new Rect() : ScreenBounds(cells[0].Geometry.table_rect);

        public int RowCount => checked((int)Context.rows);
        public int ColumnCount => checked((int)Context.columns);
        public IRawElementProviderSimple GetItem(int row, int column)
        {
            if (!Current) throw new InvalidOperationException("The table changed. Refresh its accessibility snapshot.");
            var cell = cells.FirstOrDefault(c => c.Row <= row && row < c.Row + c.RowSpan
                && c.Column <= column && column < c.Column + c.ColumnSpan);
            if (cell == null) throw new InvalidOperationException("Scroll to this table cell before requesting its geometry.");
            return ProviderFromPeer(cell);
        }
        public RowOrColumnMajor RowOrColumnMajor => Microsoft.UI.Xaml.Automation.RowOrColumnMajor.RowMajor;
        public IRawElementProviderSimple[] GetColumnHeaders() => cells.Where(c => c.ColumnHeader).Select(ProviderFromPeer).ToArray();
        public IRawElementProviderSimple[] GetRowHeaders() => cells.Where(c => c.RowHeader).Select(ProviderFromPeer).ToArray();
        internal IRawElementProviderSimple[] HeadersFor(CellPeer cell, bool rows)
        {
            if (!Current || Pane.View == null || cell.Geometry.rect.width == 0) return [];
            var result = new List<IRawElementProviderSimple>();
            foreach (var header in Pane.View.TableHeaders(Identity, cell.Geometry)) {
                if (((header.flags & VIEM_TABLE_ROW_HEADER) != 0) != rows) continue;
                // Keep one peer per origin, even if the referenced header
                // is outside the materialized part of this table.
                if (!origins.TryGetValue(header.cell_id, out var peer))
                    origins.Add(header.cell_id, peer = new CellPeer(this, header));
                result.Add(ProviderFromPeer(peer));
            }
            return result.ToArray();
        }
        public bool CanSelectMultiple => true;
        public bool IsSelectionRequired => false;
        public IRawElementProviderSimple[] GetSelection() => cells.Where(c => c.Selected).Select(ProviderFromPeer).ToArray();
        internal IRawElementProviderSimple Provider => ProviderFromPeer(this);
    }
    // UI Automation exposes multiple invokable actions as children. The
    // cell's own Invoke pattern continues to place the editor caret.
    private sealed partial class CellActionPeer(TablePeer table, ViemTableCell cell, ViemTableContext target,
        string title, uint action) : FrameworkElementAutomationPeer(table.Pane), IInvokeProvider
    {
        protected override string GetClassNameCore() => "MarkdownTableCellAction";
        protected override string GetNameCore() => title;
        protected override AutomationControlType GetAutomationControlTypeCore() => AutomationControlType.Button;
        protected override object GetPatternCore(PatternInterface pattern) => pattern == PatternInterface.Invoke ? this : base.GetPatternCore(pattern);
        protected override Rect GetBoundingRectangleCore() => table.ScreenBounds(cell.rect);
        protected override bool IsEnabledCore() => table.Current && table.Pane.View is { } view
            && CoreView.SameSelection(target.selection, view.LogicalSelection());
        public void Invoke()
        {
            if (!IsEnabledCore()) throw new InvalidOperationException("The table selection changed. Refresh its accessibility snapshot.");
            table.Pane.PerformTableAction(target, action);
        }
    }
    private sealed partial class CellPeer(TablePeer table, ViemTableCell cell) : FrameworkElementAutomationPeer(table.Pane), IGridItemProvider, ITableItemProvider, IInvokeProvider, IValueProvider, ISelectionItemProvider
    {
        internal ViemTableCell Geometry => cell;
        public int Row => checked((int)cell.row);
        public int Column => checked((int)cell.column);
        public int RowSpan => checked((int)cell.row_span);
        public int ColumnSpan => checked((int)cell.column_span);
        internal bool RowHeader => (cell.flags & VIEM_TABLE_ROW_HEADER) != 0;
        internal bool ColumnHeader => !RowHeader && (cell.flags & VIEM_TABLE_HEADER) != 0;
        public IRawElementProviderSimple ContainingGrid => table.Provider;
        internal bool Selected {
            get {
                var selection = table.Pane.tableSelection;
                return table.Current && selection.active != 0 && selection.table_id == cell.table_id
                    && cell.row >= Math.Min(selection.anchor_row, selection.active_row) && cell.row <= Math.Max(selection.anchor_row, selection.active_row)
                    && cell.column >= Math.Min(selection.anchor_column, selection.active_column) && cell.column <= Math.Max(selection.anchor_column, selection.active_column);
            }
        }
        protected override object GetPatternCore(PatternInterface pattern) => pattern is PatternInterface.GridItem or PatternInterface.TableItem or PatternInterface.Invoke or PatternInterface.Value or PatternInterface.SelectionItem ? this : base.GetPatternCore(pattern);
        protected override string GetClassNameCore() => "MarkdownTableCell";
        protected override IList<AutomationPeer> GetChildrenCore()
        {
            if (!table.Current || table.Pane.View is not { } view || cell.rect.width == 0
                || (cell.flags & VIEM_TABLE_READ_ONLY) != 0) return [];
            var context = view.TableContextAt(cell.text_start, table.Identity.document_id, table.Identity.document_revision, cell.table_id);
            var target = CellTarget(context, view.TableContext());
            var controls = new List<AutomationPeer>();
            foreach (var (title, action) in TableCellActions(target))
                controls.Add(new CellActionPeer(table, cell, target, title, action));
            return controls;
        }
        protected override string GetNameCore() {
            string role = RowHeader ? "Row header, row" : ColumnHeader ? "Column header, row" : "Row";
            return $"{role} {Row + 1}, column {Column + 1}{(Selected ? ", selected" : "")}";
        }
        protected override string GetHelpTextCore() => (cell.flags & VIEM_TABLE_READ_ONLY) != 0
            ? "Read-only table cell."
            : "Invoke to edit this cell. Open the editor context menu for cell, row, column and alignment actions.";
        protected override AutomationControlType GetAutomationControlTypeCore() => AutomationControlType.DataItem;
        protected override bool IsKeyboardFocusableCore() => true;
        protected override Rect GetBoundingRectangleCore() => cell.rect.width == 0 ? new Rect() : table.ScreenBounds(cell.rect);
        protected override bool IsOffscreenCore() => cell.rect.width == 0 || base.IsOffscreenCore();
        public bool IsSelected => Selected;
        public IRawElementProviderSimple SelectionContainer => table.Provider;
        public void Select() => SetSelection(false);
        public void AddToSelection() => SetSelection(true);
        private void SetSelection(bool extend)
        {
            if (!table.Current || table.Pane.View == null) throw new InvalidOperationException("The table changed. Refresh its accessibility snapshot.");
            var selection = table.Pane.View.TableSelection();
            if (!extend || selection.active == 0 || selection.table_id != cell.table_id) {
                selection.anchor_row = cell.row; selection.anchor_column = cell.column;
            }
            selection.active = 1; selection.table_id = cell.table_id;
            selection.active_row = cell.row; selection.active_column = cell.column;
            table.Pane.Run(() => table.Pane.View.SelectTableCells(selection));
        }
        public void RemoveFromSelection()
        {
            if (!table.Current) throw new InvalidOperationException("The table changed. Refresh its accessibility snapshot.");
            if (!Selected || table.Pane.View == null) return;
            var selection = table.Pane.View.TableSelection();
            if (selection.anchor_row != selection.active_row || selection.anchor_column != selection.active_column)
                throw new InvalidOperationException("Choose a new rectangular selection to exclude this cell.");
            selection.active = 0;
            table.Pane.Run(() => table.Pane.View.SelectTableCells(selection));
        }
        protected override void SetFocusCore() => Invoke();
        public void Invoke()
        {
            if (!table.Current || table.Pane.View == null) throw new InvalidOperationException("The table changed. Refresh its accessibility snapshot.");
            table.Pane.Run(() => table.Pane.View.Place(cell.text_start, VIEM_BOUNDARY_AFFINITY_DOWNSTREAM, table.Identity.document_revision));
            table.Pane.FocusEditor();
        }
        public IRawElementProviderSimple[] GetColumnHeaderItems() => table.HeadersFor(this, rows: false);
        public IRawElementProviderSimple[] GetRowHeaderItems() => table.HeadersFor(this, rows: true);
        public bool IsReadOnly => true;
        public string Value => table.Current ? table.Pane.View!.FormattedRange(cell.text_start, cell.text_end) : "";
        public void SetValue(string value) => throw new InvalidOperationException("Invoke the cell and use the editor text-input provider to replace its content.");
    }
}
