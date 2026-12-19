using Windows.Foundation;

namespace Viem.Windows.Editor;

internal enum TableHoverKind { Column, LeftRow, RightRow, RowSelection, ColumnSelection }

/// <summary>Table hover bands use document edges, never viewport clipping edges.</summary>
internal static class TableHoverGeometry
{
    // How far above the table's top edge its column strip reaches. Points
    // below the edge belong to the header cells, so the strip grows upward.
    internal const double ColumnStripReach = 7;

    internal static TableHoverKind? Hit(Point point, Rect cell, Rect table, Rect viewport)
    {
        if (point.X < viewport.Left || point.Y < viewport.Top
            || point.X >= viewport.Right || point.Y >= viewport.Bottom) return null;
        bool top = point.Y >= table.Top - ColumnStripReach && point.Y <= table.Top + 1
            && point.X >= table.Left && point.X <= table.Right;
        if (top) {
            bool ownsColumn = point.X >= cell.Left && (point.X < cell.Right
                || point.X == cell.Right && cell.Right == table.Right);
            return ownsColumn ? TableHoverKind.Column : null;
        }
        bool ownsRow = point.Y >= cell.Top && (point.Y < cell.Bottom
            || point.Y == cell.Bottom && cell.Bottom == table.Bottom);
        if (!ownsRow) return null;
        // The left zone is the row's selection margin, through the table's
        // border; the right zone reaches the right edge of the viewport.
        if (point.X < table.Left + 1) return TableHoverKind.LeftRow;
        if (point.X >= table.Right - 1) return TableHoverKind.RightRow;
        return null;
    }

    internal static Rect Activation(TableHoverKind kind, Rect cell, Rect table, Rect viewport) => kind switch {
        TableHoverKind.Column => new(cell.X, table.Y - ColumnStripReach, cell.Width, ColumnStripReach + 1),
        TableHoverKind.LeftRow => new(viewport.Left, cell.Y, Math.Max(0, table.Left + 1 - viewport.Left), cell.Height),
        TableHoverKind.RightRow => new(table.Right - 1, cell.Y, Math.Max(0, viewport.Right - table.Right + 1), cell.Height),
        _ => new(cell.X, cell.Y, 0, 0),
    };

    internal static Rect Placement(TableHoverKind kind, Rect cell, Rect table, Size widget, Size viewport)
    {
        bool column = kind is TableHoverKind.Column or TableHoverKind.ColumnSelection;
        double left = table.Left - widget.Width - 4, right = table.Right + 4;
        double x = column ? cell.X + cell.Width / 2 - widget.Width / 2
            : kind == TableHoverKind.RightRow ? right : left;
        bool Fits(double candidate) => candidate >= 0 && candidate + widget.Width <= viewport.Width;
        if (!column && !Fits(x)) {
            double opposite = kind == TableHoverKind.RightRow ? left : right;
            if (Fits(opposite)) x = opposite;
        }
        double y = column ? table.Y - widget.Height - 4 : cell.Y + cell.Height / 2 - widget.Height / 2;
        if (y < 0) y = cell.Bottom + 4;
        return new(Math.Clamp(x, 0, Math.Max(0, viewport.Width - widget.Width)),
            Math.Clamp(y, 0, Math.Max(0, viewport.Height - widget.Height)), widget.Width, widget.Height);
    }

    internal static Rect RetentionPath(Rect widget, Rect activation) => new(
        Math.Min(widget.Left, activation.Left) - 3, Math.Min(widget.Top, activation.Top) - 3,
        Math.Max(widget.Right, activation.Right) - Math.Min(widget.Left, activation.Left) + 6,
        Math.Max(widget.Bottom, activation.Bottom) - Math.Min(widget.Top, activation.Top) + 6);
}
