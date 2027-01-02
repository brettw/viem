using System.Security.Cryptography;
using Viem.Windows.Core;
using Viem.Windows.Editor;
using Viem.Windows.Interop;
using static Viem.Windows.Interop.Native;
using static Viem.Windows.Interop.Abi;

namespace Viem.Windows.Shell;

internal sealed partial class EditorWindow
{
    private static string ResolvePath(string path, string? baseDirectory = null)
    {
        // Tilde is a shell convention, so expand it before calling Windows path APIs.
        if (path == "~" || path.StartsWith("~/") || path.StartsWith("~\\"))
            path = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), path.Length > 2 ? path[2..].TrimStart('/', '\\') : "");
        path = Environment.ExpandEnvironmentVariables(path);
        return baseDirectory == null ? Path.GetFullPath(path) : Path.GetFullPath(path, baseDirectory);
    }
    private async Task NavigateArgument(EditorPane pane, FrontendRequest request)
    {
        var r = request.Value;
        if ((r.flags & VIEM_EX_FRONTEND_WRITE_FIRST) != 0) { if (!await Save(pane) || pane.Document.IsDirty) throw new OperationCanceledException(); }
        // In diff mode the argument commands step through the diff's files.
        if (diffEnabled && pane == ActivePane) {
            if (diffFiles.Length == 0) throw new InvalidOperationException("The argument list is empty.");
            int target = checked((int)ResolveArgument(diffFiles.Select(f => f.Path).ToList(), CurrentDiffFile,
                CurrentDiffFile < 0 ? ulong.MaxValue : (ulong)CurrentDiffFile, r.argument_command, r.argument_count));
            if (target != CurrentDiffFile) {
                if ((r.flags & VIEM_EX_FRONTEND_FORCE) == 0 && pane.Document.IsDirty && !HasSurvivingView(pane.Document, pane))
                    throw new InvalidOperationException("E37: No write since last change (add ! to override)");
                await OpenPath(diffFiles[target].Path, targetPane: pane, force: true, compareHere: true, diffGenerationAtOpen: diffGeneration);
            }
            if ((r.flags & VIEM_EX_FRONTEND_HAS_LINE) != 0) ActivePane?.View?.GoToLine(r.argument_line == 0 ? ulong.MaxValue : r.argument_line);
            return;
        }
        ulong index = ResolveArgument(pane, r.argument_command, r.argument_count);
        await OpenPath(App.Instance.Arguments[checked((int)index)], false, (r.flags & VIEM_EX_FRONTEND_FORCE) != 0);
        var opened = App.Instance.Windows.SelectMany(w => w.Panes).FirstOrDefault(p => p.Document.FilePath is string file && FileIdentity.Same(file, App.Instance.Arguments[(int)index]));
        if (opened != null) opened.RememberedArgument = index;
        if ((r.flags & VIEM_EX_FRONTEND_HAS_LINE) != 0) opened?.View?.GoToLine(r.argument_line == 0 ? ulong.MaxValue : r.argument_line);
    }
    private async Task RenameDocument(EditorPane pane, string path)
    {
        var doc = pane.Document;
        using var externalWrite = new ExternalFileWrite(doc);
        if (string.Equals(doc.FilePath, path, StringComparison.OrdinalIgnoreCase)) return;
        var original = doc.FilePath;
        var others = OtherOpenPaths(doc);
        var observed = await Task.Run(() => {
            SaveDestination.CheckOtherOpenDocuments(others, path);
            return SaveObservation.Read(path, requireDigest: true);
        });
        if (doc.Handle == 0 || pane.Document != doc || doc.FilePath != original)
            throw new OperationCanceledException();
        var replacement = DocumentRecovery.Claim(doc, path, preferences.DirectoryPath, DispatcherQueue, e => pane.Report(e));
        try
        {
            replacement.Write(RecoverySnapshot.Capture(doc));
            if (!await replacement.Pending) throw new IOException("The new recovery snapshot could not be saved. The previous backup was retained.");
        }
        catch { replacement.Dispose(); throw; }
        if (recoveries.Remove(doc, out var previous)) previous.Dispose();
        recoveries[doc] = replacement;
        doc.FilePath = path;
        RecordFileBaseline(doc, observed.Digest ?? SHA256.HashData(Array.Empty<byte>()), observed.Missing);
        doc.RedetectLanguage(); doc.NotifyChanged();
    }
    private static ulong ResolveArgument(EditorPane pane, uint command, ulong count)
    {
        var args = App.Instance.Arguments;
        int current = args.FindIndex(p => string.Equals(p, pane.Document.FilePath, StringComparison.OrdinalIgnoreCase));
        return ResolveArgument(args, current, pane.RememberedArgument, command, count);
    }
    private static unsafe ulong ResolveArgument(IReadOnlyList<string> args, int current, ulong remembered, uint command, ulong count)
    {
        var result = viem_argument_list_resolve((ulong)args.Count, current < 0 ? ulong.MaxValue : (ulong)current, remembered, command, Math.Max(1, count));
        if (result.status != VIEM_ARGUMENT_RESOLVE_OK) throw new InvalidOperationException(result.status switch { VIEM_ARGUMENT_RESOLVE_EMPTY => "The argument list is empty.", VIEM_ARGUMENT_RESOLVE_BEFORE_FIRST => "Already at the first file.", VIEM_ARGUMENT_RESOLVE_AFTER_LAST => "Already at the last file.", _ => "Invalid argument index." });
        return result.index;
    }
    private static unsafe (byte[] Bytes, bool Complete) HardLineBytes(CoreDocument doc, ViemExFrontendRequest request)
    {
        // Ranged writes carry exact half-open source-byte bounds.
        bool all = false;
        byte[] bytes = Copy((p, n, r) => { uint complete = 0; var status = viem_core_copy_source_range_bytes(doc.Handle, request.document_id, request.document_revision, request.hard_line_start, request.hard_line_end, p, n, r, &complete); all = complete != 0; return status; });
        return (bytes, all);
    }
}
