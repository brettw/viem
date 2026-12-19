using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Media;
using Viem.Windows.Core;
using Viem.Windows.Editor;
using Windows.Storage.Pickers;
using System.Security.Cryptography;
using static Viem.Windows.Interop.Native;

namespace Viem.Windows.Shell;

internal sealed partial class EditorWindow : Window
{
    private readonly Preferences preferences;
    private readonly Action capturePlacement;
    private readonly DocumentWindowPlacement windowPlacement;
    private readonly Grid root = new();
    private readonly Grid titleBar = new() { Height = 32 };
    private readonly Grid titleDrag = new() { Background = new SolidColorBrush(Microsoft.UI.Colors.Transparent) };
    private readonly TextBlock titleText = new() { FontSize = 12, VerticalAlignment = VerticalAlignment.Center, Margin = new(12, 0, 0, 0), TextTrimming = TextTrimming.CharacterEllipsis };
    private readonly ToggleButton menuToggle = new() { Width = 40, Height = 30, MinHeight = 0, Padding = new(0), BorderThickness = new(0), Content = new FontIcon { Glyph = "\uE700", FontSize = 14 } };
    internal MenuBar Menu { get; } = new();
    private readonly PaneStackPanel paneGrid = new();
    private EditorPane.LaunchControls? launchControls, launchBaseControls;
    internal PaneStackPanel PaneStack => paneGrid;
    internal List<EditorPane> Panes { get; } = [];
    internal EditorPane? ActivePane { get; private set; }
    internal bool IsWindowActive { get; private set; }
    private bool closing, closed, updatingPreferences;
    private EditorPane? lastPane;
    private readonly Dictionary<CoreDocument, byte[]> savedSources = [];
    private static readonly Dictionary<CoreDocument, string> styleDefaultsWarnings = [];
    private static readonly Dictionary<CoreDocument, DocumentRecovery> recoveries = [];
    private Task effectQueue = Task.CompletedTask;
#if DEBUG
    internal Task PendingEffectsForTesting => effectQueue;
    internal Func<CoreDocument, Task<ContentDialogResult>>? CloseReviewDecisionForTesting { get; set; }
    internal Task RequestCloseForTesting() => RequestClose();
    internal Func<Task>? BeforePublishOpenForTesting { get; set; }
    internal Func<string, Task<string?>>? PickDirectoryFileForTesting { get; set; }
    internal Func<Task>? OpenDialogForTesting { get; set; }
    internal bool HasSavedBaselineForTesting(CoreDocument document, byte[] source) =>
        savedSources.TryGetValue(document, out var baseline) && baseline.AsSpan().SequenceEqual(SHA256.HashData(source));
#endif
    internal nint Hwnd => WinRT.Interop.WindowNative.GetWindowHandle(this);

    public EditorWindow(Preferences preferences, CoreDocument? document = null, DocumentWindowPlacement? placement = null, LaunchPreparation? launch = null, bool diffWindow = false, uint? display = null)
    {
        using var startup = Diagnostics.StartupPerformance.Measure("window.initialize");
        this.preferences = preferences;
        launchPreparation = launch;
        IsDiffWindow = diffWindow || launch?.Arguments.Diff == true;
        paneGrid.Configure(preferences);
        paneGrid.DragClosedPanes = ForgetDragClosedPanes;
        titleBar.Resources = new ResourceDictionary { Source = new Uri("ms-appx:///Shell/MenuToggleResources.xaml") };
        ConfigureFormattingToolbar();
        Diagnostics.StartupPerformance.Mark("window.resourcesReady");
        Title = "Viem";
        using (Diagnostics.StartupPerformance.Measure("window.attachContent")) Content = root;
        root.RowDefinitions.Add(new() { Height = GridLength.Auto }); root.RowDefinitions.Add(new() { Height = GridLength.Auto }); root.RowDefinitions.Add(new() { Height = GridLength.Auto }); root.RowDefinitions.Add(new() { Height = new(1, GridUnitType.Star) });
        root.RowDefinitions.Insert(3, new() { Height = GridLength.Auto });
        // The diff base and its splitter, then the panes; the first two are
        // empty outside diff mode.
        root.ColumnDefinitions.Add(new() { Width = new(0) });
        root.ColumnDefinitions.Add(new() { Width = new(0) });
        root.ColumnDefinitions.Add(new() { Width = new(1, GridUnitType.Star) });
        root.Children.Add(titleBar); Grid.SetColumnSpan(titleBar, 3);
        root.Children.Add(Menu); Grid.SetRow(Menu, 1); Grid.SetColumnSpan(Menu, 3);
        root.Children.Add(paneGrid); Grid.SetColumn(paneGrid, 2); Grid.SetRow(paneGrid, 4);
        titleBar.ColumnDefinitions.Add(new() { Width = new(1, GridUnitType.Star) }); titleBar.ColumnDefinitions.Add(new() { Width = GridLength.Auto }); titleBar.ColumnDefinitions.Add(new() { Width = GridLength.Auto }); titleBar.ColumnDefinitions.Add(new() { Width = new(138) });
        titleBar.Children.Add(titleDrag); titleDrag.Children.Add(titleText); titleBar.Children.Add(menuToggle); Grid.SetColumn(menuToggle, 1);
        titleBar.Children.Add(toolbarToggle); Grid.SetColumn(toolbarToggle, 2);
        titleBar.Children.Add(previewToggle); Grid.SetColumn(previewToggle, 2);
        // WinUI starts its graphics device on a worker. Extending the title
        // bar can wait on that device, so restore the frame and build the
        // menus and first controls while the native caption is in place.
        using (Diagnostics.StartupPerformance.Measure("window.menus")) BuildMenus();
        windowPlacement = placement ?? App.Instance.WindowPlacement;
        capturePlacement = windowPlacement.Track(this, () => IsDiffWindow ? 0 : paneGrid.OrderedPanes.FirstOrDefault()?.GutterWidth ?? 0, () => IsDiffWindow);
        Diagnostics.StartupPerformance.Mark("window.placementReady");
        bool openFiles = launch != null && HasLaunchFiles(launch.Arguments);
        if (openFiles) {
            using (Diagnostics.StartupPerformance.Measure("window.paneControls")) launchControls = new();
            if (IsDiffWindow) {
                launchBaseControls = new();
                EnsureDiffToolbar();
            } else if (launch?.FirstFilePath is { } path) PreparePendingPreview(path);
        }
        using (Diagnostics.StartupPerformance.Measure("window.extendTitleBar")) ExtendsContentIntoTitleBar = true;
        SetTitleBar(titleDrag);
        Diagnostics.StartupPerformance.Mark("window.chromeReady");
        // Starting Win2D during title-bar setup delays both. Overlap it
        // with the remaining theme setup and activation.
        launch?.PrepareDrawingDevice(preferences.StatusStyles.Status);
        WindowSizing.Appearance(this, preferences.Midnight);
        titleBar.SizeChanged += (_, _) => UpdateCaptionInset();
        AutomationProperties.SetName(menuToggle, "Show menu bar"); ToolTipService.SetToolTip(menuToggle, "Show or hide the menu bar");
        menuToggle.Click += (_, _) => Safe(() => { preferences.Set("windows", "showMenu", menuToggle.IsChecked == true); return Task.CompletedTask; });
        Activated += (_, e) =>
        {
            // End this window's access-key session before relinquishing ownership
            // of WinUI's thread-wide display mode to the newly active window.
            if (e.WindowActivationState == WindowActivationState.Deactivated) HideTemporaryMenu(deactivating: true);
            IsWindowActive = e.WindowActivationState != WindowActivationState.Deactivated;
            if (IsWindowActive) RestoreMenuFocusAfterActivation(e.WindowActivationState);
            if (!IsWindowActive) formattingToolbar?.DismissPopups();
            if (IsWindowActive && ActivePane is { View: { } view } activePane)
                activePane.Run(() => styleInspector?.FollowActiveView(view));
            foreach (var pane in Panes) { pane.CaretHoverFocusChanged(); pane.Canvas.Invalidate(); }
            if (IsWindowActive) RequestExternalFileChecks();
            if (ActivePane is { View: { } focusView } focusPane) Safe(async () => {
                if (focusView.FireAutocmd(IsWindowActive ? "FocusGained" : "FocusLost") is { } effects)
                    await ExecuteEffects(focusPane, effects, focusView);
            });
        };
        AppWindow.Closing += (_, e) => { if (!closing) { e.Cancel = true; Safe(RequestClose); } };
        Closed += (_, _) => {
            closed = true; preferences.Changed -= ApplyPreferences; preferences.RecentChanged -= RefreshRecentMenu; preferences.ThemesChanged -= RefreshThemeMenu;
            ReleaseLaunchPreparation();
            folderRequest?.Cancel();
            if (diffEnabled) EndDiff();
            ReleaseMenuAccessKeys();
            settingsWindow?.Close();
            var documents = Panes.Select(p => p.Document).Distinct().ToArray();
            foreach (var pane in Panes) pane.Dispose(); Panes.Clear(); paneGrid.Dispose();
            foreach (var doc in documents) if (!App.Instance.Windows.Where(w => w != this).Any(w => w.Panes.Any(p => p.Document == doc))) { App.Instance.BlockingEdits.Released(doc); doc.Dispose(); }
        };
        preferences.Changed += ApplyPreferences;
        preferences.RecentChanged += RefreshRecentMenu; preferences.ThemesChanged += RefreshThemeMenu;
        ConfigureMenuAccessKeys();
        ApplyPreferences();
        if (IsDiffWindow) BeginInitialDiff();
#if DEBUG
        // Native tests drive OpenArguments themselves after activation.
        if (Diagnostics.FrontendSmokeTests.ReportPath != null) openFiles = false;
#endif
        if (openFiles)
        {
            // The real document can be opened as soon as the shell is arranged.
            root.Loaded += (_, _) => BeginFileLaunch();
        }
        else if (!diffWindow || document != null)
            using (Diagnostics.StartupPerformance.Measure("window.initialPane")) AddPane(document ?? NewDocument(), display: display);
        WindowSizing.TrackMinimumSize(this, () => new(Math.Max(480, paneGrid.MinimumSize.Width),
            Math.Max(280, paneGrid.MinimumSize.Height + Math.Max(0, root.ActualHeight - paneGrid.ActualHeight))));
    }
    public new void Close()
    {
        if (formattingToolbar?.DismissPopups() == true) { closeAfterToolbarPopup = true; return; }
        // WinUI's Closed event may run after the HWND is gone. Sample before
        // native teardown, including a move whose Changed callback is queued.
        capturePlacement();
        base.Close();
    }
    private void UpdateCaptionInset()
    {
        double scale = root.XamlRoot?.RasterizationScale ?? 1;
        double inset = AppWindow.TitleBar.RightInset / scale;
        titleBar.ColumnDefinitions[3].Width = new(Math.Max(inset, 138 / scale));
    }
    private void ApplyPreferences()
    {
        if (updatingPreferences) return;
        updatingPreferences = true;
        bool dark = preferences.Midnight;
        root.RequestedTheme = dark ? ElementTheme.Dark : ElementTheme.Light;
        root.Background = new SolidColorBrush(preferences.Theme.Background);
        UpdateMenuVisibility();
        // WinUI normally makes both backgrounds transparent when extending
        // the title bar. Avoid redundant native caption updates.
        var caption = AppWindow.TitleBar;
        if (caption.ButtonBackgroundColor?.A != 0) caption.ButtonBackgroundColor = Microsoft.UI.Colors.Transparent;
        if (caption.ButtonInactiveBackgroundColor?.A != 0) caption.ButtonInactiveBackgroundColor = Microsoft.UI.Colors.Transparent;
        var foreground = dark ? Microsoft.UI.Colors.White : Microsoft.UI.Colors.Black;
        if (caption.ButtonForegroundColor != foreground) caption.ButtonForegroundColor = foreground;
        titleBar.Background = Menu.Background = new SolidColorBrush(dark ? Theme.Rgb(31, 31, 31) : Theme.Rgb(243, 243, 243));
        SynchronizeFormattingToolbar();
        GlobalSelectionOptions.Configure(preferences.DirectoryPath, preferences.Autoselect, preferences.Shiftselect);
        updatingPreferences = false;
        RefreshRecentMenu();
    }
    private void AttachToolbar(EditorToolbar toolbar, int gridRow)
    {
        toolbar.SetBinding(Control.BackgroundProperty, new Microsoft.UI.Xaml.Data.Binding {
            Source = titleBar, Path = new PropertyPath("Background")
        });
        Grid.SetRow(toolbar, gridRow);
        Grid.SetColumnSpan(toolbar, 3);
        root.Children.Add(toolbar);
    }

    private CoreDocument NewDocument(byte[]? source = null, string? path = null, uint? format = null, uint encoding = 0, uint fileFormat = 0,
        CoreDocument? reloading = null)
    {
        var doc = new CoreDocument(source ?? [], path, format, encoding, fileFormat, reloading);
        return ConfigureNewDocument(doc, source ?? [], path);
    }
    private CoreDocument ConfigureNewDocument(CoreDocument doc, byte[] source, string? path, bool missingOnDisk = false, bool launchOpen = false)
    {
        using var startup = Diagnostics.StartupPerformance.Measure("document.configure");
        try
        {
            using var claim = launchOpen && path != null ? new DocumentRecovery.PendingClaim(path, preferences.DirectoryPath) : null;
            doc.ConfigureEditingDefaults(preferences.Indentation, preferences.Whitespace, preferences.TextWidth, preferences.Associations);
            string[] diagnostics = [];
            doc.ConfigureForEditing("theme styles", () => diagnostics = preferences.AttachThemeDocument(doc));
            if (diagnostics.Length > 0) styleDefaultsWarnings[doc] = string.Join(Environment.NewLine, diagnostics);
            doc.ConfigureForEditing("selection settings", () => GlobalSelectionOptions.Seed(doc, preferences.DirectoryPath, preferences.Autoselect, preferences.Shiftselect));
            if (preferences.StartupCommands.Length > 0) doc.ConfigureForEditing("startup.viem", () => doc.InitializeStartup(preferences.StartupCommands));
            doc.ConfigureForEditing("selection settings", () => GlobalSelectionOptions.Attach(doc, preferences.DirectoryPath));
            if (path != null) {
                savedSources[doc] = SHA256.HashData(source ?? []);
                if (missingOnDisk) missingFileBaselines.Add(doc);
                doc.ConfigureForEditing("file attributes", () => {
                    if (File.Exists(path) && (File.GetAttributes(path) & FileAttributes.ReadOnly) != 0) doc.SetReadOnly(true);
                });
                doc.ConfigureForEditing("recovery backups", () => {
                    void Report(Exception error) => ActivePane?.Report(error);
                    recoveries[doc] = claim?.Attach(doc, DispatcherQueue, Report)
                        ?? DocumentRecovery.Claim(doc, path, preferences.DirectoryPath, DispatcherQueue, Report);
                });
            }
            doc.Disposed += () => { recoveries.Remove(doc); styleDefaultsWarnings.Remove(doc); missingFileBaselines.Remove(doc); };
            return doc;
        }
        catch { styleDefaultsWarnings.Remove(doc); doc.Dispose(); throw; }
    }
    internal void PaneReady(EditorPane pane)
    {
        ApplyInitialPaneHeight(pane);
        if (pane == ActivePane)
        {
            if (IsWindowActive && pane.View is { } view) pane.Run(() => styleInspector?.FollowActiveView(view));
            pane.FocusEditor();
        }
        UpdateTitle();
        var diagnostics = new List<string>();
        if (styleDefaultsWarnings.Remove(pane.Document, out string? warning)) diagnostics.Add(warning);
        if (pane.Document.StartupDiagnostics.Length > 0) diagnostics.Add(Path.Combine(preferences.DirectoryPath, pane.Document.StartupDiagnostics));
        if (pane.Document.ConfigurationDiagnostics.Length > 0) diagnostics.Add(pane.Document.ConfigurationDiagnostics);
        if (diagnostics.Count > 0) pane.SetMessage(string.Join(Environment.NewLine, diagnostics));
        OnPaneReady(pane);
    }
    partial void OnPaneReady(EditorPane pane);
    private void AttachPaneDocument(CoreDocument doc)
    {
        if (!savedSources.ContainsKey(doc))
        {
            var owner = App.Instance.Windows.FirstOrDefault(w => !w.closed
                && w.Panes.Any(p => p.Document == doc) && w.savedSources.ContainsKey(doc));
            if (owner != null) savedSources[doc] = owner.savedSources[doc];
        }
        GlobalSelectionOptions.Attach(doc, preferences.DirectoryPath);
        preferences.AttachThemeDocument(doc, initialize: false);
    }
    private void ReleaseDetachedDocument(CoreDocument doc)
    {
        if (App.Instance.Windows.SelectMany(w => w.Panes).Any(p => p.Document == doc)) return;
        savedSources.Remove(doc); App.Instance.BlockingEdits.Released(doc); doc.Dispose();
    }
    internal EditorPane AddPane(CoreDocument doc, int? position = null, int? splitIndex = null, bool vertical = false, EditorPane? replacing = null, bool splitBefore = false, bool focusNewPane = true, uint? display = null, bool? initialNumber = null, bool openingDeletion = false)
    {
        using var startup = Diagnostics.StartupPerformance.Measure("pane.construct");
        // Pane indexes below refer to committed views only.
        paneGrid.EndDrag();
        // Include any visible toolbar before attaching a canvas that can start
        // its native resources and first document layout immediately.
        if (focusNewPane) PrepareFormattingToolbar(doc, display);
        AttachPaneDocument(doc);
        var controls = launchControls;
        launchControls = null;
        var pane = new EditorPane(this, doc, preferences, controls) { InitialDisplay = display, InitialNumber = initialNumber };
        // A slow Git base may reveal the first live pane as soon as it attaches.
        if (openingDeletion && !doc.IsDirty) {
            doc.ProtectDeletedSide(true);
            diffLive = pane;
            deletedSide = true;
        }
        pane.Focused += SetActive;
        pane.RememberedArgument = ActivePane?.RememberedArgument ?? ulong.MaxValue;
        // A split keeps its source pane's alternate file, as Vim's windows do.
        pane.AlternatePath = ActivePane?.AlternatePath;
        if (replacing != null)
        {
            DiffPaneLeaving(replacing);
            int index = Panes.IndexOf(replacing); Panes[index] = pane;
            pane.RememberedArgument = replacing.RememberedArgument;
            pane.AlternatePath = replacing.Document.FilePath ?? replacing.AlternatePath;
            paneGrid.ReplacePane(replacing, pane); replacing.Focused -= SetActive; replacing.Dispose();
            if (lastPane == replacing) lastPane = null;
            ReleaseDetachedDocument(replacing.Document);
        }
        else { Panes.Insert(position ?? Panes.Count, pane); RebuildPanes(splitIndex, vertical, splitBefore); }
        if (focusNewPane) SetActive(pane);
        TrackExternalFile(doc);
        // The first pane takes focus when its canvas attaches. Complete focus
        // here if it already attached, or if an old input host could regain it.
        if (replacing != null || Panes.Count > 1 || pane.View != null) {
            paneGrid.UpdateLayout();
            if (focusNewPane) FocusPane(pane);
        }
        return pane;
    }
    internal void FocusPane(EditorPane pane, bool keepStatusFocus = false) { SetActive(pane); if (!keepStatusFocus) pane.FocusEditor(); }
    private void SetActive(EditorPane pane)
    {
        // WinUI can deliver a queued focus event after a pane was detached.
        if (closed || !Panes.Contains(pane) || pane.Document.Handle == 0) return;
        if (ActivePane != pane)
        {
            lastPane = ActivePane; ActivePane = pane;
        }
        if (diffEnabled && !diffStarting && diffLive != pane) Safe(() => LoadDiff(probeAvailability: true,
            listedFiles: diffBase.IsGit && CurrentDiffFile >= 0 ? diffFiles : null));
        if (IsWindowActive && pane.View is { } view) pane.Run(() => styleInspector?.FollowActiveView(view));
        foreach (var item in Panes) item.IsActive = item == pane;
        UpdateTitle();
    }
    private void RebuildPanes(int? splitIndex = null, bool vertical = false, bool splitBefore = false) => paneGrid.Rebuild(Panes, splitIndex, vertical, splitBefore);
    private void SyncPaneOrder() { var next = paneGrid.OrderedPanes.ToArray(); Panes.Clear(); Panes.AddRange(next); }

    internal void RequireSplitRoom(EditorPane? pane = null, bool vertical = false)
    {
        pane ??= ActivePane;
        if (pane == null || !Panes.Contains(pane)) throw new InvalidOperationException("No room to split the current view.");
        paneGrid.RequireSplitRoom(pane, preferences.StatusHeight, vertical);
    }

    internal EditorPane SplitPane(EditorPane pane, CoreDocument document, ulong? lines = null, bool vertical = false, bool before = true, bool focusNewPane = true)
    {
        RequireSplitRoom(pane, vertical);
        var added = AddPane(document, Panes.IndexOf(pane) + 1, splitIndex: Panes.IndexOf(pane), vertical: vertical, splitBefore: before, focusNewPane: focusNewPane, display: pane.Document == document ? pane.View?.Display : null, initialNumber: pane.View?.NumberEnabled);
        SyncPaneOrder();
        paneGrid.UpdateLayout();
        added.InitialHeightLines = lines; added.InitialVerticalSplit = vertical;
        ApplyInitialPaneHeight(added);
        // Adding the visual can initialize its core before SetActive runs.
        // Complete the split's existing activation after layout, so native
        // focus cannot remain in the old pane and restore it on activation.
        if (focusNewPane) FocusPane(added);
        return added;
    }

    private void ApplyInitialPaneHeight(EditorPane pane)
    {
        if (pane.View is not { } view || pane.InitialHeightLines is not { } lines || !Panes.Contains(pane)) return;
        pane.InitialHeightLines = null;
        if (pane.InitialVerticalSplit) paneGrid.ResizeWidth(pane, lines * (double)view.DefaultColumnWidth);
        else paneGrid.ResizePane(pane, lines * (double)view.DefaultLineHeight);
    }

    internal void UpdateTitle()
    {
        if (ActivePane == null || closed) return;
        int panes = Panes.Count - paneGrid.PreviewClosedPanes.Count;
        string value = ActivePane.Document.Name + (ActivePane.Document.IsDirty ? " •" : "") + (panes > 1 ? $" · {panes} panes" : "");
        if (titleText.Text != value) { Title = value + " — Viem"; titleText.Text = value; }
        menusDirty = true;
        if (openMenus.Count > 0) QueueInputTargetRefresh();
        SynchronizeFormattingToolbar();
    }
    private void Safe(Func<Task> action) { async void Execute() { try { await action(); } catch (OperationCanceledException) { } catch (Exception e) { ActivePane?.Report(e); } } Execute(); }
    internal async Task OpenDialog()
    {
#if DEBUG
        if (OpenDialogForTesting is { } open) { await open(); return; }
#endif
        var picker = new FileOpenPicker(); WinRT.Interop.InitializeWithWindow.Initialize(picker, Hwnd); picker.FileTypeFilter.Add("*");
        var files = await picker.PickMultipleFilesAsync();
        foreach (var file in files) await OpenNative(file.Path);
    }
    internal async Task OpenNative(string path)
    {
        path = ResolvePath(path);
        if (!File.Exists(path)) throw new FileNotFoundException("The file could not be found.", path);
        if (diffEnabled && ActivePane is { } compared) {
            if (compared.Document.FilePath is { } currentFile && SamePath(currentFile, path)) return;
            if (await ConfirmDiscard(compared, alwaysReview: true) && diffEnabled && ActivePane == compared)
                await OpenPath(path, targetPane: compared, force: true, compareHere: true);
            return;
        }
        if (App.Instance.Windows.SelectMany(w => w.Panes).Any(p => p.Document.FilePath is string file && FileIdentity.Same(file, path))) { await OpenPath(path); return; }
        bool reusable = Panes.Count == 1 && ActivePane is { Document: var current } && current.FilePath == null && current.State.source_byte_count == 0 && !current.IsDirty && (current.State.flags & (VIEM_DOCUMENT_STATE_CAN_UNDO | VIEM_DOCUMENT_STATE_CAN_REDO)) == 0;
        if (reusable) { await OpenPath(path); return; }
        // Read before opening a replacement window, so failed native opens leave
        // the existing window and buffer intact.
        if (File.Exists(path)) _ = await File.ReadAllBytesAsync(path);
        var window = NewWindow(null); await window.OpenPath(path);
    }
    internal async Task OpenLinkedDocument(EditorPane origin, LinkDestination target)
    {
        if (!Panes.Contains(origin)) throw new InvalidOperationException("The link's document was closed.");
        bool shared = App.Instance.Windows.Prepend(this).Distinct().Where(w => !w.closed).SelectMany(w => w.Panes)
            .Any(p => p.Document.FilePath is string path && FileIdentity.Same(path, target.Value));
        if (!shared && !File.Exists(target.Value)) throw new FileNotFoundException("The linked document could not be found.", target.Value);
        await OpenPath(target.Value, targetPane: origin, newWindow: true, linkFragment: target.Fragment, reuseOpenDocument: true);
    }
    private async Task ShowLinkedPane(EditorPane pane, string? fragment)
    {
        if (closed || !Panes.Contains(pane)) return;
        Activate(); FocusPane(pane);
        if (string.IsNullOrEmpty(fragment)) return;
        try
        {
            var view = await pane.Ready;
            if (!closed && Panes.Contains(pane) && ReferenceEquals(pane.View, view)) view.GoToLinkFragment(fragment);
        }
        catch (Exception error) { if (!closed && Panes.Contains(pane)) pane.Report(error); }
    }
    private async Task<string?> PickDirectoryFile(string directory)
    {
        var picker = new Microsoft.Windows.Storage.Pickers.FileOpenPicker(AppWindow.Id) { SuggestedFolder = directory };
        picker.FileTypeFilter.Add("*");
#if DEBUG
        if (PickDirectoryFileForTesting is { } pick) return await pick(directory);
#endif
        return (await picker.PickSingleFileAsync())?.Path;
    }
    internal async Task OpenPath(string path, bool split = false, bool force = false, ulong? splitLines = null,
        bool vertical = false, EditorPane? targetPane = null, bool newWindow = false, string? linkFragment = null, bool reuseOpenDocument = false, bool splitBefore = true,
        bool compareHere = false, long? diffGenerationAtOpen = null, CancellationToken cancellation = default, DiffFileSet? selectedDiff = null,
        LaunchPreparation? launch = null, bool openingDeletion = false)
    {
        using var startup = Diagnostics.StartupPerformance.Measure("document.open");
        var old = targetPane ?? ActivePane;
        if (diffGenerationAtOpen.HasValue && diffGeneration != diffGenerationAtOpen) throw new OperationCanceledException();
        // A new base owns its listing and this open as one cancellable request.
        using var diffOpen = selectedDiff == null && !split && !newWindow && old == ActivePane && comparison != null && old == diffLive
            ? StartDiffRequest(cancellation) : null;
        if (diffOpen != null) {
            cancellation = diffOpen.Token;
            diffGenerationAtOpen = diffGeneration;
        }
        var expected = old?.Document.State;
        string? originalPath = old?.Document.FilePath;
        bool? originalDirty = old?.Document.IsDirty;
        void ValidateTarget()
        {
            cancellation.ThrowIfCancellationRequested();
            if (diffGenerationAtOpen.HasValue && diffGeneration != diffGenerationAtOpen) throw new OperationCanceledException();
            if (closed || (old != null && (!Panes.Contains(old) || old.Document.Handle == 0
                || old.Document.State.document_id != expected!.Value.document_id
                || old.Document.State.document_revision != expected.Value.document_revision
                || old.Document.FilePath != originalPath || old.Document.IsDirty != originalDirty)))
                throw new InvalidOperationException("The document changed while opening the file.");
        }
        void RequireReplacementAllowed()
        {
            if (!split && !newWindow && old != null && !force && old.Document.IsDirty
                && App.Instance.Windows.SelectMany(w => w.Panes).Count(p => p.Document == old.Document) == 1)
                throw new InvalidOperationException("E37: No write since last change (add ! to override).");
        }
        var splitSource = split ? old : null;
        path = ResolvePath(path);
        bool pickedFile = Directory.Exists(path);
        // Checking split room runs WinUI layout. The shell picker can also
        // dispatch window events as it opens. Let the submitting input turn
        // finish and queue its effect before either can run another command.
        if (pickedFile || split) await Task.Yield();
        ValidateTarget();
        if (split) RequireSplitRoom(splitSource, vertical);
        if (pickedFile)
        {
            string? selection = null;
            await DeferExternalFileReviews(async () => { selection = await PickDirectoryFile(path); });
            path = selection ?? throw new OperationCanceledException();
            ValidateTarget();
            path = ResolvePath(path);
            if (!File.Exists(path)) throw new FileNotFoundException("The selected file could not be found.", path);
            if (!split && !newWindow && old?.Document.FilePath is string current && FileIdentity.Same(current, path))
            {
                await Reload(old, force);
                return;
            }
        }
        (EditorWindow Window, EditorPane Pane) FindExisting() => App.Instance.Windows.Prepend(this).Distinct()
            .Where(w => !w.closed).SelectMany(w => w.Panes.OrderByDescending(p => p == w.ActivePane).Select(p => (Window: w, Pane: p)))
            .FirstOrDefault(x => x.Pane.Document.FilePath is string named && FileIdentity.Same(named, path));
        var existing = FindExisting();
        async Task<bool> ShowExisting()
        {
            if (existing.Pane == null || split || compareHere || (diffEnabled && !newWindow && !reuseOpenDocument)
                || (newWindow && !reuseOpenDocument) || pickedFile) return false;
            if (reuseOpenDocument) await existing.Window.ShowLinkedPane(existing.Pane, linkFragment);
            else { existing.Window.Activate(); existing.Pane.FocusEditor(); }
            preferences.Remember(path); return true;
        }
        if (await ShowExisting()) return;
        RequireReplacementAllowed();
        byte[] bytes;
        using var preparedFile = launch != null && existing.Pane == null && !pickedFile
            ? await launch.FileFor(path, cancellation) : null;
        bool existsOnDisk = preparedFile != null || pickedFile || File.Exists(path);
        using (Diagnostics.StartupPerformance.Measure("document.read")) bytes = preparedFile?.Bytes
            ?? (newWindow && existing.Pane != null ? [] : existsOnDisk ? await File.ReadAllBytesAsync(path, cancellation) : []);
        ValidateTarget();
        existing = FindExisting();
        if (await ShowExisting()) return;
        RecoverySnapshot? recovered = null; bool readOnly = false;
        RecoveryCandidate[] retireCandidates = [];
        var preparedCore = preparedFile;
        if (existing.Pane == null)
        {
            var candidates = DocumentRecovery.Candidates(path, preferences.DirectoryPath);
            if (candidates.Length > 0)
            {
                preparedFile?.Dispose();
                preparedCore = null;
                var recoveryCandidate = candidates.FirstOrDefault(c => c.Snapshot != null);
                bool canDelete = candidates.All(c => c.CanDelete);
                var labels = new List<string> { "Open Read-Only" };
                if (canDelete) labels.Add("Edit and delete recovery file");
                int recoverIndex = recoveryCandidate == null ? -1 : labels.Count;
                if (recoveryCandidate != null) labels.Add("Recover Unsaved Changes");
                var choices = new RadioButtons { ItemsSource = labels, SelectedIndex = 0 };
                string explanation = canDelete
                    ? "Editing the disk version deletes the previous recovery file(s) after a new backup is saved. Recover restores unsaved changes and replaces the selected stale recovery file."
                    : "Some recovery files cannot be safely deleted and will be retained. Recover restores unsaved changes and replaces only a verified stale Viem recovery file.";
                var content = new StackPanel { Spacing = 12 }; content.Children.Add(new TextBlock { Text = "Another editing session or recovery file exists for " + Path.GetFileName(path) + ". " + explanation, TextWrapping = TextWrapping.Wrap }); content.Children.Add(choices);
                var dialog = new ContentDialog { XamlRoot = root.XamlRoot, RequestedTheme = root.RequestedTheme, Title = "Existing editing session", Content = content, PrimaryButtonText = "Open", CloseButtonText = "Cancel" };
                ContentDialogResult decision = ContentDialogResult.None;
                await DeferExternalFileReviews(async () => { decision = await dialog.ShowAsync(); });
                if (decision != ContentDialogResult.Primary) throw new OperationCanceledException();
                ValidateTarget();
                readOnly = choices.SelectedIndex == 0;
                if (choices.SelectedIndex == recoverIndex && recoveryCandidate != null)
                {
                    recovered = recoveryCandidate.Snapshot;
                    if (recoveryCandidate.CanDelete) retireCandidates = [recoveryCandidate];
                }
                else if (canDelete && choices.SelectedIndex == 1) retireCandidates = candidates;
            }
        }
        byte[] source = recovered?.source ?? bytes;
        var existingDocument = existing.Pane?.Document;
        var opening = existingDocument != null ? null
            : preparedCore != null ? Task.FromResult(preparedCore.Take())
            : Task.Run(() => new CoreDocument(source, path, recovered?.Format, recovered?.encoding ?? 0, recovered?.fileFormat ?? 0), cancellation);
        async Task<PreparedDiff> PrepareComparison()
        {
            var selection = selectedDiff ?? await ListDiffFiles(path, diffBase,
                diffBase.IsGit && diffFiles.Any(f => SamePath(f.Path, path)) ? diffFiles : null,
                detectRepository: false, probeAvailability: true, cancellation);
            return await PrepareDiff(path, selection, () => existingDocument is { Handle: not 0 } ? existingDocument.SavedSource() : bytes, cancellation);
        }
        var preparing = diffOpen != null || selectedDiff != null ? PrepareComparison() : null;
        try {
            await Task.WhenAll((Task?)opening ?? Task.CompletedTask, (Task?)preparing ?? Task.CompletedTask);
            ValidateTarget();
            if (preparing != null && diffLeft == null) {
                AttachFirstBase(preparing!.Result, preferences.Get("diff", "lineNumbers", true));
                await diffLeft!.Ready.WaitAsync(cancellation);
                ValidateTarget();
            }
            if (existingDocument != null && FindExisting().Pane?.Document != existingDocument)
                throw new OperationCanceledException("The selected file was closed or replaced while its comparison was loading.");
        } catch {
            if (opening?.IsCompletedSuccessfully == true) opening.Result.Dispose();
            if (preparing?.IsCompletedSuccessfully == true) preparing.Result.Dispose();
            throw;
        }
        using var preparedDiff = preparing?.Result;
        CoreDocument doc;
        if (opening == null) doc = existingDocument!;
        else
        {
            doc = opening.Result;
#if DEBUG
            if (BeforePublishOpenForTesting is { } beforePublish) await beforePublish();
#endif
            try { ValidateTarget(); RequireReplacementAllowed(); }
            catch { doc.Dispose(); throw; }
            // Another window may have published this file while its bytes or
            // private core were loading. Join that document before claiming
            // recovery ownership or exposing a second history for the file.
            existing = FindExisting();
            if (existing.Pane != null)
            {
                doc.Dispose();
                if (await ShowExisting()) return;
                doc = existing.Pane.Document;
                recovered = null; readOnly = false; retireCandidates = [];
            }
            else {
                doc = ConfigureNewDocument(doc, source, path, missingOnDisk: !existsOnDisk, launchOpen: preparedCore != null);
                if (preparedCore != null) launch!.Adopted(doc, preparedCore);
            }
        }
        try { ValidateTarget(); RequireReplacementAllowed(); if (split) RequireSplitRoom(splitSource, vertical); }
        catch { if (existing.Pane == null) { savedSources.Remove(doc); doc.Dispose(); } throw; }
        if (recovered != null) { savedSources[doc] = SHA256.HashData(bytes); doc.MarkRecovered(); }
        if (recovered != null || retireCandidates.Length > 0)
        {
            if (recoveries.TryGetValue(doc, out var recovery))
            {
                recovery.RetireAfterNextWrite(retireCandidates);
                doc.ConfigureForEditing("recovery snapshot", () => recovery.Write(RecoverySnapshot.Capture(doc)));
            }
            else doc.ConfigurationWarning("The previous recovery file was retained because a new recovery backup could not be established.");
        }
        if (readOnly) doc.SetReadOnly(true);
        uint? recoveredDisplay = recovered == null || (IsDiffWindow && !newWindow) ? null : CoreDocument.IsMarkdown(recovered.Format) ? VIEM_VIEW_DISPLAY_PREVIEW : VIEM_VIEW_DISPLAY_SOURCE;
        if (newWindow)
        {
            var window = NewWindow(doc, display: recoveredDisplay);
            if (savedSources.TryGetValue(doc, out var baseline)) window.savedSources[doc] = baseline;
            window.TrackExternalFile(doc);
            if (!Panes.Any(p => p.Document == doc)) savedSources.Remove(doc);
            window.ActivePane!.RememberedArgument = old?.RememberedArgument ?? ulong.MaxValue;
            if (reuseOpenDocument || !string.IsNullOrEmpty(linkFragment))
                await window.ShowLinkedPane(window.ActivePane!, linkFragment);
        }
        else if (preparedDiff != null) {
            try { AttachPaneDocument(doc); SwitchDiffFile(old!, doc, preparedDiff); }
            catch { if (existing.Pane == null && old!.Document != doc) ReleaseDetachedDocument(doc); throw; }
        }
        else
        {
            int index = old == null ? Panes.Count : Panes.IndexOf(old) + (split ? 1 : 0);
            ulong argument = old?.RememberedArgument ?? ulong.MaxValue;
            var opened = split && splitSource != null ? SplitPane(splitSource, doc, splitLines, vertical, before: splitBefore) : AddPane(doc, Math.Min(index, Panes.Count),
                replacing: old, display: recoveredDisplay, openingDeletion: openingDeletion && !existsOnDisk);
            opened.RememberedArgument = argument;
        }
        preferences.Remember(path);
    }
    internal async Task<bool> Save(EditorPane pane, bool saveAs = false, string? explicitPath = null, bool force = false, bool adoptPath = true, bool native = true)
    {
        var doc = pane.Document;
        using var externalWrite = new ExternalFileWrite(this, doc);
        string? path = explicitPath == null ? (saveAs ? null : doc.FilePath) : ResolvePath(explicitPath);
        if (path == null)
        {
            var picker = new FileSavePicker { SuggestedFileName = doc.Name == "Untitled" ? "Untitled" : Path.GetFileNameWithoutExtension(doc.Name) };
            string extension = doc.State.format switch {
                2 or 5 => ".md",
                VIEM_FORMAT_CODE when Path.GetExtension(doc.FilePath) is { Length: > 0 } codeExtension => codeExtension,
                _ => ".txt"
            };
            picker.FileTypeChoices.Add(CoreDocument.FormatName(doc.State.format), new List<string> { extension });
            WinRT.Interop.InitializeWithWindow.Initialize(picker, Hwnd);
            var file = await picker.PickSaveFileAsync(); if (file == null) return false; path = file.Path;
        }
        path = Path.GetFullPath(path);
        if (App.Instance.Windows.SelectMany(w => w.Panes).Any(p => p.Document != doc && p.Document.FilePath is string named && FileIdentity.Same(named, path))) throw new IOException("That file is already open in another document.");
        bool samePath = string.Equals(doc.FilePath, path, StringComparison.OrdinalIgnoreCase);
        if (doc.IsReadOnly && samePath && !force)
        {
            if (!native) throw new InvalidOperationException("E45: readonly option is set (use ! to override)");
            if (await Dialog("Read-only document", "Save this document anyway?", "Save Anyway", "Cancel") != ContentDialogResult.Primary) return false;
        }
        if (File.Exists(path) && samePath && savedSources.TryGetValue(doc, out var saved) && !force)
        {
            byte[] disk = await File.ReadAllBytesAsync(path);
            if (!SHA256.HashData(disk).AsSpan().SequenceEqual(saved))
            {
                var result = await Dialog("File changed on disk", "Another program changed this file. Overwrite its current contents with this document?", "Overwrite", "Cancel");
                if (result != ContentDialogResult.Primary) return false;
            }
        }
        else if (File.Exists(path) && explicitPath != null && !samePath && !force)
        { if (await Dialog("Replace file?", $"{path} already exists.", "Replace", "Cancel") != ContentDialogResult.Primary) return false; }
        var view = pane.View ?? throw new InvalidOperationException("The document has no editor view.");
        if (view.FireAutocmd("BufWritePre", path) is { } beforeEffects && !await ExecuteEffects(pane, beforeEffects, view))
            throw new OperationCanceledException();
        if (view.Outcome.command_status is not (VIEM_COMMAND_STATUS_NONE or VIEM_COMMAND_STATUS_COMPLETE))
            throw new InvalidOperationException("BufWritePre autocommands failed.");
        var state = doc.State; byte[] bytes = doc.Source(state.document_revision);
        DocumentRecovery? replacementRecovery = null;
        try
        {
            if (adoptPath && (!samePath || !recoveries.ContainsKey(doc)))
            {
                replacementRecovery = DocumentRecovery.Claim(doc, path, preferences.DirectoryPath, DispatcherQueue, e => pane.Report(e));
                replacementRecovery.Write(RecoverySnapshot.Capture(doc));
                if (!await replacementRecovery.Pending) throw new IOException("The new recovery snapshot could not be saved. The previous backup was retained.");
            }
            await Task.Run(() => Preferences.AtomicWrite(path, bytes));
        }
        catch { replacementRecovery?.Dispose(); throw; }
        if (samePath || adoptPath)
        {
            if (replacementRecovery != null) { if (recoveries.Remove(doc, out var previous)) previous.Dispose(); recoveries[doc] = replacementRecovery; }
            doc.FilePath = path;
            foreach (var w in App.Instance.Windows.Where(w => w.Panes.Any(p => p.Document == doc))) w.savedSources[doc] = SHA256.HashData(bytes);
            missingFileBaselines.Remove(doc);
            if (doc.State.document_revision == state.document_revision) doc.MarkSaved(state);
            if (!samePath) doc.RedetectLanguage();
            preferences.Remember(path);
        }
        if (view.FireAutocmd("BufWritePost", path) is { } afterEffects) await ExecuteEffects(pane, afterEffects, view);
        pane.SetMessage($"Saved {Path.GetFileName(path)}"); UpdateTitle();
        return true;
    }
    private bool HasSurvivingView(CoreDocument document, EditorPane? removing = null, bool closingWindow = false)
    {
        if (!closingWindow && Panes.Any(p => p != removing && p.Document == document)) return true;
        return App.Instance.Windows.Any(w => w != this && !w.closed && w.Panes.Any(p => p.Document == document));
    }
    private async Task<bool> ConfirmDiscard(EditorPane pane, bool closingWindow = false, bool alwaysReview = false)
    {
        var document = pane.Document;
        if (!document.IsDirty || (!alwaysReview && HasSurvivingView(document, pane, closingWindow))) return true;
        var reviewed = document.State;
        ContentDialogResult result;
#if DEBUG
        if (CloseReviewDecisionForTesting is { } decide) result = await decide(pane.Document);
        else
#endif
        result = await Dialog("Save changes?", $"Save changes to {pane.Document.Name} before closing?", "Save", "Cancel", "Discard");
        if (closed || !Panes.Contains(pane) || pane.Document != document || document.Handle == 0) return false;
        if (result == ContentDialogResult.Secondary) return document.State.document_revision == reviewed.document_revision;
        if (result != ContentDialogResult.Primary) return false;
        return await Save(pane) && pane.Document == document && document.Handle != 0 && !document.IsDirty;
    }
    private async Task RequestClose()
    {
        foreach (var doc in Panes.Select(p => p.Document).Distinct().ToArray())
        {
            var pane = Panes.First(p => p.Document == doc);
            if (!await ConfirmDiscard(pane, closingWindow: true)) return;
        }
        closing = true; Close();
    }
    /// The status bar's Close pane: Close for one view, with the same review.
    internal void RequestClosePane(EditorPane pane) => Safe(() => ClosePane(pane));
    internal async Task ClosePane(EditorPane pane, bool force = false)
    {
        paneGrid.EndDrag();
        if (closed || !Panes.Contains(pane)) return;
        if (!force && !await ConfirmDiscard(pane)) return;
        if (closed || !Panes.Contains(pane)) return;
        if (Panes.Count == 1) { closing = true; Close(); return; }
        RemovePane(pane); ActivePane?.FocusEditor();
    }
    private void RemovePane(EditorPane pane, bool rebuild = true)
    {
        pane.Focused -= SetActive;
        paneGrid.RemovePane(pane);
        if (Panes.Contains(pane)) ForgetPane(pane);
        if (rebuild) { RebuildPanes(); paneGrid.Equalize(); if (ActivePane != null) SetActive(ActivePane); }
    }
    private void ForgetPane(EditorPane pane)
    {
        pane.Focused -= SetActive;
        DiffPaneLeaving(pane);
        pane.Dispose(); Panes.Remove(pane);
        if (lastPane == pane) lastPane = null;
        ReleaseDetachedDocument(pane.Document);
        if (ActivePane == pane) ActivePane = Panes.FirstOrDefault();
    }

    private EditorPane? statusDragPane;
    /// A status drag may close lower views of the dragged view's buffer; it
    /// never closes a document. EndStatusDrag commits the closure.
    internal void DragStatusBar(EditorPane pane, double delta)
    {
        statusDragPane = pane;
        paneGrid.DragBar(pane, delta, Panes.Where(p => p != pane && p.Document == pane.Document).ToArray());
        UpdateTitle();
    }
    internal void EndStatusDrag(EditorPane pane) { paneGrid.EndDrag(); statusDragPane = null; }
    private void ForgetDragClosedPanes(IReadOnlyList<EditorPane> panes)
    {
        bool focusLost = ActivePane != null && panes.Contains(ActivePane);
        foreach (var pane in panes) ForgetPane(pane);
        // A closed focused view hands focus to the view whose bar was dragged.
        var next = focusLost && statusDragPane is { } dragged && Panes.Contains(dragged) ? dragged : ActivePane;
        if (next != null) { if (focusLost) FocusPane(next); else SetActive(next); }
        UpdateTitle();
    }
    internal async Task<ContentDialogResult> Dialog(string title, string text, string primary = "OK", string close = "", string secondary = "", ContentDialogButton defaultButton = ContentDialogButton.Primary)
    {
        var dialog = new ContentDialog { XamlRoot = root.XamlRoot, RequestedTheme = root.RequestedTheme, Title = title, Content = new ScrollViewer {
            Content = new TextBlock { Text = text, TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true },
            // A permanently visible scrollbar increases even a one-line prompt's
            // desired height when its mouse indicator expands.
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto, MaxHeight = 450
        }, PrimaryButtonText = primary, CloseButtonText = close, SecondaryButtonText = secondary, DefaultButton = defaultButton };
        openDialogs++;
        RevealDiffContent();
        try { return await dialog.ShowAsync(); }
        finally { openDialogs--; RequestExternalFileChecks(); }
    }
    internal void ChangeDirectory(EditorPane pane, string path)
    {
        Environment.CurrentDirectory = path;
        foreach (var window in App.Instance.Windows) {
            foreach (var openPane in window.Panes) openPane.RefreshStatusFilePath();
            if (window.diffEnabled) window.UpdateDiffToolbar();
        }
        pane.SetMessage(Environment.CurrentDirectory);
    }

    internal Task ApplyEffects(EditorPane pane, HostEffects effects)
    {
        GlobalSelectionOptions.Observe(pane.Document, effects.SelectionOptions);
        Task previous = effectQueue;
        var origin = pane.View;
        async Task Next() { await previous; await ExecuteEffects(pane, effects, origin); }
        return effectQueue = Next();
    }
    private async Task<bool> ExecuteEffects(EditorPane pane, HostEffects effects, CoreView? origin)
    {
            var continuation = effects.Requests.LastOrDefault(request => request.Value.kind == VIEM_EX_FRONTEND_SCRIPT_CONTINUATION);
            bool succeeded = false;
            try
            {
                if (effects.Output.Length > 0) pane.ShowCommandOutput(string.Join("\n", effects.Output));
                foreach (var request in effects.Requests)
                {
                    var r = request.Value; bool force = (r.flags & VIEM_EX_FRONTEND_FORCE) != 0;
                    // Reload retains the pane but replaces its document. A
                    // queued command still belongs to the document that emitted it.
                    if (pane.View != origin || pane.View == null || r.document_id != pane.Document.State.document_id) throw new OperationCanceledException();
                    switch (r.kind)
                    {
                        case VIEM_EX_FRONTEND_SCRIPT_CONTINUATION: break;
                        case VIEM_EX_FRONTEND_SPLIT:
                            if (request.Text.Length > 0) await OpenPath(request.Text, true, force, (r.flags & VIEM_EX_FRONTEND_HAS_COUNT) != 0 ? r.window_count : null, vertical: (r.flags & VIEM_EX_FRONTEND_VERTICAL) != 0, targetPane: pane);
                            else SplitPane(pane, pane.Document, (r.flags & VIEM_EX_FRONTEND_HAS_COUNT) != 0 ? r.window_count : null, (r.flags & VIEM_EX_FRONTEND_VERTICAL) != 0);
                            break;
                        case VIEM_EX_FRONTEND_NEW_PANE:
                            RequireSplitRoom(pane, (r.flags & VIEM_EX_FRONTEND_VERTICAL) != 0);
                            SplitPane(pane, NewDocument(), (r.flags & VIEM_EX_FRONTEND_HAS_COUNT) != 0 ? r.window_count : null, (r.flags & VIEM_EX_FRONTEND_VERTICAL) != 0);
                            break;
                        case VIEM_EX_FRONTEND_NEW:
                            if (!force && !await ConfirmDiscard(pane)) throw new OperationCanceledException();
                            AddPane(NewDocument(), replacing: pane); break;
                        case VIEM_EX_FRONTEND_EDIT: if (request.Text.Length > 0 && !string.Equals(ResolvePath(request.Text), pane.Document.FilePath, StringComparison.OrdinalIgnoreCase)) await OpenPath(request.Text, false, force, targetPane: pane); else if (pane.Document.FilePath != null) await Reload(pane, force); break;
                        case VIEM_EX_FRONTEND_JUMP_FILE_MARK:
                            var mark = CoreView.ResolveFileMark(request.Value.window_command);
                            var destination = App.Instance.Windows.Where(w => !w.closed).SelectMany(w => w.Panes.Select(p => (Window: w, Pane: p)))
                                .FirstOrDefault(item => item.Pane.Document.State.document_id == mark.DocumentId);
                            if (destination.Pane == null)
                            {
                                if (mark.Path.Length == 0) throw new InvalidOperationException("The marked buffer is no longer open.");
                                await OpenPath(mark.Path, targetPane: pane);
                                destination = App.Instance.Windows.Where(w => !w.closed).SelectMany(w => w.Panes.Select(p => (Window: w, Pane: p)))
                                    .FirstOrDefault(item => item.Pane.Document.FilePath is string path && FileIdentity.Same(path, mark.Path));
                            }
                            if (destination.Pane == null) throw new InvalidOperationException("The marked file could not be opened.");
                            await destination.Window.ShowLinkedPane(destination.Pane, null);
                            (await destination.Pane.Ready).JumpToFileMark(mark, force);
                            break;
                        case VIEM_EX_FRONTEND_EDIT_ALTERNATE:
                            if (pane.AlternatePath is not string alternate) throw new InvalidOperationException("E23: No alternate file");
                            await OpenPath(alternate, false, force, targetPane: pane);
                            break;
                        case VIEM_EX_FRONTEND_EDIT_NEW_WINDOW:
                            if (request.Text.Length > 0) await OpenPath(request.Text, targetPane: pane, newWindow: true);
                            else NewWindow(null);
                            break;
                        case VIEM_EX_FRONTEND_WRITE: case VIEM_EX_FRONTEND_SAVE_AS:
                            if (!await ExWrite(pane, request)) throw new OperationCanceledException(); break;
                        case VIEM_EX_FRONTEND_QUIT:
                            await ClosePane(pane, force); if (!closed && Panes.Contains(pane)) throw new OperationCanceledException(); break;
                        case VIEM_EX_FRONTEND_CQUIT:
                            int exitCode = unchecked((int)r.window_count);
                            App.Instance.BlockingEdits.Abort(exitCode);
                            foreach (var w in App.Instance.Windows.ToArray()) { w.closing = true; w.Close(); }
                            Environment.Exit(exitCode);
                            break;
                        case VIEM_EX_FRONTEND_QUIT_ALL: foreach (var w in App.Instance.Windows.ToArray()) { if (force) { w.closing = true; w.Close(); } else { await w.RequestClose(); if (!w.closing) throw new OperationCanceledException(); } } break;
                        case VIEM_EX_FRONTEND_WRITE_QUIT: case VIEM_EX_FRONTEND_XIT:
                            if (r.kind == VIEM_EX_FRONTEND_WRITE_QUIT || pane.Document.IsDirty || request.Text.Length > 0)
                                if (!await ExWrite(pane, request)) throw new OperationCanceledException();
                            if (pane.Document.IsDirty) throw new InvalidOperationException("The file was saved, but newer edits remain open.");
                            await ClosePane(pane, true); break;
                        case VIEM_EX_FRONTEND_WRITE_ALL: foreach (var doc in App.Instance.Windows.SelectMany(w => w.Panes).DistinctBy(p => p.Document).Where(p => p.Document.IsDirty).ToArray()) if (!await Save(doc, false, null, force, native: false)) throw new OperationCanceledException(); break;
                        case VIEM_EX_FRONTEND_WINDOW:
                            if (r.window_command == VIEM_WINDOW_RESIZE_INDEXED) ResizeWindow(pane, r.argument_count, (r.flags & VIEM_EX_FRONTEND_VERTICAL) != 0, r.argument_command, (r.flags & VIEM_EX_FRONTEND_HAS_COUNT) != 0 ? r.window_count : null);
                            else await WindowCommand(pane, r.window_command, (r.flags & VIEM_EX_FRONTEND_HAS_COUNT) != 0 ? r.window_count : 0);
                            break;
                        case VIEM_EX_FRONTEND_ONLY:
                            await WindowCommand(pane, VIEM_WINDOW_CLOSE_OTHERS, 1);
                            if (Panes.Any(other => other != pane)) throw new OperationCanceledException(); break;
                        case VIEM_EX_FRONTEND_PWD: pane.SetMessage(Environment.CurrentDirectory); break;
                        case VIEM_EX_FRONTEND_CD: ChangeDirectory(pane, ResolvePath(request.Text)); break;
                        case VIEM_EX_FRONTEND_FILE: if (request.Text.Length > 0) await RenameDocument(pane, ResolvePath(request.Text)); UpdateTitle(); break;
                        case VIEM_EX_FRONTEND_MESSAGE: pane.SetMessage(request.Text); break;
                        case VIEM_EX_FRONTEND_NORMAL: pane.View.Command(request.Text); break;
                        case VIEM_EX_FRONTEND_ARGUMENT: await NavigateArgument(pane, request); break;
                        case VIEM_EX_FRONTEND_READ:
                            string readPath = request.Text.Length == 0
                                ? pane.Document.FilePath ?? throw new InvalidOperationException("No file name.")
                                : ResolvePath(request.Text);
                            byte[] read = await File.ReadAllBytesAsync(readPath);
                            pane.View.ReadFile(read, r.document_id, r.document_revision, r.hard_line_start, (r.flags & VIEM_EX_FRONTEND_READ_SOURCE) != 0); break;
                        case VIEM_EX_FRONTEND_THEME:
                            // `:colorscheme`: the core matched the name against the published catalogue.
                            preferences.SelectTheme(string.Equals(request.Text, "Default", StringComparison.OrdinalIgnoreCase) ? null : request.Text);
                            break;
                        case VIEM_EX_FRONTEND_APPLICATION_OPTION:
                            ApplyScriptApplicationOption(pane, request.Text);
                            break;
                        case VIEM_EX_FRONTEND_CHECKTIME: await CheckExternalChanges(); break;
                    }
                }
                succeeded = true;
            }
            catch (OperationCanceledException) { }
            catch (Exception e) { pane.Report(e); }
            finally
            {
                if (continuation != null && origin is { Id: not 0 } && origin.Document.Handle != 0)
                {
                    bool accept = succeeded;
                    // Re-enter on the dispatcher only after this batch has left
                    // the queue. Synchronous :pwd loops cannot grow the stack.
                    DispatcherQueue.TryEnqueue(() => {
                        bool same = !closed && Panes.Contains(pane) && ActivePane == pane && pane.View == origin;
                        try { origin.ResumeScript(continuation.Value.window_count, accept && same); }
                        catch (Exception error) { if (pane.View == origin) pane.Report(error); }
                    });
                }
            }
            return succeeded;
    }
    private async Task Reload(EditorPane pane, bool force = false, byte[]? reviewedBytes = null)
    {
        var old = pane.Document;
        string? path = old.FilePath; if (path == null) return;
        var expected = old.State;
        if (!force && old.IsDirty && await Dialog("Revert to saved file?", "Unsaved changes will be discarded.", "Revert", "Cancel") != ContentDialogResult.Primary) throw new OperationCanceledException();
        byte[] bytes = reviewedBytes ?? await File.ReadAllBytesAsync(path);
        if (closed || !Panes.Contains(pane) || pane.Document != old || old.Handle == 0 ||
            old.FilePath != path || old.State.document_revision != expected.document_revision) return;
        var replacement = NewDocument(bytes, path, expected.format, reloading: old);
        var prepared = new List<(EditorWindow Window, EditorPane Pane, CoreView? View)>();
        try
        {
            if (old.IsReadOnly) replacement.SetReadOnly(true);
            foreach (var w in App.Instance.Windows.ToArray())
                foreach (var p in w.Panes.Where(p => p.Document == old))
                    prepared.Add((w, p, p.PrepareReplacement(replacement)));
        }
        catch
        {
            foreach (var entry in prepared) entry.View?.Dispose();
            savedSources.Remove(replacement); replacement.Dispose(); throw;
        }
        // All new views are ready before publishing; keep the panes themselves
        // so focus, split sizes, and argument-list positions remain unchanged.
        foreach (var entry in prepared)
            entry.Window.InstallReloadedPane(entry.Pane, replacement, entry.View);
        var baseline = savedSources[replacement];
        foreach (var w in prepared.Select(entry => entry.Window).Distinct())
        {
            w.savedSources.Remove(old); w.savedSources[replacement] = baseline; w.UpdateTitle();
            w.TrackExternalFile(replacement);
            if (w.diffEnabled && w.comparison == null && w.ActivePane?.Document == replacement) w.Safe(() => w.LoadDiff());
        }
        App.Instance.BlockingEdits.Replace(old, replacement);
        old.Dispose();
    }
    private EditorWindow NewWindow(CoreDocument? document, bool diffWindow = false, uint? display = null)
    {
        var w = new EditorWindow(preferences, document, windowPlacement, diffWindow: diffWindow, display: display); App.Instance.Windows.Add(w); w.Closed += (_, _) => App.Instance.Windows.Remove(w); w.Activate(); return w;
    }
    private void ResizeWindow(EditorPane current, ulong index, bool width, uint change, ulong? size)
    {
        if (index > (ulong)Panes.Count || change > 2) throw new InvalidOperationException("Invalid window number.");
        var pane = index == 0 ? current : Panes[(int)index-1];
        double unit = width ? pane.View?.DefaultColumnWidth ?? 8 : pane.View?.DefaultLineHeight ?? 16;
        paneGrid.Action(pane, 5, width ? 1u : 0u, (size ?? 0) * unit * (change == 2 ? -1 : 1), size == null ? 2u : change == 0 ? 0u : 1u);
    }
    private async Task WindowCommand(EditorPane pane, uint command, ulong count)
    {
        int index = Panes.IndexOf(pane), n = (int)Math.Clamp(count, 1, (ulong)Math.Max(Panes.Count, 1));
        EditorPane target = pane;
        switch (command)
        {
            case VIEM_WINDOW_FOCUS_DOWN: target = paneGrid.Action(pane, 1, 0, count); break;
            case VIEM_WINDOW_FOCUS_UP: target = paneGrid.Action(pane, 1, 1, count); break;
            case VIEM_WINDOW_FOCUS_LEFT: target = paneGrid.Action(pane, 1, 2, count); break;
            case VIEM_WINDOW_FOCUS_RIGHT: target = paneGrid.Action(pane, 1, 3, count); break;
            case VIEM_WINDOW_FOCUS_NEXT: target = Panes[count == 0 ? (index + 1) % Panes.Count : n - 1]; break;
            case VIEM_WINDOW_FOCUS_PREVIOUS: target = Panes[count == 0 ? (index - 1 + Panes.Count) % Panes.Count : n - 1]; break;
            case VIEM_WINDOW_FOCUS_TOP: target = Panes[0]; break;
            case VIEM_WINDOW_FOCUS_BOTTOM: target = Panes[^1]; break;
            case VIEM_WINDOW_FOCUS_LAST_ACCESSED: target = lastPane != null && Panes.Contains(lastPane) ? lastPane : pane; break;
            case VIEM_WINDOW_ROTATE_DOWN: paneGrid.Action(pane, 2, count); SyncPaneOrder(); break;
            case VIEM_WINDOW_ROTATE_UP: paneGrid.Action(pane, 2, count, flags: 1); SyncPaneOrder(); break;
            case VIEM_WINDOW_MOVE_TO_TOP: paneGrid.Action(pane, 4, 1); SyncPaneOrder(); break;
            case VIEM_WINDOW_MOVE_TO_BOTTOM: paneGrid.Action(pane, 4, 0); SyncPaneOrder(); break;
            case VIEM_WINDOW_MOVE_TO_LEFT: paneGrid.Action(pane, 4, 2); SyncPaneOrder(); break;
            case VIEM_WINDOW_MOVE_TO_RIGHT: paneGrid.Action(pane, 4, 3); SyncPaneOrder(); break;
            case VIEM_WINDOW_EXCHANGE: paneGrid.Action(pane, 3, count); SyncPaneOrder(); break;
            case VIEM_WINDOW_CLOSE_OTHERS:
                foreach (var p in Panes.Where(p => p != pane).ToArray()) { await ClosePane(p); if (Panes.Contains(p)) throw new OperationCanceledException(); } break;
            case VIEM_WINDOW_EQUALIZE_HEIGHTS: paneGrid.Equalize(); break;
            case VIEM_WINDOW_EQUALIZE_HEIGHT_ONLY: paneGrid.Equalize(1); break;
            case VIEM_WINDOW_EQUALIZE_WIDTH_ONLY: paneGrid.Equalize(2); break;
            case VIEM_WINDOW_GROW_WIDTH: case VIEM_WINDOW_SHRINK_WIDTH: case VIEM_WINDOW_SET_WIDTH:
                double column = pane.View?.DefaultColumnWidth ?? 8;
                paneGrid.Action(pane, 5, 1, (command == VIEM_WINDOW_SHRINK_WIDTH ? -1d : 1d) * Math.Max(1, count) * column,
                    command == VIEM_WINDOW_SET_WIDTH ? (count == 0 ? 2u : 0u) : 1u); break;
            case VIEM_WINDOW_GROW: case VIEM_WINDOW_SHRINK: case VIEM_WINDOW_SET_HEIGHT:
                paneGrid.UpdateLayout();
                double line = pane.View?.DefaultLineHeight ?? 16;
                double currentText = Math.Max(0, pane.ActualHeight - pane.StatusBarHeight);
                double height = command == VIEM_WINDOW_SET_HEIGHT ? (count == 0 ? double.MaxValue : count * line)
                    : currentText + (command == VIEM_WINDOW_GROW ? 1d : -1d) * Math.Max(1, count) * line;
                paneGrid.ResizePane(pane, height); break;
        }
        if (Panes.Contains(target)) { SetActive(target); target.FocusEditor(); }
    }
}
