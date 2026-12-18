using System.Text.Json;
using System.Text.Json.Nodes;
using Viem.Windows.Core;
using static Viem.Windows.Interop.Native;

namespace Viem.Windows.Shell;

internal sealed partial class Preferences
{
    private JsonObject activeTheme = new();
    private ThemeStyles? activeStyles;
    private ThemeStyles ActiveStyles => activeStyles ??= new(StyleVariants(activeTheme));
    private readonly Dictionary<CoreDocument, string> themeDocuments = [];
    private readonly Dictionary<CoreDocument, byte[]> appliedDocumentStyles = [];
    private bool applyingTheme;
    private byte[]? appliedCodeStyles;
    private ulong appliedCodeRevision;
    public event Action? ThemesChanged;
    public string? SelectedTheme { get; private set; }
    public string ThemeDisplayName => SelectedTheme ?? "Default";
    public string ThemesDirectory => Path.Combine(DirectoryPath, "themes");
    public string? SelectedThemePath { get; private set; }
    private static byte[] ThemeBytes(JsonNode value) => JsonSerializer.SerializeToUtf8Bytes(value, FrontendJsonContext.Indented.JsonNode);
    private static JsonObject DefaultTheme() => JsonNode.Parse(CoreThemes.Defaults())!.AsObject();
#if DEBUG
    internal bool MatchesBuiltInThemeForTesting => JsonNode.DeepEquals(activeTheme, DefaultTheme());
#endif
    private string ThemePath(string name) { CoreThemes.ValidateName(name); return Path.Combine(ThemesDirectory, name + ".json"); }
    internal sealed record ThemeFile(string Name, string Path) { public override string ToString() => Name; }
    public ThemeFile[] ThemeFiles => Directory.Exists(ThemesDirectory)
        ? Directory.EnumerateFiles(ThemesDirectory).Where(path => (File.GetAttributes(path) & FileAttributes.Directory) == 0)
            .Select(path => new ThemeFile(System.IO.Path.GetFileName(path).EndsWith(".json", StringComparison.OrdinalIgnoreCase) ? System.IO.Path.GetFileName(path)[..^5] : System.IO.Path.GetFileName(path), path))
            .OrderBy(file => file.Name, StringComparer.OrdinalIgnoreCase).ThenBy(file => file.Name, StringComparer.Ordinal).ThenBy(file => file.Path, StringComparer.Ordinal).ToArray()
        : [];
    private static readonly string[] bundledThemeNames = ["Paper", "Midnight", "Midnight Mono", "Midnight Proportional", "Typewriter"];
    private string? CurrentBundledThemeName => bundledThemeNames.FirstOrDefault(name =>
        SelectedThemePath != null && System.IO.Path.GetFileName(SelectedThemePath) == name + ".json");
    public bool SelectedThemeIsBundled => CurrentBundledThemeName != null;
    private static byte[]? BundledThemeData(string name)
    {
        string bundled = Path.Combine(AppContext.BaseDirectory, "Resources", "themes", name + ".json");
        byte[] bytes;
        if (File.Exists(bundled)) {
            if (new FileInfo(bundled).Length > 20 * 1024 * 1024) throw new InvalidDataException("Theme is larger than 20 MiB.");
            bytes = File.ReadAllBytes(bundled);
        }
        else if (name is "Paper" or "Midnight") bytes = CoreThemes.Defaults(name == "Paper" ? VIEM_THEME_PRESET_PAPER : VIEM_THEME_PRESET_MIDNIGHT);
        else return null;
        CoreThemes.Validate(bytes);
        return bytes;
    }
    // Only the Theme settings section calls this. Startup and catalogue queries
    // leave an existing profile's files alone.
    public void RestoreMissingBundledThemes()
    {
        if (!writable) throw new InvalidOperationException("The profile is not writable.");
        Directory.CreateDirectory(ThemesDirectory);
        foreach (string name in bundledThemeNames) {
            string path = ThemePath(name);
            if (File.Exists(path) || Directory.Exists(path)) continue;
            if (BundledThemeData(name) is not { } bytes) continue;
            string temporary = Path.Combine(DirectoryPath, ".theme-" + Guid.NewGuid().ToString("N") + ".tmp");
            try {
                using (var output = new FileStream(temporary, FileMode.CreateNew, FileAccess.Write, FileShare.None)) { output.Write(bytes); output.Flush(true); }
                try { File.Move(temporary, path); PublishThemeNames(); }
                catch (IOException) when (File.Exists(path)) { continue; }
                if (SelectedThemePath == path) PublishTheme(JsonNode.Parse(bytes)!.AsObject(), SelectedTheme, () => { }, path);
            }
            finally { if (File.Exists(temporary)) File.Delete(temporary); }
        }
    }
    public void RevertTheme()
    {
        string name = CurrentBundledThemeName ?? throw new InvalidOperationException("The selected theme has no bundled original.");
        byte[] bytes = BundledThemeData(name) ?? throw new FileNotFoundException("The bundled theme is unavailable.");
        string path = SelectedThemePath!;
        PublishTheme(JsonNode.Parse(bytes)!.AsObject(), SelectedTheme, () => AtomicWrite(path, bytes), path);
    }
    public string[] ThemeNames => ThemeFiles.Select(file => file.Name).ToArray();
    private ThemeFile FindTheme(string name) => ThemeFiles.FirstOrDefault(file => file.Name == name)
        ?? ThemeFiles.FirstOrDefault(file => string.Equals(file.Name, name, StringComparison.OrdinalIgnoreCase))
        ?? throw new FileNotFoundException("Theme was not found.");
    private JsonObject ReadThemeFile(string path)
    {
        if (new FileInfo(path).Length > 20 * 1024 * 1024) throw new InvalidDataException("Theme is larger than 20 MiB.");
        byte[] bytes = File.ReadAllBytes(path); CoreThemes.Validate(bytes);
        return JsonNode.Parse(bytes)!.AsObject();
    }
    private void ThemeWarning(string message) => Error = Error == null ? message : Error + Environment.NewLine + message;
    private void InitializeThemes(bool hadConfiguration)
    {
        activeTheme = DefaultTheme();
        try
        {
            bool fresh = !hadConfiguration && ThemeNames.Length == 0;
            if (fresh && writable)
            {
                foreach (string name in bundledThemeNames)
                    if (BundledThemeData(name) is { } bytes) AtomicWrite(ThemePath(name), bytes);
                Update(candidate => SetThemeSelection(candidate, "Midnight", ThemePath("Midnight")), notify: false);
            }
            if (root["selectedTheme"] is JsonValue selection)
            {
                string requested = selection.GetValue<string>();
                var file = root["selectedThemeFile"] is JsonValue hint
                    ? ThemeFiles.FirstOrDefault(file => System.IO.Path.GetFileName(file.Path) == hint.GetValue<string>() && file.Name == requested)
                        ?? throw new FileNotFoundException("The selected theme file was not found.")
                    : FindTheme(requested);
                activeTheme = ReadThemeFile(file.Path); SelectedTheme = file.Name; SelectedThemePath = file.Path;
            }
        }
        catch (Exception error) { activeTheme = DefaultTheme(); SelectedTheme = null; SelectedThemePath = null; ThemeWarning(error.Message + " Using Default."); }
    }
    public static string StyleFamily(uint format) => format switch {
        VIEM_FORMAT_MARKDOWN => "markdown", VIEM_FORMAT_CODE => "code", _ => "text"
    };
    public byte[] ThemeStyleDefaults(uint format)
    {
        string family = StyleFamily(format);
        return ThemeBytes(activeTheme["styles"]?[family] ?? DefaultTheme()["styles"]![family]!);
    }
    // Each family can inherit from either of the others. Capture all three
    // together, including defaults omitted from a sparse theme. An explicit
    // empty replacement removes that family for the inspector's reset action.
    private static byte[] StyleVariants(JsonObject theme, string? replace = null, byte[]? ownStyles = null)
    {
        using var stream = new MemoryStream();
        using (var writer = new Utf8JsonWriter(stream)) {
            writer.WriteStartObject();
            JsonNode? defaults = null;
            foreach (string family in new[] { "text", "markdown", "code" }) {
                if (family == replace && ownStyles != null) {
                    if (ownStyles.Length > 0) {
                        writer.WritePropertyName(family);
                        writer.WriteRawValue(ownStyles);
                    }
                    continue;
                }
                var sheet = theme["styles"]?[family];
                if (sheet == null) {
                    defaults ??= DefaultTheme()["styles"]!;
                    sheet = defaults[family]!;
                }
                writer.WritePropertyName(family);
                sheet.WriteTo(writer);
            }
            writer.WriteEndObject();
        }
        return stream.ToArray();
    }

    // Only the immutable JSON crosses to the launch worker. PublicationOnly
    // lets the dispatcher compute a missing result without waiting or caching
    // a failed attempt. A new theme owns a separate set of results.
    private sealed class ThemeStyles
    {
        private readonly byte[] variants;
        private readonly Lazy<byte[]> text, markdown, code;
        private Task<StyleSheet?>? chrome;

        internal ThemeStyles(byte[] variants)
        {
            this.variants = variants;
            text = ContextFor(VIEM_FORMAT_PLAIN_TEXT);
            markdown = ContextFor(VIEM_FORMAT_MARKDOWN);
            code = ContextFor(VIEM_FORMAT_CODE);
        }

        internal bool Matches(byte[] input) => variants.AsSpan().SequenceEqual(input);

        private Lazy<byte[]> ContextFor(uint format) =>
            new(() => CoreThemes.StyleDefaults(format, variants), LazyThreadSafetyMode.PublicationOnly);

        internal byte[] Context(uint format) => StyleFamily(format) switch {
            "code" => code.Value,
            "markdown" => markdown.Value,
            _ => text.Value
        };

        private StyleSheet ReadChromeSheet()
        {
            using var document = new CoreDocument([]);
            document.InitializeStyleDefaults(text.Value);
            return document.ChromeStyleSheet();
        }

        internal void Prepare() => chrome = Task.Run(() => {
            using var timing = Diagnostics.StartupPerformance.Measure("launch.theme");
            try {
                _ = code.Value;
                return ReadChromeSheet();
            } catch (Exception error) {
                System.Diagnostics.Debug.WriteLine("Theme preparation: " + error.Message);
                return null;
            }
        });

        internal StyleSheet TakeChromeSheet()
        {
            var prepared = chrome;
            chrome = null;
            return prepared is { IsCompletedSuccessfully: true, Result: { } sheet } ? sheet : ReadChromeSheet();
        }
    }

    internal void PrepareLaunchTheme()
    {
        try { ActiveStyles.Prepare(); }
        catch (Exception error) {
            // Normal document setup still owns configuration diagnostics.
            System.Diagnostics.Debug.WriteLine("Theme snapshot: " + error.Message);
        }
    }

    // Inspector snapshots may outlive the theme. Keep writable arrays and
    // tentative edits separate from the bytes shared by editing documents.
    public byte[] ThemeStyleContext(uint format, byte[]? ownStyles = null) => ownStyles == null
        ? ActiveStyles.Context(format).ToArray()
        : CoreThemes.StyleDefaults(format, StyleVariants(activeTheme, StyleFamily(format), ownStyles));

    public string[] AttachThemeDocument(CoreDocument document, bool initialize = true)
    {
        if (themeDocuments.ContainsKey(document)) return [];
        document.ConfigureForEditing("Code styles", () => ApplyCodeStyles(ActiveStyles));
        uint format = document.State.format;
        string family = StyleFamily(format);
        string[] diagnostics = [];
        if (family != "code") document.ConfigureForEditing("theme styles", () => {
            byte[] styles = ActiveStyles.Context(format);
            diagnostics = initialize ? document.InitializeStyleDefaults(styles) : document.ReplaceStyleDefaults(styles);
            appliedDocumentStyles[document] = styles;
        });
        themeDocuments[document] = family;
        document.Changed += () => {
            if (applyingTheme || !themeDocuments.TryGetValue(document, out string? previous)) return;
            string current = StyleFamily(document.State.format);
            if (current != previous) {
                document.ConfigureForEditing("theme styles", () => ApplyDocumentStyles(document, ActiveStyles));
                // Retain the format family even on failure so notification does
                // not recursively retry the same broken theme.
                themeDocuments[document] = current;
                document.NotifyChanged();
            }
        };
        document.Disposed += () => { themeDocuments.Remove(document); appliedDocumentStyles.Remove(document); };
        return diagnostics;
    }
    private bool ApplyCodeStyles(ThemeStyles theme)
    {
        byte[] bytes = theme.Context(VIEM_FORMAT_CODE);
        if (appliedCodeStyles != null && appliedCodeRevision == CoreThemes.CodeStyleRevision
            && bytes.AsSpan().SequenceEqual(appliedCodeStyles)) return false;
        CoreThemes.ReplaceCodeStyles(bytes);
        appliedCodeStyles = bytes;
        appliedCodeRevision = CoreThemes.CodeStyleRevision;
        return true;
    }
    private bool ApplyDocumentStyles(CoreDocument document, ThemeStyles theme)
    {
        uint format = document.State.format;
        string family = StyleFamily(format);
        if (family == "code") {
            themeDocuments[document] = family;
            return appliedDocumentStyles.Remove(document);
        }
        byte[] styles = theme.Context(format);
        bool changed = !appliedDocumentStyles.TryGetValue(document, out var prior) || !styles.AsSpan().SequenceEqual(prior);
        if (changed)
            foreach (string diagnostic in document.ReplaceStyleDefaults(styles)) document.ConfigurationWarning(diagnostic);
        themeDocuments[document] = family;
        appliedDocumentStyles[document] = styles;
        return changed;
    }
    private HashSet<CoreDocument> ApplyTheme(ThemeStyles theme)
    {
        applyingTheme = true;
        try {
            bool codeChanged = ApplyCodeStyles(theme);
            var changed = new HashSet<CoreDocument>();
            foreach (var document in themeDocuments.Keys.ToArray()) {
                bool styleChanged = false;
                bool applied = document.ConfigureForEditing("theme styles", () => styleChanged = ApplyDocumentStyles(document, theme));
                if (!applied || styleChanged || codeChanged) changed.Add(document);
            }
            return changed;
        }
        finally { applyingTheme = false; }
    }
    private void PublishTheme(JsonObject candidate, string? name, Action persist, string? path = null)
    {
        CoreThemes.Validate(ThemeBytes(candidate));
        // A palette-only edit can keep the contexts. Chrome still resolves
        // against the new foreground and background after publication.
        byte[] variants = StyleVariants(candidate);
        var next = activeStyles != null && activeStyles.Matches(variants) ? activeStyles : new ThemeStyles(variants);
        HashSet<CoreDocument> changed;
        try { changed = ApplyTheme(next); persist(); }
        catch { ApplyTheme(ActiveStyles); throw; }
        activeTheme = candidate; activeStyles = next;
        SelectedTheme = name; SelectedThemePath = name == null ? null : path ?? FindTheme(name).Path;
        foreach (var document in changed) document.NotifyChanged();
        PublishThemeNames();
        ThemesChanged?.Invoke(); Changed?.Invoke();
    }
    /// `:colorscheme` in the portable core matches these names, ignoring case.
    private unsafe void PublishThemeNames()
    {
        byte[] names = System.Text.Encoding.UTF8.GetBytes(string.Join('\0', new[] { "Default" }.Concat(ThemeNames)));
        fixed (byte* p = names) viem_set_theme_names(p, (ulong)names.Length);
    }
    private static void SetThemeSelection(JsonObject configuration, string? name, string? path)
    {
        configuration["selectedTheme"] = name;
        configuration["selectedThemeFile"] = path == null ? null : System.IO.Path.GetFileName(path);
    }
    public bool EnsureCurrentThemeExists()
    {
        if (SelectedThemePath is not { } path || File.Exists(path)) return false;
        string missing = SelectedTheme!;
        PublishTheme(DefaultTheme(), null, () => {
            try { Update(root => SetThemeSelection(root, null, null), notify: false); }
            catch (Exception error) { ThemeWarning(error.Message); }
        });
        ThemeWarning($"Theme '{missing}' was removed. Using Default.");
        return true;
    }
    public void SelectTheme(string? name, string? path = null)
    {
        var file = name == null ? null : path == null ? FindTheme(name) : ThemeFiles.FirstOrDefault(file => file.Path == path) ?? throw new FileNotFoundException("Theme was not found.");
        var candidate = file == null ? DefaultTheme() : ReadThemeFile(file.Path);
        PublishTheme(candidate, file?.Name, () => Update(root => SetThemeSelection(root, file?.Name, file?.Path), notify: false), file?.Path);
    }
    public void ReloadCurrentTheme()
    {
        var candidate = SelectedThemePath is { } path ? ReadThemeFile(path) : DefaultTheme();
        PublishTheme(candidate, SelectedTheme, () => { }, SelectedThemePath);
    }
    public void CreateTheme(string name)
    {
        CoreThemes.ValidateName(name);
        EnsureCurrentThemeExists();
        if (ThemeNames.Contains(name, StringComparer.OrdinalIgnoreCase)) throw new IOException("A theme with that name already exists.");
        string path = ThemePath(name);
        var candidate = (JsonObject)activeTheme.DeepClone();
        if (candidate["styles"] is not JsonObject) candidate["styles"] = new JsonObject();
        var defaults = DefaultTheme()["styles"]!.AsObject();
        foreach (var family in defaults) if (candidate["styles"]![family.Key] == null) candidate["styles"]![family.Key] = family.Value!.DeepClone();
        CoreThemes.Validate(ThemeBytes(candidate));
        Directory.CreateDirectory(ThemesDirectory);
        string temporary = path + ".viem-" + Guid.NewGuid().ToString("N") + ".tmp";
        bool created = false;
        try {
            using (var output = new FileStream(temporary, FileMode.CreateNew, FileAccess.Write, FileShare.None)) { output.Write(ThemeBytes(candidate)); output.Flush(true); }
            // The no-overwrite move publishes a complete file atomically.
            File.Move(temporary, path); created = true;
            PublishTheme(candidate, name, () => Update(root => SetThemeSelection(root, name, path), notify: false), path);
        }
        catch { if (created) File.Delete(path); throw; }
        finally { if (File.Exists(temporary)) File.Delete(temporary); }
    }
    /// Save an imported Vim color scheme as a new theme named after its file
    /// and select it.
    public string ImportVimTheme(byte[] source, string stem)
    {
        byte[] bytes = CoreThemes.ImportVim(source);
        var candidate = JsonNode.Parse(bytes)!.AsObject();
        EnsureCurrentThemeExists();
        string name = CoreThemes.UniqueName(stem, ThemeNames);
        string path = ThemePath(name);
        Directory.CreateDirectory(ThemesDirectory);
        string temporary = path + ".viem-" + Guid.NewGuid().ToString("N") + ".tmp";
        bool created = false;
        try {
            using (var output = new FileStream(temporary, FileMode.CreateNew, FileAccess.Write, FileShare.None)) { output.Write(bytes); output.Flush(true); }
            // The no-overwrite move publishes a complete file atomically.
            File.Move(temporary, path); created = true;
            PublishTheme(candidate, name, () => Update(root => SetThemeSelection(root, name, path), notify: false), path);
        }
        catch { if (created) File.Delete(path); throw; }
        finally { if (File.Exists(temporary)) File.Delete(temporary); }
        return name;
    }
    public void DeleteTheme()
    {
        if (SelectedThemeIsBundled) throw new InvalidOperationException("Bundled themes can be reverted, not deleted.");
        if (EnsureCurrentThemeExists()) return;
        if (SelectedTheme == null) throw new InvalidOperationException("Default is not a saved theme.");
        string path = SelectedThemePath!;
        byte[] original = File.ReadAllBytes(path);
        PublishTheme(DefaultTheme(), null, () => {
            File.Delete(path);
            try { Update(root => SetThemeSelection(root, null, null), notify: false); }
            catch { AtomicWrite(path, original); throw; }
        });
    }
    public void EditTheme(JsonObject appearance)
    {
        var candidate = EditableTheme();
        if (candidate["theme"] is not JsonObject) candidate["theme"] = new JsonObject();
        Merge(candidate["theme"]!.AsObject(), appearance);
        SaveTheme(candidate);
    }
    public void SaveThemeStyles(uint format, byte[] styles)
    {
        var candidate = EditableTheme(); string family = StyleFamily(format);
        if (candidate["styles"] is not JsonObject) candidate["styles"] = new JsonObject();
        var replacement = JsonNode.Parse(styles)!.AsObject();
        var previous = candidate["styles"]![family];
        static JsonNode? WithoutNulls(JsonNode? value) {
            if (value is JsonObject fields) {
                var result = new JsonObject();
                foreach (var field in fields) if (field.Value != null) result[field.Key] = WithoutNulls(field.Value);
                return result;
            }
            if (value is JsonArray array) return new JsonArray(array.Select(WithoutNulls).ToArray());
            if (value is JsonValue scalar && scalar.TryGetValue<double>(out double number)
                && double.IsFinite(number) && number != Math.Truncate(number)) return JsonValue.Create((float)number);
            return value?.DeepClone();
        }
        static JsonObject Declarations(JsonNode? definition) {
            var result = new JsonObject();
            foreach (string field in new[] { "character", "block" })
                if (definition is JsonObject values && values.TryGetPropertyValue(field, out var value)) result[field] = value?.DeepClone();
            return result;
        }
        static JsonNode? Definition(JsonNode? sheet, string id) => (sheet?["block_styles"] as JsonArray)
            ?.FirstOrDefault(entry => entry?["id"]?.GetValue<string>() == id);
        var generatedCode = family == "code" ? DefaultTheme()["styles"]!["code"] : null;
        var shared = new[] { "Status bar", "Status bar command" }.Select(id => (Id: id, Definition: Definition(replacement, id) ?? Definition(generatedCode, id)))
            .Where(entry => entry.Definition != null && !JsonNode.DeepEquals(
                WithoutNulls(Declarations(Definition(previous, entry.Id) ?? Definition(generatedCode, entry.Id))), WithoutNulls(Declarations(entry.Definition)))).ToArray();
        candidate["styles"]![family] = KeepStyleExtensions(candidate["styles"]![family], replacement);
        // Status chrome has one Text-family authority. An inspector in any
        // family edits that same pair atomically, without changing other styles.
        foreach (string other in new[] { "text", "markdown", "code" }.Where(name => name != family)) {
            if (shared.Length == 0) break;
            if (candidate["styles"]![other] is not JsonObject) candidate["styles"]![other] = DefaultTheme()["styles"]![other]!.DeepClone();
            var definitions = candidate["styles"]![other]!["block_styles"]!.AsArray();
            foreach (var entry in shared) {
                int index = Enumerable.Range(0, definitions.Count).FirstOrDefault(i => definitions[i]?["id"]?.GetValue<string>() == entry.Id, -1);
                // Chrome declarations are shared; each variant retains its own
                // ancestry so propagation cannot manufacture a foreign cycle.
                var declarations = Declarations(entry.Definition);
                declarations["id"] = entry.Id;
                // Presets omit chrome that keeps its generated definition. The
                // generated preset always supplies every chrome style's metadata.
                var previousDefinition = index >= 0 ? definitions[index] : Definition(DefaultTheme()["styles"]![other], entry.Id)
                    ?? Definition(JsonNode.Parse(CoreThemes.Defaults(VIEM_THEME_PRESET_PAPER))!["styles"]![other], entry.Id);
                var next = KeepStyleExtensions(previousDefinition, declarations, 1);
                if (index >= 0) definitions[index] = next; else definitions.Add(next);
            }
        }
        SaveTheme(candidate);
    }
    // Fresh arrays define membership; removed definitions are never copied back.
    // Matching definitions retain unknown extension fields while new null values
    // still remove known declarations.
    private static JsonNode KeepStyleExtensions(JsonNode? previous, JsonNode current, int depth = 0)
    {
        // Only the stylesheet, definitions and property containers hold
        // extension keys. Property values (feature maps and tagged enums) replace.
        if (depth >= 4) return current.DeepClone();
        if (current is JsonObject value)
        {
            var result = previous is JsonObject old ? (JsonObject)old.DeepClone() : new JsonObject();
            var priorObject = previous as JsonObject;
            foreach (var property in value) {
                JsonNode? prior = null;
                if (priorObject != null) priorObject.TryGetPropertyValue(property.Key, out prior);
                result[property.Key] = property.Value == null ? null : KeepStyleExtensions(prior, property.Value, depth + 1);
            }
            return result;
        }
        if (current is JsonArray array)
        {
            var result = new JsonArray();
            foreach (var entry in array)
            {
                JsonNode? old = entry is JsonObject obj && obj["id"] is JsonValue id && previous is JsonArray oldArray
                    ? oldArray.FirstOrDefault(item => JsonNode.DeepEquals((item as JsonObject)?["id"], id)) : null;
                result.Add(entry == null ? null : KeepStyleExtensions(old, entry, depth + 1));
            }
            return result;
        }
        return current.DeepClone();
    }
    private JsonObject EditableTheme()
    {
        EnsureCurrentThemeExists();
        return SelectedThemePath is { } path ? ReadThemeFile(path) : (JsonObject)activeTheme.DeepClone();
    }
    private void SaveTheme(JsonObject candidate)
    {
        string? name = SelectedTheme;
        PublishTheme(candidate, name, () => { if (name != null) AtomicWrite(SelectedThemePath!, ThemeBytes(candidate)); }, SelectedThemePath);
    }
}
