using Viem.Windows.Interop;
using Viem.Windows.Rendering;
using static Viem.Windows.Interop.Native;
using static Viem.Windows.Interop.Abi;

namespace Viem.Windows.Core;

internal readonly record struct StyleKey(uint Namespace, string Id);

internal sealed record StyleDefinition(ViemStyleDefinition Native, string Id, string Name, string Parent, string Next, Dictionary<uint, ViemStyleProperty> Properties)
{
    public override string ToString() => Name;
    public uint Namespace => Native.namespace_id;
    public uint? ParentVariant => Native.parent_variant == 0 ? null : Native.parent_variant;
    public StyleKey Key => new(Namespace, Id);
    public bool Has(uint capability) => (Native.capabilities & capability) != 0;
    public bool Declares(uint property) => Properties.TryGetValue(property, out var p) && (p.flags & VIEM_STYLE_PROPERTY_DECLARED) != 0;
    public ViemStyleValue Value(uint property) => Properties.TryGetValue(property, out var p) ? p.effective : default;
    public static bool IsBorderColor(uint property) => property is VIEM_STYLE_PROPERTY_BLOCK_BORDER_LEFT_COLOR
        or VIEM_STYLE_PROPERTY_BLOCK_BORDER_RIGHT_COLOR or VIEM_STYLE_PROPERTY_BLOCK_BORDER_TOP_COLOR or VIEM_STYLE_PROPERTY_BLOCK_BORDER_BOTTOM_COLOR;
    public bool UsesTextColor(uint property) => IsBorderColor(property) && (!Properties.TryGetValue(property, out var value)
        || !Declares(property) && value.contributor_style_id.length == 0 && value.contributor_kind == VIEM_STYLE_CONTRIBUTOR_ENGINE_EMERGENCY);
    public bool UsesThemeForeground => !Properties.TryGetValue(VIEM_STYLE_PROPERTY_CHARACTER_FOREGROUND, out var property)
        || (!Declares(VIEM_STYLE_PROPERTY_CHARACTER_FOREGROUND) && property.contributor_style_id.length == 0
            && property.contributor_kind == VIEM_STYLE_CONTRIBUTOR_ENGINE_EMERGENCY);
}
internal sealed record StyleSheet(ViemStyleSheetIdentity Identity, StyleDefinition[] Styles, byte[] Strings, ViemStyleValueItem[] Items)
{
    public string[] StringList(ViemStyleValue value) => value.kind == VIEM_STYLE_VALUE_STRING_LIST
        ? Items.Skip(checked((int)value.first_item)).Take(checked((int)value.item_count)).Select(i => Text(Strings, i.@string)).ToArray() : [];
    public string String(ViemStyleValue value) => value.kind == VIEM_STYLE_VALUE_STRING_LIST && value.item_count > 0
        ? Text(Strings, Items[checked((int)value.first_item)].@string) : Text(Strings, value.@string);
}

internal sealed unsafe partial class CoreView
{
    private StyleSheet? cachedStyles;
    private StyleSheet? cachedPlainGutterStyles;
    private StyleSheet? cachedGutterStyles;
    private uint cachedGutterLayer;
    public StyleDefinition[] ParentCandidates(StyleSheet sheet, StyleDefinition child)
    {
        using var arena = new NativeArena();
        var id = arena.Utf8(child.Id);
        var bytes = Copy((data, capacity, required) => {
            var identity = sheet.Identity;
            return viem_core_style_parent_candidates(identity.document_id == 0 ? 0 : Document.Handle,
                &identity, child.Namespace, id, data, capacity, required);
        });
        using var result = System.Text.Json.JsonDocument.Parse(bytes);
        var ids = result.RootElement.EnumerateArray().Select(v => v.GetString()).ToHashSet();
        return sheet.Styles.Where(s => s.Namespace == child.Namespace && ids.Contains(s.Id)).ToArray();
    }
    // Opening and idle caret following share the macOS named-style policy.
    // Query only retained core assignments/runs, never typography or syntax work.
    public StyleKey? CurrentStyleEditorKey(StyleSheet sheet)
    {
        var state = State;
        var info = new ViemSelectedStylesInfo();
        uint status = viem_core_view_selected_styles_export(Document.Handle, Id, state.document_revision, &info, null, 0);
        if (status != VIEM_STATUS_BUFFER_TOO_SMALL) Check(status, "Read selected styles");
        var bytes = new byte[checked((int)(info.paragraph_id_bytes + info.character_id_bytes))];
        fixed (byte* p = bytes) Check(viem_core_view_selected_styles_export(Document.Handle, Id, state.document_revision, &info, p, (ulong)bytes.Length), "Read selected styles");
        if (info.document_id != state.document_id || info.document_revision != state.document_revision
            || info.style_sheet_revision != sheet.Identity.style_sheet_revision
            || (!UsesGlobalStyles && (sheet.Identity.document_id != state.document_id || sheet.Identity.document_revision != state.document_revision))) return null;
        int split = checked((int)info.paragraph_id_bytes);
        string paragraph = System.Text.Encoding.UTF8.GetString(bytes.AsSpan(0, split));
        string character = System.Text.Encoding.UTF8.GetString(bytes.AsSpan(split));
        if ((info.flags & VIEM_SELECTED_STYLE_CHARACTER_MIXED) == 0 && character.Length > 0
            && sheet.Styles.Any(s => s.Id == character && s.Namespace == 2)) return new(2, character);
        if ((info.flags & VIEM_SELECTED_STYLE_PARAGRAPH_MIXED) == 0 && paragraph.Length > 0
            && sheet.Styles.Any(s => s.Id == paragraph && s.Namespace == 1)) return new(1, paragraph);
        return null;
    }
    public bool UsesGlobalStyles => State.format == VIEM_FORMAT_CODE;
    public ViemLogicalSelectionIdentity LogicalSelection()
    { var value = new ViemLogicalSelectionIdentity(); Check(viem_core_view_list_selection(Document.Handle, Id, &value), "Read formatting selection"); return value; }
    public ViemSemanticStylePresentation SemanticStyle(uint style)
    { var value = new ViemSemanticStylePresentation(); Check(viem_core_view_semantic_style_presentation(Document.Handle, Id, style, &value), "Read formatting"); return value; }
    public void ToggleSemantic(uint style)
    {
        var presentation = SemanticStyle(style);
        Apply(o => { var request = new ViemSetSemanticStyle(); request.style = style; request.enabled = presentation.state == VIEM_SEMANTIC_STYLE_STATE_ON ? 0u : 1u; request.expected_selection = presentation.selection;
            return viem_core_view_set_semantic_style(Document.Handle, Id, &request, o); });
        FormattingContextChanged?.Invoke();
    }
    /// <summary>Only requested actions (bits <c>1 &lt;&lt; action</c>) are evaluated.</summary>
    public FormattingActions Formatting(ulong requested = ulong.MaxValue)
    { var value = new ViemFormattingActions(); Check(viem_core_view_formatting_actions(Document.Handle, Id, requested, &value), "Read formatting actions"); return new(value); }
    public uint InlinePropertyState(uint property)
    { uint state = 0; Check(viem_core_view_inline_property_state(Document.Handle, Id, property, &state), "Read character formatting"); return state; }
    public uint UnderlineState() => InlinePropertyState(VIEM_STYLE_PROPERTY_CHARACTER_UNDERLINE);
    public uint SuperscriptState() => InlinePropertyState(VIEM_STYLE_PROPERTY_CHARACTER_SUPERSCRIPT);
    public uint SubscriptState() => InlinePropertyState(VIEM_STYLE_PROPERTY_CHARACTER_SUBSCRIPT);
    public void ToggleInlineProperty(uint property)
    {
        var selection = LogicalSelection();
        byte enabled = InlinePropertyState(property) != VIEM_SEMANTIC_STYLE_STATE_ON ? (byte)1 : (byte)0;
        Apply(o => { var expected = selection; return viem_core_view_set_inline_property(Document.Handle, Id, &expected, property, enabled, o); });
        FormattingContextChanged?.Invoke();
    }
    public void ToggleUnderline() => ToggleInlineProperty(VIEM_STYLE_PROPERTY_CHARACTER_UNDERLINE);
    public void ToggleSuperscript() => ToggleInlineProperty(VIEM_STYLE_PROPERTY_CHARACTER_SUPERSCRIPT);
    public void ToggleSubscript() => ToggleInlineProperty(VIEM_STYLE_PROPERTY_CHARACTER_SUBSCRIPT);
    public uint StrikethroughState()
    { uint state = 0; Check(viem_core_view_strikethrough_state(Document.Handle, Id, &state), "Read strikethrough"); return state; }
    public void ToggleStrikethrough()
    {
        var selection = LogicalSelection();
        byte enabled = StrikethroughState() != VIEM_SEMANTIC_STYLE_STATE_ON ? (byte)1 : (byte)0;
        Apply(o => { var expected = selection; return viem_core_view_set_strikethrough(Document.Handle, Id, &expected, enabled, o); });
        FormattingContextChanged?.Invoke();
    }
    public static ViemStyleEditValue Number(float number) { var v = new ViemStyleEditValue(); v.kind = VIEM_STYLE_VALUE_FLOAT; v.number = number; return v; }
    public static ViemStyleEditValue Enum(uint kind, uint value) { var v = new ViemStyleEditValue(); v.kind = kind; v.enum_value = value; return v; }
    public void SetParagraph(uint level) => Apply(o => { var r = new ViemSetParagraphStyle(); r.level = level; r.expected_selection = LogicalSelection(); return viem_core_view_set_paragraph_style(Document.Handle, Id, &r, o); });
    public void SetBlockQuote(bool enabled) => Apply(o => { var r = new ViemSetBlockQuote(); r.enabled = enabled ? 1u : 0u; r.expected_selection = LogicalSelection(); return viem_core_view_set_block_quote(Document.Handle, Id, &r, o); });
    /// <summary>A VIEM_ALERT_* kind; VIEM_ALERT_NONE turns selected alerts back into plain quotes.</summary>
    public void SetAlert(uint kind) => Apply(o => { var r = new ViemSetAlert(); r.kind = kind; r.expected_selection = LogicalSelection(); return viem_core_view_set_alert(Document.Handle, Id, &r, o); });
    public void SetList(uint style) => Apply(o => { var r = new ViemSetListStyle(); r.style = style; r.expected_selection = LogicalSelection(); return viem_core_view_set_list_style(Document.Handle, Id, &r, o); });
    public void IndentList(bool unindent) => Apply(o => { var r = new ViemListIndent(); r.unindent = unindent ? 1u : 0u; r.expected_selection = LogicalSelection(); return viem_core_view_indent_list(Document.Handle, Id, &r, o); });
    public void InsertListParagraph()
    {
        // Native actions accept the preview before capturing a revision-bound target.
        var completion = Completion();
        if ((completion.Info.flags & VIEM_COMPLETION_ACTIVE) != 0)
            AcceptCompletion(completion, (int)completion.Info.selected_index);
        Apply(o => { var selection = LogicalSelection(); return viem_core_view_insert_list_paragraph(Document.Handle, Id, &selection, o); });
    }
    public uint ListCapabilities() { var selection = LogicalSelection(); uint caps = 0; Check(viem_core_view_list_indent_capabilities(Document.Handle, Id, &selection, &caps), "Read list actions"); return caps; }
    public void SetEncoding(uint encoding) => SendEffects((o, e) => { var state = State; var r = new ViemSetEncoding(); r.document_id = state.document_id; r.document_revision = state.document_revision; r.encoding = encoding; return viem_core_view_set_encoding_with_effects(Document.Handle, Id, &r, o, e); });
    public void FileFormat(uint format) => Apply(o => { var state = State; var r = new ViemSetFileFormat(); r.document_id = state.document_id; r.document_revision = state.document_revision; r.file_format = format; return viem_core_view_set_file_format(Document.Handle, Id, &r, o); });
    public ViemStyleSheetIdentity StyleIdentity()
    {
        var identity = new ViemStyleSheetIdentity();
        Check(viem_core_style_sheet_identity(UsesGlobalStyles ? 0 : Document.Handle, &identity), "Read style identity");
        return identity;
    }
#if DEBUG
    internal int StyleExports { get; private set; }
#endif
    private ref StyleSheet? StyleCache(uint gutterUnderlay)
    {
        if (gutterUnderlay == 0) return ref cachedStyles;
        if (gutterUnderlay == VIEM_LINE_NUMBER_PLAIN) return ref cachedPlainGutterStyles;
        if (cachedGutterLayer != gutterUnderlay) {
            cachedGutterStyles = null;
            cachedGutterLayer = gutterUnderlay;
        }
        return ref cachedGutterStyles;
    }
    public StyleSheet Styles(ViemStyleSheetIdentity? expected = null, uint gutterUnderlay = 0)
    {
        ref var cache = ref StyleCache(gutterUnderlay);
        // Toolbar callers already queried the exact identity with selected styles.
        // Avoid exporting and allocating the catalogue on every cursor move.
        if (expected is { } identityKey && cache is { } cached && cached.Identity.Equals(identityKey)) return cached;
        var actual = StyleIdentity();
        if (cache is { } retained && retained.Identity.Equals(actual)) return retained;
#if DEBUG
        StyleExports++;
#endif
        ulong handle = UsesGlobalStyles ? 0 : Document.Handle;
        var info = new ViemStyleSheetInfo(); Check(viem_core_style_sheet_info(handle, gutterUnderlay, &info), "Read styles");
        var definitions = new ViemStyleDefinition[checked((int)info.definition_count)];
        var properties = new ViemStyleProperty[checked((int)info.property_count)];
        var items = new ViemStyleValueItem[checked((int)info.value_item_count)];
        var dependencies = new ViemStyleDependency[checked((int)info.dependency_count)];
        var strings = new byte[checked((int)info.string_bytes)]; var identity = info.identity;
        fixed (ViemStyleDefinition* d = definitions) fixed (ViemStyleProperty* p = properties) fixed (ViemStyleValueItem* v = items) fixed (ViemStyleDependency* r = dependencies) fixed (byte* s = strings)
            Check(viem_core_copy_style_sheet(handle, gutterUnderlay, &identity, d, (ulong)definitions.Length, p, (ulong)properties.Length, v, (ulong)items.Length, r, (ulong)dependencies.Length, s, (ulong)strings.Length, &info), "Copy styles");
        return cache = new(identity, definitions.Select(d => new StyleDefinition(d, Abi.Text(strings, d.stable_id), Abi.Text(strings, d.display_name), Abi.Text(strings, d.parent_id), Abi.Text(strings, d.next_style_id),
            properties.Skip(checked((int)d.first_property)).Take(checked((int)d.property_count)).ToDictionary(p => p.property))).ToArray(), strings, items);
    }
    public void EditStyle(StyleDefinition style, uint operation, uint property, ViemStyleEditValue value, ViemStyleEditGroup? group = null)
    {
        // Clear operations still require a sized, empty ABI value, including
        // relationship clears whose UI previously supplied a string value.
        if (operation is VIEM_STYLE_EDIT_CLEAR_DECLARATION or VIEM_STYLE_EDIT_CLEAR_PARENT or VIEM_STYLE_EDIT_CLEAR_NEXT_STYLE) value = new ViemStyleEditValue();
        using var arena = new NativeArena(); var request = new ViemStyleEdit(); request.identity = StyleIdentity();
        request.namespace_id = style.Namespace; request.style_id = arena.Utf8(style.Id); request.operation = operation; request.property = property; request.value = value;
        if (UsesGlobalStyles) { var info = new ViemStyleSheetInfo(); Check(viem_code_edit_style(&request, &info), "Edit Code style"); Document.NotifyChanged(); Refresh(); }
        else { var copy = request; Apply(o => { var r = copy; if (group is { } token) return viem_core_view_edit_style_in_group(Document.Handle, Id, &token, &r, o); return viem_core_view_edit_style(Document.Handle, Id, &r, o); }); }
    }
    public ViemStyleEditGroup? BeginStyleEditGroup()
    {
        if (UsesGlobalStyles) return null;
        var identity = StyleIdentity(); var token = new ViemStyleEditGroup();
        Check(viem_core_view_begin_style_edit_group(Document.Handle, Id, &identity, &token), "Begin style change");
        return token;
    }
    public void EndStyleEditGroup(ViemStyleEditGroup? group)
    {
        if (Id == 0 || group is not { } token) return;
        uint status = viem_core_view_end_style_edit_group(Document.Handle, Id, &token);
        // Ordinary editor commands (including undo) already finalize the group.
        if (status != VIEM_STATUS_INVALID_STYLE_EDIT_GROUP) Check(status, "End style change");
    }
    public void EditStyleFont(StyleDefinition style, string[] families, FontFace? face, Dictionary<string, float>? axes = null, string? subfamily = null)
    {
        string selectedFace = subfamily ?? face?.PortableStyle ?? "";
        if (face != null && families.Length > 0) families = new[] { face.PortableFamily }.Concat(families.Skip(1)).ToArray();
        if (axes == null) { axes = FontVariations.For(face).Defaults; if (face != null && axes.ContainsKey("wght")) axes["wght"] = face.Weight; }
        if (axes.Count > 64 || axes.Any(v => v.Key.Length != 4 || v.Key.Any(c => c < 32 || c > 126) || !float.IsFinite(v.Value)))
            throw new ArgumentException("Font axis tags must be four ASCII characters with finite coordinates.", nameof(axes));
        using var arena = new NativeArena();
        var items = families.Select(f => { var item = new ViemStyleEditValueItem(); item.kind = VIEM_STYLE_VALUE_ITEM_STRING; item.text = arena.Utf8(f); return item; }).ToArray();
        var value = new ViemStyleEditValue(); value.kind = VIEM_STYLE_VALUE_STRING_LIST; value.items = arena.Copy<ViemStyleEditValueItem>(items); value.item_count = (ulong)items.Length;
        ViemStyleEditGroup? group = null;
        if (!UsesGlobalStyles) { var identity = StyleIdentity(); var token = new ViemStyleEditGroup(); Check(viem_core_view_begin_style_edit_group(Document.Handle, Id, &identity, &token), "Begin font change"); group = token; }
        try {
            EditStyle(style, VIEM_STYLE_EDIT_SET_DECLARATION, VIEM_STYLE_PROPERTY_CHARACTER_FONT_FAMILIES, value, group);
            var faceValue = new ViemStyleEditValue(); faceValue.kind = VIEM_STYLE_VALUE_STRING; faceValue.text = arena.Utf8(selectedFace);
            EditStyle(style, VIEM_STYLE_EDIT_SET_DECLARATION, VIEM_STYLE_PROPERTY_CHARACTER_FONT_FACE, faceValue, group);
            var axisValue = new ViemStyleEditValue(); axisValue.kind = VIEM_STYLE_VALUE_STRING; axisValue.text = arena.Utf8(FontVariations.Encode(axes));
            EditStyle(style, VIEM_STYLE_EDIT_SET_DECLARATION, VIEM_STYLE_PROPERTY_CHARACTER_FONT_AXES, axisValue, group);
            uint weight = (uint)Math.Clamp(Math.Round(axes.GetValueOrDefault("wght", face?.Weight ?? 400)), 1, 1000);
            EditStyle(style, VIEM_STYLE_EDIT_SET_DECLARATION, VIEM_STYLE_PROPERTY_CHARACTER_WEIGHT, Enum(VIEM_STYLE_VALUE_UNSIGNED, weight), group);
        }
        finally { if (group is { } token) Check(viem_core_view_end_style_edit_group(Document.Handle, Id, &token), "End font change"); }
    }
    public void EditParentVariant(StyleDefinition style, uint variant) => EditStyleString(style,
        VIEM_STYLE_EDIT_SET_PARENT_VARIANT, 0, variant == VIEM_FORMAT_PLAIN_TEXT ? "text" : variant == VIEM_FORMAT_CODE ? "code" : "markdown");
    public void EditStyleString(StyleDefinition style, uint operation, uint property, string text, bool list = false)
    {
        using var arena = new NativeArena(); var value = new ViemStyleEditValue(); value.kind = list ? VIEM_STYLE_VALUE_STRING_LIST : VIEM_STYLE_VALUE_STRING; value.text = arena.Utf8(text);
        var item = new ViemStyleEditValueItem(); item.kind = VIEM_STYLE_VALUE_ITEM_STRING; item.text = value.text;
        if (list) { value.items = &item; value.item_count = 1; value.text = default; }
        EditStyle(style, operation, property, value);
    }
    public void AssignStyle(uint space, string id, ViemStyleSheetIdentity? expected = null)
    {
        using var arena = new NativeArena(); var slice = arena.Utf8(id); var identity = expected ?? StyleIdentity();
        Apply(o => { var r = new ViemAssignStyle(); r.@namespace = space; r.identity = identity; r.style_id = slice; r.expected_selection = LogicalSelection(); return viem_core_view_assign_style(Document.Handle, Id, &r, o); });
        FormattingContextChanged?.Invoke();
    }
    public string CreateCodeStyle(string name)
    {
        if (!UsesGlobalStyles) throw new InvalidOperationException("Only Code styles support new definitions.");
        using var arena = new NativeArena(); var r = new ViemCreateStyle(); r.@namespace = VIEM_STYLE_NAMESPACE_CHARACTER; r.identity = Styles().Identity;
        string id = "Style" + Guid.NewGuid().ToString("N");
        r.style_id = arena.Utf8(id); r.display_name = arena.Utf8(name);
        var info = new ViemStyleSheetInfo(); Check(viem_code_create_style(&r, &info), "Create style"); Document.NotifyChanged(); Refresh();
        return id;
    }
    public void MaterializeCodeStyle(string name)
    {
        if (!UsesGlobalStyles) throw new InvalidOperationException("Only Code styles support syntax definitions.");
        byte[] bytes = System.Text.Encoding.UTF8.GetBytes(name);
        var info = new ViemStyleSheetInfo();
        fixed (byte* value = bytes)
            Check(viem_code_materialize_style(value, (ulong)bytes.Length, &info), "Open syntax style");
        // This creates only a disposable implicit definition, with no theme
        // write, document transaction, settings undo or source-dirty change.
        cachedStyles = null;
    }
    public void DeleteStyle(StyleDefinition style)
    {
        using var arena = new NativeArena(); var r = new ViemDeleteStyle(); r.@namespace = style.Namespace; r.style_id = arena.Utf8(style.Id); r.identity = Styles().Identity;
        if (!UsesGlobalStyles) throw new InvalidOperationException("Only Code styles support removing definitions.");
        var info = new ViemStyleSheetInfo(); Check(viem_code_delete_style(&r, &info), "Delete style"); Document.NotifyChanged(); Refresh();
    }
    public byte[] ExportStyleDefaults() { ulong revision = Document.State.document_revision; return UsesGlobalStyles ? Copy(viem_code_export_style_json) : Copy((p, n, r) => viem_core_export_style_defaults(Document.Handle, revision, p, n, r)); }
    public void ReplaceCodeStyles(byte[] json)
    {
        if (!UsesGlobalStyles) throw new InvalidOperationException("Only Code Styles have shared defaults.");
        fixed (byte* bytes = json) Check(viem_code_replace_style_json(bytes, (ulong)json.Length), "Restore Code styles");
        Document.NotifyChanged(); Refresh();
    }
    public void DeclareEffectiveStyle(StyleDefinition style, uint property, StyleSheet sheet)
    {
        var effective = style.Value(property);
        if (property == VIEM_STYLE_PROPERTY_CHARACTER_FONT_FAMILIES) { EditStyleFont(style, sheet.StringList(effective), null); return; }
        var value = new ViemStyleEditValue(); value.kind = effective.kind; value.number = effective.number; value.enum_value = effective.enum_value; value.color = effective.color;
        // An absent background is a transparent declaration when overridden.
        if (property is VIEM_STYLE_PROPERTY_CHARACTER_BACKGROUND or VIEM_STYLE_PROPERTY_BLOCK_BACKGROUND && effective.kind == VIEM_STYLE_VALUE_NONE) value.kind = VIEM_STYLE_VALUE_COLOR;
        EditStyle(style, VIEM_STYLE_EDIT_SET_DECLARATION, property, value);
    }
}
