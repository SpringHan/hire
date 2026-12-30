//! Syntax highlighting of the file content preview.

use std::{
    collections::HashSet,
    env,
    path::Path,
    sync::{Arc, Mutex, RwLock},
};

use lazy_static::lazy_static;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use syntect::easy::HighlightLines;
use syntect::highlighting::{FontStyle, Style as SynStyle, Theme, ThemeSet};
use syntect::parsing::{
    SyntaxDefinition, SyntaxReference, SyntaxSet, SyntaxSetBuilder
};
use syntect::util::LinesWithEndings;

/// Syntax definitions syntect's bundled set does not ship.
///
/// The bundled set has no TOML and no INI-style syntax, so these are compiled
/// into the binary to cover `Cargo.toml`, `Cargo.lock` and `.conf` files.
const EXTRA_SYNTAXES: [&str; 2] = [
    include_str!("syntaxes/toml.sublime-syntax"),
    include_str!("syntaxes/ini.sublime-syntax"),
];

/// How many languages may keep syntect's compiled regular expressions before
/// the syntax sets are rebuilt.
///
/// syntect compiles a syntax's regexes lazily and keeps them in its
/// `SyntaxSet`; touching every bundled syntax retains hundreds of MiB. Loading
/// fresh sets takes about 20 ms, so rebuilding after this many languages bounds
/// the memory without paying that cost on every file. Two languages keep the
/// common back-and-forth between two files compiled without retaining every
/// language visited.
const MAX_CACHED_SYNTAXES: usize = 2;

lazy_static! {
    /// The current syntax sets and the languages whose lazy syntax data they
    /// hold.
    ///
    /// The `Arc` lets a highlight run without holding the lock: replacing the
    /// cache at the limit drops the old sets only after every in-flight
    /// highlight has released them.
    static ref SYNTAX_CACHE: RwLock<Arc<SyntaxCache>> =
        RwLock::new(Arc::new(SyntaxCache::new()));

    /// The theme the preview is highlighted with, see `theme_name`.
    static ref THEME: Theme = {
        let mut themes = ThemeSet::load_defaults().themes;

        themes
            .remove(theme_name())
            .expect("the theme is bundled with syntect")
    };
}

/// The syntax sets currently kept, and the languages loaded from them.
struct SyntaxCache {
    /// syntect's bundled syntax definitions.
    default: SyntaxSet,

    /// The definitions of `EXTRA_SYNTAXES`, in a set of their own.
    ///
    /// `default` is tried first; keeping these separate avoids re-linking all
    /// 75 bundled syntaxes, which costs hundreds of milliseconds.
    extra: SyntaxSet,

    /// The names of the languages whose lazy regexes this cache has compiled.
    used: Mutex<HashSet<String>>,
}

impl SyntaxCache {
    fn new() -> Self {
        let mut extra = SyntaxSetBuilder::new();

        for source in EXTRA_SYNTAXES {
            extra.add(
                SyntaxDefinition::load_from_str(source, true, None)
                    .expect("the bundled syntax definition is valid"),
            );
        }

        Self {
            default: SyntaxSet::load_defaults_newlines(),
            extra: extra.build(),
            used: Mutex::new(HashSet::new()),
        }
    }

    /// Remember `name`, unless that would exceed the cache's language budget.
    fn mark_used(&self, name: &str) -> bool {
        let mut used = self.used
            .lock()
            .unwrap_or_else(|err| err.into_inner());

        if used.contains(name) {
            return true
        }

        if used.len() >= MAX_CACHED_SYNTAXES {
            return false
        }

        used.insert(name.to_owned());
        true
    }

    /// The set and the syntax to highlight `path` with.
    ///
    /// `None` for syntect's plain text syntax (a `.txt` file is shown exactly
    /// as before). The detection is syntect's own — extension, then file name,
    /// then the first line — and it opens the file: another reason to run on
    /// the worker.
    fn syntax_for(
        &self,
        path: &Path
    ) -> Option<(&SyntaxSet, &SyntaxReference)> {
        let mut found = None;

        for set in [&self.default, &self.extra] {
            if let Some(syntax) = set.find_syntax_for_file(path).ok().flatten() {
                found = Some((set, syntax));
                break
            }
        }

        let (set, syntax) = found?;

        if syntax.name == "Plain Text" {
            return None
        }

        Some((set, syntax))
    }
}

/// Highlight `content`, the preview of the file at `path`.
///
/// `None` when no set knows a language for the file (a `.txt` file included) or
/// the parser fails; the caller keeps the unhighlighted text.
///
/// Runs on the highlighting worker for the first window (`app/highlight.rs`),
/// and on the UI thread for a reload which must be painted already coloured
/// (`app/preview.rs`). syntect parses only the window it gets, so the cost
/// follows the pane, not the file.
pub fn highlight_text(content: &str, path: &Path) -> Option<Text<'static>> {
    loop {
        let cache = SYNTAX_CACHE.read()
            .unwrap_or_else(|err| err.into_inner())
            .clone();

        let name = cache.syntax_for(path)?.1.name.clone();

        if cache.mark_used(&name) {
            let (set, syntax) = cache.syntax_for(path)?;
            return highlighted_text(content, set, syntax)
        }

        // The budget is full: replace the whole set under the write lock.
        // Another thread may have replaced it while this one waited; only the
        // thread which wins the race rebuilds, and every thread whose `cache`
        // is stale simply retries on the fresh sets.
        let mut current = SYNTAX_CACHE.write()
            .unwrap_or_else(|err| err.into_inner());

        if !Arc::ptr_eq(&cache, &current) {
            continue
        }

        *current = Arc::new(SyntaxCache::new());
        drop(current);
        drop(cache);
        release_freed_memory();
    }
}

/// Return the memory of the dropped syntax sets to the OS.
///
/// Dropping the sets frees their compiled regexes, but glibc's allocator keeps
/// the pages in its arena. Without trimming, a user watching RSS sees the
/// cache budget in use long after the sets were replaced.
fn release_freed_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::malloc_trim(0);
    }
}

/// Highlight `content` with `syntax`, which belongs to `set`, or `None` when
/// syntect fails on a line (a broken regular expression in a definition); the
/// caller then keeps the unhighlighted text.
fn highlighted_text(
    content: &str,
    set: &SyntaxSet,
    syntax: &SyntaxReference,
) -> Option<Text<'static>>
{
    let mut highlighter = HighlightLines::new(syntax, &THEME);
    let mut text = Text::default();

    // `LinesWithEndings` keeps the newline: the parser needs it to know where a
    // line ends (a block comment does not end with the line).
    for line in LinesWithEndings::from(content) {
        let ranges = highlighter.highlight_line(line, set).ok()?;

        let spans: Vec<Span> = ranges
            .into_iter()
            .map(|(style, piece)| {
                // The line break is drawn by the `Line`, not by a span.
                let piece = piece.strip_suffix('\n').unwrap_or(piece);

                // A tab has no width in a `Span`.
                Span::styled(piece.replace('\t', "    "), convert(style))
            })
            .filter(|span| !span.content.is_empty())
            .collect();

        text.lines.push(Line::from(spans));
    }

    Some(text)
}

/// Map a syntect style onto the colours and attributes ratatui draws.
///
/// Only the foreground is used: the theme's background belongs to an editor
/// window, the preview is drawn on the terminal's own background.
fn convert(style: SynStyle) -> Style {
    let foreground = style.foreground;
    let mut converted =
        Style::new().fg(Color::Rgb(foreground.r, foreground.g, foreground.b));

    if style.font_style.contains(FontStyle::BOLD) {
        converted = converted.add_modifier(Modifier::BOLD);
    }

    if style.font_style.contains(FontStyle::ITALIC) {
        converted = converted.add_modifier(Modifier::ITALIC);
    }

    if style.font_style.contains(FontStyle::UNDERLINE) {
        converted = converted.add_modifier(Modifier::UNDERLINED);
    }

    converted
}

/// The name of the theme to highlight with.
///
/// hire does not know the terminal's background, so `$COLORFGBG` (`"fg;bg"`,
/// set by many terminals) picks the palette; without it the dark one is used.
fn theme_name() -> &'static str {
    if light_background() {
        "base16-ocean.light"
    } else {
        "base16-ocean.dark"
    }
}

/// Whether `$COLORFGBG` says that the terminal background is light.
fn light_background() -> bool {
    env::var("COLORFGBG").is_ok_and(|value| is_light_background(&value))
}

/// Whether a `$COLORFGBG` value (`"fg;bg"`) names a light background.
///
/// The background is the last field; palette entries 0-6 are the dark colours
/// and 7 and above the light ones (`"15;0"` is white on black).
fn is_light_background(value: &str) -> bool {
    let background = value.rsplit(';').next().unwrap_or("");

    background.trim().parse::<u8>().is_ok_and(|index| index >= 7)
}

#[cfg(test)]
mod test {
    use std::fs;
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::utils::{plain_text, read_probe};

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();

        let dir = std::env::temp_dir().join(format!(
            "hire-syntax-{}-{}-{}",
            std::process::id(),
            tag,
            nanos
        ));

        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_file(path: &Path, content: &[u8]) -> fs::File {
        let mut file = fs::File::create(path).unwrap();
        file.write_all(content).unwrap();

        fs::File::open(path).unwrap()
    }

    /// What the preview shows for `path`: the plain text, then the highlighted
    /// text when there is a language to highlight.
    fn preview(path: &Path, content: &[u8]) -> Text<'static> {
        write_file(path, content);
        let content = String::from_utf8_lossy(content);

        match highlight_text(&content, path) {
            Some(text) => text,
            None => plain_text(&content).unwrap(),
        }
    }

    fn styles(text: &Text<'_>) -> Vec<Style> {
        text.lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .map(|span| span.style)
            .collect()
    }

    fn content(text: &Text<'_>) -> String {
        text.lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<String>>()
            .join("\n")
    }

    #[test]
    fn test_source_file_is_highlighted() {
        let dir = temp_dir("source");
        let path = dir.join("main.rs");

        let text = preview(
            &path,
            b"// hi\nfn main() {\n    let answer = 42;\n}\n"
        );

        assert_eq!(text.lines.len(), 4);
        assert_eq!(
            content(&text),
            "// hi\nfn main() {\n    let answer = 42;\n}"
        );

        let styles = styles(&text);
        assert!(styles.len() > 1);

        let first = styles[0];
        assert!(
            styles.iter().any(|style| *style != first),
            "the theme colours more than the default foreground"
        );

        // Every span has the theme's foreground instead of the terminal
        // default, which is what makes the preview coloured.
        assert!(
            styles.iter().all(|style| style.fg.is_some()),
            "{styles:?}"
        );

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_tabs_are_expanded() {
        let dir = temp_dir("tab");
        let path = dir.join("main.rs");

        let text = preview(&path, b"fn\tmain() {}\n");

        assert!(!content(&text).contains('\t'), "{}", content(&text));
        assert_eq!(content(&text), "fn    main() {}");

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_plain_text_is_not_highlighted() {
        let dir = temp_dir("plain");
        let path = dir.join("notes.txt");

        let text = preview(&path, b"fn main() {\n}\n");

        let styles = styles(&text);
        assert!(!styles.is_empty());
        assert!(
            styles.iter().all(|style| *style == styles[0]),
            "plain text keeps one style"
        );
        assert!(styles[0].fg.is_none(), "{:?}", styles[0]);

        fs::remove_dir_all(&dir).unwrap();
    }

    /// A file without an extension or a known one is not highlighted either,
    /// so the fallback does not lose the ANSI colours a log may contain.
    #[test]
    fn test_unknown_file_keeps_ansi_colours() {
        let dir = temp_dir("ansi");
        let path = dir.join("run.log");

        let text = preview(&path, b"\x1b[31mred\x1b[0m plain\n");

        let styles = styles(&text);
        assert!(
            styles.contains(&Style::new().fg(Color::Red)),
            "{styles:?}"
        );

        fs::remove_dir_all(&dir).unwrap();
    }

    /// Invalid UTF-8 makes the preview show an image or the MIME type.
    #[test]
    fn test_binary_file_is_an_error() {
        let dir = temp_dir("binary");
        let path = dir.join("image.png");

        let file = write_file(&path, &[0xff, 0xfe, 0x00, 0x01]);

        assert!(read_probe(&file).is_err());

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_light_background_guess() {
        assert!(!is_light_background("15;0"));
        assert!(!is_light_background("0"));
        assert!(!is_light_background(""));
        assert!(!is_light_background("0;6"));
        assert!(is_light_background("0;7"));
        assert!(is_light_background("0;15"));
        assert!(is_light_background("0; 15"));
    }

    /// Both themes `theme_name` can return are bundled with syntect, which is
    /// what the `expect` in the `THEME` initializer relies on.
    #[test]
    fn test_themes_are_bundled() {
        let themes = ThemeSet::load_defaults().themes;

        assert!(themes.contains_key("base16-ocean.dark"));
        assert!(themes.contains_key("base16-ocean.light"));
    }

    /// The extra definitions claim formats syntect's bundled set does not know.
    #[test]
    fn test_config_files_are_highlighted() {
        let dir = temp_dir("config");
        let path = dir.join("Cargo.toml");

        let text = preview(
            &path,
            b"# comment\n[package]\nname = \"hire\"\ncount = 42\n"
        );

        assert_eq!(
            content(&text),
            "# comment\n[package]\nname = \"hire\"\ncount = 42"
        );

        let colours = styles(&text);
        assert!(
            colours.iter().any(|style| *style != colours[0]),
            "the TOML file is coloured"
        );

        // The comment, the table, the key and the value each get their own
        // colour, so the preview is more than one style of highlight.
        let distinct = colours
            .iter()
            .filter(|style| **style != colours[0])
            .count();
        assert!(distinct >= 2, "{colours:?}");

        // `.lock` is TOML as well; `.conf`, `.ini` and `.cfg` are INI-shaped.
        for name in ["Cargo.lock", "app.conf", "app.ini", "app.cfg"] {
            let path = dir.join(name);
            let text = preview(&path, b"[section]\nkey = value\n");
            let colours = styles(&text);

            assert!(
                colours.iter().any(|style| *style != colours[0]),
                "{name} is coloured"
            );
        }

        fs::remove_dir_all(&dir).unwrap();
    }

    /// The cache admits a fixed number of languages, then asks its owner to
    /// replace it; a language it already holds is always admitted.
    #[test]
    fn test_syntax_cache_limits_its_languages() {
        let cache = SyntaxCache::new();

        for idx in 0..MAX_CACHED_SYNTAXES {
            assert!(cache.mark_used(&format!("language-{idx}")));
        }

        assert!(cache.mark_used("language-0"));
        assert!(!cache.mark_used("language-one-too-many"));
    }

    /// A rebuild drops every compiled language; the next request must still
    /// find and highlight its syntax in the fresh sets.
    #[test]
    fn test_highlighting_survives_a_cache_rebuild() {
        let cases = [
            ("a.rs", "fn main() {}\n"),
            ("a.py", "def f():\n    pass\n"),
            ("a.c", "int main(void) { return 0; }\n"),
            ("a.cpp", "int main() { return 0; }\n"),
            ("a.css", "body { color: red; }\n"),
            ("a.html", "<html></html>\n"),
            ("a.js", "function f() {}\n"),
            ("a.json", "{\"a\": 1}\n"),
            ("a.md", "# title\n"),
            ("a.rb", "def f\nend\n"),
            ("a.sh", "#!/bin/sh\necho hi\n"),
            ("a.sql", "SELECT 1;\n"),
            ("a.xml", "<a/>\n"),
            ("a.yaml", "a: 1\n"),
        ];

        for (name, content) in cases {
            assert!(
                highlight_text(content, Path::new(name)).is_some(),
                "{name} should be highlighted after a cache rebuild"
            );
        }
    }

    #[test]
    fn test_config_extensions_have_a_syntax() {
        let cache = SyntaxCache::new();

        for name in [
            "Cargo.toml",
            "Cargo.lock",
            "app.conf",
            "app.ini",
            "app.cfg",
            "app.properties",
            "app.desktop",
            ".editorconfig",
            ".env",
        ] {
            assert!(
                cache.syntax_for(Path::new(name)).is_some(),
                "{name} should have a syntax"
            );
        }

        assert!(cache.syntax_for(Path::new("notes.unknown")).is_none());
    }
}
