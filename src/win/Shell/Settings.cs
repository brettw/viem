using System.Text.Json.Nodes;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Viem.Windows.Core;

namespace Viem.Windows.Shell;

internal sealed partial class SettingsWindow : Window
{
    internal enum Category { General, View, Theme, Editing }

    private readonly Preferences preferences;
    private readonly Grid root = new();
    private readonly ListView categories = new() { SelectionMode = ListViewSelectionMode.Single, Margin = new(8, 0, 8, 0) };
    private readonly Grid pages = new();
    private readonly TextBlock error = new() { TextWrapping = TextWrapping.Wrap, Visibility = Visibility.Collapsed };
    private readonly Border sidebar = new();
    private readonly SolidColorBrush sectionBorder = new();
    private readonly List<ScrollViewer> sections = [];
    private bool loading = true;
    internal Action<string>? OpenSettingsFile { get; init; }
    internal Action? EditVisibleWhitespaceStyle { get; set; }

    internal SettingsWindow(Preferences preferences)
    {
        this.preferences = preferences;
        Title = "Settings"; Content = root;
        root.ColumnDefinitions.Add(new() { Width = new(164) }); root.ColumnDefinitions.Add(new() { Width = new(1, GridUnitType.Star) });
        var navigation = new StackPanel { Spacing = 12 };
        navigation.Children.Add(new TextBlock { Text = "SETTINGS", FontSize = 11, FontWeight = Microsoft.UI.Text.FontWeights.SemiBold, Opacity = .7, Margin = new(20, 24, 0, 0) });
        navigation.Children.Add(categories); sidebar.Child = navigation; root.Children.Add(sidebar);
        var body = new Grid(); body.RowDefinitions.Add(new() { Height = new(1, GridUnitType.Star) }); body.RowDefinitions.Add(new() { Height = GridLength.Auto });
        body.Children.Add(pages); body.Children.Add(error); Grid.SetRow(error, 1); error.Margin = new(24, 0, 24, 16);
        Grid.SetColumn(body, 1); root.Children.Add(body);
        BuildGeneral(Page(Category.General, "\uE713", "Restart Viem to apply changes to the settings file."));
        BuildView(Page(Category.View, "\uE7F4", "Arrange your writing space."));
        BuildTheme(Page(Category.Theme, "\uE790"));
        BuildEditing(Page(Category.Editing, "\uE70F", "Configure typing, indentation, and whitespace."));
        categories.SelectionChanged += (_, _) => {
            if (categories.SelectedIndex < 0) return;
            preferences.LastSettingsCategory = (Category)categories.SelectedIndex;
            if (categories.SelectedIndex == (int)Category.Theme && root.IsLoaded) OpenThemeSection();
            for (int i = 0; i < sections.Count; i++) sections[i].Visibility = i == categories.SelectedIndex ? Visibility.Visible : Visibility.Collapsed;
        };
        root.Loaded += (_, _) => { if (categories.SelectedIndex == (int)Category.Theme) OpenThemeSection(); };
        categories.SelectedIndex = (int)preferences.LastSettingsCategory;
        ApplyAppearance(); preferences.Changed += ApplyAppearance;
        Closed += (_, _) => preferences.Changed -= ApplyAppearance;
        WindowSizing.Resize(this, 800, 730);
        loading = false;
    }
    private void OpenThemeSection() => Commit(() => { preferences.RestoreMissingBundledThemes(); RefreshThemeControls(); });
    internal void SelectThemeCategory() => categories.SelectedIndex = (int)Category.Theme;

    private StackPanel Page(Category category, string glyph, string? description = null)
    {
        string title = category.ToString();
        var label = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 12 };
        label.Children.Add(new FontIcon { Glyph = glyph, FontSize = 16 }); label.Children.Add(new TextBlock { Text = title });
        categories.Items.Add(new ListViewItem { Content = label });
        var panel = new StackPanel { Spacing = 16, Padding = new(24, 20, 24, 24) };
        var heading = new StackPanel { Spacing = 6 };
        heading.Children.Add(new TextBlock { Text = title, FontSize = 24, FontWeight = Microsoft.UI.Text.FontWeights.SemiBold });
        if (description != null) heading.Children.Add(new TextBlock { Text = description, TextWrapping = TextWrapping.Wrap, Opacity = .7 });
        panel.Children.Add(heading);
        var scroll = new ScrollViewer { Content = panel, HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled, VerticalScrollBarVisibility = ScrollBarVisibility.Auto, Visibility = Visibility.Collapsed };
        sections.Add(scroll); pages.Children.Add(scroll); return panel;
    }
    private void ApplyAppearance()
    {
        root.RequestedTheme = preferences.Midnight ? ElementTheme.Dark : ElementTheme.Light;
        root.Background = new SolidColorBrush(preferences.Midnight ? Theme.Rgb(32, 32, 32) : Theme.Rgb(250, 250, 250));
        sidebar.Background = new SolidColorBrush(preferences.Midnight ? Theme.Rgb(27, 27, 27) : Theme.Rgb(240, 240, 240));
        sectionBorder.Color = preferences.Midnight ? Theme.Rgb(58, 58, 58) : Theme.Rgb(216, 216, 216);
        WindowSizing.Appearance(this, preferences.Midnight);
    }
    private void Commit(Action update)
    {
        if (loading) return;
        try { update(); error.Text = ""; error.Visibility = Visibility.Collapsed; }
        catch (Exception exception) { error.Text = exception.Message; error.Visibility = Visibility.Visible; }
    }
    private static StackPanel Row(Panel parent)
    { var row = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 12 }; parent.Children.Add(row); return row; }
    private NumberBox Number(Panel parent, string label, double value, double min, double max, Action<double> set, double width = 140)
    {
        var box = new NumberBox { Header = label, Value = value, Minimum = min, Maximum = max, Width = width, HorizontalAlignment = HorizontalAlignment.Left, SpinButtonPlacementMode = NumberBoxSpinButtonPlacementMode.Compact };
        parent.Children.Add(box); box.ValueChanged += (_, _) => { if (double.IsFinite(box.Value)) Commit(() => set(box.Value)); }; return box;
    }
    private void Check(Panel parent, string label, bool value, Action<bool> set)
    { var box = new CheckBox { Content = label, IsChecked = value }; parent.Children.Add(box); box.Click += (_, _) => Commit(() => set(box.IsChecked == true)); }
    private void Choice(Panel parent, string label, string[] items, int selected, Action<int> set)
    { var box = new ComboBox { Header = label, ItemsSource = items, SelectedIndex = selected, HorizontalAlignment = HorizontalAlignment.Stretch }; parent.Children.Add(box); box.SelectionChanged += (_, _) => Commit(() => set(box.SelectedIndex)); }
    private void Text(Panel parent, string label, string text, Action<string> set, bool multiline = false)
    { var box = new TextBox { Header = label, Text = text, AcceptsReturn = multiline, TextWrapping = multiline ? TextWrapping.Wrap : TextWrapping.NoWrap, MinHeight = multiline ? 100 : 0 }; parent.Children.Add(box); box.LostFocus += (_, _) => Commit(() => set(box.Text)); }
    private void BuildGeneral(StackPanel page)
    {
        var row = new Grid { ColumnSpacing = 12 };
        row.ColumnDefinitions.Add(new() { Width = new(1, GridUnitType.Star) });
        row.ColumnDefinitions.Add(new() { Width = GridLength.Auto });
        var path = new TextBox { Header = "Settings file", Text = preferences.StartupFilePath, IsReadOnly = true };
        var edit = new Button { Content = "Edit", VerticalAlignment = VerticalAlignment.Bottom };
        edit.Click += (_, _) => {
            Close();
            OpenSettingsFile?.Invoke(preferences.StartupFilePath);
        };
        row.Children.Add(path);
        Grid.SetColumn(edit, 1);
        row.Children.Add(edit);
        page.Children.Add(row);
    }
    private void BuildView(StackPanel page)
    {
        page.Children.Add(new TextBlock { Text = "Text margins", FontWeight = Microsoft.UI.Text.FontWeights.SemiBold });
        var row = Row(page);
        foreach (string edge in new[] { "top", "left", "bottom", "right" })
            Number(row, char.ToUpperInvariant(edge[0]) + edge[1..], preferences.Margin(edge), 0, 1000, n => preferences.Set("view", "margins", new JsonObject { [edge] = n }), 112);
        Check(page, "Show status bar", preferences.ShowStatus, value => preferences.Set("appearance", "showStatusBar", value));
        Check(page, "Show menu bar", preferences.ShowMenu, value => preferences.Set("windows", "showMenu", value));
    }
    private void BuildEditing(StackPanel page)
    {
        Check(page, "Caret hover effect", preferences.CaretHoverEffect, value => preferences.Set("editing", "caretHoverEffect", value));
        Check(page, "Smart quotes", preferences.SmartQuotes, value => preferences.Set("editing", "smartQuotes", value));
        Check(page, "Automatically format typed Markdown", preferences.MarkdownAutodetect, value => preferences.Set("editing", "markdownAutodetect", value));
        page.Children.Add(new TextBlock { Text = "In Markdown Preview, completed Markdown spans and block prefixes become formatting. Use Ctrl-Q before a character to keep it literal.", TextWrapping = TextWrapping.Wrap, Opacity = .7 });
        Number(page, "Text width (columns for gq / gw)", preferences.TextWidth, 1, uint.MaxValue, n => preferences.Set("editing", "textWidth", n), 250);
        page.Children.Add(new TextBlock { Text = "Selection", FontWeight = Microsoft.UI.Text.FontWeights.SemiBold });
        Check(page, "Allow selection in insert mode", preferences.Autoselect, value => preferences.Set("editing", "autoselect", value));
        page.Children.Add(new TextBlock { Text = "Mouse selection in Insert mode keeps typing active: typing replaces the selection. Selections in Normal mode use Vim Visual mode.", TextWrapping = TextWrapping.Wrap, Opacity = .7 });
        Check(page, "Use shift-arrow keys to start selection", preferences.Shiftselect, value => preferences.Set("editing", "shiftselect", value));
        page.Children.Add(new TextBlock { Text = "Shift-arrow selects in Insert mode and starts Visual mode in Normal mode. When off, Shift-arrow follows Vim behavior. Explicit key mappings take precedence.", TextWrapping = TextWrapping.Wrap, Opacity = .7 });
        page.Children.Add(new TextBlock { Text = "Navigation", FontWeight = Microsoft.UI.Text.FontWeights.SemiBold });
        Check(page, "Smart Home", preferences.SmartHome, value => preferences.Set("editing", "smartHome", value));
        page.Children.Add(new TextBlock { Text = "Home moves to the first nonblank character, or to the start of the line when the caret is already there. When off, Home always moves to the first nonblank character. A Home mapping replaces this behavior.", TextWrapping = TextWrapping.Wrap, Opacity = .7 });
        var editing = preferences.Editing;
        var indentation = editing["indentation"] as JsonObject ?? new JsonObject();
        void Indent(string key, JsonNode? value) => preferences.Set("editing", "indentation", new JsonObject { [key] = value });
        page.Children.Add(new TextBlock { Text = "Indentation and tabs", FontWeight = Microsoft.UI.Text.FontWeights.SemiBold });
        var row = Row(page);
        foreach (var (key, title, fallback, min) in new[] { ("tabstop", "Tab stop", 2, 1), ("shiftwidth", "Shift width", 2, 0), ("softtabstop", "Soft tab stop", 2, -1) })
            Number(row, title, indentation[key]?.GetValue<int>() ?? fallback, min, 1024, n => Indent(key, n));
        foreach (var (key, title, fallback) in new[] { ("autoindent", "Auto indent", true), ("expandtab", "Insert spaces for tabs", true), ("smarttab", "Smart tabs", true), ("continueCommentsOnEnter", "Continue comments with Enter", false), ("continueCommentsOnOpenLine", "Continue comments with o / O", false) })
            Check(page, title, indentation[key]?.GetValue<bool>() ?? fallback, value => Indent(key, value));
        var whitespace = editing["whitespacePresentation"] as JsonObject ?? new JsonObject(); var visible = whitespace["visibleWhitespace"] as JsonObject ?? new JsonObject();
        void Whitespace(string key, JsonNode? value) => preferences.Set("editing", "whitespacePresentation", new JsonObject { [key] = value });
        page.Children.Add(new TextBlock { Text = "Whitespace", FontWeight = Microsoft.UI.Text.FontWeights.SemiBold });
        Choice(page, "Code indentation width", ["Paragraph en", "Spaces"], whitespace["codeWhitespace"]?.GetValue<string>() == "spaces" ? 1 : 0, n => Whitespace("codeWhitespace", n == 0 ? "paragraphEn" : "spaces"));
        Choice(page, "Other formats indentation width", ["Spaces", "Paragraph en"], whitespace["otherWhitespace"]?.GetValue<string>() == "paragraphEn" ? 1 : 0, n => Whitespace("otherWhitespace", n == 0 ? "spaces" : "paragraphEn"));
        Number(page, "Wrapped line indent (Code)", whitespace["codeWrappedLineIndent"]?.GetValue<int>() ?? 4, 0, 1024, n => Whitespace("codeWrappedLineIndent", n), 250);
        Check(page, "Show invisible characters", visible["enabled"]?.GetValue<bool>() ?? true, value => Whitespace("visibleWhitespace", new JsonObject { ["enabled"] = value }));
        Check(page, "Align indents to previous line", whitespace["alignIndentsToPreviousLine"]?.GetValue<bool>() ?? true, value => Whitespace("alignIndentsToPreviousLine", value));
        Text(page, "Visible whitespace (listchars)", visible["listchars"]?.GetValue<string>() ?? "tab:>-,trail:*,extends:>,precedes:<", value => Whitespace("visibleWhitespace", new JsonObject { ["listchars"] = value }));
        var editStyle = new Button { Content = "Edit Style…", HorizontalAlignment = HorizontalAlignment.Left };
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(editStyle, "Edit visible whitespace style");
        editStyle.Click += (_, _) => Commit(() => EditVisibleWhitespaceStyle?.Invoke());
        page.Children.Add(editStyle);
    }
#if DEBUG
    internal FrameworkElement RootControl => root;
    internal ListView Categories => categories;
    internal ScrollViewer CurrentPage => sections[categories.SelectedIndex];
    internal string Error => error.Text;
#endif
}
