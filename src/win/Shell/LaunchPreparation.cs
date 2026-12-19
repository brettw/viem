using System.Security.Cryptography;
using Microsoft.Graphics.Canvas;
using Viem.Windows.Core;
using Viem.Windows.Diagnostics;
using Viem.Windows.Editor;
using Viem.Windows.Interop;
using static Viem.Windows.Interop.Native;

namespace Viem.Windows.Shell;

internal sealed partial class EditorWindow
{
    internal EditorPane.StatusMetrics? PreparedStatus(CanvasDevice device, ChromeStyle style) =>
        launchPreparation?.StatusFor(device, style);

    // Only the primary invocation owns speculative work. No view, script,
    // recovery slot or application preference is attached on these workers.
    internal sealed class LaunchPreparation : IDisposable
    {
        internal readonly LaunchArguments Arguments;
        private readonly string? path;
        private readonly CancellationTokenSource stop = new();
        private Task<Source?>? file;
        private (CoreDocument Document, FileIdentity.Version Version)? opened;
        private Task<Listing?>? listing;
        private Task<Git?>? git;
        internal sealed record Drawing(CanvasDevice Device, ChromeStyle Style, EditorPane.StatusMetrics Metrics);
        private Task<Drawing?>? drawing;

        internal class PreparedCore(CoreDocument document) : IDisposable
        {
            private CoreDocument? pending = document;
            internal readonly string? Path = document.FilePath;
            internal CoreDocument Take() => Interlocked.Exchange(ref pending, null) ?? throw new OperationCanceledException();
#if DEBUG
            internal CoreDocument? PendingForTesting => pending;
#endif
            public void Dispose() => Interlocked.Exchange(ref pending, null)?.Dispose();
        }

        internal sealed class Source(byte[] bytes, CoreDocument document, FileIdentity.Version version) : PreparedCore(document)
        {
            internal readonly byte[] Bytes = bytes;
            internal readonly FileIdentity.Version Version = version;
        }

        internal sealed record Listing(DiffFile[] Files, bool Folder)
        {
            // Git can join a Windows root to a slash-separated relative
            // path. Both prepared cores need the same path as OpenPath.
            internal string? FirstFile { get; } = Folder && Files.Length > 0 ? System.IO.Path.GetFullPath(Files[0].Path) : null;
        }

        internal sealed record Git(DiffFile[] Files, string BasePath, byte[] Digest, PreparedCore Base) : IDisposable
        {
            public void Dispose() => Base.Dispose();
        }

        internal LaunchPreparation(OpenInvocation request, Preferences preferences)
        {
            Arguments = ParseInvocation(request);
            if (Arguments.Error != null || request.CompletionPipe != null) return;
            var first = Arguments.Filenames.FirstOrDefault();
            if (first == null && !Arguments.Diff) return;
            try { path = first == null ? request.Directory : ResolvePath(first, request.Directory); }
            catch (Exception e) when (e is ArgumentException or IOException or NotSupportedException) { return; }
            var token = stop.Token;
            var files = Arguments.Diff ? Task.Run(() => ListGit(path, token), token) : null;
            listing = files;
            var associations = preferences.Error == null && AllowsSyntaxHint(preferences.StartupCommands)
                ? preferences.Associations : null;
            if (associations != null)
                PrepareLaunchSyntax(path, !Arguments.Diff && preferences.MarkdownFormattedView, associations, files, token);
            if (Arguments.InitialLine is > 1) associations = null;
            // A named live file can start immediately. For a folder, let the
            // listing start both reads without making either wait for the other.
            if (files != null) git = Task.Run(() => ReadGit(path, files, associations, token), token);
            file = Task.Run(() => ReadFile(path, files, associations, token), token);
        }

        private static async Task<Source?> ReadFile(string path, Task<Listing?>? listing, byte[]? associations, CancellationToken token)
        {
            if (!File.Exists(path)) {
                if (listing == null || await listing.ConfigureAwait(false) is not { FirstFile: { } first }) return null;
                path = first;
                if (!File.Exists(path)) return null;
            }
            token.ThrowIfCancellationRequested();
            using var timing = StartupPerformance.Measure("launch.file");
            byte[] bytes;
            FileIdentity.Version version;
            using (StartupPerformance.Measure("launch.read"))
            using (var stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.Read | FileShare.Delete,
                1, FileOptions.Asynchronous | FileOptions.SequentialScan)) {
                if (FileIdentity.Version.Read(stream.SafeFileHandle) is not { } stamp
                    || stamp.Length <= 0 || stamp.Length > Array.MaxLength) return null;
                version = stamp;
                bytes = GC.AllocateUninitializedArray<byte>((int)stamp.Length);
                await stream.ReadExactlyAsync(bytes, token).ConfigureAwait(false);
            }
            token.ThrowIfCancellationRequested();
            return new(bytes, PrepareCore(new CoreDocument(bytes, path), associations, token), version);
        }

        private static CoreDocument PrepareCore(CoreDocument document, byte[]? associations, CancellationToken token)
        {
            // The bounded initial request starts the parser. Diff sync still
            // chooses the live language and requests the actual unfolded ranges.
            if (associations != null && !token.IsCancellationRequested) document.PrepareInitialCodeSyntax(associations);
            return document;
        }

        private static Listing? ListGit(string path, CancellationToken token)
        {
            using var timing = StartupPerformance.Measure("launch.list");
            bool folder = Directory.Exists(path);
            if (!folder && !File.Exists(path)) return null;
            var basis = new DiffBase(VIEM_DIFF_BASE_UNSTAGED);
            var files = DiffSources.Files(basis, path, folder ? path : null, [], token);
            return new(folder ? files : files.Where(f => SamePath(f.Path, path)).ToArray(), folder);
        }

        private static async Task<Git?> ReadGit(string path, Task<Listing?> listing, byte[]? associations, CancellationToken token)
        {
            using var timing = StartupPerformance.Measure("launch.git");
            if (await listing.ConfigureAwait(false) is not { } result) return null;
            var files = result.Files;
            if (result.Folder) {
                if (result.FirstFile == null) return null;
                path = result.FirstFile;
            }
            var basis = new DiffBase(VIEM_DIFF_BASE_UNSTAGED);
            string basePath = files.FirstOrDefault()?.BasePath ?? path;
            byte[] bytes = basePath.Length == 0 ? [] : DiffSources.Load(basis, basePath, token);
            token.ThrowIfCancellationRequested();
            // The foreground read owns the bytes for the cache. Keep only a
            // digest alongside the speculative core until that read finishes.
            var digest = SHA256.HashData(bytes);
            var document = PrepareCore(new CoreDocument(bytes, path, VIEM_FORMAT_CODE), associations, token);
            return new(files, basePath, digest, new(document));
        }

        // An unavailable hint falls back to the authoritative open, including
        // its normal error reporting and Git-to-Last-Saved fallback.
        private static async Task<T?> Result<T>(Task<T?> work, CancellationToken cancellation) where T : class
        {
            try { return await work.WaitAsync(cancellation).ConfigureAwait(false); }
            catch (Exception e) when (!cancellation.IsCancellationRequested &&
                e is IOException or UnauthorizedAccessException or ArgumentException or NotSupportedException or CoreException)
            { return null; }
        }

        // Called by the primary after WinRT initialization. Win2D keeps
        // the shared device weakly, so retain it through attachment. The
        // UI asks Win2D for the current device as usual, including after
        // device loss. Never wait on this task or close a shared device.
        internal void PrepareDrawingDevice(ChromeStyle status)
        {
            if (file == null) return;
            var token = stop.Token;
            drawing = Task.Run(() => {
                try {
                    CanvasDevice device;
                    using (StartupPerformance.Measure("launch.drawingDevice")) device = CanvasDevice.GetSharedDevice();
                    if (token.IsCancellationRequested) return null;
                    return new Drawing(device, status, EditorPane.MeasureStatus(device, status));
                }
                catch (Exception error) {
                    System.Diagnostics.Debug.WriteLine("Drawing device preparation: " + error.Message);
                    return null;
                }
            }, token);
        }

        internal EditorPane.StatusMetrics? StatusFor(CanvasDevice device, ChromeStyle style) =>
            drawing is { IsCompletedSuccessfully: true } task && task.Result is { } ready
                && ready.Device == device && ready.Style == style ? ready.Metrics : null;

        internal string? FirstFilePath => Arguments.Diff ? null : path;

        internal async Task<Source?> FileFor(string target, CancellationToken cancellation)
        {
            if (file == null) return null;
            var source = await Result(file, cancellation);
            cancellation.ThrowIfCancellationRequested();
            if (stop.IsCancellationRequested) throw new OperationCanceledException();
            file = null;
            if (source == null) return null;
            if (source.Path != target || !source.Version.Matches(target)) { source.Dispose(); return null; }
            return source;
        }

        internal void Adopted(CoreDocument document, Source source)
        {
            opened = (document, source.Version);
            StartupPerformance.Mark("launch.fileReady");
        }

        internal DiffFile[]? FolderHint(string target) =>
            target == path && listing is { IsCompletedSuccessfully: true } task && task.Result is { Folder: true } ready
                ? ready.Files : null;

        internal async Task<CoreDocument?> TakeBase(CoreDocument live, string basePath, byte[] bytes, CancellationToken cancellation)
        {
            // Staging can change the index without touching the live file or
            // even the listing's line counts. Compare the actual Git result,
            // including checkout line endings, before taking the private core.
            if (git is not { IsCompletedSuccessfully: true } task || task.Result is not { } ready || ready.BasePath != basePath
                || live != opened?.Document || UnsavedPaths().Length != 0) return null;
            bool matches = await Task.Run(() => SHA256.HashData(bytes).AsSpan().SequenceEqual(ready.Digest), cancellation);
            cancellation.ThrowIfCancellationRequested();
            if (stop.IsCancellationRequested) throw new OperationCanceledException();
            if (!matches || UnsavedPaths().Length != 0 || live.FilePath is not { } target
                || ready.Base.Path != target || opened?.Version.Matches(target) != true) return null;
            StartupPerformance.Mark("launch.gitReady");
            return ready.Base.Take();
        }

#if DEBUG
        internal Task<Drawing?>? DrawingForTesting => drawing;
        internal Task<Source?>? FileForTesting => file;
        internal Task<Git?>? GitForTesting => git;
#endif

        private static async Task Discard<T>(Task<T?> work) where T : class, IDisposable
        {
            T? unused;
            try { unused = await work.ConfigureAwait(false); }
            catch (Exception) { return; } // The normal open owns diagnostics.
            unused?.Dispose();
        }

        public void Dispose()
        {
            if (stop.IsCancellationRequested) return;
            stop.Cancel();
            if (file != null) _ = Discard(file);
            if (git != null) _ = Discard(git);
            // The application startup task can live as long as the message
            // loop. It must not retain the adopted document or base bytes.
            file = null;
            listing = null;
            git = null;
            drawing = null;
            opened = null;
            stop.Dispose();
        }
    }
}
