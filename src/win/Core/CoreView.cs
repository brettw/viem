using System.Text;
using Microsoft.Graphics.Canvas;
using Microsoft.UI.Dispatching;
using Viem.Windows.Interop;
using Viem.Windows.Rendering;
using static Viem.Windows.Interop.Native;
using static Viem.Windows.Interop.Abi;

namespace Viem.Windows.Core;

internal sealed unsafe partial class CoreView : IDisposable
{
    public CoreDocument Document { get; }
    public ulong Id { get; private set; }
    public DirectWriteProvider Provider { get; }
    public BackgroundLayout BackgroundLayout { get; }
    public BackgroundLayout TableWidthRefinement { get; }
    public ViemCoreOutcome Outcome { get; private set; }
    public event Action<HostEffects>? Effects;
    public event Action? Changed;
    public event Action? FormattingContextChanged;
    // Hosts subscribe after restoring the initial or replacement view's scale.
    public event Action<float>? ZoomChanged;
    public event Action? Disposed;
    public event Action<Exception>? BackgroundWorkFailed;
    private readonly DispatcherQueueTimer pendingWork;
    internal string? PendingWorkError { get; private set; }
    internal ClipboardState Clipboard { get; }
    private readonly bool ownsClipboard;
    public ViemDocumentState State
    {
        get { var state = new ViemDocumentState(); Check(viem_core_view_document_state(Document.Handle, Id, &state), "Read view document"); return state; }
    }
    public string FormattedText() {
        ulong revision = State.document_revision;
        return Encoding.UTF8.GetString(Copy((p, n, r) => viem_core_copy_formatted_utf8(Document.Handle, revision, p, n, r)));
    }
    public string FormattedRange(ulong start, ulong end)
    {
        var state = State;
        var request = new ViemFormattedUtf8Range();
        request.identity = new ViemFormattedSnapshotIdentity();
        request.identity.document_id = state.document_id; request.identity.document_revision = state.document_revision;
        request.utf8_start = start; request.utf8_end = end;
        // Capture by value; lambda locals may safely have their addresses taken.
        return Encoding.UTF8.GetString(Copy((p, n, r) => { var q = request; return viem_core_copy_formatted_utf8_range(Document.Handle, &q, p, n, r); }));
    }
    public uint Display
    {
        get { uint display = 0; Check(viem_core_view_display(Document.Handle, Id, &display), "Read view display"); return display; }
    }
    public void SetDisplay(uint display) => Apply(o => viem_core_view_set_display(Document.Handle, Id, display, o));
    public CoreView(CoreDocument document, CanvasDevice device, DispatcherQueue dispatcher, float width, float height, ViemLayoutInsets padding = default, uint display = VIEM_VIEW_DISPLAY_DEFAULT,
        float scale = 1, bool disableCodeWrap = false, ClipboardState? clipboard = null)
    {
        Document = document;
        Clipboard = clipboard ?? new ClipboardState();
        ownsClipboard = clipboard == null;
        pendingWork = dispatcher.CreateTimer();
        pendingWork.IsRepeating = false;
        pendingWork.Interval = TimeSpan.FromMilliseconds(40);
        pendingWork.Tick += AdvancePendingWork;
        try
        {
            using (Diagnostics.StartupPerformance.Measure("view.provider")) Provider = new(device, dispatcher);
            // Background layout may probe local image headers from the first job.
            Provider.SetImageDocumentPath(document.FilePath);
            document.ImagePreviews.Seed(Provider, device, document.FilePath);
            var table = Provider.Table;
            var options = new ViemViewOptions(); options.execution_context = VIEM_LAYOUT_EXECUTION_FRONTEND_MAIN; options.width = Math.Max(1, width); options.height = Math.Max(1, height);
            options.display = display;
            options.scale = scale;
            options.disable_code_wrap = disableCodeWrap ? 1u : 0u;
            options.padding_top = padding.top; options.padding_left = padding.left;
            options.padding_bottom = padding.bottom; options.padding_right = padding.right;
            var outcome = new ViemCoreOutcome(); ulong id = 0;
            uint status;
            using (Diagnostics.StartupPerformance.Measure("view.initialLayout")) status = viem_core_view_add(document.Handle, &options, &table, &id, &outcome);
            if (status != 0) { string detail = Provider.LastError ?? ""; throw new InvalidOperationException($"Create editor view failed ({status}). {detail}"); }
            Id = id; Outcome = outcome;
            using (Diagnostics.StartupPerformance.Measure("view.backgroundSetup"))
            {
                TableWidthRefinement = new(this, dispatcher, tableRefinement: true);
                TableWidthRefinement.Update();
                BackgroundLayout = new(this, dispatcher);
                BackgroundLayout.Update();
            }
#if DEBUG
            document.BeforeViewBackgroundAttachmentForTesting?.Invoke(this);
#endif
            document.AttachBackgroundWork(dispatcher);
            document.Changed += SynchronizePendingWork;
            document.PendingViewWorkChanged += SynchronizePendingWork;
            SynchronizePendingWork();
        }
        catch
        {
            pendingWork.Stop();
            pendingWork.Tick -= AdvancePendingWork;
            document.Changed -= SynchronizePendingWork;
            document.PendingViewWorkChanged -= SynchronizePendingWork;
            BackgroundLayout?.Dispose();
            TableWidthRefinement?.Dispose();
            if (Id != 0)
            {
                Check(viem_core_view_remove(document.Handle, Id), "Close failed pane");
                Id = 0;
            }
            Provider?.Dispose();
            throw;
        }
    }
    public ViemViewPresentation Presentation { get { var p = new ViemViewPresentation(); Check(viem_core_view_presentation(Document.Handle, Id, &p), "Read presentation"); return p; } }
    public ViemViewportState Viewport { get { var p = new ViemViewportState(); Check(viem_core_view_viewport_state(Document.Handle, Id, &p), "Read viewport"); return p; } }
    public ViemViewLineLocation Location { get { var p = new ViemViewLineLocation(); Check(viem_core_view_line_location(Document.Handle, Id, &p), "Read location"); return p; } }
    public static string PendingCommand(ViemViewPresentation value) =>
        Encoding.UTF8.GetString(value.pending_command, checked((int)value.pending_command_length));
    public bool IsVisual => Presentation.mode is VIEM_MODE_VISUAL_CHARACTER or VIEM_MODE_VISUAL_LINE or VIEM_MODE_VISUAL_BLOCK;
    public static bool IsTextSelectionMode(uint mode) => mode is VIEM_MODE_SELECT_CHARACTER or VIEM_MODE_SELECT_LINE or VIEM_MODE_SELECT_BLOCK
        or VIEM_MODE_SELECTION_CHARACTER or VIEM_MODE_SELECTION_LINE or VIEM_MODE_SELECTION_BLOCK;
    public bool IsTextSelection => IsTextSelectionMode(Presentation.mode);
    public bool HasSelection => Presentation.mode is VIEM_MODE_VISUAL_CHARACTER or VIEM_MODE_VISUAL_LINE or VIEM_MODE_VISUAL_BLOCK
        or VIEM_MODE_SELECT_CHARACTER or VIEM_MODE_SELECT_LINE or VIEM_MODE_SELECT_BLOCK
        or VIEM_MODE_SELECTION_CHARACTER or VIEM_MODE_SELECTION_LINE or VIEM_MODE_SELECTION_BLOCK;
    public bool HasPendingMapping { get { byte value = 0; Check(viem_core_view_has_pending_mapping(Document.Handle, Id, &value), "Read mapping"); return value != 0; } }
    private delegate uint EffectTurn(ViemCoreOutcome* outcome, ulong* effects);
    private HostEffects? SendEffects(EffectTurn turn, bool publish = true) =>
        RunTurn((_, outcome, effects) => turn(outcome, effects), null, publish);

    private delegate uint Turn(ViemCommandTurnContext* context, ViemCoreOutcome* outcome, ulong* effects);
    private HostEffects? Send(Turn turn, bool publish = true, bool plainClipboard = false)
    {
        ObjectDisposedException.ThrowIf(Id == 0, this);
        var entry = new ViemClipboardTurnEntry();
        entry.flags = VIEM_CLIPBOARD_TURN_WRITABLE | VIEM_CLIPBOARD_TURN_HAS_READ;
        entry.generation = Clipboard.Generation;
        entry.payload = Clipboard.Payload(plainClipboard);
        // Windows has one system clipboard rather than a separate X11-style
        // primary selection. Expose that same snapshot under both Vim names so
        // both the + and * registers remain usable without conflating their
        // identities inside the core.
        ViemClipboardTurnEntry* entries = stackalloc ViemClipboardTurnEntry[2];
        entries[0] = entry; entries[0].target = VIEM_CLIPBOARD_TARGET_CLIPBOARD;
        entries[1] = entry; entries[1].target = VIEM_CLIPBOARD_TARGET_PRIMARY;
        var context = new ViemCommandTurnContext(); context.clipboards = entries; context.clipboard_count = 2;
        return RunTurn(turn, &context, publish);
    }

    private HostEffects? RunTurn(Turn turn, ViemCommandTurnContext* context, bool publish)
    {
        var outcome = new ViemCoreOutcome(); ulong batch = 0;
        uint status;
        using (Diagnostics.InputPerformance.Measure("core.turn")) status = turn(context, &outcome, &batch);
        HostEffects? effects = null;
        try { if (batch != 0) effects = HostEffects.Read(batch); }
        finally { if (batch != 0) Check(viem_effect_batch_release(batch), "Release effects"); }
        string? diagnostic = effects?.Requests.LastOrDefault(request =>
            request.Value.kind == VIEM_EX_FRONTEND_MESSAGE && request.Text.Length > 0)?.Text;
        Finish(status, outcome, diagnostic);
        if (effects != null && publish) Effects?.Invoke(effects);
        return effects;
    }
    public void Key(uint kind, uint codepoint = 0, uint modifiers = 0) => Send((context, outcome, effects) =>
    {
        var input = new ViemKeyInput(); input.kind = kind; input.codepoint = codepoint; input.modifiers = modifiers;
        return viem_core_view_send_key_with_host_context(Document.Handle, Id, &input, context, outcome, effects);
    }, plainClipboard: kind == VIEM_KEY_PASTE_CLIPBOARD_MATCHING_STYLE);
    public void Text(string text) => Send((context, outcome, effects) =>
    {
        byte[] bytes = Encoding.UTF8.GetBytes(text);
        fixed (byte* p = bytes) return viem_core_view_send_text_with_host_context(Document.Handle, Id, p, (ulong)bytes.Length, context, outcome, effects);
    });
    private static bool enteredGui;
#if DEBUG
    internal static bool EnteredGuiForTesting { get => enteredGui; set => enteredGui = value; }
#endif
    private (ulong Token, string? Next)? startupContinuation;
    private TaskCompletionSource? startupCompletion;
    internal Task StartupComplete => startupCompletion?.Task ?? Task.CompletedTask;
    public void ResumeScript(ulong token, bool success)
    {
        if (Id == 0 || Document.Handle == 0) return;
        var pending = startupContinuation;
        bool startup = pending?.Token == token;
        try {
            var effects = Send((c, o, e) => viem_core_view_resume_script(Document.Handle, Id, token, success ? 1u : 0u, c, o, e),
                publish: !startup);
            if (startup) ContinueStartup(effects, success ? pending?.Next : null);
        } catch {
            if (startup) FinishStartup();
            throw;
        }
    }
    public void TakeStartupEffects(bool applyApplicationOptions)
    {
        var effects = SendEffects((o, e) => viem_core_view_take_startup_effects(Document.Handle, Id, o, e), publish: false);
        if (effects != null && !applyApplicationOptions) effects = effects with { Requests = effects.Requests.Where(request =>
            (request.Value.flags & VIEM_EX_FRONTEND_STARTUP_APPLICATION) == 0).ToArray() };
        string? next = enteredGui ? null : "VimEnter";
        enteredGui = true;
        try { ContinueStartup(effects, next); }
        catch { FinishStartup(); throw; }
    }
    // A host option can suspend a handler until the dispatcher resumes
    // its script. Finish that handler before sending the next enter event.
    private void ContinueStartup(HostEffects? effects, string? next)
    {
        while (true) {
            if (effects?.Requests.LastOrDefault(r => r.Value.kind == VIEM_EX_FRONTEND_SCRIPT_CONTINUATION) is { } continuation) {
                startupCompletion ??= new(TaskCreationOptions.RunContinuationsAsynchronously);
                startupContinuation = (continuation.Value.window_count, next);
                Effects?.Invoke(effects);
                return;
            }
            if (effects != null) Effects?.Invoke(effects);
            if (next == null || Id == 0) break;
            effects = FireAutocmd(next);
            next = next == "VimEnter" ? "GUIEnter" : null;
        }
        FinishStartup();
    }
    private void FinishStartup()
    {
        startupContinuation = null;
        startupCompletion?.TrySetResult();
    }
    public void FlushMapping() => Send((c, o, e) => viem_core_view_flush_mapping_with_host_context(Document.Handle, Id, c, o, e));
    public void Command(string keys) { foreach (var rune in keys.EnumerateRunes()) Key(VIEM_KEY_CHARACTER, (uint)rune.Value); }
    public void Ex(string command) { Key(VIEM_KEY_ESCAPE); Command(":"); Text(command); Key(VIEM_KEY_ENTER); }
    public void CopyOrCut(bool cut)
    {
        if (cut) SelectionCommand("\"+d");
        else if (HasSelection) Key(VIEM_KEY_COPY_SELECTION);
    }
    public void SelectionCommand(string command)
    {
        if (!HasSelection) return;
        // Native actions operate on the selection; their command spelling
        // must not become replacement text in Select mode.
        if (IsTextSelection) Key(VIEM_KEY_CONTROL_CHARACTER, 'o');
        Command(command);
    }
    public bool NativeActionAvailable(uint action) {
        ulong mask = 0; Check(viem_core_view_native_actions(Document.Handle, Id, &mask), "Read action availability");
        return (mask & (1UL << (int)action)) != 0;
    }
    public void NativeAction(uint action, uint origin = VIEM_SELECTION_ORIGIN_KEY, uint returnMode = 0) =>
        SendEffects((outcome, effects) => viem_core_view_native_action(Document.Handle, Id, action, origin, returnMode, outcome, effects));
    public void SetSelectionOrigin(uint origin, uint returnMode = VIEM_MODE_NORMAL) => Apply(o => viem_core_view_set_selection_origin(Document.Handle, Id, origin,
        returnMode is VIEM_MODE_INSERT or VIEM_MODE_REPLACE ? returnMode : VIEM_MODE_NORMAL, o));
    public void Paste(bool plain = false)
    {
        var presentation = Presentation;
        if (presentation.mode == VIEM_MODE_COMMAND_LINE)
        {
            var prompt = Prompt();
            EditPrompt(prompt, Math.Min(prompt.Anchor, prompt.Active), Math.Max(prompt.Anchor, prompt.Active), Clipboard.Text);
            return;
        }
        Key(plain ? VIEM_KEY_PASTE_CLIPBOARD_MATCHING_STYLE : VIEM_KEY_PASTE_CLIPBOARD);
    }
    internal delegate uint Operation(ViemCoreOutcome* outcome);
    internal void Apply(Operation operation, bool notify = true)
    { var outcome = new ViemCoreOutcome(); uint status; using (Diagnostics.InputPerformance.Measure("core.operation")) status = operation(&outcome); Finish(status, outcome, notify: notify); }
    private void Finish(uint status, ViemCoreOutcome outcome, string? diagnostic = null, bool notify = true)
    {
        Check(status, Provider.LastError ?? "Editor operation"); Outcome = outcome;
        if ((outcome.flags & VIEM_OUTCOME_DOCUMENT_CHANGED) != 0) Document.NotifySourceChanged();
        else if (notify) Changed?.Invoke();
        BackgroundLayout.Update();
        TableWidthRefinement.Update();
        // Search pattern/options are shared by the buffer's views even when
        // the command does not edit source or move another pane's caret.
        Document.NotifyPendingViewWorkChanged();
        if (outcome.command_status == VIEM_COMMAND_STATUS_READ_ONLY) throw new InvalidOperationException("E45: readonly option is set (use ! to override)");
        if (outcome.command_status == VIEM_COMMAND_STATUS_ERROR) throw new InvalidOperationException(diagnostic ?? "The command could not be completed.");
    }
    internal void TableWidthsChanged() { Changed?.Invoke(); TableWidthRefinement.Update(); }
    // Speculative layout completed a window and published an exact extent.
    internal void SpeculativeLayoutFinished() => Changed?.Invoke();
    public void RestorePosition(CoreView previous)
    {
        var state = new ViemViewRestoration();
        Check(viem_core_view_capture_restoration(previous.Document.Handle, previous.Id, &state), "Capture document position");
        var target = State;
        var captured = state;
        Apply(outcome => { var copy = captured; return viem_core_view_restore(Document.Handle, Id, target.document_id, target.document_revision, &copy, outcome); });
    }
    // The core owns the bounded deadline and current viewport identity.
    // Publication refreshes all panes; those secondary refreshes must not wait.
    public bool WaitForSyntax()
    {
        if (Document.IsPublishingSyntaxChange) return false;
        byte changed = 0;
        Check(viem_core_view_wait_for_syntax(Document.Handle, Id, &changed), "Prepare syntax paint");
        if (changed != 0) Document.PublishSyntaxChange();
        return changed != 0;
    }
    public void Refresh() => Apply(o => viem_core_view_state(Document.Handle, Id, o));
    public void Resize(float width, float height, bool notify = true)
    {
        var outcome = new ViemCoreOutcome();
        uint status;
        using (Diagnostics.InputPerformance.Measure("core.Resize"))
            status = viem_core_view_resize(Document.Handle, Id, Math.Max(1, width), Math.Max(1, height), &outcome);
        Finish(status, outcome, notify: notify);
    }
    public void Undo() => Apply(o => viem_core_view_undo(Document.Handle, Id, o));
    public void Redo() => Apply(o => viem_core_view_redo(Document.Handle, Id, o));
    public void SelectAll() => Apply(o => { var s = State; return viem_core_view_select_all(Document.Handle, Id, s.document_id, s.document_revision, o); });
    public void UseSelectionForFind()
    {
        var info = new ViemVisualSelectionInfo();
        Check(viem_core_view_visual_selection_info(Document.Handle, Id, &info), "Read find selection");
        UseSelectionForFind(info.identity);
    }
    internal void UseSelectionForFind(ViemVisualSelectionIdentity selection) => Apply(o => {
        var expected = selection;
        return viem_core_view_use_selection_for_find(Document.Handle, Id, &expected, o);
    });
    public void RevealSelection() => Apply(o => viem_core_view_reveal_selection(Document.Handle, Id, o));
    public void Wrap(bool value) => Apply(o => viem_core_view_set_wrap(Document.Handle, Id, value ? 1u : 0u, o));
    public uint CurrentLineMode => LineModeState.Mode;
    /// Fixed when the format always uses its line mode (Code uses physical source lines).
    public (uint Mode, bool Fixed) LineModeState
    {
        get
        {
            uint value = 0, isFixed = 0;
            Check(viem_core_view_line_mode(Document.Handle, Id, &value, &isFixed), "Read line mode");
            return (value, isFixed != 0);
        }
    }
    public float DefaultColumnWidth { get { float width = 0; Check(viem_core_view_default_column_width(Document.Handle, Id, &width), "Read default column width"); return width; } }
    public float DefaultLineHeight { get { float height = 0; Check(viem_core_view_default_line_height(Document.Handle, Id, &height), "Read default line height"); return height; } }
    public void LineMode(uint value) => Apply(o => viem_core_view_set_line_mode(Document.Handle, Id, value, o));
    public void GoToLine(ulong value) => Apply(o => { var s = State; return viem_core_view_go_to_line(Document.Handle, Id, s.document_id, s.document_revision, value, o); });
    public void Zoom(float scale)
    {
        // Let a diff peer apply the same scale before the zoomed pane refreshes.
        SetScale(scale, notify: false);
        try { ZoomChanged?.Invoke(scale); }
        finally { Changed?.Invoke(); }
    }
    internal void SetScale(float scale, bool notify = true) => Apply(o => viem_core_view_set_scale(Document.Handle, Id, scale, o), notify);
    public void StepZoom(bool increase) { float target = 1; Check(viem_core_adjacent_zoom_scale(Viewport.scale, increase ? 1u : 0u, &target), "Zoom"); Zoom(target); }
    public void Padding(float top, float left, float bottom, float right) { Check(viem_core_view_set_padding(Document.Handle, Id, top, left, bottom, right), "Set margins"); Refresh(); }
    public void MarkdownAutodetect(bool enabled) => Check(viem_core_view_set_markdown_autodetect(Document.Handle, Id, enabled ? 1u : 0u), "Markdown typing");
    public void SmartQuotes(bool enabled) => Check(viem_core_view_set_smart_quotes(Document.Handle, Id, enabled ? 1u : 0u), "Smart quotes");
    public void SmartHome(bool enabled) => Check(viem_core_view_set_smart_home(Document.Handle, Id, enabled ? 1u : 0u), "Smart Home");
    public void VisibleWhitespace(bool enabled) { Check(viem_core_view_set_visible_whitespace(Document.Handle, Id, (byte)(enabled ? 1 : 0)), "Visible whitespace"); Refresh(); }
    public void AlignIndentsToPreviousLine(bool enabled) { Check(viem_core_view_set_align_indents_to_previous_line(Document.Handle, Id, (byte)(enabled ? 1 : 0)), "Align indents to previous line"); Refresh(); }
    public void Scroll(float left, float top)
    {
        var state = Viewport;
        Apply(o => {
            var request = new ViemViewportOrigin(); request.flags = VIEM_VIEWPORT_ORIGIN_HAS_TOP;
            request.left = Math.Max(0, left); request.top = Math.Max(0, top);
            request.expected_document_id = state.document_id; request.expected_document_revision = state.document_revision;
            request.expected_layout_revision = state.layout_revision; request.expected_configuration_generation = state.configuration_generation;
            request.expected_measurement_environment_id = state.measurement_environment_id; request.expected_metrics_generation = state.metrics_generation;
            return viem_core_view_set_viewport_origin(Document.Handle, Id, &request, o);
        });
    }
    public void PreparePointerSelection()
    {
        var completion = Completion();
        if ((completion.Info.flags & VIEM_COMPLETION_ACTIVE) != 0) AcceptCompletion(completion, (int)completion.Info.selected_index);
        if (Composing) CancelComposition();
    }
    public bool RowSelectionHitTest(ViemLayoutSnapshotIdentity identity, float x, float y)
    {
        var viewport = Viewport; uint hit = 0;
        Check(viem_core_view_row_selection_hit_test(Document.Handle, Id, &identity, x + viewport.left, y + viewport.top, &hit), "Read row selection margin");
        return hit != 0;
    }
    public void SelectPointerRow(float y, bool extend = false)
    {
        PreparePointerSelection();
        var info = LayoutInfo(); var viewport = Viewport;
        Apply(o => { var identity = info.identity; return viem_core_view_select_pointer_row(Document.Handle, Id, &identity, y + viewport.top, extend ? 1u : 0u, o); });
    }
    public void Place(float x, float y, bool extend = false, bool wholeWords = false)
    {
        var request = PointerHitRequest(x, y);
        request.flags = extend ? 0 : VIEM_LAYOUT_HIT_TEST_POINTER_DOWN;
        var point = new ViemLayoutCaretPoint(); Check(viem_core_view_layout_hit_test(Document.Handle, Id, &request, &point), "Place cursor");
        Place(point.text_offset, point.affinity, point.document_revision, extend, wholeWords, beginPointerGesture: !extend && !wholeWords);
    }
    public ViemLayoutHitTestRequest PointerHitRequest(float x, float y)
    {
        var viewport = Viewport;
        return new() { identity = LayoutInfo().identity, x = x + viewport.left, y = y + viewport.top };
    }
    public void PasteAtPointer(ViemLayoutHitTestRequest request) => Send((context, outcome, effects) =>
    {
        var target = request;
        return viem_core_view_paste_at_pointer(Document.Handle, Id, &target, context, outcome, effects);
    });
    public void Place(ulong offset, uint affinity, ulong revision, bool extend = false, bool wholeWords = false, bool beginPointerGesture = false) => Apply(o =>
    {
        var request = new ViemPlaceCursor(); request.text_offset = offset; request.affinity = affinity; request.document_revision = revision; request.flags = (extend ? VIEM_PLACE_CURSOR_EXTEND_SELECTION : 0) | (wholeWords ? VIEM_PLACE_CURSOR_WORD_SELECTION : 0) | (beginPointerGesture ? VIEM_PLACE_CURSOR_BEGIN_POINTER_GESTURE : 0);
        return viem_core_view_place_cursor(Document.Handle, Id, &request, o);
    });
    public string CommandLine()
    {
        var info = new ViemCommandLineInfo(); Check(viem_core_view_command_line_info(Document.Handle, Id, &info), "Read prompt");
        var identity = info.identity;
        var bytes = Copy((p, n, r) => { var expected = identity; var result = new ViemCommandLineInfo(); uint s = viem_core_view_copy_command_line(Document.Handle, Id, &expected, p, n, &result); *r = result.utf8_length; return s; });
        return (identity.kind switch { 1 => ":", 2 => "/", 3 => "?", 4 => "=", _ => "" }) + Encoding.UTF8.GetString(bytes);
    }
    public string SubstitutePrompt() => Encoding.UTF8.GetString(Copy((p, n, r) => viem_core_view_copy_substitute_confirmation(Document.Handle, Id, p, n, r)));
    public void Poll()
    {
        byte pending = 0;
        Check(viem_core_view_search_work_pending(Document.Handle, Id, &pending), "Read search progress");
        byte changed = 0;
        if (pending != 0) { Check(viem_core_view_poll_search(Document.Handle, Id, &changed), "Update search"); if (changed != 0) Changed?.Invoke(); }
        var completion = new ViemCompletionInfo();
        Check(viem_core_view_completion_info(Document.Handle, Id, &completion), "Read completion");
        if ((completion.flags & VIEM_COMPLETION_SEARCHING) != 0) { Check(viem_core_view_poll_completion(Document.Handle, Id, &changed), "Update completion"); if (changed != 0) Changed?.Invoke(); }
        SynchronizePendingWork();
    }
    private void AdvancePendingWork(DispatcherQueueTimer sender, object args)
    {
        if (Id == 0 || Document.Handle == 0) return;
        try { Poll(); }
        catch (Exception error) { pendingWork.Stop(); PendingWorkError = error.ToString(); BackgroundWorkFailed?.Invoke(error); }
    }
    // Search/completion may have bounded incremental work, but an ordinary
    // inactive view needs no clock. Mutations and shared-document changes
    // restart this one-shot only when the core reports actual pending work.
    private void SynchronizePendingWork()
    {
        if (Id == 0 || Document.Handle == 0) { pendingWork.Stop(); return; }
        byte search = 0;
        Check(viem_core_view_search_work_pending(Document.Handle, Id, &search), "Read search progress");
        var completion = new ViemCompletionInfo();
        Check(viem_core_view_completion_info(Document.Handle, Id, &completion), "Read completion");
        if (search != 0 || (completion.flags & VIEM_COMPLETION_SEARCHING) != 0)
        {
            if (!pendingWork.IsRunning) pendingWork.Start();
        }
        else pendingWork.Stop();
    }
#if DEBUG
    internal bool PendingWorkScheduledForTesting => pendingWork.IsRunning;
#endif
    public void Dispose()
    {
        if (Id == 0) return;
        startupCompletion?.TrySetCanceled();
        if (ownsClipboard) Clipboard.Dispose();
        pendingWork.Stop();
        pendingWork.Tick -= AdvancePendingWork;
        Document.Changed -= SynchronizePendingWork;
        Document.PendingViewWorkChanged -= SynchronizePendingWork;
        BackgroundLayout.Dispose();
        TableWidthRefinement.Dispose();
        Check(viem_core_view_remove(Document.Handle, Id), "Close pane"); Id = 0; Provider.Dispose();
        Disposed?.Invoke();
    }
}
