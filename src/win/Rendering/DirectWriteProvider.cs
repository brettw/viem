using System.Globalization;
using System.Collections.Concurrent;
using System.Numerics;
using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Graphics.Canvas;
using Microsoft.Graphics.Canvas.Text;
using Microsoft.Graphics.Canvas.Brushes;
using Microsoft.UI.Dispatching;
using Viem.Windows.Interop;
using Viem.Windows.Shell;
using Windows.UI;
using Windows.UI.Text;
using static Viem.Windows.Interop.Native;
using static Viem.Windows.Interop.Abi;

namespace Viem.Windows.Rendering;

/// <summary>
/// DirectWrite shapes bounded, contextual fragments. Rust owns wrapping, positions,
/// cache invalidation and hit testing. Only immutable glyph resources stay here.
/// Each core fragment lease pins its resources independently of response storage.
/// </summary>
internal sealed unsafe partial class DirectWriteProvider : IDisposable
{
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate ulong GenerationCallback(nint context);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate uint ShapeCallback(nint context, ViemShapeRequest* requests, ulong count, ViemShapeResponse* responses, ulong capacity);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate nint RetainCallback(nint context, ViemRenderRunHandle* handles, ulong count);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate void ReleaseCallback(nint lease);
    private static long nextOwner;
    private readonly SharedResources shared;
    private ulong owner => shared.Owner;
    private readonly ulong? frozenGeneration;
    private bool IsWorker => frozenGeneration.HasValue;
    private CanvasDevice device;
    private CanvasRenderTarget measurement;
    private readonly DispatcherQueue dispatcher;
    private readonly GenerationCallback generationCallback;
    private readonly ShapeCallback shapeCallback;
    private readonly RetainCallback retainCallback;
    // A lease may be released after its provider has been detached.
    private static readonly ReleaseCallback releaseCallback = Release;
    private ConcurrentDictionary<ulong, Resource> resources => shared.Resources;
    private readonly List<ulong> responseResources = [];
    private NativeArena arena = new();
    private readonly Dictionary<GlyphInkKey, global::Windows.Foundation.Rect> inkBounds = new();
    private readonly Dictionary<nint, GlyphFontMetadata> fontMetadata = new();
    // Font classification follows the same resolved default style as shaping,
    // independent of syntax runs or fallback faces in the requested text.
    private readonly Dictionary<MarkerFont, (bool IsMonospaced, float CapHeight)> defaultFontTraits = new();
    private ulong inkGeneration;
    internal int CachedGlyphBounds => inkBounds.Count;
    public ulong Generation => frozenGeneration ?? (ulong)Volatile.Read(ref shared.Generation);
    public long ShapedCharacters { get; private set; }
    public long BackgroundShapedCharacters => Interlocked.Read(ref shared.BackgroundCharacters);
    public int BackgroundShapingThread => Volatile.Read(ref shared.BackgroundThread);
    public long FontMetadataReads { get; private set; }
    public long GlyphBoundsQueries { get; private set; }
    public long GlyphBoundsHits { get; private set; }
    public string? LastError { get; private set; }
    public int LiveResourceCount => resources.Count;
#if DEBUG
    internal int FailShapingBatchesForTest;
    internal int InkSessionsForTesting { get; private set; }
    internal Dictionary<string, float>[] RenderedFontAxes(ulong handle) => resources.TryGetValue(handle, out var resource)
        ? resource.Parts.Select(p => FontVariations.NativeAxes(p.Font)).ToArray() : [];
    private static readonly bool verifyGlyphOrigins = Diagnostics.FrontendSmokeTests.ReportPath != null
        && Environment.GetEnvironmentVariable("VIEM_PERF_DOCUMENT") == null;
    internal string[] RenderedFontNames(ulong handle) => resources.TryGetValue(handle, out var resource)
        // Inspect the actual font table: DirectWrite can synthesize identical
        // informational names for different variable designs.
        ? resource.Parts.Select(p => FontVariations.Name(FontVariations.Table(p.Font, "name"), 6,
            p.Font.GetInformationalStrings(CanvasFontInformation.PostscriptName).Values.FirstOrDefault() ?? "")).Distinct().ToArray() : [];
#endif

    public DirectWriteProvider(CanvasDevice device, DispatcherQueue dispatcher) : this(device, dispatcher, new(), null) { }
    private DirectWriteProvider(CanvasDevice device, DispatcherQueue dispatcher, SharedResources shared, ulong? generation)
    {
        this.shared = shared; frozenGeneration = generation;
        this.device = device;
        measurement = new CanvasRenderTarget(device, 1, 1, 96);
        this.dispatcher = dispatcher;
        generationCallback = _ => Generation;
        shapeCallback = ShapeBatch;
        retainCallback = Retain;
    }
    // Capture on the UI thread, construct on the worker. Each shaper owns its
    // response arena and measuring surface; only leased immutable glyph data
    // is shared. Win2D objects are agile and synchronize their native access.
    public Func<DirectWriteProvider> CaptureWorkerFactory()
    {
        var capturedDevice = device;
        ulong generation = Generation;
        return () => new(capturedDevice, dispatcher, shared, generation);
    }
    public ViemTextMeasurementProvider Table => new()
    {
        abi_version = VIEM_TEXT_MEASUREMENT_PROVIDER_ABI_VERSION,
        measurement_environment_id = owner, threading = VIEM_PROVIDER_THREADING_ANY_WORKER,
        has_render_run_policy = 1, render_run_owner = owner,
        render_run_threading = VIEM_RENDER_THREADING_ANY,
        metrics_generation = Marshal.GetFunctionPointerForDelegate(generationCallback),
        shape_batch = Marshal.GetFunctionPointerForDelegate(shapeCallback),
        retain_render_runs = Marshal.GetFunctionPointerForDelegate(retainCallback),
        release_render_runs = Marshal.GetFunctionPointerForDelegate(releaseCallback)
    };

    public void InvalidateMetrics() => Interlocked.Increment(ref shared.Generation);
    public void ResetDevice(CanvasDevice replacement)
    {
        var next = new CanvasRenderTarget(replacement, 1, 1, 96);
        var previous = measurement;
        measurement = next; device = replacement; InvalidateMetrics();
        previous.Dispose();
    }
    public bool IsInlineImage(ViemRenderRunHandle handle) => ImageDestination(handle) != null;
    public string? ImageDestination(ViemRenderRunHandle handle) => handle.owner == owner && handle.metrics_generation == Generation
        && resources.TryGetValue(handle.identifier, out var resource) ? resource.ImageDestination : null;
    /// The intrinsic size layout used for an image's render resource. Drawing
    /// shows a bitmap only while it still has these dimensions.
    public (uint Width, uint Height)? ImageLayoutSize(ViemRenderRunHandle handle) => handle.owner == owner
        && handle.metrics_generation == Generation && resources.TryGetValue(handle.identifier, out var resource)
        && resource.ImageDestination != null ? (resource.ImageWidth, resource.ImageHeight) : null;

    // Image knowledge is small document presentation state shared by this
    // view's shapers, separate from any bitmap. Bitmap eviction never forgets
    // dimensions layout has accepted.
    private const int MaximumImageMetadataEntries = 65536;
    private const long MaximumImageMetadataBytes = 32 * 1024 * 1024;
    public int ImageDimensionProbes => Volatile.Read(ref shared.ImageProbes);
    /// Resolve relative image locations against this document. A new base
    /// forgets all knowledge, so layout that used it is reshaped.
    public void SetImageDocumentPath(string? path)
    {
        lock (shared.ImageLock)
        {
            if (string.Equals(shared.ImageDocumentPath, path, StringComparison.OrdinalIgnoreCase)) return;
            shared.ImageDocumentPath = path; shared.Images.Clear(); shared.ImageMetadataBytes = 0;
        }
        InvalidateMetrics();
    }
    public void ClearImageDimensions()
    {
        lock (shared.ImageLock)
        {
            if (shared.Images.Count == 0) return;
            shared.Images.Clear(); shared.ImageMetadataBytes = 0;
        }
        InvalidateMetrics();
    }
    public InlineImageState? ImageState(string destination)
    {
        lock (shared.ImageLock) return shared.Images.TryGetValue(destination, out var image) ? image.State : null;
    }
    public (uint Width, uint Height)? ImageDimensions(string destination)
    {
        lock (shared.ImageLock) return shared.Images.TryGetValue(destination, out var image) && image.Exact
            ? (image.Width, image.Height) : null;
    }
    /// Remember a location within the metadata budget. A full budget stops
    /// admission rather than evicting dimensions already used by extents.
    public bool AdmitImage(string destination)
    {
        lock (shared.ImageLock) return Remember(destination) != null;
    }
    private InlineImageKnowledge? Remember(string destination)
    {
        if (shared.Images.TryGetValue(destination, out var known)) return known;
        long bytes = (long)destination.Length * sizeof(char) + 128;
        if (shared.Images.Count >= MaximumImageMetadataEntries || shared.ImageMetadataBytes + bytes > MaximumImageMetadataBytes) return null;
        var image = new InlineImageKnowledge(); shared.Images[destination] = image; shared.ImageMetadataBytes += bytes;
        return image;
    }
    /// Record new knowledge. Returns whether layout geometry changed: only
    /// when layout used the previous dimensions; otherwise a repaint suffices.
    public bool RecordImage(string destination, uint width, uint height, InlineImageState state)
    {
        lock (shared.ImageLock) return Record(destination, width, height, state);
    }
    private bool Record(string destination, uint width, uint height, InlineImageState state)
    {
        if (Remember(destination) is not { } image) return false;
        var next = new InlineImageKnowledge { Width = width, Height = height, State = state };
        bool changed = image.LayoutKey != next.LayoutKey;
        bool geometryChanged = image.Served && changed;
        image.Width = width; image.Height = height; image.State = state;
        if (changed) image.Served = false;
        return geometryChanged;
    }
    /// Dimensions for layout. A background worker reads unknown local
    /// dimensions synchronously from the file header so its geometry is final;
    /// the UI thread never touches the filesystem and uses a placeholder.
    private InlineImageKnowledge ImageForLayout(string destination)
    {
        string? path = null;
        lock (shared.ImageLock)
        {
            var known = shared.Images.GetValueOrDefault(destination);
            if (IsWorker && known is null or { State: InlineImageState.Pending })
                path = ImageLocation.LocalPreviewPath(destination, shared.ImageDocumentPath);
            if (path == null || Remember(destination) == null) return Serve(destination);
            Interlocked.Increment(ref shared.ImageProbes);
        }
        var probed = LocalImagePreview.ProbeDimensions(path);
        lock (shared.ImageLock)
        {
            if (shared.Images.GetValueOrDefault(destination) is { State: InlineImageState.Pending })
                Record(destination, probed.Width, probed.Height, probed.Status switch {
                    LocalImagePreviewStatus.Ready => InlineImageState.Measured,
                    LocalImagePreviewStatus.Limited => InlineImageState.Limited,
                    _ => InlineImageState.Broken });
            return Serve(destination);
        }
    }
    /// Layout's dimensions for a location, remembered as used so that later
    /// knowledge with other dimensions is reported as a geometry change. With
    /// a full budget the placeholder stays untracked, and so does its decode.
    private InlineImageKnowledge Serve(string destination)
    {
        if (Remember(destination) is not { } image) return new InlineImageKnowledge();
        image.Served = true;
        return image.Copy();
    }
    public bool IsColorGlyph(ViemRenderRunHandle handle) => resources.TryGetValue(handle.identifier, out var resource) && resource.ColorGlyph;
    public void Draw(CanvasDrawingSession drawing, ViemRenderRunHandle handle, Vector2 baseline, Color color)
    {
        using var batch = BeginDrawing(drawing);
        batch.Draw(handle, baseline, color);
    }

    public GlyphDrawingBatch BeginDrawing(CanvasDrawingSession drawing, bool combine = true) => new(this, drawing, combine);

    // Reflow changes glyph positions, so text commands must be recorded again.
    // Share immutable brushes across that recording instead of creating and
    // releasing a native COM brush for every individual shaped cluster.
    public sealed class GlyphDrawingBatch(DirectWriteProvider provider, CanvasDrawingSession drawing, bool combine) : IDisposable
    {
        private readonly Dictionary<Color, CanvasSolidColorBrush> brushes = [];
        private readonly List<CanvasGlyph> glyphs = [];
        private GlyphFontMetadata? font;
        private float size, advance;
        private Vector2 origin;
        private CanvasSolidColorBrush? runBrush;
        public int DrawCalls { get; private set; }
        public void Draw(ViemRenderRunHandle handle, Vector2 baseline, Color color)
        {
            if (!brushes.TryGetValue(color, out var brush)) brushes[color] = brush = new(drawing, color);
            if (handle.owner != provider.owner || handle.metrics_generation != provider.Generation
                || !provider.resources.TryGetValue(handle.identifier, out var resource) || resource.ImageDestination != null) return;
            if (!combine || resource.ColorGlyph)
            {
                Flush(); provider.Draw(drawing, handle, baseline, color, brush); DrawCalls++;
                return;
            }
            foreach (var part in resource.Parts)
            {
                Vector2 position = baseline + part.Offset;
                // Keep RTL and exceptional positioning on the original path.
                // Ordinary adjacent LTR clusters share one native glyph call.
                if (part.BidiLevel != 0)
                {
                    Flush(); drawing.DrawGlyphRun(position, part.Font, part.Size, part.Glyphs, false, part.BidiLevel, brush); DrawCalls++;
                    continue;
                }
                if (font != part.Metadata || size != part.Size || runBrush != brush
                    || position.Y != origin.Y || Math.Abs(position.X - (origin.X + advance)) > .01f || glyphs.Count >= 1024)
                    Flush();
                if (glyphs.Count == 0) { font = part.Metadata; size = part.Size; origin = position; runBrush = brush; }
                float correction = position.X - (origin.X + advance);
                foreach (var source in part.Glyphs)
                {
                    var glyph = source;
                    glyph.AdvanceOffset += correction;
                    glyphs.Add(glyph); advance += glyph.Advance;
                }
            }
        }
        public void Flush()
        {
            if (glyphs.Count == 0) return;
            drawing.DrawGlyphRun(origin, font!.Font, size, glyphs.ToArray(), false, 0, runBrush); DrawCalls++;
            glyphs.Clear(); advance = 0; font = null;
        }
        public void Dispose() { try { Flush(); } finally { foreach (var brush in brushes.Values) brush.Dispose(); } }
    }

    private void Draw(CanvasDrawingSession drawing, ViemRenderRunHandle handle, Vector2 baseline, Color color, CanvasSolidColorBrush brush)
    {
        if (handle.owner != owner || handle.metrics_generation != Generation || !resources.TryGetValue(handle.identifier, out var resource) || resource.ImageDestination != null) return;
        if (resource.ColorGlyph)
        {
            // DrawTextLayout performs DirectWrite's color-font translation.
            // Restrict this exceptional pass to the leased color cluster.
            var bounds = resource.Bounds;
            using var clip = drawing.CreateLayer(1, new global::Windows.Foundation.Rect(baseline.X + bounds.x - 1, baseline.Y + bounds.y - 1, bounds.width + 2, bounds.height + 2));
            drawing.DrawTextLayout(resource.Fragment.Layout, baseline.X - resource.Left, baseline.Y - resource.Baseline, color);
            return;
        }
        foreach (var part in resource.Parts)
            drawing.DrawGlyphRun(baseline + part.Offset, part.Font, part.Size, part.Glyphs, false, part.BidiLevel, brush);
    }

    private uint ShapeBatch(nint context, ViemShapeRequest* requests, ulong count, ViemShapeResponse* responses, ulong capacity)
    {
        using var startup = Diagnostics.StartupPerformance.Measure(IsWorker ? "shape.worker" : "shape.foreground");
        using var timing = IsWorker ? default(Diagnostics.InputPerformance.Measurement) : Diagnostics.InputPerformance.Measure("shape.batch");
        try
        {
            if (capacity < count) return VIEM_STATUS_BUFFER_TOO_SMALL;
            arena.Dispose();
            arena = new();
            foreach (var id in responseResources) ReleaseResource(id);
            responseResources.Clear();
#if DEBUG
            if (FailShapingBatchesForTest > 0) { FailShapingBatchesForTest--; throw new InvalidOperationException("Injected native shaping failure."); }
#endif
            using var ink = new InkSession(this);
            for (ulong i = 0; i < count; i++) responses[i] = Shape(requests[i], ink);
            LastError = null;
            return VIEM_STATUS_OK;
        }
        catch (Exception error)
        {
            LastError = error.ToString();
            // No response from a failed batch is accepted or leased by core.
            // Dispose partial native output before the default-font retry.
            foreach (var id in responseResources) ReleaseResource(id);
            responseResources.Clear();
            arena.Dispose(); arena = new();
            return VIEM_STATUS_PROVIDER_FAILURE; // Managed exceptions never cross the ABI.
        }
    }

    // Only an uncached ink query needs a drawing session. All fragments in
    // this callback use the same measuring target, owned by this shaper.
    private sealed class InkSession(DirectWriteProvider provider) : IDisposable
    {
        private CanvasDrawingSession? session;
        internal CanvasDrawingSession Get()
        {
            if (session != null) return session;
            using var timing = provider.IsWorker ? default : Diagnostics.InputPerformance.Measure("shape.font.session");
#if DEBUG
            provider.InkSessionsForTesting++;
#endif
            return session = provider.measurement.CreateDrawingSession();
        }
        public void Dispose() => session?.Dispose();
    }

    private ViemShapeResponse Shape(ViemShapeRequest request, InkSession session)
    {
        var whole = ShapeText(request, session);
        if (request.inline_image_count == 0) return whole;
        var intervals = new HashSet<(ulong Start, ulong End)>();
        for (ulong c = 0; c < whole.cluster_count; c++) intervals.Add((whole.clusters[c].text_start, whole.clusters[c].text_end));
        bool atomic = true;
        for (ulong i = 0; i < request.inline_image_count; i++)
        {
            var image = request.inline_images[i];
            if (!intervals.Contains((image.text_start, image.text_end))) { atomic = false; break; }
        }
        if (atomic) return whole; // Keep paragraph bidi/shaping context in the normal case.
        // U+FFFC is a model object boundary even next to combining marks. Split
        // native shaping at each object so DirectWrite cannot merge its caret
        // stops with adjacent prose, while retaining context at outer edges.
        var clusters = new List<ViemShapedCluster>();
        var stops = new List<ViemClusterCaretStop>();
        ViemTextMetrics metrics = default;
        void Append(ulong start, ulong end, ViemInlineImage* image)
        {
            if (end <= start) return;
            var part = request;
            part.text_start = start; part.text_end = end;
            part.text = new() { data = request.text.data + (start - request.text_start), length = end - start };
            part.context_before = image == null && start == request.text_start ? request.context_before : default;
            part.context_after = image == null && end == request.text_end ? request.context_after : default;
            part.inline_images = image; part.inline_image_count = image == null ? 0u : 1u;
            var shaped = ShapeText(part, session);
            metrics.ascent = Math.Max(metrics.ascent, shaped.default_metrics.ascent);
            metrics.descent = Math.Max(metrics.descent, shaped.default_metrics.descent);
            metrics.leading = Math.Max(metrics.leading, shaped.default_metrics.leading);
            metrics.cap_height = Math.Max(metrics.cap_height, shaped.default_metrics.cap_height);
            for (ulong c = 0; c < shaped.cluster_count; c++)
            {
                var cluster = shaped.clusters[c];
                // Preserve the whole paragraph's embedding level when a
                // combining sequence needed a local object-boundary repair.
                uint shapedBidi = cluster.bidi_level;
                ulong lo = 0, hi = whole.cluster_count;
                while (lo < hi) { ulong mid = lo + (hi - lo) / 2; if (whole.clusters[mid].text_start <= cluster.text_start) lo = mid + 1; else hi = mid; }
                if (lo > 0 && whole.clusters[lo - 1].text_end > cluster.text_start) cluster.bidi_level = whole.clusters[lo - 1].bidi_level;
                for (ulong stop = 0; stop < cluster.caret_stop_count; stop++)
                {
                    var value = cluster.caret_stops[stop];
                    if ((shapedBidi & 1) != (cluster.bidi_level & 1)) value.inline_offset = cluster.advance - value.inline_offset;
                    stops.Add(value);
                }
                clusters.Add(cluster);
            }
        }
        ulong position = request.text_start;
        for (ulong i = 0; i < request.inline_image_count; i++)
        {
            var image = request.inline_images + i;
            Append(position, image->text_start, null);
            Append(image->text_start, image->text_end, image);
            position = image->text_end;
        }
        Append(position, request.text_end, null);
        var nativeStops = arena.Copy<ViemClusterCaretStop>(CollectionsMarshal.AsSpan(stops));
        var nativeClusters = arena.Copy<ViemShapedCluster>(CollectionsMarshal.AsSpan(clusters));
        ulong stopOffset = 0;
        for (int i = 0; i < clusters.Count; i++) { nativeClusters[i].caret_stops = nativeStops + stopOffset; stopOffset += nativeClusters[i].caret_stop_count; }
        ulong[] order = VisualOrder(clusters.Select(c => c.bidi_level).ToArray());
        return new() {
            document_id = request.document_id, document_revision = request.document_revision,
            measurement_environment_id = request.measurement_environment_id, metrics_generation = request.metrics_generation,
            text_start = request.text_start, text_end = request.text_end, default_metrics = metrics,
            default_font_is_monospaced = whole.default_font_is_monospaced,
            clusters = nativeClusters, cluster_count = (ulong)clusters.Count,
            visual_order = arena.Copy<ulong>(order), visual_order_count = (ulong)order.Length
        };
    }

    private ViemShapeResponse ShapeText(ViemShapeRequest request, InkSession session)
    {
        if (inkGeneration != Generation) { inkBounds.Clear(); fontMetadata.Clear(); defaultFontTraits.Clear(); inkGeneration = Generation; }
        string before = Text(request.context_before), interior = Text(request.text), after = Text(request.context_after);
        string logicalText = before + interior + after;
        // Keep the native control after its label so a following combining
        // mark cannot attach to the M. All three units belong to one cell.
        string text = logicalText.Replace("\r", "^M\r", StringComparison.Ordinal);
        int[] graphemeStarts = StringInfo.ParseCombiningCharacters(logicalText);
        var map = new Utf8IndexMap(logicalText, text.Length, graphemeStarts);
        long contextStart = checked((long)request.text_start - (long)request.context_before.length);
        var fontTiming = Diagnostics.StartupPerformance.Measure("shape.fontSetup");
        var fontCpu = IsWorker ? default : Diagnostics.InputPerformance.Measure("shape.fontSetup");
        var resolveCpu = IsWorker ? default : Diagnostics.InputPerformance.Measure("shape.font.resolve");
        var defaultFont = ResolveFont(request.default_style);
        // Families, including app-local designs, are applied natively below
        // over the whole text; a URI here would be re-resolved by Win2D.
        using var format = new CanvasTextFormat
        {
            FontFamily = defaultFont.Family,
            FontStretch = defaultFont.Stretch, FontSize = request.default_style.size * request.scale,
            FontWeight = new FontWeight { Weight = (ushort)Math.Clamp(request.default_style.weight, 1, 999) },
            FontStyle = ResolvedSlant(request.default_style), WordWrapping = CanvasWordWrapping.NoWrap,
            Direction = request.paragraph_base_direction == VIEM_TEXT_DIRECTION_RIGHT_TO_LEFT
                ? CanvasTextDirection.RightToLeftThenTopToBottom : CanvasTextDirection.LeftToRightThenTopToBottom
        };
        // NoWrap permits overflow. A small width keeps RTL coordinates near
        // the text and avoids losing fractional precision at a huge right edge.
        // Rust owns the real wrap width and final paragraph placement.
        resolveCpu.Dispose();
        var layoutCpu = IsWorker ? default : Diagnostics.InputPerformance.Measure("shape.font.layout");
        var layout = new CanvasTextLayout(device, text.Length == 0 ? " " : text, format, 1, 16_777_216);
        layoutCpu.Dispose();
        var fragment = new Fragment(layout);
        using var unleasedLayout = new UnleasedLayout(fragment);
        using var nativeLayout = new NativeReference(FontVariations.NativeLayout(layout));
        if (nativeLayout.Pointer == 0) throw new InvalidOperationException("The DirectWrite text layout is unavailable.");
        layout.Options = CanvasDrawTextOptions.EnableColorFont;
        var applyCpu = IsWorker ? default : Diagnostics.InputPerformance.Measure("shape.font.apply");
        bool variable = ApplyStyle(layout, nativeLayout.Pointer, 0, Math.Max(text.Length, 1), request.default_style, request.scale);
        for (ulong i = 0; i < request.style_run_count; i++)
        {
            var run = request.style_runs[i];
            int first = map.Utf16((int)Math.Max(0, (long)run.text_start - contextStart));
            int last = map.Utf16((int)Math.Min(map.ByteLength, (long)run.text_end - contextStart));
            if (last > first) variable |= ApplyStyle(layout, nativeLayout.Pointer, first, last - first, run.style, request.scale);
        }
        applyCpu.Dispose();
        var capture = new GlyphCapture(GetFontMetadata);
        fontTiming.Dispose();
        fontCpu.Dispose();
        using (Diagnostics.StartupPerformance.Measure("shape.nativeCapture"))
        using (IsWorker ? default : Diagnostics.InputPerformance.Measure("shape.nativeCapture")) {
            if (variable) DirectWriteGlyphCapture.Draw(layout, capture);
            else layout.DrawToTextRenderer(capture, Vector2.Zero);
        }
        using var clusterTiming = Diagnostics.StartupPerformance.Measure("shape.clusters");
        using var clusterCpu = IsWorker ? default : Diagnostics.InputPerformance.Measure("shape.clusters");
        var nativeLines = layout.LineMetrics;
        var line = nativeLines[0];
        var defaultMarkerFont = MarkerFont.From(request.default_style, request.scale);
        var defaultTraits = DefaultFontTraits(request.default_style, request.scale,
            defaultMarkerFont, format, request.style_run_count == 0 && (text.Length == 0 || text.All(c => c == ' ')) ? capture : null);
        var defaultMetrics = new ViemTextMetrics {
            ascent = Math.Max(0, line.Baseline), descent = Math.Max(0, line.Height - line.Baseline), leading = 0,
            cap_height = defaultTraits.CapHeight * request.default_style.size * request.scale
        };
        var nativeClusters = layout.ClusterMetrics;
        var clusters = new List<ViemShapedCluster>(Math.Min(interior.Length, nativeClusters.Length));
        var images = new Dictionary<ulong, (ulong End, string Destination)>();
        for (ulong i = 0; i < request.inline_image_count; i++)
        {
            var image = request.inline_images[i];
            images[image.text_start] = (image.text_end, Text(image.destination));
        }
        // The same glyph occurs on many lines. Keep exact native face/size/run
        // arguments across fragments, bounded to 1,024 entries per shaper and
        // scoped to its device/metrics generation. Workers own separate caches.
        var fontNames = new Dictionary<string, ViemUtf8Slice>(StringComparer.Ordinal);
        var markerFonts = new Dictionary<int, MarkerFont> { [-1] = defaultMarkerFont };
        int start = 0;
        int lineIndex = 0, lineEnd = line.CharacterCount;
        float lineTop = 0;
        int boundary = 0;
        var caretStops = new ViemClusterCaretStop[nativeClusters.Length * 2];
        for (int index = 0; index < nativeClusters.Length && start < text.Length; index++)
        {
            int end = start + nativeClusters[index].CharacterCount;
            float advance = nativeClusters[index].Width;
            // Both sequences advance in text order. A ligature may span
            // several graphemes, or one grapheme may need several faces.
            while (end < text.Length && index + 1 < nativeClusters.Length)
            {
                while (boundary < graphemeStarts.Length && graphemeStarts[boundary] < end) boundary++;
                if (boundary < graphemeStarts.Length && graphemeStarts[boundary] == end) break;
                index++;
                end += nativeClusters[index].CharacterCount;
                advance += nativeClusters[index].Width;
            }
            int byteStart = map.Utf8(start), byteEnd = map.Utf8(end);
            long globalStart = contextStart + byteStart;
            if (globalStart < (long)request.text_start || globalStart >= (long)request.text_end) { start = end; continue; }
            // The captured native run already contains exact cluster advances.
            // Avoid a COM hit-test/array allocation per ordinary LTR cluster.
            // Split runs and bidi retain DirectWrite's region query.
            bool capturedLeft = capture.TryGetClusterLeft(start, end, out float left);
            if (!capturedLeft)
            {
                var regions = layout.GetCharacterRegions(start, end - start);
                left = regions.Length == 0 ? layout.GetCaretPosition(start, false).X : (float)regions.Min(r => r.LayoutBounds.X);
            }
#if DEBUG
            if (capturedLeft && verifyGlyphOrigins)
            {
                var regions = layout.GetCharacterRegions(start, end - start);
                float expected = regions.Length == 0 ? layout.GetCaretPosition(start, false).X : (float)regions.Min(r => r.LayoutBounds.X);
                if (Math.Abs(expected - left) > .005f) throw new InvalidOperationException($"Captured glyph origin differs from DirectWrite: {left} != {expected} at {start}.");
            }
#endif
            // Even with NoWrap, DirectWrite starts a native line at a literal
            // CR or Unicode separator. The core places these clusters on its
            // own rows, so remove the originating native line's full baseline.
            while (start >= lineEnd && lineIndex + 1 < nativeLines.Length)
            {
                lineTop += line.Height;
                line = nativeLines[++lineIndex];
                lineEnd += line.CharacterCount;
            }
            float nativeBaseline = lineTop + line.Baseline;
            var parts = capture.Extract(start, end, left, nativeBaseline);
            uint bidi = capture.BidiLevelAt(start) ?? (request.paragraph_base_direction == VIEM_TEXT_DIRECTION_RIGHT_TO_LEFT ? 1u : 0u);
            var style = request.default_style;
            int styleIndex = -1;
            for (ulong r = 0; r < request.style_run_count; r++)
                if (request.style_runs[r].text_start <= (ulong)globalStart && request.style_runs[r].text_end > (ulong)globalStart) { style = request.style_runs[r].style; styleIndex = (int)r; }
            float baselineOffset = style.baseline_offset * request.scale;
            float ascent = defaultMetrics.ascent, descent = defaultMetrics.descent, capHeight = defaultMetrics.cap_height, leading = 0;
            for (int i = 0; i < parts.Count; i++)
            {
                var part = parts[i];
                if (baselineOffset != 0) parts[i] = part with { Offset = part.Offset - new Vector2(0, baselineOffset) };
                var face = part.Metadata;
                ascent = i == 0 ? face.Ascent * part.Size : Math.Max(ascent, face.Ascent * part.Size);
                descent = i == 0 ? face.Descent * part.Size : Math.Max(descent, face.Descent * part.Size);
                capHeight = i == 0 ? face.CapHeight * part.Size : Math.Max(capHeight, face.CapHeight * part.Size);
                leading = Math.Max(leading, face.LineGap * part.Size);
            }
            var cluster = new ViemShapedCluster();
            cluster.text_start = (ulong)globalStart;
            cluster.text_end = checked((ulong)(contextStart + byteEnd));
            cluster.advance = Math.Max(0, advance);
            cluster.metrics = new() { ascent = Math.Max(0, ascent + baselineOffset), descent = Math.Max(0, descent - baselineOffset), leading = leading, cap_height = capHeight };
            cluster.typographic_bounds = new() { y = -ascent - baselineOffset, width = cluster.advance, height = Math.Max(0, ascent + descent) };
            cluster.ink_bounds = cluster.typographic_bounds;
            foreach (var part in parts)
            {
                GlyphInkKey? key = part.Glyphs.Length == 1 ? new(part.Metadata, part.Size, part.Glyphs[0].Index,
                    part.Glyphs[0].Advance, part.Glyphs[0].AdvanceOffset, part.Glyphs[0].AscenderOffset, part.BidiLevel, part.Offset) : null;
                global::Windows.Foundation.Rect ink;
                if (key is { } existing && inkBounds.TryGetValue(existing, out ink)) GlyphBoundsHits++;
                else
                {
                    ink = part.Font.GetGlyphRunBounds(session.Get(), part.Offset, part.Size, part.Glyphs, false, part.BidiLevel);
                    GlyphBoundsQueries++;
                    if (key is { } fresh && inkBounds.Count < 1024) inkBounds[fresh] = ink;
                }
                var previous = cluster.ink_bounds;
                float x = Math.Min(previous.x, (float)ink.X), y = Math.Min(previous.y, (float)ink.Y);
                cluster.ink_bounds = new() { x = x, y = y, width = Math.Max(previous.x + previous.width, (float)ink.Right) - x, height = Math.Max(previous.y + previous.height, (float)ink.Bottom) - y };
            }
            string? imageDestination = null;
            (uint Width, uint Height) imageSize = default;
            if (images.TryGetValue(cluster.text_start, out var image) && image.End == cluster.text_end)
            {
                imageDestination = image.Destination;
                var dimensions = ImageForLayout(imageDestination);
                imageSize = (dimensions.Width, dimensions.Height);
                float width = dimensions.Width * request.scale, height = dimensions.Height * request.scale;
                cluster.advance = width;
                cluster.metrics = new() { ascent = height };
                cluster.typographic_bounds = cluster.ink_bounds = new() { y = -height, width = width, height = height };
            }
            cluster.bidi_level = bidi;
            string family = (parts.Count == 0 ? null : parts[0].Metadata.Family) ?? ResolveFont(style).Family;
            if (!fontNames.TryGetValue(family, out var nativeName)) fontNames[family] = nativeName = arena.Utf8(family);
            cluster.fallback_font = nativeName;
            caretStops[clusters.Count * 2] = new() { text_offset = cluster.text_start, inline_offset = (bidi & 1) == 0 ? 0 : cluster.advance, affinity = VIEM_BOUNDARY_AFFINITY_DOWNSTREAM };
            caretStops[clusters.Count * 2 + 1] = new() { text_offset = cluster.text_end, inline_offset = (bidi & 1) == 0 ? cluster.advance : 0, affinity = VIEM_BOUNDARY_AFFINITY_UPSTREAM };
            cluster.caret_stop_count = 2;
            if (request.purpose == VIEM_SHAPE_PURPOSE_METRICS_AND_RENDER_DATA)
            {
                ulong id = (ulong)Interlocked.Increment(ref shared.NextResource);
                if (!markerFonts.TryGetValue(styleIndex, out var markerFont)) markerFonts[styleIndex] = markerFont = MarkerFont.From(style, request.scale);
                if (!resources.TryAdd(id, new Resource(fragment, parts, left, nativeBaseline + baselineOffset, cluster.ink_bounds, markerFont)
                    { ImageDestination = imageDestination, ImageWidth = imageSize.Width, ImageHeight = imageSize.Height }))
                    throw new InvalidOperationException("Duplicate glyph resource identity.");
                Interlocked.Increment(ref fragment.References);
                responseResources.Add(id);
                cluster.has_render_run = 1;
                cluster.render_run = new() { owner = owner, identifier = id, metrics_generation = Generation, threading = VIEM_RENDER_THREADING_ANY };
            }
            clusters.Add(cluster);
            start = end;
        }
        ShapedCharacters += interior.Length;
        if (IsWorker)
        {
            Interlocked.Add(ref shared.BackgroundCharacters, interior.Length);
            Volatile.Write(ref shared.BackgroundThread, Environment.CurrentManagedThreadId);
        }
        // Invisible controls can share an x position with several other
        // clusters. UAX #9 L2 resolves those ties from embedding levels.
        ulong[] order = VisualOrder(clusters.Select(c => c.bidi_level).ToArray());
        // One ABI caret allocation for the fragment, not one per character.
        var nativeStops = arena.Copy<ViemClusterCaretStop>(caretStops.AsSpan(0, clusters.Count * 2));
        var nativeGeometry = arena.Copy<ViemShapedCluster>(CollectionsMarshal.AsSpan(clusters));
        for (int i = 0; i < clusters.Count; i++) nativeGeometry[i].caret_stops = nativeStops + i * 2;
        return new()
        {
            document_id = request.document_id, document_revision = request.document_revision,
            measurement_environment_id = request.measurement_environment_id, metrics_generation = request.metrics_generation,
            text_start = request.text_start, text_end = request.text_end, default_metrics = defaultMetrics,
            default_font_is_monospaced = defaultTraits.IsMonospaced ? 1u : 0u,
            clusters = nativeGeometry, cluster_count = (ulong)clusters.Count,
            visual_order = arena.Copy<ulong>(order), visual_order_count = (ulong)order.Length
        };
    }

    private (bool IsMonospaced, float CapHeight) DefaultFontTraits(ViemResolvedTextStyle style, float scale,
        MarkerFont key, CanvasTextFormat format, GlyphCapture? whitespaceCapture)
    {
        if (defaultFontTraits.TryGetValue(key, out var known)) return known;
        GlyphFontMetadata resolved;
        if (whitespaceCapture?.FirstFont is { } existing) resolved = existing;
        else
        {
            // A space probe resolves the actual default-style face even if the
            // requested text consists entirely of fallback emoji or styled runs.
            // Each provider owns at most 32 cached traits, reset with its fonts.
            using var probe = new CanvasTextLayout(device, " ", format, 1, 16_777_216);
            using var native = new NativeReference(FontVariations.NativeLayout(probe));
            if (native.Pointer == 0) throw new InvalidOperationException("The DirectWrite font probe is unavailable.");
            bool variable = ApplyStyle(probe, native.Pointer, 0, 1, style, scale);
            var capture = new GlyphCapture(GetFontMetadata);
            if (variable) DirectWriteGlyphCapture.Draw(probe, capture);
            else probe.DrawToTextRenderer(capture, Vector2.Zero);
            resolved = capture.FirstFont
                ?? throw new InvalidOperationException("DirectWrite returned no default font for a space.");
        }
        var traits = (resolved.IsMonospaced, resolved.CapHeight);
        if (defaultFontTraits.Count < 32) defaultFontTraits[key] = traits;
        return traits;
    }

    internal static ulong[] VisualOrder(IReadOnlyList<uint> levels)
    {
        var order = Enumerable.Range(0, levels.Count).Select(i => (ulong)i).ToArray();
        uint maximum = levels.Count == 0 ? 0 : levels.Max();
        if (maximum > 125) throw new InvalidOperationException("DirectWrite returned an unsupported bidi level.");
        uint minimumOdd = levels.Where(level => (level & 1) != 0).DefaultIfEmpty(uint.MaxValue).Min();
        if (minimumOdd == uint.MaxValue) return order;
        for (uint level = maximum; level >= minimumOdd; level--)
        {
            int start = 0;
            while (start < order.Length)
            {
                while (start < order.Length && levels[(int)order[start]] < level) start++;
                int end = start;
                while (end < order.Length && levels[(int)order[end]] >= level) end++;
                Array.Reverse(order, start, end - start);
                start = end;
            }
        }
        return order;
    }

    // A fragment with published resources is released by their leases. Before
    // its first resource exists, any native shaping exception must release it.
    private sealed class UnleasedLayout(Fragment fragment) : IDisposable
    {
        public void Dispose() { if (fragment.References == 0) fragment.Layout.Dispose(); }
    }

    private readonly record struct GlyphInkKey(GlyphFontMetadata Font, float Size, int Index,
        float Advance, float AdvanceOffset, float AscenderOffset, uint Bidi, Vector2 Offset);

    private static (string Family, FontStretch Stretch) ResolveFont(ViemResolvedTextStyle style)
    {
        for (ulong i = 0; i < style.font_family_count; i++)
        {
            if (FontCatalog.Resolve(Text(style.font_families[i]), i == 0 ? Text(style.font_face) : "") is { } resolved) return resolved;
        }
        return ("Segoe UI", FontStretch.Normal);
    }
    private static FontStyle Slant(uint slant) => slant switch { 1 => FontStyle.Italic, 2 => FontStyle.Oblique, _ => FontStyle.Normal };
    private static FontStyle ResolvedSlant(ViemResolvedTextStyle style)
    {
        if (style.slant != 0) return Slant(style.slant);
        return style.font_family_count > 0 ? FontCatalog.Match(Text(style.font_families[0]), Text(style.font_face))?.Slant ?? FontStyle.Normal : FontStyle.Normal;
    }
    private static Dictionary<string, float> ResolvedAxes(ViemResolvedTextStyle style, string family, FontFace? face)
    {
        string requested = style.font_family_count > 0 ? Text(style.font_families[0]) : family;
        var coordinates = new Dictionary<string, float>();
        if (FontCatalog.Resolve(requested, Text(style.font_face))?.Family == family) {
            coordinates = FontCatalog.NamedCoordinates(face, Text(style.font_face));
            foreach (var (tag, value) in FontVariations.Decode(Text(style.font_axes))) coordinates[tag] = value;
        }
        return FontVariations.Effective(FontVariations.For(face), coordinates, style.weight, style.relative_bold != 0, style.slant);
    }
    private static FontFace? ResolvedFace(ViemResolvedTextStyle style, string family, FontStyle slant, FontStretch stretch)
    {
        string requested = style.font_family_count > 0 ? Text(style.font_families[0]) : family;
        var selected = FontCatalog.Match(requested, Text(style.font_face));
        if (selected != null && selected.Family == family && selected.Slant == slant
            && (FontVariations.For(selected).Axes.Length != 0 || selected.Weight == style.weight)) return selected;
        bool discoverSystem = Text(style.font_face).Length != 0 || Text(style.font_axes) is not ("" or "{}");
        return FontCatalog.RenderingFace(family, (ushort)Math.Clamp(style.weight, 1, 999), slant, stretch, discoverSystem);
    }
    private static bool ApplyStyle(CanvasTextLayout layout, nint native, int start, int count, ViemResolvedTextStyle style, float scale)
    {
        var font = ResolveFont(style);
        var slant = ResolvedSlant(style);
        var face = ResolvedFace(style, font.Family, slant, font.Stretch);
        var source = FontCatalog.RenderingSource(font.Family, (ushort)Math.Clamp(style.weight, 1, 999), slant, font.Stretch, face);
        FontVariations.SetFamily(native, start, count, source.Family, source.Packaged);
        layout.SetFontStretch(start, count, font.Stretch);
        layout.SetFontSize(start, count, style.size * scale);
        layout.SetFontWeight(start, count, new FontWeight { Weight = (ushort)Math.Clamp(style.weight, 1, 999) });
        layout.SetFontStyle(start, count, slant);
        var axes = ResolvedAxes(style, font.Family, face);
        // The typographic collection must come from the same selected design
        // as the URI above. An upright-only collection cannot supply Italic.
        if (axes.Count != 0) FontVariations.Apply(layout, start, count, axes, face);

        layout.SetCharacterSpacing(start, count, 0, style.letter_spacing * scale, 0);
        if (style.has_language != 0) layout.SetLocaleName(start, count, Text(style.language));
        if (style.feature_count != 0)
        {
            using var typography = new CanvasTypography();
            for (ulong i = 0; i < style.feature_count; i++)
            {
                var feature = style.features[i];
                uint tag = feature.tag[0] | ((uint)feature.tag[1] << 8) | ((uint)feature.tag[2] << 16) | ((uint)feature.tag[3] << 24);
                typography.AddFeature((CanvasTypographyFeatureName)tag, feature.value);
            }
            layout.SetTypography(start, count, typography);
        }
        return axes.Count != 0;
    }

    private nint Retain(nint context, ViemRenderRunHandle* handles, ulong count)
    {
        try
        {
            var ids = new ulong[checked((int)count)];
            for (int i = 0; i < ids.Length; i++)
            {
                if (handles[i].owner != owner || !resources.ContainsKey(handles[i].identifier)) return 0;
                ids[i] = handles[i].identifier;
            }
            foreach (ulong id in ids) Interlocked.Increment(ref resources[id].References);
            return GCHandle.ToIntPtr(GCHandle.Alloc(new Lease(this, ids)));
        }
        catch { return 0; }
    }
    private static void Release(nint pointer)
    {
        if (pointer == 0) return;
        var handle = GCHandle.FromIntPtr(pointer);
        var lease = (Lease)handle.Target!;
        handle.Free();
        foreach (ulong id in lease.Ids) lease.Provider.ReleaseResource(id);
    }
    private void ReleaseResource(ulong id)
    {
        if (!resources.TryGetValue(id, out var resource) || Interlocked.Decrement(ref resource.References) != 0) return;
        resources.TryRemove(id, out _);
        if (Interlocked.Decrement(ref resource.Fragment.References) == 0) resource.Fragment.Layout.Dispose();
    }
    public void Dispose()
    {
        arena.Dispose();
        foreach (ulong id in responseResources) ReleaseResource(id);
        responseResources.Clear();
        inkBounds.Clear();
        fontMetadata.Clear();
        defaultFontTraits.Clear();
        measurement.Dispose();
        GC.KeepAlive(generationCallback); GC.KeepAlive(shapeCallback); GC.KeepAlive(retainCallback);
    }
    private sealed record Lease(DirectWriteProvider Provider, ulong[] Ids);
    private readonly struct NativeReference(nint pointer) : IDisposable
    {
        public nint Pointer { get; } = pointer;
        public void Dispose() { if (Pointer != 0) Marshal.Release(Pointer); }
    }
    private GlyphFontMetadata GetFontMetadata(CanvasFontFace font)
    {
        nint reference = GlyphFontMetadata.NativeReference(font);
        try
        {
            if (reference != 0)
                foreach (var entry in fontMetadata)
                    if (GlyphFontMetadata.SameFace(reference, entry.Key)) return entry.Value;
            FontMetadataReads++;
            var metadata = new GlyphFontMetadata(font);
            // CanvasFontFace owns the native reference. DirectWrite's Equals
            // compares faces (including simulations), not wrapper addresses.
            if (reference != 0 && fontMetadata.Count < 32) fontMetadata[reference] = metadata;
            return metadata;
        }
        finally { if (reference != 0) Marshal.Release(reference); GC.KeepAlive(font); }
    }
    private sealed class SharedResources
    {
        public readonly ulong Owner = (ulong)Interlocked.Increment(ref nextOwner);
        public long Generation = 1, NextResource, BackgroundCharacters;
        public int BackgroundThread, ImageProbes;
        public readonly ConcurrentDictionary<ulong, Resource> Resources = new();
        // Guards only the dictionaries below; probes and decoding run outside it.
        public readonly object ImageLock = new();
        public readonly Dictionary<string, InlineImageKnowledge> Images = new(StringComparer.Ordinal);
        public long ImageMetadataBytes;
        public string? ImageDocumentPath;
    }
    private sealed class Fragment(CanvasTextLayout layout) { public CanvasTextLayout Layout = layout; public int References; }
    private sealed class Resource(Fragment fragment, List<GlyphPart> parts, float left, float baseline, ViemShapedBounds bounds, MarkerFont markerFont)
    {
        public string? ImageDestination;
        public uint ImageWidth, ImageHeight;
        public MarkerFont MarkerFont = markerFont;
        public Fragment Fragment = fragment; public List<GlyphPart> Parts = parts; public int References = 1;
        public float Left = left, Baseline = baseline; public ViemShapedBounds Bounds = bounds;
        public bool ColorGlyph = parts.Any(p => p.Metadata.ColorGlyph);
    }
}

// DirectWrite's localized font names cross the COM boundary and allocate a
// dictionary. Win2D can create a new CanvasFontFace wrapper for every text run;
// its underlying DirectWrite face is the stable identity shared between lines.
internal sealed unsafe class GlyphFontMetadata
{
    internal static nint NativeReference(CanvasFontFace font)
    {
        // ICanvasResourceWrapperNative from Win2D's Microsoft.Graphics.Canvas.native.h.
        Guid wrapperId = new("5F10688D-EA55-4D55-A3B0-4DDB55C0C20A");
        nint wrapper = 0;
        try
        {
            if (Marshal.QueryInterface(((WinRT.IWinRTObject)font).NativeObject.ThisPtr, in wrapperId, out wrapper) < 0) return 0;
            Guid referenceId = new("5E7FA7CA-DDE3-424C-89F0-9FCD6FED58CD"); // IDWriteFontFaceReference, dwrite_3.h
            nint resource = 0;
            var getResource = (delegate* unmanaged[Stdcall]<nint, nint, float, Guid*, nint*, int>)(*(nint**)wrapper)[3];
            if (getResource(wrapper, 0, 0, &referenceId, &resource) >= 0) return resource; // caller releases
            if (resource != 0) Marshal.Release(resource);
            return 0;
        }
        finally
        {
            if (wrapper != 0) Marshal.Release(wrapper);
            GC.KeepAlive(font);
        }
    }
    internal static bool SameFace(nint left, nint right) => left == right
        || ((delegate* unmanaged[Stdcall]<nint, nint, int>)(*(nint**)left)[5])(left, right) != 0;
    public CanvasFontFace Font { get; }
    public string? Family { get; }
    public bool ColorGlyph { get; }
    public bool IsMonospaced { get; }
    public float CapHeight { get; }
    public float Ascent { get; }
    public float Descent { get; }
    public float LineGap { get; }
    public GlyphFontMetadata(CanvasFontFace font)
    {
        Font = font;
        var names = font.FamilyNames.Values.ToArray();
        Family = names.FirstOrDefault();
        ColorGlyph = names.Any(n => n.Contains("Emoji", StringComparison.OrdinalIgnoreCase));
        Ascent = font.Ascent; Descent = font.Descent; LineGap = font.LineGap; CapHeight = font.CapHeight;
        IsMonospaced = font.IsMonospaced;
    }
}
internal readonly record struct GlyphPart(GlyphFontMetadata Metadata, float Size, CanvasGlyph[] Glyphs, uint BidiLevel, Vector2 Offset)
{
    public CanvasFontFace Font => Metadata.Font;
}
// Generate the WinRT callable wrapper at build time instead of discovering
// the renderer interface through reflection on the first shaped fragment.
[WinRT.GeneratedWinRTExposedType]
internal sealed partial class GlyphCapture(Func<CanvasFontFace, GlyphFontMetadata> metadataFor) : ICanvasTextRenderer
{
    private sealed record Run(Vector2 Point, GlyphFontMetadata? Font, float Size, CanvasGlyph[] Glyphs, uint Bidi, int[] Map, int Start, int[] Ends, float[] Advances);
    private readonly List<Run> runs = [];
    public int RunCount => runs.Count;
    public GlyphFontMetadata? FirstFont => runs.FirstOrDefault(run => run.Font != null)?.Font;
    public bool PixelSnappingDisabled => true;
    public Matrix3x2 Transform => Matrix3x2.Identity;
    public float Dpi => 96;
    public void DrawGlyphRun(Vector2 point, CanvasFontFace fontFace, float fontSize, CanvasGlyph[] glyphs, bool isSideways, uint bidiLevel, object brush, CanvasTextMeasuringMode measuringMode, string localeName, string textString, int[] clusterMapIndices, uint characterIndex, CanvasGlyphOrientation glyphOrientation)
    {
        if (glyphs.Length == 0)
        {
            // DirectWrite's NO_VISUAL runs still map each control character,
            // even though those map indices cannot index a glyph array.
            runs.Add(new(point, null, fontSize, glyphs, bidiLevel, clusterMapIndices,
                checked((int)characterIndex), [], [0]));
            return;
        }
        // A cluster ends at the next distinct start in glyph order. Text
        // order can run backwards and several characters can share a start.
        var ends = new int[glyphs.Length + 1];
        foreach (int start in clusterMapIndices) ends[start] = 1;
        int next = glyphs.Length;
        for (int i = glyphs.Length; i >= 0; i--)
            if (ends[i] != 0) { ends[i] = next; next = i; }
        var advances = new float[glyphs.Length + 1]; for (int i = 0; i < glyphs.Length; i++) advances[i + 1] = advances[i] + glyphs[i].Advance;
        runs.Add(new(point, metadataFor(fontFace), fontSize, glyphs, bidiLevel, clusterMapIndices, checked((int)characterIndex), ends, advances));
    }
    public uint? BidiLevelAt(int position)
    {
        foreach (var run in runs)
            if (position >= run.Start && position - run.Start < run.Map.Length) return run.Bidi;
        return null;
    }
    public List<GlyphPart> Extract(int start, int end, float left, float baseline)
    {
        var result = new List<GlyphPart>(1);
        foreach (var run in runs)
        {
            if (run.Glyphs.Length == 0) continue;
            int first = Math.Max(start, run.Start) - run.Start, last = Math.Min(end, run.Start + run.Map.Length) - run.Start;
            if (last <= first) continue;
            int glyphStart = run.Map[first], finalStart = glyphStart;
            for (int i = first + 1; i < last; i++) { glyphStart = Math.Min(glyphStart, run.Map[i]); finalStart = Math.Max(finalStart, run.Map[i]); }
            int glyphEnd = run.Ends[finalStart];
            float offset = run.Advances[glyphStart] * ((run.Bidi & 1) == 0 ? 1 : -1);
            result.Add(new(run.Font!, run.Size, run.Glyphs[glyphStart..glyphEnd], run.Bidi, run.Point + new Vector2(offset - left, -baseline)));
        }
        return result;
    }
    public bool TryGetClusterLeft(int start, int end, out float left)
    {
        foreach (var run in runs)
        {
            if (run.Bidi != 0 || start < run.Start || end > run.Start + run.Map.Length) continue;
            if (run.Glyphs.Length == 0) { left = run.Point.X; return true; }
            int first = start - run.Start, last = end - run.Start;
            int glyph = run.Map[first];
            // Only whole, single native clusters have this simple origin.
            if ((first > 0 && run.Map[first - 1] == glyph) || (last < run.Map.Length && run.Map[last] == glyph)) break;
            bool oneCluster = true;
            for (int i = first + 1; i < last; i++) oneCluster &= run.Map[i] == glyph;
            if (!oneCluster) break;
            left = run.Point.X + run.Advances[glyph];
            return true;
        }
        left = 0;
        return false;
    }
    public void DrawStrikethrough(Vector2 point, float width, float thickness, float offset, CanvasTextDirection direction, object brush, CanvasTextMeasuringMode mode, string locale, CanvasGlyphOrientation orientation) { }
    public void DrawUnderline(Vector2 point, float width, float thickness, float offset, float height, CanvasTextDirection direction, object brush, CanvasTextMeasuringMode mode, string locale, CanvasGlyphOrientation orientation) { }
    public void DrawInlineObject(Vector2 point, ICanvasTextInlineObject inlineObject, bool sideways, bool rightToLeft, object brush, CanvasGlyphOrientation orientation) => throw new NotSupportedException("Unexpected inline object in a text-only shaping request.");
}

internal sealed class Utf8IndexMap
{
    private readonly int[] utf8;
    public int ByteLength => utf8[^1];
    public Utf8IndexMap(string text) : this(text, text.Length, []) { }

    // Translate the original grapheme starts to native layout positions as
    // we build the reverse map. Command prompts use the identity display.
    public Utf8IndexMap(string text, int displayLength, int[] graphemeStarts)
    {
        utf8 = new int[displayLength + 1];
        int index = 0, bytes = 0, logicalIndex = 0, grapheme = 0;
        foreach (var rune in text.EnumerateRunes())
        {
            if (grapheme < graphemeStarts.Length && graphemeStarts[grapheme] == logicalIndex)
                graphemeStarts[grapheme++] = index;
            int units = rune.Utf16SequenceLength;
            if (displayLength != text.Length && rune.Value == '\r') units += 2;
            for (int i = 0; i < units; i++) utf8[index++] = bytes;
            logicalIndex += rune.Utf16SequenceLength;
            bytes += rune.Utf8SequenceLength;
        }
        utf8[^1] = bytes;
    }
    public int Utf8(int index) => utf8[index];
    public int Utf16(int bytes)
    {
        int index = Array.BinarySearch(utf8, bytes);
        if (index < 0) throw new ArgumentException("Not a UTF-8 scalar boundary.");
        while (index > 0 && utf8[index - 1] == bytes) index--;
        return index;
    }
}
