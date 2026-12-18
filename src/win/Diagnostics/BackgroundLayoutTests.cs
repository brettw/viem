#if DEBUG
using System.Diagnostics;
using System.Numerics;
using System.Text;
using Microsoft.Graphics.Canvas;
using Microsoft.UI.Dispatching;
using Viem.Windows.Core;
using Viem.Windows.Interop;
using Viem.Windows.Rendering;
using static Viem.Windows.Interop.Native;

namespace Viem.Windows.Diagnostics;

internal static class BackgroundLayoutTests
{
    internal static async Task Idle(CoreView view)
    {
        var start = Stopwatch.StartNew();
        while (!view.BackgroundLayout.IsIdle && start.Elapsed < TimeSpan.FromSeconds(15)) await Task.Delay(10);
        if (view.BackgroundLayout.LastError != null) throw new InvalidOperationException(view.BackgroundLayout.LastError);
        if (!view.BackgroundLayout.IsIdle) throw new InvalidOperationException(
            $"Background layout did not become idle (started={view.BackgroundLayout.Started}, installed={view.BackgroundLayout.Installed}, "
            + $"discarded={view.BackgroundLayout.Discarded}, background characters={view.Provider.BackgroundShapedCharacters}, "
            + $"wait={view.BackgroundLayout.WaitMilliseconds:F0} ms, compute={view.BackgroundLayout.ComputeMilliseconds:F0} ms, "
            + $"install delay={view.BackgroundLayout.InstallDelayMilliseconds:F0} ms).");
    }

    internal static async Task Run(CanvasDevice device, DispatcherQueue dispatcher)
    {
        void Check(bool value, string message) {
            if (!value) throw new InvalidOperationException(message);
            FrontendSmokeTests.UiChecks.Add(message);
        }
        await TableWidthRefinement(device, dispatcher);
        await DisconnectedCompletion(device, dispatcher, throws: false);
        await DisconnectedCompletion(device, dispatcher, throws: true);
        int uiThread = Environment.CurrentManagedThreadId;
        byte[] source = Encoding.UTF8.GetBytes(string.Concat(Enumerable.Range(0, 3_000).Select(i =>
            $"Paragraph {i}: **office** and *words* مرحبا 👩‍💻 that wrap into multiple visual rows.\n\n")));
        using var doc = new CoreDocument(source, format: VIEM_FORMAT_MARKDOWN);
        using var view = new CoreView(doc, device, dispatcher, 600, 400);
        var original = view.Viewport;
        ulong caret = view.Presentation.cursor_utf8_offset;
        await Idle(view);
        Check(view.Provider.BackgroundShapedCharacters > 0 && view.Provider.BackgroundShapingThread != uiThread,
            "large Markdown pre-layout shapes on an independent worker");
        // Beyond the retention threshold, speculation covers a window of that
        // much text around the viewport, not the whole file.
        Check(view.Provider.BackgroundShapedCharacters < 150_000 && view.BackgroundLayout.Started <= 64,
            "background work stops after a bounded window, not the whole file");
        Check(view.Viewport.top == original.top && view.Presentation.cursor_utf8_offset == caret,
            "background cache installation preserves viewport and caret");
        int started = view.BackgroundLayout.Started;
        view.Command("l");
        await Task.Delay(100);
        Check(view.BackgroundLayout.Started == started, "caret-only movement does not schedule idle pre-layout");
        long before = view.Provider.ShapedCharacters;
        for (int page = 0; page < 3; page++) view.Key(VIEM_KEY_PAGE_DOWN);
        Check(view.Provider.ShapedCharacters == before, "three prepared Markdown pages need no foreground shaping");
        PreparedDrawingMatchesForeground(device, dispatcher, doc, view);
        // Changes race deliberately with queued or running chunks. Installation
        // must validate the new width, font generation and source revision.
        view.Resize(300, 240);
        view.Command("ggi");
        view.Text("Changed ");
        view.Key(VIEM_KEY_ESCAPE);
        view.Provider.InvalidateMetrics();
        view.Refresh();
        await Idle(view);
        view.Key(VIEM_KEY_PAGE_DOWN);
        Check(view.Layout().Info.viewport_width == 300 && doc.FormattedText().StartsWith("Changed "),
            "pre-layout rejects obsolete width, metrics and document revisions");
        Check(!doc.Source(doc.State.document_revision).AsSpan().SequenceEqual(source), "only the explicit edit changes source");
        view.Resize(310, 250);
        await Task.Delay(1);
        view.Dispose();
        await Idle(view);
        Check(view.Provider.LiveResourceCount == 0, "closing with queued or active pre-layout releases all native resources");

        InkSessions(device, dispatcher, Check);
        GlyphInkCache(device, dispatcher);

    }

    private static async Task DisconnectedCompletion(CanvasDevice device, DispatcherQueue dispatcher, bool throws)
    {
        byte[] source = Encoding.UTF8.GetBytes(string.Concat(Enumerable.Range(0, 2_000)
            .Select(i => $"Line {i}: background layout owns these shaped words.\n")));
        using var document = new CoreDocument(source, format: VIEM_FORMAT_PLAIN_TEXT);
        using var view = new CoreView(document, device, dispatcher, 400, 200);
        using var release = new ManualResetEventSlim();
        var computed = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        view.BackgroundLayout.DispatchCompletionForTesting = _ =>
        {
            computed.TrySetResult();
            if (!release.Wait(TimeSpan.FromSeconds(10))) throw new TimeoutException("Completion release was not signalled.");
            if (throws) throw new System.Runtime.InteropServices.COMException("Dispatcher disconnected.");
            return false;
        };
        view.BackgroundLayout.Enabled = true;
        view.BackgroundLayout.Update();
        try
        {
            if (!await SelfTestRunner.Until(() => computed.Task.IsCompleted, 10_000))
                throw new InvalidOperationException("Background layout never reached its completion dispatcher.");
            // The computed result retains native resources until the failed
            // dispatch is cleaned up, even though its original view is closed.
            view.Dispose();
        }
        finally { release.Set(); }
        if (!await SelfTestRunner.Until(() => view.BackgroundLayout.IsIdle && view.Provider.LiveResourceCount == 0, 10_000))
            throw new InvalidOperationException("Disconnected layout completion retained its work or native resources.");
        FrontendSmokeTests.UiChecks.Add(throws
            ? "a throwing disconnected dispatcher releases completed layout resources without an owner callback"
            : "a rejecting disconnected dispatcher releases completed layout resources without an owner callback");
    }

    private static async Task TableWidthRefinement(CanvasDevice device, DispatcherQueue dispatcher)
    {
        void Check(bool value, string message) {
            if (!value) throw new InvalidOperationException(message);
            FrontendSmokeTests.UiChecks.Add(message);
        }
        byte[] tableSource = Encoding.UTF8.GetBytes("| A | B |\n| --- | --- |\n" + string.Join("\n",
            Enumerable.Range(0, 350).Select(i => $"| row {i} | {(i == 349 ? new string('W', 120) : "small")} |")));
        using (var tableDoc = new CoreDocument(tableSource, format: VIEM_FORMAT_MARKDOWN))
        using (var tableView = new CoreView(tableDoc, device, dispatcher, 600, 400))
        {
            tableView.BackgroundLayout.Enabled = false;
            tableView.TableWidthRefinement.Enabled = true;
            tableView.TableWidthRefinement.Update();
            var tableCaret = tableView.Presentation.cursor_utf8_offset;
            var timer = Stopwatch.StartNew();
            while (tableView.TableWidthRefinement.Started == 0 && timer.Elapsed < TimeSpan.FromSeconds(5)) await Task.Delay(1);
            tableView.Scroll(0, 6);
            var tableTop = tableView.Viewport.top;
            timer.Restart();
            while (!tableView.TableWidthRefinement.IsIdle && timer.Elapsed < TimeSpan.FromSeconds(15)) await Task.Delay(10);
            Check(tableView.TableWidthRefinement.IsIdle && tableView.TableWidthRefinement.LastError == null && tableView.TableWidthRefinement.Installed > 0,
                "table width discovery resumes after a small scroll and completes on the idle worker");
            Check(tableView.Presentation.cursor_utf8_offset == tableCaret && tableView.Viewport.top == tableTop
                && tableDoc.Source(tableDoc.State.document_revision).AsSpan().SequenceEqual(tableSource),
                "table width refinement preserves source, caret and viewport");
            int tableStarted = tableView.TableWidthRefinement.Started;
            tableView.Refresh();
            await Task.Delay(50);
            Check(tableView.TableWidthRefinement.Started == tableStarted, "completed table discovery does not poll while idle");
            tableView.Resize(610, 410);
            tableView.Dispose();
            timer.Restart();
            while (!tableView.TableWidthRefinement.IsIdle && timer.Elapsed < TimeSpan.FromSeconds(15)) await Task.Delay(10);
            Check(tableView.TableWidthRefinement.IsIdle, "closing a table view cancels refinement without waiting on its worker");
        }
    }

    private static byte[] Pixels(CoreView rendered, CanvasDevice device, out int drawCalls, bool combine = true)
        {
            using var target = new CanvasRenderTarget(device, 600, 400, 96);
            var snapshot = rendered.Layout();
            float top = rendered.Viewport.top;
            using (var drawing = target.CreateDrawingSession())
            {
                drawing.Clear(Microsoft.UI.Colors.White);
                using var batch = rendered.Provider.BeginDrawing(drawing, combine);
                foreach (var row in snapshot.Rows)
                foreach (var cluster in snapshot.Clusters.Where(c => c.row_index == row.row_index))
                    batch.Draw(cluster.render_run, new Vector2(cluster.x, row.baseline - top), Microsoft.UI.Colors.Black);
                batch.Flush();
                drawCalls = batch.DrawCalls;
            }
            return target.GetPixelBytes();
        }

    private static void PreparedDrawingMatchesForeground(CanvasDevice device, DispatcherQueue dispatcher, CoreDocument doc, CoreView view)
    {
        int drawCalls;
        void Check(bool value, string message) {
            if (!value) throw new InvalidOperationException(message);
            FrontendSmokeTests.UiChecks.Add(message);
        }
        byte[] batched = Pixels(view, device, out drawCalls);
        int combinedCalls = drawCalls;
        Check(batched.AsSpan().SequenceEqual(Pixels(view, device, out drawCalls, false)), "combined glyph runs match individual styled, bidi and emoji drawing pixel for pixel");
        Check(combinedCalls * 2 < drawCalls, "glyph batching removes most per-cluster native drawing calls");
        using (var cold = new CoreView(doc, device, dispatcher, 600, 400))
        {
            cold.BackgroundLayout.Enabled = false;
            cold.Command("l");
            for (int page = 0; page < 3; page++) cold.Key(VIEM_KEY_PAGE_DOWN);
            Check(Pixels(view, device, out drawCalls).AsSpan().SequenceEqual(Pixels(cold, device, out drawCalls)), "worker-prepared styled, bidi and emoji glyphs match foreground pixels");
        }
    }

    private static unsafe void InkSessions(CanvasDevice device, DispatcherQueue dispatcher, Action<bool, string> check)
    {
        using var provider = new DirectWriteProvider(device, dispatcher);
        using var arena = new NativeArena();
        var table = provider.Table;
        var shape = (delegate* unmanaged[Cdecl]<void*, ViemShapeRequest*, ulong, ViemShapeResponse*, ulong, uint>)table.shape_batch;
        ViemShapeRequest* requests = stackalloc ViemShapeRequest[2];
        ViemShapeResponse* responses = stackalloc ViemShapeResponse[2];
        for (int i = 0; i < 2; i++) {
            var text = arena.Utf8(i == 0 ? "A" : "e\u0301");
            requests[i] = new() {
                text = text, text_end = text.length, scale = 1, purpose = VIEM_SHAPE_PURPOSE_METRICS_ONLY,
                default_style = new() { size = 16, weight = 400 }, metrics_generation = provider.Generation,
                measurement_environment_id = table.measurement_environment_id
            };
        }
        check(shape(table.context, requests, 2, responses, 2) == VIEM_STATUS_OK && provider.GlyphBoundsQueries >= 2
            && provider.InkSessionsForTesting == 1 && responses[0].cluster_count == 1 && responses[1].cluster_count == 1
            && responses[1].clusters[0].text_end == 3,
            "Two fragments share one ink session while a combining sequence keeps a single cluster");
        requests[1] = requests[0];
        check(shape(table.context, requests, 2, responses, 2) == VIEM_STATUS_OK && provider.GlyphBoundsHits >= 2
            && provider.InkSessionsForTesting == 1, "An all-cached batch needs no drawing session");
        provider.InvalidateMetrics();
        requests[0].metrics_generation = provider.Generation;
        check(shape(table.context, requests, 1, responses, 1) == VIEM_STATUS_OK && provider.InkSessionsForTesting == 2,
            "A new metrics generation opens a fresh ink session on the same target");
    }

    private static void GlyphInkCache(CanvasDevice device, DispatcherQueue dispatcher)
    {
        int drawCalls;
        void Check(bool value, string message) {
            if (!value) throw new InvalidOperationException(message);
            FrontendSmokeTests.UiChecks.Add(message);
        }
        // Distinct source lines share a small glyph alphabet. Scrolling must
        // shape new paragraphs without repeating the native ink query per line.
        using var repeated = new CoreDocument(Encoding.UTF8.GetBytes(string.Concat(
            Enumerable.Range(0, 3_000).Select(i => $"Line {i}: repeated letters abcdef ghijkl mnopqr stuvwx yz.\n"))));
        using var inkView = new CoreView(repeated, device, dispatcher, 600, 400);
        inkView.BackgroundLayout.Enabled = false;
        long queries = inkView.Provider.GlyphBoundsQueries, characters = inkView.Provider.ShapedCharacters;
        for (int page = 0; page < 12; page++) inkView.Key(VIEM_KEY_PAGE_DOWN);
        Check(inkView.Provider.GlyphBoundsQueries - queries < (inkView.Provider.ShapedCharacters - characters) / 10,
            "large-file paging reuses glyph ink bounds across distinct source lines");
        Check(inkView.Provider.CachedGlyphBounds is > 0 and <= 1024, "native glyph ink cache remains size bounded");
        var pixels = Pixels(inkView, device, out drawCalls);
        queries = inkView.Provider.GlyphBoundsQueries;
        inkView.Provider.InvalidateMetrics();
        inkView.Resize(600, 400);
        Check(inkView.Provider.GlyphBoundsQueries > queries && pixels.AsSpan().SequenceEqual(Pixels(inkView, device, out drawCalls)),
            "metrics invalidation recomputes native ink bounds and preserves rendering");
        queries = inkView.Provider.GlyphBoundsQueries;
        inkView.Provider.ResetDevice(device);
        inkView.Resize(600, 400);
        Check(inkView.Provider.GlyphBoundsQueries > queries, "device replacement invalidates native ink bounds");
        queries = inkView.Provider.GlyphBoundsQueries;
        inkView.Zoom(1.5f);
        Check(inkView.Provider.GlyphBoundsQueries > queries, "different glyph sizes cannot reuse old native ink bounds");
        inkView.Dispose();
        Check(inkView.Provider.CachedGlyphBounds == 0, "disposing a view releases its cached native font faces and ink bounds");
    }
}
#endif
