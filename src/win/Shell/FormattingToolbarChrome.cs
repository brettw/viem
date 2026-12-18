using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Media;
using Windows.Foundation;
using Viem.Windows.Core;
using static Viem.Windows.Interop.Native;

namespace Viem.Windows.Shell;

internal sealed partial class EditorWindow
{
    private FormattingToolbar? formattingToolbar;
    private readonly ToggleButton toolbarToggle = new() { Width = 40, Height = 30, MinHeight = 0, Padding = new(0), BorderThickness = new(0), Visibility = Visibility.Collapsed, AllowFocusOnInteraction = false };
    // Markdown with Preview off has no toolbar; this title-bar button takes
    // the toolbar toggle's place and turns Preview back on.
    private readonly Button previewToggle = new() { Width = 40, Height = 30, MinHeight = 0, Padding = new(0), BorderThickness = new(0), Visibility = Visibility.Collapsed, AllowFocusOnInteraction = false };
    private bool closeAfterToolbarPopup;

    private void ConfigureFormattingToolbar()
    {
        // The same thin rectangle and three square buttons as the Mac title bar.
        var geometry = new GeometryGroup();
        geometry.Children.Add(new RectangleGeometry { Rect = new Rect(1.5, 3.5, 21, 11) });
        foreach (double x in new[] { 4d, 10d, 16d }) geometry.Children.Add(new RectangleGeometry { Rect = new Rect(x, 7, 4, 4) });
        var icon = new Microsoft.UI.Xaml.Shapes.Path { Data = geometry, StrokeThickness = 1, Width = 24, Height = 18 };
        EditorToolbar.BindIconBrush(icon, Microsoft.UI.Xaml.Shapes.Shape.StrokeProperty);
        toolbarToggle.Content = icon;
        AutomationProperties.SetName(toolbarToggle, "Formatting toolbar");
        toolbarToggle.Click += (_, _) => Safe(() => {
            if (ActivePane != null) preferences.SetFormattingToolbar(VIEM_FORMAT_MARKDOWN, toolbarToggle.IsChecked == true);
            SynchronizeFormattingToolbar(); RestoreEditorFocusAfterControl(); return Task.CompletedTask;
        });
        previewToggle.Content = FormattingToolbar.FormattedViewIcon();
        AutomationProperties.SetName(previewToggle, "Markdown Preview");
        ToolTipService.SetToolTip(previewToggle, "Markdown Preview");
        previewToggle.Click += (_, _) => Safe(() => {
            if (ActivePane is { View: { } view } pane) pane.Run(() => pane.SetMarkdownPreview(true));
            SynchronizeFormattingToolbar(); RestoreEditorFocusAfterControl(); return Task.CompletedTask;
        });
    }

    private FormattingToolbar EnsureFormattingToolbar()
    {
        if (formattingToolbar != null) return formattingToolbar;
        using var startup = Diagnostics.StartupPerformance.Measure("window.formattingToolbar");
        var toolbar = new FormattingToolbar();
        formattingToolbar = toolbar;
        toolbar.PopupsClosed += () => {
            if (closeAfterToolbarPopup && !toolbar.HasOpenPopup) DispatcherQueue.TryEnqueue(Close);
        };
        AttachToolbar(toolbar, 2);
        return toolbar;
    }

    // Use the wait for a large projection to create UI resources on the
    // dispatcher. The actual document still determines toolbar visibility
    // after file validation and any recovery prompt.
    private void PreparePendingPreview(string path)
    {
        if (IsDiffWindow || !preferences.MarkdownFormattedView || !preferences.ShowFormattingToolbar(VIEM_FORMAT_MARKDOWN)
            || !CoreDocument.IsMarkdown(CoreDocument.FormatForPath(path))) return;
        using var startup = Diagnostics.StartupPerformance.Measure("window.preparePreview");
        EnsureFormattingToolbar().Visibility = Visibility.Collapsed;
    }

    // Only Markdown Preview has a formatting toolbar.
    private void PrepareFormattingToolbar(CoreDocument document, uint? display = null)
    {
        bool visible = !IsDiffWindow && (display ?? preferences.InitialDisplay(document)) == VIEM_VIEW_DISPLAY_PREVIEW && preferences.ShowFormattingToolbar(VIEM_FORMAT_MARKDOWN);
        if (visible) EnsureFormattingToolbar();
        if (formattingToolbar != null) formattingToolbar.Visibility = visible ? Visibility.Visible : Visibility.Collapsed;
    }

    private void RestoreEditorFocusAfterControl()
    {
        var target = ActivePane;
        var timer = DispatcherQueue.CreateTimer();
        timer.Interval = TimeSpan.FromMilliseconds(16); timer.IsRepeating = false;
        timer.Tick += (_, _) => { if (!closed && ActivePane == target && target?.View is { Id: not 0 }) target.FocusEditor(); };
        timer.Start();
    }

    private void SynchronizeFormattingToolbar()
    {
        if (closed) return;
        var document = ActivePane?.Document;
        // Keep the reserved toolbar height until the view can report its own format.
        bool preview = !IsDiffWindow && ActivePane is { } pane && (pane.View is { } view
            ? CoreDocument.IsMarkdown(view.State.format)
            : (pane.InitialDisplay ?? preferences.InitialDisplay(pane.Document)) == VIEM_VIEW_DISPLAY_PREVIEW);
        bool visible = preview && preferences.ShowFormattingToolbar(VIEM_FORMAT_MARKDOWN);
        // Preview shows the toolbar toggle; literal Markdown offers Preview
        // in its place. Text and other Code show neither.
        bool literalMarkdown = !IsDiffWindow && !preview && View?.State.format == VIEM_FORMAT_CODE && document?.IsMarkdownDocument == true;
        toolbarToggle.Visibility = preview ? Visibility.Visible : Visibility.Collapsed;
        previewToggle.Visibility = literalMarkdown ? Visibility.Visible : Visibility.Collapsed;
        toolbarToggle.IsChecked = visible;
        ToolTipService.SetToolTip(toolbarToggle, visible ? "Hide Formatting Toolbar" : "Show Formatting Toolbar");
        if (visible) EnsureFormattingToolbar();
        formattingToolbar?.Synchronize(ActivePane, visible);
    }
    private FormattingToolbar? ActiveFormattingToolbar()
    {
        if (ActivePane is not { } pane || !Rich) return null;
        var toolbar = EnsureFormattingToolbar();
        toolbar.Synchronize(pane, preferences.ShowFormattingToolbar(VIEM_FORMAT_MARKDOWN), refresh: false);
        toolbar.RefreshActions();
        return toolbar;
    }

    private FormattingToolbar? insertValidationToolbar;
    private bool insertValidationPrepared;
    private FormattingToolbar? InsertPresentation()
    {
        if (!insertValidationPrepared)
        {
            insertValidationPrepared = true;
            insertValidationToolbar = ActiveFormattingToolbar();
        }
        return insertValidationToolbar;
    }
    private bool FormattingActionAvailable(ToolbarAction action)
        => InsertPresentation()?.ActionAvailable(action) == true;

    internal void ExecuteFormattingAction(ToolbarAction action)
    {
        if (ActivePane is not { CanUseFormattingCommands: true } pane) return;
        var toolbar = EnsureFormattingToolbar();
        toolbar.Synchronize(pane, preferences.ShowFormattingToolbar(VIEM_FORMAT_MARKDOWN));
        toolbar.Execute(action);
    }

    internal void ExecuteAlert(uint kind)
    {
        if (ActivePane is not { CanUseFormattingCommands: true } pane) return;
        var toolbar = EnsureFormattingToolbar();
        toolbar.Synchronize(pane, preferences.ShowFormattingToolbar(VIEM_FORMAT_MARKDOWN));
        toolbar.ChooseAlert(kind);
    }
#if DEBUG
    internal FormattingToolbar Toolbar => formattingToolbar ?? throw new InvalidOperationException("The formatting toolbar has not been needed.");
    internal bool ToolbarCreated => formattingToolbar != null;
    internal ToggleButton ToolbarToggle => toolbarToggle;
    internal Button PreviewToggle => previewToggle;
    internal ToggleButton MenuToggle => menuToggle;
#endif
}
