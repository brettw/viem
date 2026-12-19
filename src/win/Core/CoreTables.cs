using Viem.Windows.Interop;
using static Viem.Windows.Interop.Native;
using static Viem.Windows.Interop.Abi;

namespace Viem.Windows.Core;

internal sealed unsafe partial class CoreView
{
    public static bool SameSelection(ViemLogicalSelectionIdentity left, ViemLogicalSelectionIdentity right)
    {
        if (left.document_id != right.document_id || left.document_revision != right.document_revision
            || left.view_id != right.view_id || left.text_start != right.text_start || left.text_end != right.text_end
            || left.kind != right.kind) return false;
        for (int i = 0; i < 32; i++) if (left.state_identity[i] != right.state_identity[i]) return false;
        return true;
    }
    public ViemTableCell[] TableCells(ViemLayoutSnapshotIdentity identity)
    {
        ulong required = 0;
        uint status = viem_core_view_copy_table_cells(Document.Handle, Id, &identity, null, 0, &required);
        if (status != VIEM_STATUS_BUFFER_TOO_SMALL) Check(status, "Read table geometry");
        var result = new ViemTableCell[checked((int)required)];
        fixed (ViemTableCell* p = result) Check(viem_core_view_copy_table_cells(Document.Handle, Id, &identity, p, required, &required), "Copy table geometry");
        return result;
    }
    public ViemTableCell[] TableHeaders(ViemLayoutSnapshotIdentity identity, ViemTableCell cell)
    {
        ulong required = 0;
        uint status = viem_core_view_copy_table_headers(Document.Handle, Id, &identity, cell.table_id, cell.cell_id, null, 0, &required);
        if (status != VIEM_STATUS_BUFFER_TOO_SMALL) Check(status, "Read table headers");
        if (required == 0) return [];
        var result = new ViemTableCell[checked((int)required)];
        fixed (ViemTableCell* p = result)
            Check(viem_core_view_copy_table_headers(Document.Handle, Id, &identity, cell.table_id, cell.cell_id, p, required, &required), "Copy table headers");
        return result;
    }
    public ViemTableSelection TableSelection()
    {
        var selection = new ViemTableSelection();
        Check(viem_core_view_table_selection(Document.Handle, Id, &selection), "Read cell selection");
        return selection;
    }
    public string TableSelectionText(ViemTableSelection selection)
    {
        ulong required = 0;
        uint status = viem_core_view_copy_table_selection_text(Document.Handle, Id, &selection, null, 0, &required);
        if (status != VIEM_STATUS_BUFFER_TOO_SMALL) Check(status, "Read selected table text");
        var bytes = new byte[checked((int)required)];
        fixed (byte* p = bytes) Check(viem_core_view_copy_table_selection_text(Document.Handle, Id, &selection, p, required, &required), "Copy selected table text");
        return System.Text.Encoding.UTF8.GetString(bytes);
    }
    public ViemFormattedUtf8Range[] TableSelectionRanges(ViemTableSelection selection)
    {
        ulong required = 0;
        uint status = viem_core_view_copy_table_selection_ranges(Document.Handle, Id, &selection, null, 0, &required);
        if (status != VIEM_STATUS_BUFFER_TOO_SMALL) Check(status, "Read selected table ranges");
        var ranges = new ViemFormattedUtf8Range[checked((int)required)];
        fixed (ViemFormattedUtf8Range* p = ranges) Check(viem_core_view_copy_table_selection_ranges(Document.Handle, Id, &selection, p, required, &required), "Copy selected table ranges");
        return ranges;
    }
    public void SelectTableCells(ViemTableSelection selection) => Apply(outcome => {
        var request = selection; return viem_core_view_select_table_cells(Document.Handle, Id, &request, outcome);
    });
    public ViemTableContext TableContext()
    {
        var result = new ViemTableContext();
        Check(viem_core_view_table_context(Document.Handle, Id, &result), "Read table actions");
        return result;
    }
    public ViemTableContext TableContextAt(ulong offset, ulong documentId, ulong revision, ulong tableId = 0)
    {
        var result = new ViemTableContext();
        Check(viem_core_view_table_context_at(Document.Handle, Id, documentId, revision, offset, tableId, &result), "Read table cell");
        return result;
    }
    public void InsertTable(uint columns, uint bodyRows, bool includeHeader, ViemLogicalSelectionIdentity selection) => Apply(outcome => {
        var request = new ViemInsertTable(); request.expected_selection = selection;
        request.columns = columns; request.body_rows = bodyRows; request.include_header = includeHeader ? 1u : 0u;
        return viem_core_view_insert_table(Document.Handle, Id, &request, outcome);
    });
    public void TableAction(uint action, ViemTableContext expected, uint alignment = 0) => Apply(outcome => {
        var request = new ViemTableAction(); request.action = action; request.expected = expected; request.alignment = alignment;
        return viem_core_view_table_action(Document.Handle, Id, &request, outcome);
    });
}
