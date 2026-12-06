using System.Globalization;
using System.Text;
using Microsoft.Graphics.Canvas.Text;
using Microsoft.Graphics.Canvas.UI.Xaml;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Input;
using Viem.Windows.Core;
using Viem.Windows.Rendering;
using Viem.Windows.Shell;

namespace Viem.Windows.Editor;

internal sealed partial class CommandPrompt : Grid, IDisposable
{
    private readonly CanvasControl canvas = new();
    private readonly EditorPane pane;
    private readonly Preferences preferences;
    private CanvasTextLayout? layout;
    private PromptState? state;
    private float scroll;
    private ChromeStyle? fontStyle;
    private string displayText = "";
    private string? indexedText;
    private readonly Dictionary<ulong, int> displayIndices = [];
    private readonly List<(ulong Offset, float X)> caretStops = [];
    private bool resourcesReady;
    private bool dragging, caret = true;
    private ulong anchor;
    public CommandPrompt(EditorPane pane, Preferences preferences)
    {
        this.pane = pane; this.preferences = preferences; Children.Add(canvas);
        AutomationProperties.SetName(this, "Command line");
        canvas.CreateResources += (_, _) => { resourcesReady = true; layout?.Dispose(); layout = null; pane.Run(Refresh); };
        canvas.Draw += (_, e) => pane.Run(() => {
            var style = pane.CommandStyle;
            e.DrawingSession.Clear(style.Background);
            if (layout == null || state == null) return;
            float top = ((float)ActualHeight - (float)layout.LayoutBounds.Height) / 2 + pane.CommandVerticalInset;
            float left = pane.CommandInset - scroll;
            int start = DisplayIndex(Math.Min(state.Anchor, state.Active));
            int end = DisplayIndex(Math.Max(state.Anchor, state.Active));
            if (start != end)
                foreach (var r in layout.GetCharacterRegions(start, end - start))
                { var bounds = r.LayoutBounds; bounds.X += left; bounds.Y += top; e.DrawingSession.FillRectangle(bounds, preferences.Theme.Selection); }
            e.DrawingSession.DrawTextLayout(layout, left, top, style.Foreground);
            var p = layout.GetCaretPosition(DisplayIndex(state.Active), false);
            if (caret) e.DrawingSession.DrawLine(p.X + left, top, p.X + left, top + (float)layout.LayoutBounds.Height, style.Foreground, 2);
#if DEBUG
            LastDrawnText = displayText;
#endif
        });
        canvas.PointerPressed += (_, e) => {
            if (pane.View == null || layout == null) return;
            pane.FocusEditor(); state = pane.View.Prompt(); anchor = Hit(e.GetCurrentPoint(canvas).Position); dragging = true; canvas.CapturePointer(e.Pointer);
            pane.Run(() => pane.View.EditPrompt(state, anchor, anchor)); e.Handled = true;
        };
        canvas.PointerMoved += (_, e) => { if (dragging && pane.View != null) { ulong active = Hit(e.GetCurrentPoint(canvas).Position); pane.Run(() => pane.View.EditPrompt(pane.View.Prompt(), anchor, active)); } };
        canvas.PointerReleased += (_, e) => { dragging = false; canvas.ReleasePointerCapture(e.Pointer); };
        canvas.PointerCaptureLost += (_, _) => dragging = false;
        SizeChanged += (_, _) => pane.Run(Refresh);
    }
    private ulong Hit(global::Windows.Foundation.Point point)
    {
        if (layout == null || state == null) return 0;
        double x = point.X - pane.CommandInset + scroll;
        return caretStops.MinBy(stop => Math.Abs(stop.X - x)).Offset;
    }

    private int DisplayIndex(ulong offset) => Prefix(state!).Length + displayIndices[offset];

    private string IndexText(string text)
    {
        displayIndices.Clear();
        var display = new StringBuilder(text.Length);
        ulong offset = 0;
        foreach (var rune in text.EnumerateRunes())
        {
            displayIndices[offset] = display.Length;
            int value = rune.Value;
            if (value < 32) display.Append('^').Append((char)(value + 64));
            else if (value == 127) display.Append("^?");
            else if (value is >= 128 and <= 159 or 0x2028 or 0x2029) display.Append($"<{value:x2}>");
            else display.Append(rune.ToString());
            offset += (ulong)rune.Utf8SequenceLength;
        }
        displayIndices[offset] = display.Length;
        indexedText = text;
        return display.ToString();
    }
    public void Refresh()
    {
        if (pane.View == null) return;
        state = pane.View.Prompt();
        string prefix = Prefix(state);
        if (prefix.Length == 0) { ClearPresentation(); return; }
        // A newly shown CanvasControl may not have a device or width yet.
        // CreateResources/SizeChanged will render the latest core prompt when ready.
        if (!resourcesReady || ActualWidth <= 0) return;
        var style = pane.CommandStyle;
        if (layout == null || indexedText != state.Text || displayText[0] != prefix[0] || fontStyle?.FontIdentity != style.FontIdentity)
        {
            string text = prefix + IndexText(state.Text);
            layout?.Dispose();
            layout = style.Layout(canvas.Device, text);
            displayText = text; fontStyle = style;
            caretStops.Clear();
            var map = new Utf8IndexMap(state.Text);
            foreach (int boundary in StringInfo.ParseCombiningCharacters(state.Text).Append(state.Text.Length))
            {
                ulong offset = (ulong)map.Utf8(boundary);
                caretStops.Add((offset, layout.GetCaretPosition(DisplayIndex(offset), false).X));
            }
        }
        float x = layout.GetCaretPosition(DisplayIndex(state.Active), false).X;
        float available = Math.Max(1, (float)(ActualWidth - pane.CommandInset - pane.CommandRightInset));
        scroll = Math.Min(scroll, Math.Max(0, (float)layout.LayoutBounds.Width - available));
        if (x - scroll > available) scroll = x - available;
        if (x - scroll < 0) scroll = x;
        canvas.Invalidate();
    }
    private static string Prefix(PromptState value) => value.Info.identity.kind switch { 1 => ":", 2 => "/", 3 => "?", 4 => "=", _ => "" };
    internal void ClearPresentation()
    {
        state = null; layout?.Dispose(); layout = null; displayText = ""; indexedText = null; scroll = 0;
        displayIndices.Clear(); caretStops.Clear();
        canvas.Invalidate();
    }
#if DEBUG
    internal string LastDrawnText { get; private set; } = "";
    internal float ScrollOffset => scroll;
#endif
    public void Blink(bool visible) { caret = visible; canvas.Invalidate(); }
    public void Dispose() { layout?.Dispose(); canvas.RemoveFromVisualTree(); }
}
