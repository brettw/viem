#if DEBUG
using System.ComponentModel;
using System.Runtime.InteropServices;
using Microsoft.Graphics.Canvas;
using Microsoft.UI.Dispatching;
using Viem.Windows.Core;
using Viem.Windows.Shell;
using static Viem.Windows.Interop.Native;

namespace Viem.Windows.Diagnostics;

internal static class FileLinkFixture
{
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
    private static extern bool CreateHardLinkW(string link, string existing, nint security);
    internal static void HardLink(string link, string existing)
    {
        if (!CreateHardLinkW(link, existing, 0)) throw new Win32Exception(Marshal.GetLastWin32Error());
    }
}

internal static class RecoveryCleanupTests
{
    internal static async Task Run(CanvasDevice device, DispatcherQueue dispatcher, string profile, Action<bool, string> check)
    {
        var fixture = new RecoveryFixture(device, dispatcher, profile, check);
        try
        {
            await fixture.BackupScheduling();
            await fixture.AutomaticBackupDeadline();
            await fixture.EditDuringBackup();
            await fixture.RecoverAfterDurableReplacement();
            await fixture.DiscardSelectedSnapshots();
            fixture.SparseSlots();
            fixture.PendingClaimOwnership();
            fixture.ProtectedOwners();
            fixture.ChangedSnapshot();
            fixture.ReplacedSnapshot();
            fixture.HeldSnapshot();
            fixture.HardlinkedSnapshot();
            await fixture.FailedReplacementRetries();
            await fixture.SupersededReplacement();
            await fixture.ClosedReplacement();
            await fixture.FailedRetirementDiagnostic();
        }
        finally {
            fixture.Cleanup();
        }
    }

    private sealed class RecoveryFixture
    {
        private readonly CanvasDevice device;
        private readonly DispatcherQueue dispatcher;
        private readonly string profile;
        private readonly Action<bool, string> check;
        private readonly string directory;
        private readonly RecoverySnapshot snapshot = new("# recovered\r\n"u8.ToArray(), "code", 1, 1, 1, 1);

        internal RecoveryFixture(CanvasDevice device, DispatcherQueue dispatcher, string profile, Action<bool, string> check)
        {
            this.device = device;
            this.dispatcher = dispatcher;
            this.profile = profile;
            this.check = check;
            directory = Path.Combine(profile, "files", "recovery-cleanup-" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(directory);
        }

        internal void Cleanup() => Directory.Delete(directory, recursive: true);

        private string NewPath(string name)
        {
            string path = Path.Combine(directory, name + ".md");
            File.WriteAllBytes(path, "# disk\r\n"u8.ToArray());
            return path;
        }
        private RecoveryRecord StaleRecord(string path) => new(1, Guid.NewGuid(), int.MaxValue, Environment.MachineName, path, 1, 1, snapshot);
        private string WriteRecord(string path, RecoveryRecord record, string suffix = "")
        {
            string slot = Path.Combine(directory, "." + Path.GetFileName(path) + ".viem" + suffix + ".swp");
            File.WriteAllBytes(slot, DocumentRecovery.Encode(record));
            return slot;
        }
        private static bool Rejects(RecoveryCandidate candidate)
        {
            try {
                DocumentRecovery.DeleteCandidate(candidate);
                return false;
            }
            catch (IOException) {
                return true;
            }
        }

        internal async Task BackupScheduling()
        {
            string path = NewPath("backup-scheduling");
            using var doc = new CoreDocument(File.ReadAllBytes(path), path);
            using var view = new CoreView(doc, device, dispatcher, 500, 200);
            Exception? failure = null;
            using var recovery = DocumentRecovery.Claim(doc, path, profile, dispatcher, error => failure = error);
            check(!recovery.BackupScheduledForTesting, "unchanged recovery documents have no timer");
            view.Command("i"); view.Text("changed ");
            check(recovery.BackupScheduledForTesting, "a source revision arms a recovery deadline");
            int scheduled = recovery.BackupScheduleCountForTesting;
            doc.NotifyChanged();
            check(recovery.BackupScheduleCountForTesting == scheduled,
                "presentation notifications do not reset the recovery deadline");
            recovery.FlushAfterPauseForTesting();
            check(await recovery.Pending && !recovery.BackupScheduledForTesting && failure == null,
                "one recovery snapshot leaves no recurring backup timer");
            check(DocumentRecovery.Read(recovery.Slot)!.snapshot!.source.AsSpan().SequenceEqual(doc.Source(doc.State.document_revision)),
                "the recovery deadline writes the latest exact source bytes");
            view.Text("another ");
            check(recovery.BackupScheduledForTesting, "a later edit restarts the recovery deadline");
            recovery.Dispose();
            check(!recovery.BackupScheduledForTesting, "closing recovery cancels its pending deadline");
        }

        internal async Task AutomaticBackupDeadline()
        {
            string path = NewPath("automatic-backup-deadline");
            byte[] disk = File.ReadAllBytes(path);
            using var doc = new CoreDocument(disk, path);
            using var view = new CoreView(doc, device, dispatcher, 500, 200);
            Exception? failure = null;
            using var recovery = DocumentRecovery.Claim(doc, path, profile, dispatcher, error => failure = error);
            view.Command("i"); view.Text("automatic ");
            check(await SelfTestRunner.Until(() => !recovery.BackupScheduledForTesting && recovery.Pending.IsCompleted, 10_000)
                && await recovery.Pending && failure == null,
                "the real recovery deadline publishes without an explicit flush or further input");
            var saved = DocumentRecovery.Read(recovery.Slot);
            check(saved?.snapshot != null && saved.snapshot.source.AsSpan().SequenceEqual(doc.Source(doc.State.document_revision))
                && File.ReadAllBytes(path).AsSpan().SequenceEqual(disk),
                "automatic recovery preserves current source in its slot without changing the original file");
            var write = recovery.Pending;
            await Task.Delay(200);
            check(ReferenceEquals(write, recovery.Pending) && !recovery.BackupScheduledForTesting,
                "a completed automatic recovery leaves no recurring timer or write");
        }

        internal async Task EditDuringBackup()
        {
            string path = NewPath("edit-during-backup");
            using var doc = new CoreDocument(File.ReadAllBytes(path), path);
            using var view = new CoreView(doc, device, dispatcher, 500, 200);
            using var recovery = DocumentRecovery.Claim(doc, path, profile, dispatcher, _ => { });
            var entered = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            using var release = new ManualResetEventSlim();
            recovery.BeforeWriteForTesting = () => { entered.TrySetResult(); release.Wait(TimeSpan.FromSeconds(10)); };
            view.Command("i"); view.Text("first ");
            recovery.FlushAfterPauseForTesting();
            var prior = recovery.Pending;
            try
            {
                await entered.Task.WaitAsync(TimeSpan.FromSeconds(10));
                view.Text("second ");
                check(recovery.BackupScheduledForTesting, "an edit during a backup retains a new deadline");
            }
            finally { release.Set(); await prior.WaitAsync(TimeSpan.FromSeconds(10)); }
            check(!await prior, "a superseded backup cannot publish stale bytes");
            recovery.BeforeWriteForTesting = null;
            recovery.FlushAfterPauseForTesting();
            check(await recovery.Pending && !recovery.BackupScheduledForTesting
                && DocumentRecovery.Read(recovery.Slot)!.snapshot!.source.AsSpan().SequenceEqual(doc.Source(doc.State.document_revision)),
                "the new recovery deadline publishes after an older active backup is discarded");
        }


        internal async Task RecoverAfterDurableReplacement()
        {
            string recoveredPath = NewPath("recover");
            string recoveredSlot = WriteRecord(recoveredPath, StaleRecord(recoveredPath));
            string unselectedSlot = WriteRecord(recoveredPath, StaleRecord(recoveredPath), ".1");
            var recoveredCandidate = DocumentRecovery.Candidates(recoveredPath, profile).Single(c => c.Path == recoveredSlot);
            check(recoveredCandidate.CanDelete, "a local exited Viem owner permits recovery retirement");
            using (var doc = new CoreDocument(snapshot.source, recoveredPath, snapshot.Format, snapshot.encoding, snapshot.fileFormat))
            using (var replacement = DocumentRecovery.Claim(doc, recoveredPath, profile, dispatcher, _ => { }))
            {
                doc.MarkRecovered();
                replacement.RetireAfterNextWrite([recoveredCandidate]);
                check(File.Exists(recoveredSlot), "recover keeps the previous snapshot until a replacement is committed");
                replacement.Write(RecoverySnapshot.Capture(doc));
                check(await replacement.Pending && !File.Exists(recoveredSlot) && File.Exists(unselectedSlot),
                    "recover retires only the selected stale snapshot after durable replacement");
                check(doc.IsDirty && DocumentRecovery.Read(replacement.Slot)!.snapshot!.source.AsSpan().SequenceEqual(snapshot.source)
                    && File.ReadAllBytes(recoveredPath).AsSpan().SequenceEqual("# disk\r\n"u8),
                    "recovery handoff retains recovered bytes and unsaved state without writing the source");
            }
        }

        internal async Task DiscardSelectedSnapshots()
        {
            string editPath = NewPath("edit");
            WriteRecord(editPath, StaleRecord(editPath));
            WriteRecord(editPath, StaleRecord(editPath) with { snapshot = null }, ".1");
            var editCandidates = DocumentRecovery.Candidates(editPath, profile);
            using (var doc = new CoreDocument(File.ReadAllBytes(editPath), editPath))
            using (var replacement = DocumentRecovery.Claim(doc, editPath, profile, dispatcher, _ => { }))
            {
                replacement.RetireAfterNextWrite(editCandidates);
                replacement.Write(RecoverySnapshot.Capture(doc));
                check(await replacement.Pending && editCandidates.All(c => !File.Exists(c.Path)) && !doc.IsDirty,
                    "edit and delete recovery file discards every selected stale snapshot and keeps the disk document clean");
            }
        }

        internal void SparseSlots()
        {
            string path = NewPath("sparse [1].viem");
            string local = WriteRecord(path, StaleRecord(path), ".99");
            File.SetAttributes(local, FileAttributes.Hidden);
            WriteRecord(path, StaleRecord(path), ".100");
            string recovery = Directory.CreateDirectory(Path.Combine(directory, "Recovery")).FullName;
            string hash = Convert.ToHexString(System.Security.Cryptography.SHA256.HashData(
                System.Text.Encoding.UTF8.GetBytes(Path.GetFullPath(path).ToUpperInvariant()))).ToLowerInvariant();
            string fallback = Path.Combine(recovery, hash + ".99.swp");
            File.WriteAllBytes(fallback, DocumentRecovery.Encode(StaleRecord(path)));
            string foreign = Path.Combine(directory, "." + Path.GetFileName(path) + ".swp");
            File.WriteAllBytes(foreign, DocumentRecovery.Encode(StaleRecord(path)));
            var found = DocumentRecovery.Candidates(path, directory);
            check(found.Select(c => c.Path).SequenceEqual(new[] { local, fallback, foreign })
                && found[0].Snapshot != null && found[1].Snapshot != null && found[2].Record == null,
                "Recovery finds hidden and sparse local and profile slots in order and leaves foreign swaps opaque");
            File.Delete(local);
            check(DocumentRecovery.Candidates(path, directory).Select(c => c.Path).SequenceEqual(new[] { fallback, foreign }),
                "A matching name outside the slot limit does not hide a profile backup");
        }

        internal void PendingClaimOwnership()
        {
            string path = NewPath("pending");
            string stale = WriteRecord(path, StaleRecord(path));
            using (new DocumentRecovery.PendingClaim(path, profile)) { }
            check(DocumentRecovery.Candidates(path, profile).Single().Path == stale,
                "Configuration failure releases the unadopted launch slot and retains the existing backup");
            string changedPath = NewPath("pending-edited");
            string changed;
            using (var abandoned = new DocumentRecovery.PendingClaim(changedPath, profile)) {
                changed = abandoned.SlotForTesting;
                File.WriteAllText(changed, "different owner");
            }
            check(File.ReadAllText(changed) == "different owner",
                "Abandoning a launch claim retains a slot whose contents changed before cleanup");
            string replaced;
            using (var abandoned = new DocumentRecovery.PendingClaim(NewPath("pending-replaced"), profile)) {
                replaced = abandoned.SlotForTesting;
                File.Move(replaced, replaced + ".previous");
                File.Copy(replaced + ".previous", replaced);
            }
            check(File.Exists(replaced) && File.Exists(replaced + ".previous"),
                "Abandoning a launch claim retains an identical-byte replacement with a different file identity");
            using var doc = new CoreDocument(File.ReadAllBytes(path), path);
            using var claim = new DocumentRecovery.PendingClaim(path, profile);
            using var owner = claim.Attach(doc, dispatcher, _ => { });
            claim.Dispose();
            check(DocumentRecovery.Candidates(path, profile).Select(c => c.Path).SequenceEqual(new[] { stale, owner.Slot })
                && DocumentRecovery.Read(owner.Slot)?.targetPath == path,
                "A completed launch claim hands exactly one durable slot to the document");
        }

        internal void ProtectedOwners()
        {
            string protectedPath = NewPath("protected");
            string liveSlot = WriteRecord(protectedPath, StaleRecord(protectedPath) with { processID = Environment.ProcessId });
            string remoteSlot = WriteRecord(protectedPath, StaleRecord(protectedPath) with { host = "different-host-" + Guid.NewGuid() }, ".1");
            string foreignSlot = Path.Combine(directory, "." + Path.GetFileName(protectedPath) + ".swp");
            File.WriteAllText(foreignSlot, "foreign Vim swap");
            var protectedCandidates = DocumentRecovery.Candidates(protectedPath, profile);
            check(protectedCandidates.Length == 3 && protectedCandidates.All(c => !c.CanDelete && Rejects(c))
                && File.Exists(liveSlot) && File.Exists(remoteSlot) && File.Exists(foreignSlot),
                "live sessions, unknown hosts and foreign swap files cannot be deleted");
            check(protectedCandidates.Single(c => c.Path == liveSlot).Snapshot != null,
                "a live Viem snapshot remains recoverable without authorizing its deletion");
        }

        internal void ChangedSnapshot()
        {
            string changedPath = NewPath("changed");
            var changedRecord = StaleRecord(changedPath);
            string changedSlot = WriteRecord(changedPath, changedRecord);
            var changedCandidate = DocumentRecovery.Candidates(changedPath, profile).Single();
            File.WriteAllBytes(changedSlot, DocumentRecovery.Encode(changedRecord with { updated = 2 }));
            check(Rejects(changedCandidate) && File.Exists(changedSlot), "changing a recovery file in place prevents stale deletion");
        }

        internal void ReplacedSnapshot()
        {
            string replacedPath = NewPath("replaced");
            string replacedSlot = WriteRecord(replacedPath, StaleRecord(replacedPath));
            var replacedCandidate = DocumentRecovery.Candidates(replacedPath, profile).Single();
            byte[] replacedContents = File.ReadAllBytes(replacedSlot);
            File.Move(replacedSlot, replacedSlot + ".previous");
            File.WriteAllBytes(replacedSlot, replacedContents);
            check(Rejects(replacedCandidate) && File.Exists(replacedSlot) && File.Exists(replacedSlot + ".previous"),
                "an identical-byte replacement recovery file has a different identity and is retained");
        }

        internal void HeldSnapshot()
        {
            string blockedPath = NewPath("blocked");
            string blockedSlot = WriteRecord(blockedPath, StaleRecord(blockedPath));
            var blockedCandidate = DocumentRecovery.Candidates(blockedPath, profile).Single();
            using (var held = new FileStream(blockedSlot, FileMode.Open, FileAccess.Read, FileShare.Read))
                check(Rejects(blockedCandidate) && File.Exists(blockedSlot), "a recovery file held open by another reader is retained");
        }

        internal void HardlinkedSnapshot()
        {
            string linkedPath = NewPath("linked");
            string linkedSlot = WriteRecord(linkedPath, StaleRecord(linkedPath));
            var beforeLink = DocumentRecovery.Candidates(linkedPath, profile).Single();
            string otherLink = linkedSlot + ".other";
            FileLinkFixture.HardLink(otherLink, linkedSlot);
            var linkedCandidate = DocumentRecovery.Candidates(linkedPath, profile).Single();
            check(linkedCandidate.Snapshot != null && !linkedCandidate.CanDelete && Rejects(linkedCandidate)
                && Rejects(beforeLink) && File.Exists(linkedSlot) && File.Exists(otherLink),
                "hardlinked snapshots remain recoverable, while existing and newly linked candidates cannot be deleted");
        }

        internal async Task FailedReplacementRetries()
        {
            string failedPath = NewPath("failed-write");
            string failedSlot = WriteRecord(failedPath, StaleRecord(failedPath));
            var failedCandidate = DocumentRecovery.Candidates(failedPath, profile).Single();
            using (var doc = new CoreDocument(snapshot.source, failedPath, snapshot.Format))
            using (var replacement = DocumentRecovery.Claim(doc, failedPath, profile, dispatcher, _ => { }))
            {
                byte[] ownership = File.ReadAllBytes(replacement.Slot);
                replacement.RetireAfterNextWrite([failedCandidate]);
                File.WriteAllText(replacement.Slot, "changed ownership");
                replacement.Write(RecoverySnapshot.Capture(doc));
                check(!await replacement.Pending && File.Exists(failedSlot), "failed replacement writes retain the original recovery file");
                var diagnosticPublished = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
                dispatcher.TryEnqueue(() => diagnosticPublished.SetResult());
                await diagnosticPublished.Task.WaitAsync(TimeSpan.FromSeconds(10));
                check(doc.ConfigurationDiagnostics.Contains("previous recovery file was retained"),
                    "failed recovery handoffs retain a document diagnostic before its pane becomes active");
                File.WriteAllBytes(replacement.Slot, ownership);
                replacement.Write(RecoverySnapshot.Capture(doc));
                check(await replacement.Pending && !File.Exists(failedSlot), "pending cleanup survives a failed replacement and follows a later durable write");
            }
        }

        internal async Task SupersededReplacement()
        {
            string supersededPath = NewPath("superseded");
            string supersededSlot = WriteRecord(supersededPath, StaleRecord(supersededPath));
            var supersededCandidate = DocumentRecovery.Candidates(supersededPath, profile).Single();
            using (var doc = new CoreDocument(snapshot.source, supersededPath, snapshot.Format))
            using (var view = new CoreView(doc, device, dispatcher, 500, 200))
            using (var replacement = DocumentRecovery.Claim(doc, supersededPath, profile, dispatcher, _ => { }))
            using (var release = new ManualResetEventSlim())
            {
                var entered = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
                replacement.RetireAfterNextWrite([supersededCandidate]);
                replacement.BeforeWriteForTesting = () => {
                    entered.SetResult();
                    if (!release.Wait(TimeSpan.FromSeconds(10))) throw new TimeoutException();
                };
                replacement.Write(RecoverySnapshot.Capture(doc));
                try
                {
                    await entered.Task.WaitAsync(TimeSpan.FromSeconds(10));
                    view.Command("i");
                    view.Text("new ");
                    view.Key(VIEM_KEY_ESCAPE);
                }
                finally {
                    release.Set();
                }
                check(!await replacement.Pending && File.Exists(supersededSlot), "superseding an in-flight snapshot retains the previous recovery file");
                replacement.BeforeWriteForTesting = null;
                replacement.Write(RecoverySnapshot.Capture(doc));
                check(await replacement.Pending && !File.Exists(supersededSlot), "the next current snapshot completes a superseded recovery handoff");
            }
        }

        internal async Task ClosedReplacement()
        {
            string closedPath = NewPath("closed");
            string closedSlot = WriteRecord(closedPath, StaleRecord(closedPath));
            var closedCandidate = DocumentRecovery.Candidates(closedPath, profile).Single();
            using (var doc = new CoreDocument(snapshot.source, closedPath, snapshot.Format))
            using (var replacement = DocumentRecovery.Claim(doc, closedPath, profile, dispatcher, _ => { }))
            using (var release = new ManualResetEventSlim())
            {
                var entered = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
                replacement.RetireAfterNextWrite([closedCandidate]);
                replacement.BeforeWriteForTesting = () => {
                    entered.SetResult();
                    if (!release.Wait(TimeSpan.FromSeconds(10))) throw new TimeoutException();
                };
                replacement.Write(RecoverySnapshot.Capture(doc));
                try {
                    await entered.Task.WaitAsync(TimeSpan.FromSeconds(10));
                    replacement.Dispose();
                }
                finally {
                    release.Set();
                }
                check(!await replacement.Pending && File.Exists(closedSlot), "closing before the replacement commits preserves the old recovery file");
            }
        }

        internal async Task FailedRetirementDiagnostic()
        {
            string warningPath = NewPath("warning");
            var warningRecord = StaleRecord(warningPath);
            string warningSlot = WriteRecord(warningPath, warningRecord);
            var warningCandidate = DocumentRecovery.Candidates(warningPath, profile).Single();
            using (var doc = new CoreDocument(snapshot.source, warningPath, snapshot.Format))
            using (var replacement = DocumentRecovery.Claim(doc, warningPath, profile, dispatcher, _ => { }))
            {
                replacement.RetireAfterNextWrite([warningCandidate]);
                File.WriteAllBytes(warningSlot, DocumentRecovery.Encode(warningRecord with { updated = 2 }));
                replacement.Write(RecoverySnapshot.Capture(doc));
                check(await replacement.Pending && File.Exists(warningSlot) && replacement.RetirementWarning != null,
                    "cleanup failure preserves both snapshots and records a diagnostic without failing the new backup");
                string? warning = replacement.RetirementWarning;
                File.WriteAllBytes(warningSlot, DocumentRecovery.Encode(warningRecord));
                replacement.Write(RecoverySnapshot.Capture(doc));
                check(await replacement.Pending && File.Exists(warningSlot) && replacement.RetirementWarning == warning,
                    "later backups neither retry a failed retirement nor erase its diagnostic");
            }
        }

    }
}
#endif
