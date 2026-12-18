using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;
using Microsoft.UI.Windowing;
using Viem.Windows.Core;
using Viem.Windows.Editor;
using Viem.Windows.Interop;
using static Viem.Windows.Interop.Native;

namespace Viem.Windows.Shell;

internal sealed partial class EditorWindow
{
    private bool startupHandled;
    private LaunchPreparation? launchPreparation;
    private void ReleaseLaunchPreparation()
    {
        launchPreparation?.Dispose();
        launchPreparation = null;
    }
    // The normal open remains authoritative for detection and diagnostics.
    // Copy preferences on the UI thread before handing the hint to the worker.
    private static void PrepareLaunchSyntax(string path, Preferences preferences, Task<LaunchPreparation.Git?>? git, CancellationToken token)
    {
        bool preview = git == null && preferences.MarkdownFormattedView;
        byte[] associations = preferences.Associations;
        byte[] startup = preferences.StartupCommands;
        _ = Task.Run(async () => {
            try {
                if (!File.Exists(path)) {
                    // A folder's first filename becomes known on the listing
                    // worker, often well before the live canvas attaches.
                    if (git == null || await git.ConfigureAwait(false) is not { Base: null, Files.Length: > 0 } folder) return;
                    path = folder.Files[0].Path;
                }
                if (token.IsCancellationRequested || (preview && CoreDocument.IsMarkdown(CoreDocument.FormatForPath(path)))) return;
                PrepareSyntaxHint(path, startup, associations);
            }
            catch (Exception e) when (e is ArgumentException or IOException or NotSupportedException or OperationCanceledException or CoreException) {
                // The open owns path and Git diagnostics.
            }
        }, token);
    }

    private static unsafe void PrepareSyntaxHint(string path, byte[] startup, byte[] associations)
    {
        if (startup.Length != 0) {
            byte allowed = 0;
            fixed (byte* commands = startup)
                if (viem_startup_allows_syntax_hint(commands, (ulong)startup.Length, &allowed) != VIEM_STATUS_OK || allowed == 0)
                    return;
        }
        byte[] name = Encoding.UTF8.GetBytes(path);
        fixed (byte* p = name, table = associations)
            _ = viem_prepare_code_syntax_for_filename(p, (ulong)name.Length, table, (ulong)associations.Length);
    }

    private static bool HasLaunchFiles(LaunchArguments arguments)
    {
#if DEBUG
        if (Diagnostics.FrontendSmokeTests.ReportPath != null) return false;
#endif
        return arguments.Error == null && (arguments.Diff || arguments.Filenames.Length > 0);
    }
    private void BeginFileLaunch()
    {
        if (startupHandled) return;
        startupHandled = true;
        invocationQueue = InitializeInvocation();
    }
    private async Task InitializeInvocation()
    {
        try
        {
            await OpenInvocation(App.Instance.LaunchInvocation, launchPreparation);
            if (Panes.Count == 0 && !closed) AddPane(NewDocument());
            if (preferences.Error != null) ActivePane?.SetMessage(preferences.Error);
        }
        catch (Exception error)
        {
            if (closed) return;
            if (diffStarting && comparison == null) EndDiff();
            if (Panes.Count == 0) { IsDiffWindow = false; AddPane(NewDocument()); }
            ActivePane?.Report(error);
        }
        finally { ReleaseLaunchPreparation(); }
    }
    partial void OnPaneReady(EditorPane pane)
    {
        if (startupHandled) return; startupHandled = true;
#if DEBUG
        if (Diagnostics.FrontendSmokeTests.ReportPath != null)
        {
            if (Diagnostics.FrontendSmokeTests.Started) return;
            Diagnostics.FrontendSmokeTests.Started = true;
            DispatcherQueue.TryEnqueue(async () => {
                try { await RunSelfTests(pane); }
                catch (Exception e) { Diagnostics.FrontendSmokeTests.WriteFailure(e); Environment.Exit(1); }
            });
            return;
        }
#endif
        if (App.Instance.Windows.Count <= 1)
        {
            invocationQueue = InitializeInvocation();
        }
    }
    private Task invocationQueue = Task.CompletedTask;
#if DEBUG
    internal Task OpenArgumentsForTesting(OpenInvocation request) => OpenArguments(request);
#endif
    internal void ReceiveInvocation(OpenInvocation request)
    {
        async Task Next(Task previous)
        {
            await previous;
            try
            {
                if (request.Arguments.Length == 0 && request.CompletionPipe == null)
                {
                    ActivateLaunchWindow();
                    ActivePane?.FocusEditor();
                }
                else await OpenInvocation(request);
            }
            catch (Exception error)
            {
                if (closed) return;
                ActivateLaunchWindow();
                ActivePane?.Report(error);
            }
        }
        invocationQueue = Next(invocationQueue);
    }
    [DllImport("user32.dll")] private static extern bool SetForegroundWindow(nint hwnd);
    private void ActivateLaunchWindow()
    {
        if (AppWindow.Presenter is OverlappedPresenter { State: OverlappedPresenterState.Minimized } presenter) presenter.Restore();
        Activate();
        _ = SetForegroundWindow(Hwnd);
    }
    private async Task OpenInvocation(OpenInvocation request, LaunchPreparation? launch = null)
    {
        if (request.CompletionPipe == null) { await OpenArguments(request, launch); return; }
        BlockingEditSessions.Completion? completion = await BlockingEditSessions.Connect(request.CompletionPipe);
        try
        {
            if (request.Arguments.Length != 1) throw new InvalidDataException("Blocking editing requires one file.");
            string path = ResolvePath(request.Arguments[0], request.Directory);
            if (Directory.Exists(path)) throw new IOException("Blocking editing requires a file, not a directory.");
            await OpenArguments(request, launch);
            var document = App.Instance.Windows.SelectMany(w => w.Panes).Select(p => p.Document)
                .FirstOrDefault(d => d.FilePath is string file && FileIdentity.Same(file, path));
            if (document == null) throw new IOException("The requested file was not opened.");
            App.Instance.BlockingEdits.Attach(document, completion);
            completion = null;
#if DEBUG
            var owner = App.Instance.Windows.First(w => w.Panes.Any(p => p.Document == document));
            await Diagnostics.BlockingEditTests.OnBlockingLaunch(owner);
#endif
        }
        finally { completion?.Dispose(); }
    }

    private static LaunchArguments ParseInvocation(OpenInvocation request) =>
        ParseArguments(request.CompletionPipe == null ? request.Arguments : ["--", .. request.Arguments]);

    private async Task OpenArguments(OpenInvocation request, LaunchPreparation? launch = null)
    {
        var args = launch?.Arguments ?? ParseInvocation(request);
        if (args.Error != null) throw new InvalidOperationException(args.Error);
        if (request.Arguments.Length == 0) return;
        string[] resolved = args.Filenames.Select(p => ResolvePath(p, request.Directory)).ToArray();
        if (args.Diff) {
            ActivateLaunchWindow();
            ulong? line = args.InitialLine;
            var errors = new List<string>();
            foreach (string path in resolved.Length == 0 ? new[] { request.Directory } : resolved) {
                try {
                    if (Directory.Exists(path)) await DiffFolder(path, launch);
                    else {
                        await OpenLaunchDiffFile(path, line, request.Directory, launch);
                        line = null;
                    }
                } catch (Exception error) when (error is IOException or UnauthorizedAccessException) {
                    errors.Add($"{path}: {error.Message}");
                }
                launch = null;
            }
            if (errors.Count != 0) throw new IOException(string.Join(Environment.NewLine, errors));
            return;
        }
        // Ordinary launches open the first directory with the :e picker.
        string? directory = resolved.FirstOrDefault(Directory.Exists);
        string[] paths = resolved.Where(p => !Directory.Exists(p)).ToArray();
        if (paths.Length == 0 && directory != null)
        {
            ActivateLaunchWindow();
            await PickLaunchDirectoryFile(directory);
            return;
        }
        bool represented = paths.Length > 0 && App.Instance.Windows.SelectMany(w => w.Panes).Any(p => p.Document.FilePath is string file && FileIdentity.Same(file, paths[0]));
        bool blank = Panes.Count == 0 || (Panes.Count == 1 && ActivePane is { Document: var current } && IsPristine(current));
        if (paths.Length > 0 && !represented && !blank)
        {
            if (File.Exists(paths[0])) _ = await File.ReadAllBytesAsync(paths[0]);
            var window = NewWindow(null); await window.OpenArguments(request); return;
        }
        // File pickers and recovery prompts belong to the window opening a new document.
        if (!represented) ActivateLaunchWindow();
        App.Instance.Arguments.Clear(); App.Instance.Arguments.AddRange(paths);
        int split = args.SplitCount == 0 ? Math.Max(1, paths.Length) : args.SplitCount ?? 1;
        split = Math.Clamp(split, 1, Math.Max(1, args.VerticalSplits ? (int)((paneGrid.ActualWidth + 5) / 105) : (int)(paneGrid.ActualHeight / preferences.StatusHeight)));
        EditorPane? first = paths.Length == 0 ? ActivePane : null;
        foreach (string path in paths.Take(split))
        {
            if (first != null && ActivePane != null) paneGrid.Action(ActivePane, 5, args.VerticalSplits ? 1u : 0u, flags: 2);
            await OpenPath(path, first != null, vertical: args.VerticalSplits, splitBefore: false, launch: launch);
            launch = null;
            paneGrid.Equalize();
            if (closed) return;
            first ??= App.Instance.Windows.SelectMany(w => w.Panes).FirstOrDefault(p => p.Document.FilePath is string file && FileIdentity.Same(file, path));
        }
        while (Panes.Count < split) { paneGrid.Action(ActivePane!, 5, args.VerticalSplits ? 1u : 0u, flags: 2); RequireSplitRoom(vertical: args.VerticalSplits); var added = SplitPane(ActivePane!, NewDocument(), vertical: args.VerticalSplits, before: false); paneGrid.Equalize(); first ??= added; }
        if (first != null)
        {
            foreach (var pane in Panes) await pane.Ready.WaitAsync(TimeSpan.FromSeconds(15));
            var view = await first.Ready.WaitAsync(TimeSpan.FromSeconds(15));
            if (args.InitialLine != null) view.GoToLine(args.InitialLine.Value);
            var owner = App.Instance.Windows.First(w => w.Panes.Contains(first));
            owner.ActivateLaunchWindow();
            owner.FocusPane(first);
            if (directory != null) await owner.PickLaunchDirectoryFile(directory);
        }
    }
    /// The selection replaces a pristine placeholder; otherwise it opens in a
    /// new window so the files opened from the same command line stay visible.
    private async Task PickLaunchDirectoryFile(string directory)
    {
        var pane = ActivePane;
        bool replace = pane == null || IsPristine(pane.Document);
        try { await OpenPath(directory, targetPane: pane, newWindow: !replace); }
        catch (OperationCanceledException) { }
    }
    private static bool IsPristine(CoreDocument document) => document.FilePath == null && document.State.source_byte_count == 0 && !document.IsDirty
        && (document.State.flags & (VIEM_DOCUMENT_STATE_CAN_UNDO | VIEM_DOCUMENT_STATE_CAN_REDO)) == 0;
    internal sealed record LaunchArguments(string[] Filenames, int? SplitCount, ulong? InitialLine, bool VerticalSplits, bool Diff, string? Error);
    private static unsafe LaunchArguments ParseArguments(string[] args)
    {
        using var timing = Diagnostics.StartupPerformance.Measure("arguments.parse");
        byte[] input = JsonSerializer.SerializeToUtf8Bytes(args, FrontendJsonContext.Default.StringArray);
        byte[] output = Abi.Copy((p, n, r) => { fixed (byte* data = input) return viem_parse_launch_arguments(data, (ulong)input.Length, p, n, r); });
        using var document = JsonDocument.Parse(output);
        var root = document.RootElement;
        string? error = root.GetProperty("error").ValueKind == JsonValueKind.Null ? null : root.GetProperty("error").GetString();
        if (error != null) return new([], null, null, false, false, error);
        var arguments = root.GetProperty("arguments");
        return new(arguments.GetProperty("filenames").EnumerateArray().Select(p => p.GetString()!).ToArray(),
            arguments.GetProperty("splitCount").ValueKind == JsonValueKind.Null ? null : arguments.GetProperty("splitCount").GetInt32(),
            arguments.GetProperty("initialLine").ValueKind == JsonValueKind.Null ? null : arguments.GetProperty("initialLine").GetUInt64(),
            arguments.GetProperty("verticalSplits").GetBoolean(), arguments.GetProperty("diff").GetBoolean(), null);
    }
}
