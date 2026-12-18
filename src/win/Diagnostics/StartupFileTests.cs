#if DEBUG
using Microsoft.UI.Xaml.Automation.Peers;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Viem.Windows.Diagnostics;
using static Viem.Windows.Interop.Native;

namespace Viem.Windows.Shell;

internal sealed partial class EditorWindow
{
    private static async Task TestStartupFiles(Preferences preferences)
    {
        static void Check(bool condition, string name)
        {
            if (!condition) throw new InvalidOperationException(name);
            FrontendSmokeTests.UiChecks.Add(name);
        }
        var directory = Directory.CreateDirectory(Path.Combine(preferences.DirectoryPath, "launch files")).FullName;
        var saved = App.Instance.Arguments.ToArray();
        string path = Path.Combine(directory, "first.md");
        byte[] original = "\uFEFF# First\r\n\r\nOne\n"u8.ToArray();
        await File.WriteAllBytesAsync(path, original);
        var request = new OpenInvocation(["first.md", "later.txt"], directory);
        try {
            using (var launch = new LaunchPreparation(request, preferences)) {
                var prepared = (await launch.FileForTesting!)!.PendingForTesting!;
                Check(prepared.Handle != 0 && DocumentRecovery.Candidates(path, preferences.DirectoryPath).Length == 0,
                    "Preparing Markdown before window creation leaves recovery ownership unclaimed");
                await using var editor = await TestEditor.Open(preferences, "", VIEM_FORMAT_PLAIN_TEXT);
                await editor.Window.OpenArguments(request, launch);
                var document = editor.Pane.Document;
                Check(document == prepared && document.IsMarkdownDocument && !document.IsDirty
                    && document.Source(document.State.document_revision).AsSpan().SequenceEqual(original)
                    && editor.Window.HasSavedBaselineForTesting(document, original)
                    && DocumentRecovery.Candidates(path, preferences.DirectoryPath).Length == 1
                    && App.Instance.Arguments.Count == 2 && editor.Window.Panes.Count == 1,
                    "Startup adopts the prepared Markdown core once with exact bytes, one slot and lazy later arguments");
            }
            foreach (bool replace in new[] { false, true }) {
                using var launch = new LaunchPreparation(request, preferences);
                var pending = (await launch.FileForTesting!)!.PendingForTesting!;
                DateTime written = File.GetLastWriteTimeUtc(path);
                var updated = File.ReadAllBytes(path);
                updated[^2]++;
                if (replace) {
                    await File.WriteAllBytesAsync(path + ".new", updated);
                    File.Move(path + ".new", path, overwrite: true);
                } else await File.WriteAllBytesAsync(path, updated);
                File.SetLastWriteTimeUtc(path, written);
                await using var editor = await TestEditor.Open(preferences, "", VIEM_FORMAT_PLAIN_TEXT);
                await editor.Window.OpenArguments(request, launch);
                var document = editor.Pane.Document;
                Check(pending.Handle == 0 && document != pending
                    && document.Source(document.State.document_revision).AsSpan().SequenceEqual(updated)
                    && editor.Window.HasSavedBaselineForTesting(document, updated),
                    $"A same-size {(replace ? "replacement" : "rewrite")} with restored write time supersedes launch preparation");
            }
            using (var launch = new LaunchPreparation(request, preferences)) {
                var pending = (await launch.FileForTesting!)!.PendingForTesting!;
                launch.Dispose();
                Check(pending.Handle == 0 && DocumentRecovery.Candidates(path, preferences.DirectoryPath).Length == 0,
                    "Abandoning a prepared open releases its private core without claiming a slot");
            }
            foreach (bool diff in new[] { false, true }) {
                var openingRequest = diff ? new OpenInvocation(["--diff", "first.md"], directory) : request;
                using var launch = new LaunchPreparation(openingRequest, preferences);
                var pending = (await launch.FileForTesting!)!.PendingForTesting!;
                var snapshot = new RecoverySnapshot("# Unsaved\r\n"u8.ToArray(), "markdown", 1, 1, 1, 1);
                var record = new RecoveryRecord(1, Guid.NewGuid(), int.MaxValue, Environment.MachineName, path, 1, 1, snapshot);
                File.WriteAllBytes(Path.Combine(directory, ".first.md.viem.swp"), DocumentRecovery.Encode(record));
                await using var editor = await TestEditor.Open(preferences, "", VIEM_FORMAT_PLAIN_TEXT);
                var opening = editor.Window.OpenArguments(openingRequest, launch);
                ContentDialog? dialog = null;
                Button? open = null;
                try {
                    Check(await SelfTestRunner.Until(() => {
                        dialog = VisualTreeHelper.GetOpenPopupsForXamlRoot(editor.Window.root.XamlRoot)
                            .Where(p => p.Child != null).SelectMany(p => FormattingToolbarTests.Descendants<ContentDialog>(p.Child))
                            .FirstOrDefault(d => Equals(d.Title, "Existing editing session"));
                        open = dialog == null ? null : FormattingToolbarTests.Descendants<Button>(dialog)
                            .FirstOrDefault(b => b.Name == "PrimaryButton" && b.IsLoaded);
                        return open != null;
                    }), "A recovery slot created after preparation still prompts before publication");
                    if (diff) Check(!editor.Window.HoldingDiffContent && editor.Window.root.Opacity == 1,
                        "A recovery prompt immediately reveals a launching diff window");
                    var choices = FormattingToolbarTests.Descendants<RadioButtons>(dialog!).Single();
                    choices.SelectedIndex = ((List<string>)choices.ItemsSource).IndexOf("Recover Unsaved Changes");
                    new ButtonAutomationPeer(open!).Invoke();
                    await opening.WaitAsync(TimeSpan.FromSeconds(10));
                    var document = editor.Pane.Document;
                    Check(pending.Handle == 0 && document.IsDirty && document.IsMarkdownDocument
                        && document.Source(document.State.document_revision).AsSpan().SequenceEqual(snapshot.source)
                        && editor.Window.HasSavedBaselineForTesting(document, File.ReadAllBytes(path)),
                        "Recovery supersedes the prepared disk core and keeps the disk bytes as the saved baseline");
                    if (diff) Check(editor.Pane.View!.Display == VIEM_VIEW_DISPLAY_DIFF && editor.Window.comparison != null,
                        "Recovered Markdown opens in the live Code pane of the comparison");
                } finally { dialog?.Hide(); }
            }
            using var blocking = new LaunchPreparation(new(["--diff"], directory, "test-pipe"), preferences);
            Check(!blocking.Arguments.Diff && blocking.FileForTesting == null && blocking.GitForTesting == null,
                "Blocking edits interpret a leading dash literally and connect before reading the file");
        } finally {
            App.Instance.Arguments.Clear();
            App.Instance.Arguments.AddRange(saved);
        }
    }
}
#endif
