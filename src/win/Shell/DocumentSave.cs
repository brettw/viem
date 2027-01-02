using System.Security.Cryptography;
using Microsoft.UI.Xaml.Controls;
using Viem.Windows.Core;
using Viem.Windows.Editor;
using Viem.Windows.Interop;
using Windows.Storage.Pickers;
using static Viem.Windows.Interop.Native;

namespace Viem.Windows.Shell;

internal sealed partial class EditorWindow
{
    internal Task<bool> Save(EditorPane pane, bool saveAs = false, string? explicitPath = null) =>
        SaveDocument(pane, saveAs, explicitPath, null);

    private Task<bool> ExWrite(EditorPane pane, FrontendRequest request) =>
        SaveDocument(pane, request.Value.kind == VIEM_EX_FRONTEND_SAVE_AS,
            request.Text.Length == 0 ? null : request.Text, request.Value);

    private static async Task WriteAll(FrontendRequest request)
    {
        var targets = App.Instance.Windows.SelectMany(w => w.Panes.Select(p => (Window: w, Pane: p, Document: p.Document)))
            .DistinctBy(target => target.Document).Where(target => target.Document.IsDirty).ToArray();
        foreach (var (window, pane, document) in targets)
        {
            if (pane.Document != document || !await window.ExWrite(pane, request))
                throw new OperationCanceledException();
        }
    }

    private async Task<string?> PickSavePath(CoreDocument doc)
    {
        var picker = new FileSavePicker { SuggestedFileName = doc.Name == "Untitled" ? "Untitled" : Path.GetFileNameWithoutExtension(doc.Name) };
        string extension = doc.State.format switch {
            var format when CoreDocument.IsMarkdown(format) => ".md",
            VIEM_FORMAT_CODE when Path.GetExtension(doc.FilePath) is { Length: > 0 } codeExtension => codeExtension,
            _ => ".txt"
        };
        picker.FileTypeChoices.Add(CoreDocument.FormatName(doc.State.format), new List<string> { extension });
        WinRT.Interop.InitializeWithWindow.Initialize(picker, Hwnd);
        return (await picker.PickSaveFileAsync())?.Path;
    }

    private static string[] OtherOpenPaths(CoreDocument doc) =>
        App.Instance.Windows.SelectMany(w => w.Panes).Where(p => p.Document != doc)
            .Select(p => p.Document.FilePath).OfType<string>().Distinct(StringComparer.OrdinalIgnoreCase).ToArray();

    private static void RecordFileBaseline(CoreDocument doc, byte[] digest, bool missing = false)
    {
        if (missing) missingFileBaselines.Add(doc); else missingFileBaselines.Remove(doc);
        foreach (var window in App.Instance.Windows.Where(w => w.Panes.Any(p => p.Document == doc)))
            window.savedSources[doc] = digest;
    }

#if DEBUG
    internal Func<Task>? SaveCommittedForTesting { get; set; }
    internal Func<string, Task<bool>>? ConfirmOverwriteForTesting { get; set; }
#endif
    private async Task<bool> ConfirmOverwrite(string text)
    {
#if DEBUG
        if (ConfirmOverwriteForTesting != null) return await ConfirmOverwriteForTesting(text);
#endif
        return await Dialog("Replace file?", text, "Save Anyway", "Cancel") == ContentDialogResult.Primary;
    }

    private async Task<SaveObservation?> AuthorizeWrite(CoreDocument doc, SaveDestination destination,
        bool confirmExisting, bool changedDuringSave = false)
    {
        byte[]? baseline = destination.Current ? savedSources.GetValueOrDefault(doc) : null;
        bool missing = missingFileBaselines.Contains(doc);
        var observed = await Task.Run(() => SaveObservation.Read(destination.Target, baseline != null && !missing));
        bool changed = changedDuringSave || baseline != null &&
            (missing ? !observed.Missing : !baseline.AsSpan().SequenceEqual(observed.Digest));
        if (changed || (confirmExisting && !observed.Missing))
        {
            string message = changed ? $"The file changed on disk. Save over its current state?\n{destination.Path}"
                : $"Replace {destination.Path} with the requested contents?";
            if (!await ConfirmOverwrite(message)) return null;
        }
        return observed;
    }

    private async Task<bool> SaveDocument(EditorPane pane, bool saveAs, string? explicitPath, ViemExFrontendRequest? ex)
    {
        var doc = pane.Document;
        var original = doc.FilePath;
        var view = pane.View ?? throw new InvalidOperationException("The document has no editor view.");
        bool force = ((ex?.flags ?? 0) & VIEM_EX_FRONTEND_FORCE) != 0;
        bool ranged = ((ex?.flags ?? 0) & VIEM_EX_FRONTEND_HAS_RANGE) != 0;
        bool adopt = !ranged && (ex == null || saveAs || original == null);

        bool Attached() => !closed && pane.Document == doc && pane.View == view;
        void CheckBinding()
        {
            if (doc.Handle == 0 || !Attached() || doc.FilePath != original)
                throw new InvalidOperationException("The document changed while saving.");
        }
        void CheckRequest()
        {
            CheckBinding();
            if (ex is not { } request || request.kind == VIEM_EX_FRONTEND_WRITE_ALL) return;
            var state = doc.State;
            if (state.document_id != request.document_id || state.document_revision != request.document_revision)
                throw new InvalidOperationException("The document changed before this file command could run.");
        }

        CheckRequest();
        if (ex != null && doc.IsReadOnly && !force)
            throw new InvalidOperationException("E45: readonly option is set (use ! to override)");
        using var externalWrite = new ExternalFileWrite(doc);
        string? path = explicitPath == null ? (saveAs ? null : original) : ResolvePath(explicitPath);
        if (path == null)
        {
            if (ranged) throw new InvalidOperationException("A filename is required to write selected lines.");
            path = await PickSavePath(doc);
            if (path == null) return false;
            CheckRequest();
        }
        path = Path.GetFullPath(path);
        string? boundPath = original == null ? null : Path.GetFullPath(original);
        var openPaths = OtherOpenPaths(doc);
        var destination = await Task.Run(() => SaveDestination.Resolve(boundPath, path, openPaths));
        CheckRequest();
        if (ex == null && doc.IsReadOnly && destination.Current)
        {
            if (await Dialog("Read-only document", "Save this document anyway?", "Save Anyway", "Cancel") != ContentDialogResult.Primary)
                return false;
            CheckBinding();
        }

        (byte[] Bytes, bool Complete)? range = ranged ? HardLineBytes(doc, ex!.Value) : null;
        if (destination.Current && range is { Complete: false } && !force)
            throw new InvalidOperationException("Use ! to replace the current file with only selected lines.");

        // Force permits an explicit replacement, never an unreviewed external change.
        bool confirmExisting = !force && (ranged || explicitPath != null && !destination.Current);
        var expected = await AuthorizeWrite(doc, destination, confirmExisting);
        if (expected == null) return false;
        CheckRequest();
        if (!ranged)
        {
            if (view.FireAutocmd("BufWritePre", path) is { } before && !await ExecuteEffects(pane, before, view))
                throw new OperationCanceledException();
            CheckBinding();
            if (view.Outcome.command_status is not (VIEM_COMMAND_STATUS_NONE or VIEM_COMMAND_STATUS_COMPLETE))
                throw new InvalidOperationException("BufWritePre autocommands failed.");
        }
        var state = doc.State;
        byte[] bytes = range?.Bytes ?? doc.Source(state.document_revision);

        (bool written, byte[]? baseline) result;
        DocumentRecovery? replacement = null;
        try
        {
            if (adopt && (!destination.Current || !recoveries.ContainsKey(doc)))
            {
                replacement = DocumentRecovery.Claim(doc, path, preferences.DirectoryPath, DispatcherQueue,
                    e => App.Instance.Windows.SelectMany(w => w.Panes).FirstOrDefault(p => p.Document == doc)?.Report(e));
                replacement.Write(RecoverySnapshot.Capture(doc));
                if (!await replacement.Pending) throw new IOException("The new recovery snapshot could not be saved. The previous backup was retained.");
            }
            while (true)
            {
                CheckBinding();
                var others = OtherOpenPaths(doc);
                result = await Task.Run(() => {
                    bool written = destination.TryWrite(bytes, expected, others);
                    var baseline = written && (adopt || destination.Current) ? SHA256.HashData(bytes) : null;
                    return (written, baseline);
                });
                if (result.written) break;
                CheckBinding();
                expected = await AuthorizeWrite(doc, destination, false, changedDuringSave: true);
                if (expected == null) return false;
            }
#if DEBUG
            if (SaveCommittedForTesting != null) await SaveCommittedForTesting();
#endif
            // The write committed for the buffer, even if its initiating view
            // closed or switched documents during I/O.
            if (doc.Handle == 0 || doc.FilePath != original) return false;
            if (replacement != null)
            {
                if (recoveries.Remove(doc, out var previous)) previous.Dispose();
                recoveries[doc] = replacement;
                replacement = null;
            }
        }
        finally { replacement?.Dispose(); }

        if (result.baseline != null)
        {
            if (adopt) doc.FilePath = path;
            RecordFileBaseline(doc, result.baseline);
            if (!destination.Current) doc.RedetectLanguage();
            if ((range?.Complete ?? true) && doc.State.document_revision == state.document_revision) doc.MarkSaved(state);
            else if (!destination.Current) doc.NotifyChanged();
            if (!ranged) preferences.Remember(path);
        }
        // Cancel pane-specific follow-up (including :wq) if the view is gone.
        if (!Attached()) return false;
        if (!ranged && view.FireAutocmd("BufWritePost", path) is { } after) await ExecuteEffects(pane, after, view);
        if (!Attached()) return false;
        pane.SetMessage(ranged ? "Wrote selected source lines." : $"Saved {Path.GetFileName(path)}");
        UpdateTitle();
        return true;
    }
}
