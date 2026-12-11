//! Versioned, declarative Vim-inspired detection. Markers select a language;
//! they never run Vimscript or configure arbitrary editor options.
use super::SyntaxInputSnapshot;
use std::collections::BTreeSet;
mod filenames;
mod profile;
pub use profile::{
    bundled_profile, ContentMatch, ContentSignature, DetectionProfile, ExtensionDisambiguator,
    CONTENT_LITERAL_BYTE_LIMIT, CONTENT_RULE_LIMIT,
};

pub const DETECTION_BYTE_LIMIT: usize = 64 * 1024;
pub const PROFILE_VERSION: u32 = 6;
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LanguageSelection {
    Automatic,
    None,
    Language(String),
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Detection {
    pub language: Option<String>,
    pub reason: String,
    pub bytes_inspected: usize,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct FilenameAssociation {
    pub pattern: String,
    pub language: String,
}

pub fn canonical_language(language: &str) -> String {
    match language {
        "cs" | "csharp" | "c#" => "c_sharp",
        "c++" => "cpp",
        "javascriptreact" | "jsx" | "js" => "javascript",
        "typescriptreact" => "tsx",
        "ts" => "typescript",
        "objective-c" | "objectivec" => "objc",
        "py" => "python",
        "shell" => "sh",
        "kornshell" => "ksh",
        value => value,
    }
    .to_owned()
}

pub fn detect(
    input: &SyntaxInputSnapshot,
    filename: &str,
    selection: &LanguageSelection,
    associations: &[FilenameAssociation],
) -> Detection {
    detect_with_profile(input, filename, selection, associations, &bundled_profile())
}

/// Uses one validated declarative policy and the same bounded input samples as
/// modelines and shebang detection; it does not execute package code.
pub fn detect_with_profile(
    input: &SyntaxInputSnapshot,
    filename: &str,
    selection: &LanguageSelection,
    associations: &[FilenameAssociation],
    profile: &DetectionProfile,
) -> Detection {
    let result = |language: Option<String>, reason: &str, bytes| Detection {
        language,
        reason: reason.into(),
        bytes_inspected: bytes,
    };
    match selection {
        LanguageSelection::None => return result(None, "explicit none", 0),
        LanguageSelection::Language(value) => {
            return result(Some(canonical_language(value)), "explicit language", 0)
        }
        _ => {}
    }
    let text = input.text_tree();
    let count = text.hard_line_count();
    let mut lines = BTreeSet::new();
    lines.extend(0..count.min(5));
    lines.extend(count.saturating_sub(5)..count);
    let mut samples = Vec::new();
    let half = DETECTION_BYTE_LIMIT / 2;
    let head_end = input.byte_len().min(half);
    let tail_start = input.byte_len().saturating_sub(half);
    // Complete lines only: a limit-truncated marker must never select a language.
    for line in lines {
        let start = text.hard_line_start(line).unwrap_or(0);
        let end = text.hard_line_end(line).unwrap_or(start);
        if !((line < 5 && end <= head_end)
            || (line >= count.saturating_sub(5) && start >= tail_start))
        {
            continue;
        }
        if let Ok(value) = input.slice(start..end) {
            samples.push((line, value));
        }
    }
    detect_sampled_lines(&samples, filename, selection, associations, profile)
}

/// Detection over bounded, complete physical source lines. Formatted views use
/// this entry point so hidden Markdown syntax cannot change language selection.
pub(crate) fn detect_sampled_lines(
    samples: &[(usize, String)], filename: &str, selection: &LanguageSelection,
    associations: &[FilenameAssociation], profile: &DetectionProfile,
) -> Detection {
    let result = |language: Option<String>, reason: &str, bytes| Detection {
        language,
        reason: reason.into(),
        bytes_inspected: bytes,
    };
    match selection {
        LanguageSelection::None => return result(None, "explicit none", 0),
        LanguageSelection::Language(value) => {
            return result(Some(canonical_language(value)), "explicit language", 0)
        }
        _ => {}
    }
    let inspected = samples.iter().map(|(_, line)| line.len()).sum();
    let mut modeline = None;
    for (_, line) in samples {
        if let Some(language) = marker(line) {
            modeline = Some(canonical_language(&language));
        }
    }
    if modeline.is_some() {
        return result(modeline, "Vim modeline", inspected);
    }
    let (content_matches, _) = profile.scan(samples);
    let base = filename.rsplit(['/', '\\']).next().unwrap_or(filename);
    if base.len() <= 4096 {
        let characters = base.chars().collect::<Vec<_>>();
        let mut glob_fuel = 64 * 1024;
        for association in associations.iter().take(256) {
            if glob_fuel == 0 {
                break;
            }
            if association.pattern.len() <= 256
                && glob(&association.pattern, &characters, &mut glob_fuel)
            {
                return result(
                    Some(canonical_language(&association.language)),
                    "user filename association",
                    inspected,
                );
            }
        }
        let extension = base.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("");
        if let Some(language) = profile.extension(extension, content_matches) {
            return result(
                Some(canonical_language(language)),
                "content extension disambiguator",
                inspected,
            );
        }
        let language = filenames::language(base, extension);
        if let Some(language) = language {
            // Vim's generic shell suffix/name rules inspect the interpreter;
            // they must not mask a .sh script's actual shell dialect.
            if language == "sh" {
                if let Some((_, first)) = samples.iter().find(|(line, _)| *line == 0) {
                    if let Some(dialect) = shebang(first).filter(|id| is_shell_language(id)) {
                        return result(Some(dialect), "shell filename interpreter", inspected);
                    }
                }
            }
            return result(
                Some(language.into()),
                "bundled filename association",
                inspected,
            );
        }
    }
    if let Some((_, first)) = samples.iter().find(|(line, _)| *line == 0) {
        if let Some(language) = shebang(first) {
            return result(Some(language), "shebang", inspected);
        }
    }
    if let Some(language) = profile.signature(content_matches) {
        return result(
            Some(canonical_language(language)),
            "content signature",
            inspected,
        );
    }
    result(None, "unknown", inspected)
}

fn marker(line: &str) -> Option<String> {
    let mut found = None;
    let (mut active, mut first, mut set_form) = (false, false, false);
    // Visit each byte once even for a line containing thousands of markers.
    // The colon ending a `set` form also ends its allowed option declarations.
    let mut previous_was_space = true;
    for piece in line.split_inclusive(|ch: char| ch.is_whitespace() || ch == ':') {
        let colon = piece.ends_with(':');
        let item = piece.trim_end_matches(|ch: char| ch.is_whitespace() || ch == ':');
        if colon && previous_was_space && matches!(item, "vim" | "vi" | "ex") {
            active = true;
            first = true;
            set_form = false;
        } else if active && !item.is_empty() {
            if first && matches!(item, "set" | "se") {
                set_form = true;
            } else if let Some(value) = item
                .strip_prefix("ft=")
                .or_else(|| item.strip_prefix("filetype="))
            {
                if !value.is_empty()
                    && value.len() <= 128
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_+.-".contains(&b))
                {
                    found = Some(value.to_owned());
                }
            }
            first = false;
            if colon && set_form {
                active = false;
            }
        }
        previous_was_space = piece.ends_with(char::is_whitespace);
    }
    found
}

fn shebang(line: &str) -> Option<String> {
    let body = line.strip_prefix("#!")?.trim();
    let mut words = body.split_whitespace();
    let mut interpreter = words.next()?.rsplit('/').next()?;
    if interpreter == "env" {
        interpreter = "";
        let mut skip_argument = false;
        for word in words {
            if skip_argument {
                skip_argument = false;
                continue;
            }
            if matches!(word, "-u" | "--unset" | "-C" | "--chdir") {
                skip_argument = true;
                continue;
            }
            if word.starts_with('-') || word.contains('=') {
                continue;
            }
            interpreter = word.trim_matches(['\'', '"']);
            break;
        }
    }
    Some(
        if interpreter.starts_with("python") {
            "python"
        } else {
            match interpreter {
                "node" | "nodejs" | "deno" | "bun" => "javascript",
                "ruby" => "ruby",
                "perl" => "perl",
                "sh" | "bash" | "zsh" | "dash" | "mksh" | "ksh" | "csh" | "tcsh" => interpreter,
                "ksh88" | "ksh93" | "ksh93u+" | "ksh93u-" | "ksh93v" | "ksh2020" => "ksh",
                "fish" => "fish",
                "pwsh" | "powershell" => "ps1",
                "lua" | "luajit" => "lua",
                "swift" => "swift",
                _ => return None,
            }
        }
        .into(),
    )
}

fn is_shell_language(language: &str) -> bool {
    matches!(language, "sh" | "bash" | "zsh" | "dash" | "mksh" | "ksh" | "csh" | "tcsh" | "fish")
}

fn glob(pattern: &str, v: &[char], fuel: &mut usize) -> bool {
    let p = pattern.chars().collect::<Vec<_>>();
    let (mut i, mut j, mut star, mut retry) = (0, 0, None, 0);
    while j < v.len() {
        if *fuel == 0 {
            return false;
        }
        *fuel -= 1;
        if i < p.len() && (p[i] == '?' || p[i] == v[j]) {
            i += 1;
            j += 1;
        } else if i < p.len() && p[i] == '*' {
            star = Some(i);
            i += 1;
            retry = j;
        } else if let Some(s) = star {
            retry += 1;
            j = retry;
            i = s + 1;
        } else {
            return false;
        }
    }
    while i < p.len() && p[i] == '*' {
        if *fuel == 0 {
            return false;
        }
        *fuel -= 1;
        i += 1;
    }
    i == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{syntax::SyntaxInputIdentity, FormattedTextTree};
    fn input(text: &str) -> SyntaxInputSnapshot {
        SyntaxInputSnapshot::new(
            SyntaxInputIdentity {
                document: 1,
                revision: 0,
                generation: 1,
            },
            FormattedTextTree::try_from_text(text).unwrap(),
        )
    }
    #[test]
    fn markers_aliases_and_precedence() {
        let x = input("// vim: ft=rust\ntext\n// vim: set filetype=typescriptreact:");
        assert_eq!(
            detect(&x, "x.py", &LanguageSelection::Automatic, &[])
                .language
                .as_deref(),
            Some("tsx")
        );
        assert_eq!(
            detect(&x, "x.py", &LanguageSelection::None, &[]).language,
            None
        );
        assert_eq!(
            detect(
                &input("# vim: ft=unknown123"),
                "x.py",
                &LanguageSelection::Automatic,
                &[]
            )
            .language
            .as_deref(),
            Some("unknown123")
        );
    }
    #[test]
    fn shell_dialects_survive_names_interpreters_and_explicit_selection() {
        for (filename, expected) in [
            (".zshrc", "zsh"), (".zshenv", "zsh"), (".zprofile", "zsh"),
            (".zlogin", "zsh"), (".zlogout", "zsh"), (".zcompdump", "zsh"),
            (".zsh_history", "zsh"), (".zfbfmarks", "zsh"), ("zprofile", "zsh"),
            ("zshrc", "zsh"), ("zshenv", "zsh"), (".zshrc.local", "zsh"),
            (".zshrc_work", "zsh"), (".zcompdump-host", "zsh"),
            ("prompt.zsh-theme", "zsh"), ("check.zunit", "zsh"),
            (".bashrc.local", "bash"), (".bash-profile_work", "bash"),
            (".bash_history", "bash"), (".kshrc", "ksh"), (".kshrc.local", "ksh"),
            ("script.ksh", "ksh"), ("script.dash", "dash"), ("script.mksh", "mksh"),
            (".profile", "sh"), (".profile_local", "sh"), ("script.sh", "sh"),
            (".envrc", "sh"), (".envrc.local", "sh"), (".envrc.py", "python"),
            (".tcshrc.local", "tcsh"), ("csh.login", "csh"),
            (".zshrc.py", "python"), ("zsh.vim", "vim"), (".bashrc.rs", "rust"),
        ] {
            assert_eq!(detect(&input(""), filename, &LanguageSelection::Automatic, &[]).language.as_deref(), Some(expected), "{filename}");
        }
        for filename in [".zshrc.gz", ".zshrc.xz", ".kshrc.bz2", ".envrc.gz"] {
            assert_eq!(detect(&input(""), filename, &LanguageSelection::Automatic, &[]).language, None, "{filename}");
        }
        for language in ["sh", "bash", "zsh", "dash", "mksh", "ksh", "csh", "tcsh"] {
            let source = input(&format!("#!/usr/bin/env -S {language} -f\n"));
            for filename in ["script", "script.sh", ".profile", ".envrc", ".envrc.local"] {
                assert_eq!(detect(&source, filename, &LanguageSelection::Automatic, &[]).language.as_deref(), Some(language), "{filename}: {language}");
            }
            assert_eq!(detect(&source, "script.py", &LanguageSelection::Automatic, &[]).language.as_deref(), Some("python"));
            assert_eq!(detect(&input(&format!("# vim: ft={language}")), "script.py", &LanguageSelection::Automatic, &[]).language.as_deref(), Some(language));
            assert_eq!(detect(&input(""), "script.py", &LanguageSelection::Language(language.into()), &[]).language.as_deref(), Some(language));
        }
        assert_eq!(canonical_language("shell"), "sh");
        assert_eq!(canonical_language("kornshell"), "ksh");
    }
    #[test]
    fn vim_runtime_filenames_use_basename_rules_and_preserve_precedence() {
        let source = input("set number\nlet g:enabled = 1\n");
        for filename in [
            ".vimrc",
            "_vimrc",
            "vimrc",
            ".gvimrc",
            "_gvimrc",
            "gvimrc",
            ".vimrc.local",
            "vimrc_example.vim",
            "settings.vim",
            "startup.viem",
            "mappings.viem",
            ".exrc",
            "_exrc",
            ".netrwhist",
            "/home/writer/.vimrc",
            r"C:\Users\writer\_vimrc",
        ] {
            let result = detect(&source, filename, &LanguageSelection::Automatic, &[]);
            assert_eq!(result.language.as_deref(), Some("vim"), "{filename}");
            assert_eq!(result.reason, "bundled filename association", "{filename}");
        }
        for filename in [".VIMRC", "settings.VIM", "startup.VIEM", "/home/.viem/notes", "/home/vimrc/notes", "exrc"] {
            assert_eq!(
                detect(&source, filename, &LanguageSelection::Automatic, &[]).language,
                None,
                "{filename}"
            );
        }
        assert_eq!(
            detect(&source, "vimrc.py", &LanguageSelection::Automatic, &[])
                .language
                .as_deref(),
            Some("python"),
            "specific extensions precede the broad *vimrc* fallback"
        );
        let associations = [FilenameAssociation {
            pattern: "*vimrc*".into(),
            language: "lua".into(),
        }];
        assert_eq!(
            detect(&source, ".vimrc", &LanguageSelection::Automatic, &associations)
                .language
                .as_deref(),
            Some("lua")
        );
        assert_eq!(
            detect(
                &input("\" vim: ft=python"),
                ".vimrc",
                &LanguageSelection::Automatic,
                &associations
            )
            .language
            .as_deref(),
            Some("python")
        );
        assert_eq!(
            detect(&source, ".vimrc", &LanguageSelection::None, &[]).language,
            None
        );
        assert_eq!(
            detect(
                &source,
                ".vimrc",
                &LanguageSelection::Language("rust".into()),
                &[]
            )
            .language
            .as_deref(),
            Some("rust")
        );
    }
    #[test]
    fn git_message_filenames_use_exact_portable_basename_rules() {
        let source = input("Describe the change\n\n# Changes to be committed:\n");
        for basename in ["COMMIT_EDITMSG", "MERGE_MSG", "SQUASH_MSG", "TAG_EDITMSG", "NOTES_EDITMSG", "EDIT_DESCRIPTION"] {
            for filename in [basename.to_owned(), format!("/project/.git/{basename}"), format!(r"C:\project\.git\{basename}")] {
                let result = detect(&source, &filename, &LanguageSelection::Automatic, &[]);
                assert_eq!(result.language.as_deref(), Some("gitcommit"), "{filename}");
                assert_eq!(result.reason, "bundled filename association", "{filename}");
            }
        }
        for filename in ["commit_editmsg", "COMMIT_EDITMSG.bak", "MERGE_MSG.old", "/COMMIT_EDITMSG/notes", ".gitmessage"] {
            assert_eq!(detect(&source, filename, &LanguageSelection::Automatic, &[]).language, None, "{filename}");
        }
        let associations = [FilenameAssociation { pattern: "*_EDITMSG".into(), language: "markdown".into() }];
        assert_eq!(detect(&source, "COMMIT_EDITMSG", &LanguageSelection::Automatic, &associations).language.as_deref(), Some("markdown"));
        assert_eq!(detect(&input("# vim: ft=diff"), "COMMIT_EDITMSG", &LanguageSelection::Automatic, &associations).language.as_deref(), Some("diff"));
        assert_eq!(detect(&source, "COMMIT_EDITMSG", &LanguageSelection::None, &[]).language, None);
        assert_eq!(detect(&source, "COMMIT_EDITMSG", &LanguageSelection::Language("python".into()), &[]).language.as_deref(), Some("python"));
        assert!(super::super::languages::supported_languages().iter().any(|language| language.id == "gitcommit" && language.name == "Git Commit"));
    }

    #[test]
    fn audited_filename_rules_cover_scripts_languages_build_files_and_data() {
        let source = input("");
        for (filename, expected) in [
            ("build.bat", "dosbatch"), ("BUILD.BAT", "dosbatch"), ("build.BaT", "dosbatch"),
            ("build.cmd", "dosbatch"), ("BUILD.CMD", "dosbatch"), ("build.CmD", "dosbatch"),
            (r"C:\scripts\build.BAT", "dosbatch"), ("/scripts/build.cmd", "dosbatch"),
            ("profile.Ps1", "ps1"), ("module.PSM1", "ps1"), ("module.psd1", "ps1"),
            ("session.pssc", "ps1"), ("format.ps1xml", "ps1xml"), ("script.VBS", "vb"),
            ("script.wsf", "wsh"), ("script.fish", "fish"), ("script.tcsh", "tcsh"),
            (".bash_profile", "bash"), (".zshrc", "zsh"), (".cshrc", "csh"),
            ("api.ixx", "cpp"), ("api.csx", "c_sharp"), ("api.swiftinterface", "swift"),
            ("main.kt", "kotlin"), ("build.gradle.kts", "kotlin"), ("build.gradle", "groovy"),
            ("main.scala", "scala"), ("main.cljc", "clojure"), ("main.hs", "haskell"),
            ("main.erl", "erlang"), ("main.mli", "ocaml"), ("main.ml.cppo", "ocaml"),
            ("main.dart", "dart"), ("main.jl", "julia"), ("main.zig", "zig"),
            ("module.pyx", "pyrex"), ("data.ipynb", "json"), ("config.json5", "json5"),
            ("main.rkt", "racket"), ("main.el", "lisp"), ("main.F90", "fortran"),
            ("analysis.Rmd", "rmd"), ("article.latex", "tex"), ("sources.bib", "bib"),
            ("main.less", "less"), ("main.scss", "scss"), ("main.sass", "sass"),
            ("main.vue", "vue"), ("view.erb", "eruby"), ("page.haml", "haml"),
            ("api.graphql", "graphql"), ("message.proto", "proto"), ("message.textproto", "pbtxt"),
            ("image.svg", "svg"), ("schema.xsd", "xsd"), ("style.xsl", "xslt"),
            ("project.csproj", "xml"), ("project.vcxproj.user", "xml"),
            ("Directory.Build.props", "xml"), ("nuget.nuspec", "xml"), ("strings.resx", "xml"),
            ("data.csv", "csv"), ("data.tsv", "tsv"), ("notes.rst", "rst"), ("notes.adoc", "asciidoc"),
            ("module.cmake", "cmake"), ("module.cmake.in", "cmake"), ("CMakeCache.txt", "cmakecache"),
            ("rules.mk", "make"), ("Makefile.am", "automake"), ("Kbuild", "make"),
            ("build.xml", "ant"), ("meson.build", "meson"), ("meson_options.txt", "meson"),
            ("build.ninja", "ninja"), ("Jenkinsfile", "groovy"), ("Gemfile", "ruby"),
            ("Containerfile", "dockerfile"), ("ci.Dockerfile", "dockerfile"),
            ("Dockerfile.release", "dockerfile"), ("Containerfile.release", "dockerfile"),
            ("Makefile.local", "make"), ("Justfile", "just"), ("ci.JUSTFILE", "just"),
            ("rules.JUST", "just"), (".gitconfig", "gitconfig"), (".gitmodules", "gitconfig"),
            (".gitignore", "gitignore"), (".dockerignore", "gitignore"), (".gitattributes", "gitattributes"),
            ("git-rebase-todo", "gitrebase"), (".editorconfig", "editorconfig"),
            ("Cargo.lock", "toml"), ("change.patch", "diff"),
            ("main.VB", "vb"), ("page.jsp", "jsp"), ("build.rake", "ruby"), ("main.F", "fortran"),
            ("settings.InI", "dosini"), ("messages.properties", "jproperties"), (".clang-tidy", "yaml"),
            ("diagram.dot", "dot"), ("diagram.gv", "dot"), ("diagram.mermaid", "mermaid"),
            ("notes.md", "markdown"), ("notes.markdown", "markdown"),
            ("notes.mdown", "markdown"), ("notes.mdwn", "markdown"),
            ("notes.mkd", "markdown"), ("notes.mkdn", "markdown"),
        ] {
            let result = detect(&source, filename, &LanguageSelection::Automatic, &[]);
            assert_eq!(result.language.as_deref(), Some(expected), "{filename}");
            assert_eq!(result.reason, "bundled filename association", "{filename}");
        }
    }

    #[test]
    fn filename_matching_preserves_case_scope_precedence_and_unknown_files() {
        let source = input("");
        for (filename, expected) in [
            ("main.c", "c"), ("main.C", "cpp"), ("main.h", "c"), ("main.H", "cpp"),
            ("Dockerfile.py", "python"), ("Containerfile.json", "json"),
            ("Makefile.rs", "rust"), ("vimrc.py", "python"),
            ("settings.jsonc", "jsonc"), ("page.XHTML", "html"),
        ] {
            assert_eq!(detect(&source, filename, &LanguageSelection::Automatic, &[]).language.as_deref(), Some(expected), "{filename}");
        }
        for filename in [
            "notes", "notes.unknown", "notes.txt", "data.obj", "data.pdb", "data.mat", "data.mo", "data.pdf",
            "main.tf", "main.tex", "main.edn", "main.sc", "main.cls", "main.pp", "main.f", "main.d", "main.cl",
            "settings.config", "settings.user", "main.svelte", "main.fs", "solution.sln",
            ".prettierrc", ".stylelintrc", ".VIMRC", "settings.VIM", "backup.bat.txt",
            "/path.bat/notes", r"C:\path.cmd\notes", "/Dockerfile/notes", "/.git/config",
        ] {
            assert_eq!(detect(&source, filename, &LanguageSelection::Automatic, &[]).language, None, "{filename}");
        }
        let oversized = format!("{}.bat", "x".repeat(4096));
        assert_eq!(detect(&source, &oversized, &LanguageSelection::Automatic, &[]).language, None);

        for filename in ["build.BAT", "module.ps1", "build.xml", "module.cmake.in", "main.scss", "Dockerfile.release"] {
            let associations = [FilenameAssociation { pattern: "*".into(), language: "rust".into() }];
            assert_eq!(detect(&source, filename, &LanguageSelection::Automatic, &associations).language.as_deref(), Some("rust"));
            assert_eq!(detect(&input("# vim: ft=python"), filename, &LanguageSelection::Automatic, &associations).language.as_deref(), Some("python"));
            assert_eq!(detect(&source, filename, &LanguageSelection::None, &associations).language, None);
            assert_eq!(detect(&source, filename, &LanguageSelection::Language("lua".into()), &associations).language.as_deref(), Some("lua"));
        }
    }

    #[test]
    fn fish_and_powershell_shebangs_select_their_own_languages() {
        for (source, language) in [
            ("#!/usr/bin/fish\necho hello", "fish"),
            ("#!/usr/bin/env -S fish --no-config\necho hello", "fish"),
            ("#!/usr/bin/pwsh\nWrite-Host hello", "ps1"),
            ("#!/usr/bin/env pwsh\nWrite-Host hello", "ps1"),
        ] {
            let source = input(source);
            assert_eq!(detect(&source, "script", &LanguageSelection::Automatic, &[]).language.as_deref(), Some(language));
            assert_eq!(detect(&source, "script.bat", &LanguageSelection::Automatic, &[]).language.as_deref(), Some("dosbatch"));
        }
    }

    #[test]
    fn bounded_giant_lines_and_env() {
        let x = input(&format!("{}vim: ft=rust", "x".repeat(4 * 1024 * 1024)));
        let r = detect(&x, "untitled", &LanguageSelection::Automatic, &[]);
        assert!(r.bytes_inspected <= DETECTION_BYTE_LIMIT);
        assert_eq!(r.language, None);
        let x = input("#!/usr/bin/env -u HOME -S PYTHONUTF8=1 python3 -I\nprint(1)");
        assert_eq!(
            detect(&x, "script", &LanguageSelection::Automatic, &[])
                .language
                .as_deref(),
            Some("python")
        );
    }
    #[test]
    fn modelines_are_bounded_data_and_only_load_time_declarations() {
        assert_eq!(
            marker("vim: set ft=rust: filetype=python").as_deref(),
            Some("rust")
        );
        assert_eq!(marker("prefixvim: ft=rust"), None);
        assert_eq!(marker("vim: syn=rust syntax=python ft=../../escape"), None);
        assert_eq!(
            marker("vim: ft=python\tvi: set filetype=swift:").as_deref(),
            Some("swift")
        );
        let repeated = format!("{} ft=unknown", "vim: ".repeat(5000));
        assert_eq!(marker(&repeated).as_deref(), Some("unknown"));
        let text = format!(
            "{}\n{}\n# vim: ft=cs",
            "// middle\n".repeat(6),
            "x".repeat(100_000)
        );
        let result = detect(&input(&text), "x.py", &LanguageSelection::Automatic, &[]);
        assert_eq!(result.language.as_deref(), Some("c_sharp"));
        assert!(result.bytes_inspected <= DETECTION_BYTE_LIMIT);
        let associations = [FilenameAssociation {
            pattern: "*.h".into(),
            language: "rust".into(),
        }];
        assert_eq!(
            detect(
                &input("class Foo {};"),
                "foo.h",
                &LanguageSelection::Automatic,
                &associations
            )
            .language
            .as_deref(),
            Some("rust")
        );
    }
}

#[cfg(test)]
mod profile_tests {
    use super::*;
    use crate::document::{syntax::SyntaxInputIdentity, FormattedTextTree};
    fn input(text: &str) -> SyntaxInputSnapshot {
        SyntaxInputSnapshot::new(
            SyntaxInputIdentity {
                document: 99,
                revision: 1,
                generation: 1,
            },
            FormattedTextTree::try_from_text(text).unwrap(),
        )
    }
    fn signature(language: &str, literal: &str, matching: ContentMatch) -> ContentSignature {
        ContentSignature {
            language: language.into(),
            literal: literal.into(),
            matching,
        }
    }
    #[test]
    fn registered_rules_share_bounded_samples_and_preserve_precedence() {
        let mut profile = DetectionProfile::default();
        profile
            .register_signature(signature("custom", "MAGIC", ContentMatch::FirstLinePrefix))
            .unwrap();
        profile
            .register_disambiguator(ExtensionDisambiguator {
                extension: "h".into(),
                signature: signature("custom_header", "custom ", ContentMatch::Contains),
            })
            .unwrap();
        let detect = |text: &str, filename: &str, associations: &[FilenameAssociation]| {
            detect_with_profile(
                &input(text),
                filename,
                &LanguageSelection::Automatic,
                associations,
                &profile,
            )
        };
        assert_eq!(
            detect("MAGIC payload", "unknown", &[]).language.as_deref(),
            Some("custom")
        );
        assert_eq!(
            detect("MAGIC payload", "x.py", &[]).language.as_deref(),
            Some("python")
        );
        assert_eq!(
            detect("#!/usr/bin/python3 MAGIC", "unknown", &[])
                .language
                .as_deref(),
            Some("python")
        );
        assert_eq!(
            detect("custom class X;", "x.h", &[]).language.as_deref(),
            Some("custom_header")
        );
        assert_eq!(
            detect(
                "custom class X;",
                "x.h",
                &[FilenameAssociation {
                    pattern: "*.h".into(),
                    language: "user".into()
                }]
            )
            .language
            .as_deref(),
            Some("user")
        );
        assert_eq!(
            detect("custom // vim: ft=rust", "x.h", &[])
                .language
                .as_deref(),
            Some("rust")
        );
        assert_eq!(
            detect("ordinary", "x.h", &[]).language.as_deref(),
            Some("c")
        );
        assert_eq!(
            detect("ordinary", "x.m", &[]).language.as_deref(),
            Some("objc")
        );
        assert_eq!(
            detect("  % comment", "x.m", &[]).language.as_deref(),
            Some("matlab")
        );
        assert_eq!(
            detect("class X;", "x.h", &[]).language.as_deref(),
            Some("cpp")
        );
        assert_eq!(
            detect("  <?xml version", "unknown", &[])
                .language
                .as_deref(),
            Some("xml")
        );
        let giant = format!(
            "{}MAGIC\n{}\ncustom ",
            "x".repeat(4 * 1024 * 1024),
            "middle\n".repeat(6)
        );
        let result = detect(&giant, "x.h", &[]);
        assert_eq!(result.language.as_deref(), Some("custom_header"));
        assert!(result.bytes_inspected <= DETECTION_BYTE_LIMIT);
        let result = detect(&giant, "unknown", &[]);
        assert_eq!(result.language, None, "truncated first line cannot match");
    }
    #[test]
    fn registration_and_automaton_work_have_numeric_bounds() {
        let rules = (1..=CONTENT_RULE_LIMIT)
            .map(|length| signature("fixture", &"a".repeat(length), ContentMatch::Contains))
            .collect();
        let mut profile = DetectionProfile::compile(rules, vec![]).unwrap();
        let samples = vec![(0, "a".repeat(DETECTION_BYTE_LIMIT))];
        let (found, steps) = profile.scan(&samples);
        assert_eq!(found, u64::MAX);
        assert!(steps <= 2 * DETECTION_BYTE_LIMIT + CONTENT_RULE_LIMIT);
        assert!(profile.states_len_for_test() <= CONTENT_LITERAL_BYTE_LIMIT + 1);
        assert!(profile
            .register_signature(signature("overflow", "x", ContentMatch::Contains))
            .is_err());
        assert_eq!(
            profile.scan(&samples).0,
            found,
            "failed registration must preserve policy"
        );
        let oversized = (0..17)
            .map(|_| signature("fixture", &"a".repeat(256), ContentMatch::Contains))
            .collect();
        assert!(DetectionProfile::compile(oversized, vec![]).is_err());
        assert!(DetectionProfile::compile(
            vec![signature("../escape", "x", ContentMatch::Contains)],
            vec![]
        )
        .is_err());
        let prefix = DetectionProfile::compile(
            vec![signature("prefix", "a", ContentMatch::FirstLinePrefix)],
            vec![],
        )
        .unwrap();
        assert_eq!(prefix.scan(&[(0, "xa a a a".into())]).0, 0);
        assert_eq!(prefix.scan(&[(0, "   a".into())]).0, 1);
    }
}

#[cfg(test)]
mod integration_tests {
    use super::*;
    use crate::{
        document::{Document, Encoding, FileFormat, Format},
        layout::MockTextMeasurementProvider,
        Core,
    };
    use std::sync::Arc;
    #[test]
    fn installed_profile_redetects_without_source_changes_and_respects_explicit_none() {
        let document = Document::from_bytes_with_file_format(
            b"MAGIC payload".to_vec(),
            Encoding::Utf8,
            Format::Code,
            FileFormat::Unix,
        )
        .unwrap();
        let mut core = Core::<MockTextMeasurementProvider>::new(document);
        core.initialize_code_detection("unknown", false).unwrap();
        assert_eq!(core.code_language_detection().unwrap().language, None);
        let revision = core.document().revision();
        let mut profile = DetectionProfile::default();
        profile
            .register_signature(ContentSignature {
                language: "custom".into(),
                literal: "MAGIC".into(),
                matching: ContentMatch::FirstLinePrefix,
            })
            .unwrap();
        core.set_code_detection_profile(Arc::new(profile));
        assert_eq!(
            core.code_language_detection().unwrap().language.as_deref(),
            Some("custom")
        );
        assert_eq!(core.document().revision(), revision);
        core.set_code_language(LanguageSelection::None);
        core.set_code_detection_profile(bundled_profile());
        assert_eq!(core.code_language_detection().unwrap().language, None);
        assert_eq!(core.document().revision(), revision);
    }
}

/// Shared bounds for persisted profiles and live detection configuration.
pub fn validate_filename_associations(associations: &[FilenameAssociation]) -> Result<(), String> {
        if associations.len() > 256
            || associations.iter().any(|a| {
                a.pattern.is_empty()
                    || a.pattern.len() > 256
                    || a.pattern.contains('\0')
                    || a.language.is_empty()
                    || a.language.len() > 128
                    || !a
                        .language
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_+.#-".contains(&b))
            })
        {
            return Err("Filename association profile exceeds its bounds".into());
        }
    if serde_json::to_vec(associations).map_err(|e| e.to_string())?.len() > 128 * 1024 {
        return Err("Encoded filename associations exceed 128 KiB".into());
    }
    Ok(())
}
