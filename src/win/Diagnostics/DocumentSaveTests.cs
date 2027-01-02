#if DEBUG
using Microsoft.UI.Xaml.Controls;
using Viem.Windows.Shell;

namespace Viem.Windows.Diagnostics;

internal static partial class ExternalFileChangeTests
{
    private static void SaveObservations(string directory)
    {
        string path = Path.Combine(directory, "shared-writer.txt");
        File.WriteAllText(path, "Original");
        var alternate = SaveObservation.Read(path, requireDigest: false);
        Check(!alternate.Missing && (alternate.Version == null) == (alternate.Digest != null),
            "alternate destinations need a digest only without a reliable file version");
        var current = SaveObservation.Read(path, requireDigest: true);
        Check(current.Digest != null, "current files still compare their bytes against the saved baseline");
        var fallback = current with { Version = null };
        using (var writer = File.Open(path, FileMode.Open, FileAccess.Write, FileShare.ReadWrite | FileShare.Delete))
        {
            Check(current.StillCurrent(path) && fallback.StillCurrent(path),
                "both replacement checks allow an unchanged file with a shared writer");
        }
        using (var locked = File.Open(path, FileMode.Open, FileAccess.Write, FileShare.None))
        {
            bool failed = false;
            try { current.StillCurrent(path); }
            catch (IOException) { failed = true; }
            Check(failed, "a sharing failure stops the save instead of requesting overwrite approval again");
        }
        File.WriteAllText(path, "Modified");
        Check(!fallback.StillCurrent(path), "the digest fallback detects same-length edits");
    }

    private static void RetargetedSave(string directory)
    {
        string name = Path.Combine(directory, "requested.txt");
        string oldTarget = Path.Combine(directory, "old-target.txt");
        File.WriteAllText(oldTarget, "Original");
        // Model the resolved link at authorization, then replace the name with
        // a regular file. This works without Windows symlink privileges.
        var destination = new SaveDestination(name, oldTarget, name);
        var expected = SaveObservation.Read(oldTarget, requireDigest: true);
        File.WriteAllText(name, "External");
        bool failed = false;
        try { destination.TryWrite("Edited"u8.ToArray(), expected, []); }
        catch (IOException) { failed = true; }
        Check(failed && File.ReadAllText(oldTarget) == "Original" && File.ReadAllText(name) == "External"
            && !Directory.EnumerateFiles(directory, "old-target.txt.viem-*.tmp").Any(),
            "the final save check rejects a changed binding and removes the temporary file");
    }

    private static async Task SaveAfterPaneClose(Preferences preferences, List<EditorWindow> windows,
        string directory, bool editAgain)
    {
        string original = Path.Combine(directory, $"shared-{editAgain}.txt");
        string target = Path.Combine(directory, $"saved-{editAgain}.txt");
        File.WriteAllText(original, "Original");
        var window = await OpenFile(preferences, windows, original);
        var pane = window.ActivePane!;
        var doc = pane.Document;
        var survivor = window.SplitPane(pane, doc);
        await survivor.Ready;
        Edit(pane);
        byte[] snapshot = doc.Source(doc.State.document_revision);
        window.SaveCommittedForTesting = async () => {
            await window.ClosePane(pane, force: true);
            if (editAgain) Edit(survivor);
        };
        bool attached = await window.Save(pane, saveAs: true, explicitPath: target);
        Check(!attached && pane.View == null && survivor.Document == doc && doc.FilePath == target
            && doc.IsDirty == editAgain && window.HasSavedBaselineForTesting(doc, snapshot)
            && File.ReadAllBytes(target).AsSpan().SequenceEqual(snapshot) && File.ReadAllText(original) == "Original"
            && DocumentRecovery.Candidates(target, preferences.DirectoryPath).Any(c => c.Record?.targetPath == target),
            $"Save As updates the surviving split and recovery even after the writer closes (later edit: {editAgain})");
        await window.RequestCloseForTesting();
    }

    private static async Task ChangeDuringSave(Preferences preferences, List<EditorWindow> windows, string directory)
    {
        string path = Path.Combine(directory, "overwrite.txt");
        File.WriteAllText(path, "Original");
        var window = await OpenFile(preferences, windows, path);
        var pane = window.ActivePane!;
        Edit(pane);
        window.ExternalFileBatchDecisionForTesting = _ => Task.FromResult(ContentDialogResult.None);
        File.WriteAllText(path, "First change");
        int prompts = 0;
        window.ConfirmOverwriteForTesting = _ => {
            if (++prompts == 1) File.WriteAllText(path, "Second change");
            return Task.FromResult(prompts == 1);
        };
        bool saved = await window.Save(pane);
        Check(!saved && prompts == 2 && File.ReadAllText(path) == "Second change" && pane.Document.IsDirty
            && window.HasSavedBaselineForTesting(pane.Document, "Original"u8.ToArray()),
            "overwrite approval covers only the disk contents reviewed");
        await window.RequestCloseForTesting();
    }

    private static async Task ExWriteDuringEdit(Preferences preferences, List<EditorWindow> windows, string directory)
    {
        string path = Path.Combine(directory, "stale.txt");
        File.WriteAllText(path, "Original");
        var window = await OpenFile(preferences, windows, path);
        var pane = window.ActivePane!;
        window.ExternalFileBatchDecisionForTesting = _ => Task.FromResult(ContentDialogResult.None);
        File.WriteAllText(path, "External");
        window.ConfirmOverwriteForTesting = _ => { Edit(pane); return Task.FromResult(true); };
        pane.View!.Ex("w!");
        await window.PendingEffectsForTesting.WaitAsync(CompletionTimeout);
        Check(pane.LastError is InvalidOperationException && File.ReadAllText(path) == "External"
            && pane.Document.IsDirty && pane.Document.FormattedText() == "Unsaved Original",
            "forced Ex writes still check external changes and reject edits during confirmation");
        await window.RequestCloseForTesting();
    }

    private static async Task PartialSave(Preferences preferences, List<EditorWindow> windows, string directory)
    {
        string path = Path.Combine(directory, "partial.txt");
        File.WriteAllText(path, "First\nSecond");
        var window = await OpenFile(preferences, windows, path);
        var pane = window.ActivePane!;
        Edit(pane);
        window.ExternalFileBatchDecisionForTesting = _ => Task.FromResult(ContentDialogResult.None);
        File.WriteAllText(path, "External");
        int prompts = 0;
        window.ConfirmOverwriteForTesting = _ => Task.FromResult(++prompts == 1);
        pane.View!.Ex("1w!");
        await window.PendingEffectsForTesting.WaitAsync(CompletionTimeout);
        Check(prompts == 1 && File.ReadAllText(path) == "Unsaved First\n" && pane.Document.IsDirty
            && window.HasSavedBaselineForTesting(pane.Document, "Unsaved First\n"u8.ToArray()),
            "a partial write updates the disk baseline without marking the full buffer clean");
        Check(await window.Save(pane) && prompts == 1 && !pane.Document.IsDirty
            && File.ReadAllText(path) == "Unsaved First\nSecond", "a full save recognizes its own ranged write");
        await window.RequestCloseForTesting();
    }

    private static async Task FailedSaveAs(Preferences preferences, List<EditorWindow> windows, string directory)
    {
        string path = Path.Combine(directory, "bound.txt");
        File.WriteAllText(path, "Original");
        var window = await OpenFile(preferences, windows, path);
        var pane = window.ActivePane!;
        Edit(pane);
        foreach (string target in new[] { Path.Combine(directory, "BOUND.txt"), Path.Combine(path, "child.txt") })
        {
            bool failed = false;
            try { await window.Save(pane, saveAs: true, explicitPath: target); }
            catch (IOException) { failed = true; }
            Check(failed && pane.Document.FilePath == path && File.ReadAllText(path) == "Original"
                && pane.Document.IsDirty && window.HasSavedBaselineForTesting(pane.Document, "Original"u8.ToArray()),
                "rejected aliases and failed Save As keep the original binding and dirty state");
        }
        await window.RequestCloseForTesting();
    }
}
#endif
