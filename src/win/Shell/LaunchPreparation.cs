using Microsoft.Graphics.Canvas;
using Viem.Windows.Core;
using Viem.Windows.Diagnostics;
using Viem.Windows.Interop;
using static Viem.Windows.Interop.Native;

namespace Viem.Windows.Shell;

internal sealed partial class EditorWindow
{
    // Only the primary invocation owns speculative work. No view, script,
    // recovery slot or application preference is attached on these workers.
    internal sealed class LaunchPreparation : IDisposable
    {
        internal readonly LaunchArguments Arguments;
        private readonly string? path;
        private readonly CancellationTokenSource stop = new();
        private Task<Source?>? file;
        private (CoreDocument Document, FileIdentity.Version Version)? opened;
        private Task<Git?>? git;
        private Task<CanvasDevice?>? drawingDevice;

        internal sealed class Source(byte[] bytes, CoreDocument document, FileIdentity.Version? version = null) : IDisposable
        {
            private CoreDocument? pending = document;
            internal readonly byte[] Bytes = bytes;
            internal readonly FileIdentity.Version? Version = version;
            internal CoreDocument Take() => Interlocked.Exchange(ref pending, null) ?? throw new OperationCanceledException();
#if DEBUG
            internal CoreDocument? PendingForTesting => pending;
#endif
            public void Dispose() => Interlocked.Exchange(ref pending, null)?.Dispose();
        }

        internal sealed record Git(DiffFile[] Files, string? BasePath, Source? Base) : IDisposable
        {
            public void Dispose() => Base?.Dispose();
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
            if (Arguments.Diff) git = Task.Run(() => ReadGit(path, token), token);
            var associations = preferences.Error == null && AllowsSyntaxHint(preferences.StartupCommands)
                ? preferences.Associations : null;
            if (associations != null)
                PrepareLaunchSyntax(path, !Arguments.Diff && preferences.MarkdownFormattedView, associations, git, token);
            // Diffs need disjoint ranges after sync. A +line launch may start
            // far from the beginning. Leave both to the actual viewport.
            if (Arguments.Diff || Arguments.InitialLine is > 1) associations = null;
            if (first != null) file = Task.Run(() => ReadFile(path, associations, token), token);
        }

        private static async Task<Source?> ReadFile(string path, byte[]? associations, CancellationToken token)
        {
            using var timing = StartupPerformance.Measure("launch.file");
            if (!File.Exists(path)) return null;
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
            var document = new CoreDocument(bytes, path);
            if (associations != null && !token.IsCancellationRequested) document.PrepareInitialCodeSyntax(associations);
            return new(bytes, document, version);
        }

        private static Git? ReadGit(string path, CancellationToken token)
        {
            using var timing = StartupPerformance.Measure("launch.git");
            bool folder = Directory.Exists(path);
            if (!folder && !File.Exists(path)) return null;
            var basis = new DiffBase(VIEM_DIFF_BASE_UNSTAGED);
            var files = DiffSources.Files(basis, path, folder ? path : null, [], token);
            if (folder) return new(files, null, null);
            files = files.Where(f => SamePath(f.Path, path)).ToArray();
            string basePath = files.FirstOrDefault()?.BasePath ?? path;
            byte[] bytes = basePath.Length == 0 ? [] : DiffSources.Load(basis, basePath, token);
            token.ThrowIfCancellationRequested();
            return new(files, basePath, new(bytes, new CoreDocument(bytes, path, VIEM_FORMAT_CODE)));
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
        internal void PrepareDrawingDevice()
        {
            // A bare --diff starts with a Git listing and no file yet.
            if (file == null && git == null) return;
            drawingDevice = Task.Run(() => {
                using var timing = StartupPerformance.Measure("launch.drawingDevice");
                try { return CanvasDevice.GetSharedDevice(); }
                catch (Exception error) {
                    System.Diagnostics.Debug.WriteLine("Drawing device preparation: " + error.Message);
                    return null;
                }
            }, stop.Token);
        }

        internal bool PreparingFile(string target) => path == target && file is { IsCompleted: false };

        internal async Task<Source?> FileFor(string target, CancellationToken cancellation)
        {
            if (file == null || target != path) return null;
            var source = await Result(file, cancellation);
            cancellation.ThrowIfCancellationRequested();
            if (stop.IsCancellationRequested) throw new OperationCanceledException();
            file = null;
            if (source?.Version?.Matches(target) != true) { source?.Dispose(); return null; }
            return source;
        }

        internal void Adopted(CoreDocument document, Source source)
        {
            if (source.Version is { } version) opened = (document, version);
            StartupPerformance.Mark("launch.fileReady");
        }

        internal async Task<Git?> GitFor(string? target, CoreDocument? live, CancellationToken cancellation)
        {
            if (git == null || target == null || target != path || UnsavedPaths().Length != 0) return null;
            if (live != null && live != opened?.Document) return null;
            var result = await Result(git, cancellation);
            cancellation.ThrowIfCancellationRequested();
            if (stop.IsCancellationRequested) throw new OperationCanceledException();
            if (result == null || (live == null) != (result.Base == null) || UnsavedPaths().Length != 0) return null;
            if (live != null && (live.FilePath != target || opened?.Version.Matches(target) != true)) return null;
            StartupPerformance.Mark("launch.gitReady");
            return result;
        }

#if DEBUG
        internal Task<CanvasDevice?>? DrawingDeviceForTesting => drawingDevice;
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
            git = null;
            drawingDevice = null;
            opened = null;
            stop.Dispose();
        }
    }
}
