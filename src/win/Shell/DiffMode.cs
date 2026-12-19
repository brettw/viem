using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Viem.Windows.Core;
using Viem.Windows.Editor;
using Windows.Storage.Pickers;
using static Viem.Windows.Interop.Native;

namespace Viem.Windows.Shell;

internal sealed partial class EditorWindow
{
    // The pane layout's splitter width and minimum pane width
    // (`SPLITTER_WIDTH` and `MIN_WIDTH` in src/core/layout/panes.rs).
    private const double DiffSplitterWidth = 5, DiffMinimumWidth = 100;
    private DiffToolbar? diffToolbar;
    private EditorPane? diffLive, diffLeft;
    private VerticalSplitter? diffSplitter;
    /// The base's share of the width beside the splitter, kept while the window lives.
    private double diffSplitFraction = .5;
    private DiffComparison? comparison;
    private DiffBase diffBase = new(VIEM_DIFF_BASE_LAST_SAVED);
    private DiffFile[] diffFiles = [];
    private string[] diffBranches = [];
    private string? diffScope;
    // Only Git uses this directory; labels and ordinary opens keep the app cwd.
    private string diffDirectory = Environment.CurrentDirectory;
    private string DiffDirectory => diffDirectory;
    private bool diffStarting;
    private bool singleFileDiff;
    private int diffContextLines;
    private bool diffEnabled, diffAligned, diffCollapsed, diffGit, mirroring, deletedSide;
    private bool changingNumbers;
    internal bool IsDiffWindow { get; private set; }
    private (ulong Revision, ulong Turn)? syncedSource;
    private DiffRequest? diffRequest;
    private CancellationTokenSource? folderRequest, branchRequest;
    private long diffGeneration;
    private readonly Dictionary<(DiffBase, string), byte[]> diffBytes = [];
    private long cachedBytes;
    private readonly Dictionary<(DiffBase, string), (CancellationTokenSource Cancel, Task<byte[]> Bytes)> prefetches = [];
    private int CurrentDiffFile => Array.FindIndex(diffFiles, f => SamePath(f.Path, ActivePane?.Document.FilePath));
    private static bool SamePath(string a, string? b) => b != null && StringComparer.OrdinalIgnoreCase.Equals(Path.GetFullPath(a), Path.GetFullPath(b));
    private static string[] UnsavedPaths() => App.Instance.Windows.SelectMany(w => w.Panes).Select(p => p.Document)
        .Distinct().Where(d => d.FilePath != null && d.IsDirty).Select(d => d.FilePath!).ToArray();

    private void BuildDiffMenu()
    {
        var file = Toggle("Diff File", "M", _ => Safe(DiffCurrentFile));
        validation.Add((file, () => View != null));
        var align = Toggle("Align Sides", "A", SetDiffAlignment, () => diffEnabled ? diffAligned : preferences.Get("diff", "alignSides", true));
        validation.Add((align, () => diffEnabled));
        var collapse = Toggle("Collapse Context", "C", SetDiffCollapsed, () => diffEnabled ? diffCollapsed : preferences.Get("diff", "collapseContext", true));
        validation.Add((collapse, () => diffEnabled));
        var folder = Toggle("", "D", _ => Safe(DiffCurrentDirectory));
        void UpdateScopes() {
            string path = (diffEnabled ? diffScope : null) ?? Environment.CurrentDirectory;
            file.Text = "Diff " + (ActivePane?.Document.Name ?? "File");
            folder.Text = "Diff " + (path.Length <= 40 ? path : "…" + path[^39..]);
            file.IsChecked = diffEnabled && diffScope == null;
            folder.IsChecked = diffEnabled && diffScope != null;
        }
        UpdateScopes();
        file.Loaded += (_, _) => UpdateScopes();
        Top("Diff", "D", file, folder, Item("Diff Folder…", "F", ChooseDiffFolder), Separator(), align, collapse,
            Item("Refresh Base", "R", RefreshDiff, enabled: () => diffEnabled),
            Item("Choose Base File…", "B", ChooseDiffFile, enabled: () => diffEnabled), Separator(),
            Item("Previous File", "P", () => MoveDiffFile(-1), ":N", enabled: () => diffEnabled && diffFiles.Length > 0),
            Item("Next File", "N", () => MoveDiffFile(1), ":n", enabled: () => diffEnabled && diffFiles.Length > 0));
    }

    // A new diff window keeps its content transparent until its comparison
    // is installed, so the panes and their base appear together. WinUI creates
    // a pane's view only once its window is active, so the window cannot stay
    // hidden as on macOS. A slow base still shows after the timeout, and the
    // content shows at once when diff mode ends or a dialog needs it.
    internal static TimeSpan DiffRevealTimeout = TimeSpan.FromSeconds(1.5);
    private DispatcherQueueTimer? diffRevealTimer;
    internal bool HoldingDiffContent => diffRevealTimer != null;
#if DEBUG
    private Action<EditorPane>? BeforeFolderBaseForTesting;
    private Action<EditorPane, EditorPane>? BeforeDiffSyncForTesting;
#endif

    private void HoldDiffContent()
    {
        root.Opacity = 0;
        diffRevealTimer = DispatcherQueue.CreateTimer();
        diffRevealTimer.Interval = DiffRevealTimeout;
        diffRevealTimer.IsRepeating = false;
        diffRevealTimer.Tick += (_, _) => RevealDiffContent();
        diffRevealTimer.Start();
    }

    private void BeginInitialDiff()
    {
        if (diffEnabled) return;
        if (!IsDiffWindow) {
            IsDiffWindow = true;
            windowPlacement.ApplyDiffFrame(this, cascade: false);
        }
        diffStarting = true;
        HoldDiffContent();
        BeginDiff();
        AttachDiffSplitter();
    }

    private void RevealDiffContent()
    {
        if (diffRevealTimer is not { } timer) return;
        diffRevealTimer = null;
        timer.Stop();
        // A dialog or a slow base releases the live editor independently.
        // The protected base still waits for the comparison and its language.
        if (!closed) foreach (var pane in Panes)
            if (pane.DeferringDiffPresentation) pane.PresentDiff();
        root.Opacity = 1;
    }

    private DiffToolbar EnsureDiffToolbar()
    {
        if (diffToolbar == null) {
            diffToolbar = new(() => Safe(ChooseDiffFile), () => Safe(RefreshDiff), step => Safe(() => MoveDiffFile(step)),
                next => Safe(() => { NavigateChange(next); return Task.CompletedTask; }),
                () => Safe(() => { if (ActivePane is { } pane) NewWindow(pane.Document); return Task.CompletedTask; }),
                () => Safe(ChooseDiffDirectory), () => Safe(OpenDialog));
            diffToolbar.BaseSelected += choice => Safe(() => ChooseDiffBase(choice));
            diffToolbar.FileSelected += index => Safe(() => SelectDiffFile(index));
            diffToolbar.AlignmentChanged += value => Safe(() => { SetDiffAlignment(value); return Task.CompletedTask; });
            diffToolbar.CollapseChanged += value => Safe(() => { SetDiffCollapsed(value); return Task.CompletedTask; });
            diffToolbar.ContextLinesChanged += lines => Safe(() => { SetDiffContextLines(lines); return Task.CompletedTask; });
            AttachToolbar(diffToolbar, 3);
        }
        return diffToolbar;
    }

    private void BeginDiff()
    {
        var toolbar = EnsureDiffToolbar();
        diffEnabled = true;
        diffAligned = preferences.Get("diff", "alignSides", true);
        diffCollapsed = preferences.Get("diff", "collapseContext", true);
        diffContextLines = preferences.Get("diff", "contextLines", 3);
        toolbar.Visibility = Visibility.Visible;
        SynchronizeFormattingToolbar();
    }

    private async Task DiffCurrentFile()
    {
        if (ActivePane is not { } pane) return;
        if (diffEnabled && diffScope == null) {
            LeaveDiffWindow();
            return;
        }
        var target = NewWindow(pane.Document, diffWindow: true);
        target.singleFileDiff = true;
        target.diffDirectory = Path.GetDirectoryName(pane.Document.FilePath) ?? Environment.CurrentDirectory;
        try { await target.EnableDiff(); }
        catch { target.closing = true; target.Close(); throw; }
    }

    private async Task DiffCurrentDirectory()
    {
        if (diffEnabled && diffScope != null) LeaveDiffWindow();
        else await DiffFolder(Environment.CurrentDirectory);
    }

    private void LeaveDiffWindow()
    {
        // Keep unsaved buffers alive and prefer an existing ordinary window.
        var current = ActivePane?.Document;
        EditorWindow? active = null;
        foreach (var document in Panes.Select(p => p.Document).Distinct().ToArray()) {
            var ordinary = App.Instance.Windows.FirstOrDefault(w => w != this && !w.closed && !w.IsDiffWindow
                && w.Panes.Any(p => p.Document == document));
            ordinary ??= NewWindow(document);
            ordinary.FocusPane(ordinary.Panes.First(p => p.Document == document));
            if (document == current) active = ordinary;
        }
        active?.Activate();
        closing = true;
        Close();
    }

    private async Task EnableDiff(LaunchPreparation? launch = null)
    {
        if (!IsDiffWindow) {
            IsDiffWindow = true;
            windowPlacement.ApplyDiffFrame(this, cascade: true);
        }
        // Attaching the live canvas can focus it before Ready completes.
        // SetActive must not start a competing base request in that gap.
        diffStarting = true;
        try {
            if (!diffEnabled) BeginDiff();
            if (ActivePane is { } pane) {
                var view = await pane.Ready;
                if (view.Display != VIEM_VIEW_DISPLAY_DIFF) view.SetDisplay(VIEM_VIEW_DISPLAY_DIFF);
            }
        } finally { diffStarting = false; }
        await LoadDiff(detectRepository: true, launch: launch);
    }

    private void EndDiff()
    {
        diffStarting = false;
        RevealDiffContent();
        diffEnabled = false;
        ++diffGeneration;
        branchRequest?.Cancel();
        diffRequest?.Cancel();
        DetachDiff();
        if (diffToolbar != null) diffToolbar.Visibility = Visibility.Collapsed;
        diffFiles = []; diffBranches = []; diffScope = null; diffGit = false;
        singleFileDiff = false;
        diffBase = new(VIEM_DIFF_BASE_LAST_SAVED);
        ClearDiffCache();
        if (!closed) {
            // The live pane may already be visible and edited when the first
            // base fails. Keep it open as an ordinary editor.
            IsDiffWindow = false;
            foreach (var pane in Panes.ToArray()) {
                if (pane.View is not { } view) continue;
                pane.Run(() => {
                    if (view.Display != VIEM_VIEW_DISPLAY_DIFF) return;
                    view.SetDisplay(preferences.InitialDisplay(pane.Document));
                    if (view.State.format == VIEM_FORMAT_CODE)
                        view.Number(preferences.Get("code", "lineNumbers", false));
                });
            }
        }
        menusDirty = true;
        SynchronizeFormattingToolbar();
    }

    private void DetachDiff()
    {
        var live = diffLive;
        diffLive = null;
        try {
            comparison?.Dispose();
        } finally {
            comparison = null;
            if (diffLeft is { } left) {
                diffLeft = null;
                root.Children.Remove(left);
                left.Dispose();
                left.Document.Dispose();
            }
            DetachDiffSplitter();
            if (deletedSide) live!.Document.ProtectDeletedSide(false);
            deletedSide = false;
            if (live?.View != null) {
                live.ClearDiffMarks();
                live.Refresh();
            }
        }
    }

    private void DiffPaneLeaving(EditorPane pane)
    {
        if (diffLive != pane) return;
        diffRequest?.Cancel();
        DetachDiff();
    }

    /// Every pane of a reloaded buffer installs its new view the same way. A
    /// diff's live pane only updates its comparison before the first frame.
    private void InstallReloadedPane(EditorPane pane, CoreDocument document, CoreView? view)
    {
        bool live = pane == diffLive;
        if (live) {
            ++diffGeneration;
            diffRequest?.Cancel();
            branchRequest?.Cancel();
            // A successful disk read also means a formerly deleted file exists.
            deletedSide = false;
        }
        pane.InstallReplacement(document, view, deferPresentation: true);
        if (live && comparison != null) {
            comparison.ReplaceLiveView(view!);
            syncedSource = null;
            pane.Run(() => SyncDiff());
        }
        pane.FinishReplacement();
        if (live) UpdateDiffToolbar();
    }

    private void ClearDiffCache()
    {
        foreach (var pending in prefetches.Values.ToArray()) pending.Cancel.Cancel();
        prefetches.Clear();
        diffBytes.Clear();
        cachedBytes = 0;
    }

    private void CacheDiffBytes((DiffBase, string) key, byte[] bytes)
    {
        const int limit = 64 * 1024 * 1024;
        if (bytes.Length > limit || diffBytes.ContainsKey(key)) return;
        while (diffBytes.Count >= 8 || cachedBytes + bytes.Length > limit) {
            var oldest = diffBytes.First();
            diffBytes.Remove(oldest.Key);
            cachedBytes -= oldest.Value.Length;
        }
        diffBytes.Add(key, bytes);
        cachedBytes += bytes.Length;
    }

    private async Task<byte[]> LoadDiffBytes(DiffBase basis, string path, CancellationToken token)
    {
        var key = (basis, path);
        if (diffBytes.TryGetValue(key, out var cached)) return cached;
        var bytes = prefetches.TryGetValue(key, out var pending)
            ? await pending.Bytes.WaitAsync(token)
            : await Task.Run(() => DiffSources.Load(basis, path, token), token);
        token.ThrowIfCancellationRequested();
        CacheDiffBytes(key, bytes);
        return bytes;
    }

    private void PrefetchDiffNeighbours()
    {
        int index = CurrentDiffFile;
        if (!diffBase.IsGit || index < 0 || diffFiles.Length < 2) return;
        foreach (int step in new[] { 1, -1 }) {
            var neighbour = diffFiles[(index + step + diffFiles.Length) % diffFiles.Length];
            var key = (diffBase, neighbour.BasePath);
            if (prefetches.Count < 2 && !diffBytes.ContainsKey(key) && !prefetches.ContainsKey(key))
                _ = Prefetch(key);
        }
    }
    private async Task Prefetch((DiffBase Basis, string Path) key)
    {
        using var cancel = new CancellationTokenSource();
        var loading = Task.Run(() => DiffSources.Load(key.Basis, key.Path, cancel.Token), cancel.Token);
        prefetches.Add(key, (cancel, loading));
        try {
            var bytes = await loading;
            if (!cancel.IsCancellationRequested) CacheDiffBytes(key, bytes);
        } catch (Exception) { /* A foreground request reports a base that cannot be read. */ }
        finally {
            if (prefetches.TryGetValue(key, out var pending) && pending.Bytes == loading) prefetches.Remove(key);
        }
    }

    private sealed class DiffRequest(EditorWindow owner, CancellationToken cancellation) : IDisposable
    {
        private readonly CancellationTokenSource source = CancellationTokenSource.CreateLinkedTokenSource(cancellation);
        internal CancellationToken Token => source.Token;
        internal void Cancel() => source.Cancel();
        public void Dispose()
        {
            if (owner.diffRequest == this) owner.diffRequest = null;
            source.Dispose();
        }
    }
    private DiffRequest StartDiffRequest(CancellationToken cancellation = default)
    {
        ++diffGeneration;
        branchRequest?.Cancel();
        diffRequest?.Cancel();
        return diffRequest = new(this, cancellation);
    }

    // A private base core may be constructed on a worker. Its view and native
    // drawing resources are created on the dispatcher only after validation.
    private sealed class PreparedDiff(CoreDocument document, DiffBase basis, DiffFile[] files, bool git, bool deleted, string? directory) : IDisposable
    {
        internal readonly CoreDocument Document = document;
        internal readonly DiffBase Basis = basis;
        internal readonly DiffFile[] Files = files;
        internal readonly bool Git = git, Deleted = deleted;
        internal readonly string? Directory = directory;
        internal bool Installed;
        public void Dispose() { if (!Installed) Document.Dispose(); }
    }

    internal sealed record DiffFileSet(DiffBase Basis, DiffFile[] Files, bool Git, string? Directory = null);

    private async Task<DiffFileSet> ListDiffFiles(string? path, DiffBase basis, DiffFile[]? listedFiles,
        bool detectRepository, bool probeAvailability, CancellationToken token)
    {
        bool git = diffGit;
        var files = listedFiles ?? [];
        if (listedFiles != null) git = true;
        else if (detectRepository || probeAvailability || basis.IsGit) {
            var gitBase = basis.IsGit ? basis : new DiffBase(VIEM_DIFF_BASE_UNSTAGED);
            var repositoryPath = path == null && diffScope == null ? null : DiffDirectory;
            if (repositoryPath == null) { git = false; if (basis.IsGit) basis = new(VIEM_DIFF_BASE_LAST_SAVED); }
            else {
                var scope = singleFileDiff ? null : DiffDirectory;
                var unsaved = UnsavedPaths();
                try {
                    files = await Task.Run(() => DiffSources.Files(gitBase, path ?? repositoryPath, scope, unsaved, token), token);
                    git = true;
                    if (detectRepository) basis = gitBase;
                } catch (IOException error) when (!token.IsCancellationRequested
                    && (detectRepository || probeAvailability || error is DiffSourceException { NoRepository: true })) {
                    git = false;
                    if (basis.IsGit && path != null) basis = new(VIEM_DIFF_BASE_LAST_SAVED);
                }
            }
        }
        token.ThrowIfCancellationRequested();
        if (!basis.IsGit) files = basis.Kind == VIEM_DIFF_BASE_LAST_SAVED && path != null ? [new(path, path, VIEM_DIFF_FILE_MODIFIED)] : [];
        if (singleFileDiff) files = files.Where(file => SamePath(file.Path, path)).ToArray();
        return new(basis, files, git);
    }

    private async Task<PreparedDiff> PrepareDiff(string? path, DiffFileSet selection, Func<byte[]?>? savedSource, CancellationToken token,
        LaunchPreparation? launch = null)
    {
        var (basis, files, git, directory) = selection;
        var entry = files.FirstOrDefault(f => SamePath(f.Path, path));
        string basePath = basis.Kind == VIEM_DIFF_BASE_FILE ? basis.Argument : entry?.BasePath ?? path ?? "";
        byte[] bytes;
        if (basis.Kind == VIEM_DIFF_BASE_LAST_SAVED && savedSource?.Invoke() is { } saved) bytes = saved;
        else if (basePath.Length == 0) bytes = [];
        else bytes = await LoadDiffBytes(basis, basePath, token);
        var initial = launch != null && basis.Kind == VIEM_DIFF_BASE_UNSTAGED && diffLive is { } live
            ? await launch.TakeBase(live.Document, basePath, bytes, token) : null;
        var document = initial ?? await Task.Run(() => new CoreDocument(bytes, path, VIEM_FORMAT_CODE), token);
        try {
            token.ThrowIfCancellationRequested();
            document.FilePath = null;
            document.ConfigureEditingDefaults(preferences.Indentation, preferences.Whitespace, preferences.TextWidth, preferences.Associations);
            preferences.AttachThemeDocument(document);
            document.SetReadOnly(true);
            document.SetModifiable(false);
            return new(document, basis, files, git, entry?.Change == VIEM_DIFF_FILE_DELETED, directory);
        } catch { document.Dispose(); throw; }
    }

    private async Task LoadDiff(bool detectRepository = false, bool refresh = false, DiffBase? requested = null,
        DiffFile[]? listedFiles = null, bool probeAvailability = false, DiffRequest? folderOpen = null, bool listedGit = true,
        LaunchPreparation? launch = null)
    {
        if (!diffEnabled || ActivePane is not { } live) return;
        // An intervening comparison or base change supersedes the launch.
        if (diffGeneration != (folderOpen == null ? 0 : 1)) launch = null;
        using var request = folderOpen == null ? StartDiffRequest() : null;
        var token = (folderOpen ?? request!).Token;
        try {
            if (diffLive != live) {
                if (diffLive != null) DetachDiff();
                diffLive = live;
            }
            UpdateDiffToolbar();
            var basis = requested ?? diffBase;
            var original = live.Document;
            var selection = await ListDiffFiles(original.FilePath, basis, listedFiles, detectRepository, probeAvailability, token);
            if (listedFiles != null) selection = selection with { Git = listedGit };
            token.ThrowIfCancellationRequested();
            if (live != ActivePane || live.Document != original) return;
            if ((detectRepository || requested != null) && selection.Files.Length > 0
                && !selection.Files.Any(f => SamePath(f.Path, original.FilePath))) {
                if (!await ConfirmDiscard(live, alwaysReview: true)) {
                    if (!token.IsCancellationRequested && comparison == null) EndDiff();
                    return;
                }
                token.ThrowIfCancellationRequested();
                if (live != ActivePane || live.Document != original) return;
                ClearDiffCache();
                await OpenPath(selection.Files[0].Path, targetPane: live, force: true, compareHere: true,
                    diffGenerationAtOpen: diffGeneration, cancellation: token, selectedDiff: selection);
                return;
            }
            if (requested != null) ClearDiffCache();
            Func<byte[]?>? saved = refresh ? null : original.SavedSource;
            using var prepared = await PrepareDiff(original.FilePath, selection, saved, token, launch);
            await live.Ready.WaitAsync(token);
            token.ThrowIfCancellationRequested();
            await InstallDiff(live, prepared, token);
        } catch when (folderOpen == null && token.IsCancellationRequested) { }
        catch {
            // The folder command rolls back its initial window as well as its comparison.
            if (comparison == null && folderOpen == null) EndDiff();
            throw;
        } finally {
            if (!closed && !token.IsCancellationRequested) UpdateDiffToolbar();
        }
    }

    private void AttachFirstBase(PreparedDiff prepared, bool numbers)
    {
        var left = new EditorPane(this, prepared.Document, preferences, launchBaseControls, diffBasePane: true) { InitialNumber = numbers, Opacity = 0 };
        launchBaseControls = null;
        diffLeft = left;
        prepared.Installed = true;
        AutomationProperties.SetName(left, "Diff base");
        Grid.SetRow(left, 4);
        root.Children.Add(left);
        AttachDiffSplitter();
    }

    /// The pane splitter between the two sides. Dragging it moves the
    /// boundary; the base keeps its share of the width while the window resizes.
    private void AttachDiffSplitter()
    {
        if (diffSplitter == null) {
            diffSplitter = new VerticalSplitter(root, DragDiffSplitter);
            diffSplitter.ApplyTheme(preferences);
            preferences.Changed += ApplyDiffSplitterTheme;
            Grid.SetRow(diffSplitter, 4);
            Grid.SetColumn(diffSplitter, 1);
            root.Children.Add(diffSplitter);
        }
        ApplyDiffSplit();
    }

    private void DetachDiffSplitter()
    {
        if (diffSplitter is { } splitter) {
            diffSplitter = null;
            preferences.Changed -= ApplyDiffSplitterTheme;
            root.Children.Remove(splitter);
            splitter.Dispose();
        }
        var columns = root.ColumnDefinitions;
        columns[0].Width = new(0); columns[0].MinWidth = 0;
        columns[1].Width = new(0);
        columns[2].Width = new(1, GridUnitType.Star); columns[2].MinWidth = 0;
    }

    private void ApplyDiffSplitterTheme() => diffSplitter?.ApplyTheme(preferences);

    /// The document side's minimum width, which its own vertical splits raise.
    private double DiffDocumentMinimumWidth => Math.Max(DiffMinimumWidth, paneGrid.MinimumSize.Width);

    private void ApplyDiffSplit()
    {
        var columns = root.ColumnDefinitions;
        columns[0].Width = new(diffSplitFraction, GridUnitType.Star); columns[0].MinWidth = DiffMinimumWidth;
        columns[1].Width = new(DiffSplitterWidth);
        columns[2].Width = new(1 - diffSplitFraction, GridUnitType.Star); columns[2].MinWidth = DiffDocumentMinimumWidth;
    }

    /// `width` limited so that both sides keep their minimums. A window too
    /// narrow for both divides its width evenly.
    private double ClampDiffBaseWidth(double width, double available)
    {
        double upper = available - DiffDocumentMinimumWidth;
        return upper < DiffMinimumWidth ? available / 2 : Math.Clamp(width, DiffMinimumWidth, upper);
    }

    /// Like the pane splitter, a move past a minimum is discarded rather than
    /// accumulated, so reversing the drag moves the boundary at once.
    private void DragDiffSplitter(double delta)
    {
        double available = root.ActualWidth - DiffSplitterWidth;
        if (diffSplitter == null || available <= 0) return;
        double width = ClampDiffBaseWidth(ClampDiffBaseWidth(available * diffSplitFraction, available) + delta, available);
        diffSplitFraction = width / available;
        ApplyDiffSplit();
    }

    private async Task InstallDiff(EditorPane live, PreparedDiff prepared, CancellationToken token)
    {
        var view = live.View!;
        // Enter handlers can still be choosing the live language. The first
        // sync copies it to the base and requests any missing visible syntax.
        await view.StartupComplete.WaitAsync(token);
        token.ThrowIfCancellationRequested();
        bool numbers = preferences.Get("diff", "lineNumbers", true);
        comparison?.Dispose();
        comparison = null;
        if (diffLeft == null) {
            AttachFirstBase(prepared, numbers);
        } else {
            var old = diffLeft.Document;
            diffLeft.InstallReplacement(prepared.Document, diffLeft.PrepareReplacement(prepared.Document));
            prepared.Installed = true;
            old.Dispose();
        }
        var leftView = await diffLeft!.Ready.WaitAsync(token);
        token.ThrowIfCancellationRequested();
        // Apply the reserved gutters before the core requests syntax for
        // the two visible regions. SizeChanged can run during this pass.
        if (diffLeft.DeferringDiffPresentation) root.UpdateLayout();
        token.ThrowIfCancellationRequested();
        bool deleted = prepared.Deleted && !live.Document.IsDirty;
        if (deletedSide != deleted) {
            live.Document.ProtectDeletedSide(deleted);
            deletedSide = deleted;
        }
        if (leftView.NumberEnabled != numbers) leftView.Number(numbers);
        if (view.NumberEnabled != numbers) view.Number(numbers);
#if DEBUG
        BeforeDiffSyncForTesting?.Invoke(live, diffLeft);
#endif
        comparison = new(leftView, view, diffAligned, diffCollapsed, diffContextLines);
        SyncDiff();
        diffLeft.Opacity = 1;
        diffBase = prepared.Basis; diffFiles = prepared.Files; diffGit = prepared.Git;
        InstallDiffDirectory(prepared);
        if (diffBase.Kind == VIEM_DIFF_BASE_FILE) {
            diffScope = null;
            singleFileDiff = true;
            if (live.Document.FilePath == null) diffGit = false;
        }
        bool wrap = preferences.CodeWordWrap;
        live.SetWordWrap(wrap); diffLeft.SetWordWrap(wrap);
        UpdateDiffBaseStatus();
        PrefetchDiffNeighbours();
        live.FocusEditor();
        RevealDiffContent();
    }

    // All native views, diff geometry and number settings are ready before either
    // existing canvas changes documents. No dispatcher yield separates the swaps.
    private void SwitchDiffFile(EditorPane live, CoreDocument document, PreparedDiff prepared)
    {
        var left = diffLeft!;
        var oldBase = left.Document;
        var oldLive = live.Document;
        var liveView = live.PrepareReplacement(document, newFile: true)!;
        CoreView? baseView = null;
        DiffComparison? next = null;
        bool protectedFile = false;
        bool numbers = preferences.Get("diff", "lineNumbers", true);
        try {
            baseView = prepared.Installed ? left.View! : left.PrepareReplacement(prepared.Document, newFile: true)!;
            if (prepared.Deleted && !document.IsDirty) { document.ProtectDeletedSide(true); protectedFile = true; }
            if (liveView.NumberEnabled != numbers) liveView.Number(numbers);
            if (baseView.NumberEnabled != numbers) baseView.Number(numbers);
            next = new(baseView, liveView, diffAligned, diffCollapsed, diffContextLines);
            next.Sync();
            if (diffAligned) next.Mirror(true);
        } catch {
            next?.Dispose();
            if (protectedFile) document.ProtectDeletedSide(false);
            if (!prepared.Installed) baseView?.Dispose();
            liveView.Dispose();
            throw;
        }

        comparison?.RetireWithViews();
        comparison = null;
        if (deletedSide) oldLive.ProtectDeletedSide(false);
        live.AlternatePath = oldLive.FilePath ?? live.AlternatePath;
        live.InstallReplacement(document, liveView, deferPresentation: true);
        bool firstBase = prepared.Installed;
        if (!firstBase) {
            left.InstallReplacement(prepared.Document, baseView, deferPresentation: true);
            prepared.Installed = true;
        }
        diffLive = live;
        deletedSide = protectedFile;
        comparison = next;
        syncedSource = document.SourceChangeIdentity;
        diffFiles = prepared.Files; diffBase = prepared.Basis; diffGit = prepared.Git;
        InstallDiffDirectory(prepared);
        live.ClearDiffMarks(); left.ClearDiffMarks();
        if (firstBase) left.PresentDiff(); else left.FinishReplacement();
        live.FinishReplacement();
        left.Opacity = 1;
        RevealDiffContent();
        if (!firstBase) oldBase.Dispose();
        ReleaseDetachedDocument(oldLive);
        TrackExternalFile(document);
        PaneReady(live);
        bool wrap = preferences.CodeWordWrap;
        live.SetWordWrap(wrap); left.SetWordWrap(wrap);
        UpdateDiffBaseStatus();
        UpdateDiffToolbar();
        PrefetchDiffNeighbours();
    }

    private void InstallDiffDirectory(PreparedDiff prepared)
    {
        if (prepared.Directory is not { } directory) return;
        diffScope = diffDirectory = directory;
        singleFileDiff = false;
        diffBranches = [];
    }

    private void SyncDiff(bool fromLive = true)
    {
        comparison!.Sync();
        syncedSource = diffLive!.Document.SourceChangeIdentity;
        diffLive.ClearDiffMarks();
        diffLeft!.ClearDiffMarks();
        // Reflow can move either viewport. Align from the pane that opened
        // the region, even if the other pane refreshes first.
        bool wasMirroring = mirroring;
        mirroring = true;
        try {
            if (diffAligned && !wasMirroring) comparison.Mirror(fromLive);
            diffLeft.PresentDiff();
            diffLive.PresentDiff();
        } finally { mirroring = wasMirroring; }
    }
    // A source edit is anchored in the live pane. Even when base filler
    // shifts during its nested refresh, both frames mirror the live origin.
    internal bool BeforeDiffLayout(EditorPane pane)
    {
        if (comparison != null && diffLive == pane && pane.Document.SourceChangeIdentity != syncedSource) {
            comparison.Sync();
            syncedSource = pane.Document.SourceChangeIdentity;
            if (UseLiveTotals) diffToolbar?.ShowLineTotals(comparison.LineTotals);
            else if (singleFileDiff) UpdateDiffToolbar();
            diffLeft!.RefreshDiffBaseAfterEdit(comparison, diffAligned);
            return true;
        }
        return false;
    }
    internal void DiffLayoutUpdated(EditorPane pane, bool scrolled, bool afterLiveEdit)
    {
        if (comparison == null || pane != diffLive && pane != diffLeft) return;
        bool fromLive = pane == diffLive;
        if (diffCollapsed && comparison.HasOpenedContext(fromLive)) {
            SyncDiff(afterLiveEdit || fromLive);
            return;
        }
        pane.UpdateDiffMarks(comparison, fromLive);
        if (diffAligned) MirrorDiff(afterLiveEdit || (scrolled ? fromLive : !fromLive));
    }
    internal bool OpenCollapsedContext(EditorPane pane, ulong line)
    {
        if (comparison == null || pane != diffLive && pane != diffLeft) return false;
        bool fromLive = pane == diffLive;
        if (!comparison.OpenCollapsed(fromLive, line)) return false;
        SyncDiff(fromLive);
        return true;
    }
    private void MirrorDiff(bool fromLive)
    {
        if (mirroring || comparison == null) return;
        mirroring = true;
        try {
            // A refreshed pane may publish newly measured row heights.
            for (int pass = 0; pass < 3; ++pass) {
                uint changed = comparison.Mirror(fromLive);
                if (changed == 0) break;
                if ((changed & VIEM_DIFF_SCROLL_BASE_CHANGED) != 0) diffLeft?.Refresh();
                if ((changed & VIEM_DIFF_SCROLL_NEW_CHANGED) != 0) diffLive?.Refresh();
            }
        }
        finally { mirroring = false; }
    }
    private void NavigateChange(bool next)
    {
        if (comparison == null) return;
        mirroring = true;
        try {
            if (!comparison.Navigate(next)) diffLive?.SetMessage("No changes in this file.");
            diffLive?.Refresh(); diffLeft?.Refresh();
        } finally { mirroring = false; }
        diffLive?.FocusEditor();
    }
    private void SetDiffAlignment(bool enabled)
    {
        if (!diffEnabled) return;
        diffAligned = enabled;
        if (comparison != null) {
            comparison.Align(enabled);
            diffLive?.Refresh(); diffLeft?.Refresh();
            if (enabled) MirrorDiff(true);
        }
        preferences.Set("diff", "alignSides", enabled);
        UpdateDiffToolbar();
    }
    private void SetDiffCollapsed(bool enabled)
    {
        if (!diffEnabled || diffCollapsed == enabled) return;
        comparison?.SetCollapsed(enabled);
        diffCollapsed = enabled;
        if (comparison != null) SyncDiff();
        preferences.Set("diff", "collapseContext", enabled);
        UpdateDiffToolbar();
    }
    private void SetDiffContextLines(int lines)
    {
        if (!diffEnabled || diffContextLines == lines) return;
        comparison?.SetContextLines(lines);
        diffContextLines = lines;
        if (diffCollapsed && comparison != null) SyncDiff();
        preferences.Set("diff", "contextLines", lines);
        UpdateDiffToolbar();
    }
    private void SetLineNumbers(bool enabled)
    {
        changingNumbers = true;
        try {
            if (View is { } view && view.NumberEnabled != enabled) view.Number(enabled);
            if (diffEnabled) {
                if (diffLeft?.View is { } left && left.NumberEnabled != enabled) left.Number(enabled);
                preferences.Set("diff", "lineNumbers", enabled);
            } else if (View?.State.format == VIEM_FORMAT_CODE) preferences.Set("code", "lineNumbers", enabled);
        } finally { changingNumbers = false; }
    }

    internal void DiffNumbersChanged(EditorPane pane, bool enabled)
    {
        if (!changingNumbers && comparison != null && (pane == diffLeft || pane == diffLive)) SetLineNumbers(enabled);
    }

    internal void SyncDiffZoom(EditorPane pane, float scale)
    {
        if (comparison == null) return;
        var peer = pane == diffLive ? diffLeft : pane == diffLeft ? diffLive : null;
        if (peer?.View is not { } view || view.Viewport.scale == scale) return;
        bool wasMirroring = mirroring;
        mirroring = true;
        try { view.SetScale(scale); }
        finally { mirroring = wasMirroring; }
        if (diffAligned) MirrorDiff(pane == diffLive);
    }

    /// Both sides are Code and share its remembered wrapping; a change on
    /// either side applies to the other.
    internal void DiffWrapChanged(EditorPane pane, bool wrap)
    {
        if (comparison == null) return;
        if (pane == diffLeft) diffLive?.SetWordWrap(wrap);
        else if (pane == diffLive) diffLeft?.SetWordWrap(wrap);
    }

    /// The base side's status names its version and, for a chosen file or a
    /// renamed file, the base's own file.
    private void UpdateDiffBaseStatus()
    {
        if (diffLeft == null || diffLive == null) return;
        string? file = diffBase.Kind == VIEM_DIFF_BASE_FILE ? diffBase.Argument
            : diffLive.Document.FilePath is { } path && diffFiles.FirstOrDefault(f => SamePath(f.Path, path)) is { } entry
              && !SamePath(entry.BasePath, entry.Path) ? entry.BasePath : null;
        diffLeft.SetDiffBaseStatus(diffBase.StatusTitle, file);
    }
    private void UpdateDiffToolbar()
    {
        menusDirty = true;
        if (diffEnabled) diffToolbar?.Update(diffBase, diffGit, diffBranches, diffFiles, CurrentDiffFile,
            ActivePane?.Document.FilePath, diffAligned, diffCollapsed, diffContextLines, comparison != null, comparison?.LineTotals ?? default,
            UseLiveTotals, noChanges: diffScope != null && diffFiles.Length == 0);
    }

    private bool UseLiveTotals => !diffBase.IsGit || singleFileDiff && (ActivePane?.Document.IsDirty == true || diffFiles.Length == 0);

    private Task RefreshDiff() { ClearDiffCache(); return LoadDiff(refresh: true); }
    private async Task ChooseDiffBase(DiffBase choice)
    {
        if (choice.Kind == VIEM_DIFF_BASE_COMMIT && choice.Argument.Length == 0) {
            UpdateDiffToolbar();
            string path = DiffDirectory;
            branchRequest?.Cancel();
            using var request = new CancellationTokenSource();
            branchRequest = request;
            DiffCommit? commit;
            try {
                commit = await PickDiffCommit(path, request.Token);
                request.Token.ThrowIfCancellationRequested();
            } finally { if (branchRequest == request) branchRequest = null; }
            if (commit == null) return;
            choice = new(VIEM_DIFF_BASE_COMMIT, commit.Hash, commit.Short);
        }
        if (choice.Kind == VIEM_DIFF_BASE_BRANCH && choice.Argument.Length == 0) {
            string path = DiffDirectory;
            branchRequest?.Cancel();
            using var request = new CancellationTokenSource();
            branchRequest = request;
            try {
                var branches = await Task.Run(() => DiffSources.Branches(path, request.Token));
                request.Token.ThrowIfCancellationRequested();
                diffBranches = branches;
                UpdateDiffToolbar();
                diffToolbar?.OpenBranches();
            } finally { if (branchRequest == request) branchRequest = null; }
            return;
        }
        await LoadDiff(requested: choice);
    }
    private async Task ChooseDiffFile()
    {
        long generation = diffGeneration;
        var document = ActivePane?.Document;
        UpdateDiffToolbar();
        var path = await PickDiffBaseFile();
        if (path != null && diffEnabled && generation == diffGeneration && ActivePane?.Document == document)
            await ChooseDiffBase(new(VIEM_DIFF_BASE_FILE, path));
    }
#if DEBUG
    private Func<Task<string?>>? PickDiffBaseFileForTesting;
#endif
    private async Task<string?> PickDiffBaseFile()
    {
#if DEBUG
        if (PickDiffBaseFileForTesting is { } pick) return await pick();
#endif
        var picker = new FileOpenPicker();
        WinRT.Interop.InitializeWithWindow.Initialize(picker, Hwnd);
        picker.FileTypeFilter.Add("*");
        return (await picker.PickSingleFileAsync())?.Path;
    }
    private Task MoveDiffFile(int delta)
    {
        if (diffFiles.Length == 0) return Task.CompletedTask;
        int index = CurrentDiffFile;
        if (index < 0) index = delta > 0 ? -1 : 0;
        return SelectDiffFile((index + delta + diffFiles.Length) % diffFiles.Length);
    }
    private async Task SelectDiffFile(int index)
    {
        if ((uint)index >= (uint)diffFiles.Length || index == CurrentDiffFile || ActivePane is not { } pane) return;
        long generation = diffGeneration;
        var entries = diffFiles;
        UpdateDiffToolbar(); // The selected label follows the pair actually on screen.
        try {
            if (!await ConfirmDiscard(pane, alwaysReview: true) || !diffEnabled || entries != diffFiles || pane != ActivePane) return;
            await OpenPath(entries[index].Path, targetPane: pane, force: true, compareHere: true, diffGenerationAtOpen: generation);
        } finally { UpdateDiffToolbar(); }
    }
    private async Task ChooseDiffFolder()
    {
        var picker = new FolderPicker();
        WinRT.Interop.InitializeWithWindow.Initialize(picker, Hwnd);
        picker.FileTypeFilter.Add("*");
        if (await picker.PickSingleFolderAsync() is { } folder) await DiffFolder(folder.Path);
    }
    private async Task ChooseDiffDirectory()
    {
        long generation = diffGeneration;
        if (await PickDiffDirectory() is { } path && diffEnabled && generation == diffGeneration)
            await SetDiffDirectory(path);
    }
#if DEBUG
    private Func<Task<string?>>? PickDiffDirectoryForTesting;
#endif
    private async Task<string?> PickDiffDirectory()
    {
#if DEBUG
        if (PickDiffDirectoryForTesting is { } pick) return await pick();
#endif
        var picker = new FolderPicker();
        WinRT.Interop.InitializeWithWindow.Initialize(picker, Hwnd);
        picker.FileTypeFilter.Add("*");
        return (await picker.PickSingleFolderAsync())?.Path;
    }

    internal async Task SetDiffDirectory(string path)
    {
        if (!diffEnabled || ActivePane is not { } live) return;
        using var request = StartDiffRequest();
        var token = request.Token;
        var original = live.Document;
        var basis = new DiffBase(VIEM_DIFF_BASE_UNSTAGED);
        var unsaved = UnsavedPaths();
        bool git = true;
        DiffFile[] files;
        try { files = await Task.Run(() => DiffSources.Files(basis, path, path, unsaved, token), token); }
        catch (DiffSourceException error) when (error.NoRepository) { files = []; git = false; }
        token.ThrowIfCancellationRequested();
        if (live != ActivePane || live.Document != original) return;
        if (!files.Any(file => SamePath(file.Path, original.FilePath))
            && !await ConfirmDiscard(live, alwaysReview: true)) return;
        token.ThrowIfCancellationRequested();
        if (live != ActivePane || live.Document != original) return;
        var reviewed = original.SourceChangeIdentity;
        ClearDiffCache();
        var selection = new DiffFileSet(basis, files, git, Path.GetFullPath(path));
        if (files.Length > 0) {
            await OpenPath(files.Any(f => SamePath(f.Path, original.FilePath)) ? original.FilePath! : files[0].Path,
                targetPane: live, force: true, compareHere: true, diffGenerationAtOpen: diffGeneration,
                cancellation: token, selectedDiff: selection);
        } else {
            using var prepared = await PrepareDiff(null, selection, null, token);
            token.ThrowIfCancellationRequested();
            if (live != ActivePane || live.Document != original || original.SourceChangeIdentity != reviewed) return;
            if (diffLeft == null) {
                AttachFirstBase(prepared, preferences.Get("diff", "lineNumbers", true));
                await diffLeft!.Ready.WaitAsync(token);
                token.ThrowIfCancellationRequested();
                if (live != ActivePane || live.Document != original || original.SourceChangeIdentity != reviewed) return;
            }
            var empty = NewDocument();
            try { AttachPaneDocument(empty); SwitchDiffFile(live, empty, prepared); }
            catch { if (live.Document != empty) ReleaseDetachedDocument(empty); throw; }
        }
        UpdateDiffToolbar();
    }

    private bool CanReuseForDiff => IsDiffWindow && Panes.Count == 0
        || (!diffEnabled || diffStarting) && Panes.Count == 1 && ActivePane is { } pane && IsPristine(pane.Document);

    private void CloseUnusedDiffWindow()
    {
        if (closed || ActivePane is { } pane && !IsPristine(pane.Document)) return;
        closing = true;
        Close();
    }

    private async Task OpenLaunchDiffFile(string path, ulong? line, string directory, LaunchPreparation? launch = null)
    {
        var target = CanReuseForDiff ? this : NewWindow(null, diffWindow: true);
        try {
            target.BeginInitialDiff();
            target.diffDirectory = directory;
            if (target != this) launch = null;
            await target.OpenPath(path, compareHere: true, launch: launch);
            target.singleFileDiff = true;
            await target.EnableDiff(launch);
            if (line.HasValue) target.View?.GoToLine(line.Value);
        } catch {
            if (!target.closed && target.diffStarting) target.EndDiff();
            if (target != this) target.CloseUnusedDiffWindow();
            throw;
        }
    }

    internal async Task DiffFolder(string path, LaunchPreparation? launch = null)
    {
        folderRequest?.Cancel();
        using var request = new CancellationTokenSource();
        folderRequest = request;
        try {
            var basis = new DiffBase(VIEM_DIFF_BASE_UNSTAGED);
            bool git = true;
            DiffFile[] files;
            var initial = diffGeneration == 0 ? launch?.FolderHint(path) : null;
            var unsaved = UnsavedPaths();
            try {
                files = await Task.Run(() => {
                    var current = DiffSources.Files(basis, path, path, unsaved, request.Token);
                    return initial != null && current.AsSpan().SequenceEqual(initial) ? initial : current;
                }, request.Token);
            }
            catch (DiffSourceException error) when (error.NoRepository) { files = []; git = false; }
            request.Token.ThrowIfCancellationRequested();
            bool pristine = CanReuseForDiff;
            var target = pristine ? this : NewWindow(null, diffWindow: true);
            long generation = target.diffGeneration;
            try {
                target.BeginInitialDiff();
                if (target.ActivePane is { } existing) {
                    var view = await existing.Ready.WaitAsync(request.Token);
                    if (view.Display != VIEM_VIEW_DISPLAY_DIFF) view.SetDisplay(VIEM_VIEW_DISPLAY_DIFF);
                }
                target.diffScope = target.diffDirectory = Path.GetFullPath(path);
                target.diffBase = basis;
                using var folderOpen = target.StartDiffRequest(request.Token);
                generation = target.diffGeneration;
                bool openingFile = target.ActivePane == null && files.Length != 0;
                if (!openingFile || initial != files || target != this) launch = null;
                if (openingFile) {
                    // The first live editor owns startup effects and can be
                    // revealed on timeout even while Git is reading the base.
                    _ = target.Prefetch((basis, files[0].BasePath));
                    await target.OpenPath(files[0].Path, compareHere: true, diffGenerationAtOpen: generation,
                        cancellation: folderOpen.Token, launch: launch, openingDeletion: files[0].Change == VIEM_DIFF_FILE_DELETED);
                }
                // Only a folder without changes needs an untitled editor.
                var live = target.ActivePane ?? target.AddPane(target.NewDocument());
                await live.Ready.WaitAsync(folderOpen.Token);
                folderOpen.Token.ThrowIfCancellationRequested();
                if (target.ActivePane != live) throw new OperationCanceledException();
                target.diffLive = live;
                target.diffStarting = false;
#if DEBUG
                target.BeforeFolderBaseForTesting?.Invoke(live);
#endif
                await target.LoadDiff(requested: openingFile ? null : basis, listedFiles: files, folderOpen: folderOpen, listedGit: git, launch: launch);
            } catch {
                if (generation != target.diffGeneration) throw;
                if (target.diffEnabled) target.EndDiff();
                if (!pristine) target.CloseUnusedDiffWindow();
                throw;
            }
        } finally { if (folderRequest == request) folderRequest = null; }
    }
}
