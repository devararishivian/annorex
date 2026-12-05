//! Syntax colors for code blocks and source files.
//!
//! The grammars and the theme come from the `two-face` crate (the bat set). The colors come from the
//! `ansi` theme only. That theme gives palette indexes, so the colors follow the terminal palette.

use std::ops::Range;
use std::path::Path;
use std::sync::LazyLock;

use ratatui::style::{Color, Modifier, Style};
use syntect::easy::HighlightLines;
use syntect::highlighting::{FontStyle, Theme};
use syntect::parsing::{SyntaxReference, SyntaxSet};
use two_face::theme::EmbeddedThemeName;

/// The maximum size in bytes of a source that gets colors.
pub const COLOR_FILE_LIMIT: usize = 512 * 1024;

/// The maximum length in bytes of one line in a source that gets colors.
pub const COLOR_LINE_LIMIT: usize = 4000;

/// The grammars. They read lines that end with a newline.
static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);

/// The `ansi` theme. It gives palette colors only.
static THEME: LazyLock<Theme> =
    LazyLock::new(|| two_face::theme::extra().get(EmbeddedThemeName::Ansi).clone());

#[cfg(test)]
thread_local! {
    /// The number of sources that [`highlight`] colored on this thread.
    pub(crate) static RUNS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The styled byte ranges of one line.
pub type LineStyles = Vec<(Range<usize>, Style)>;

/// A grammar that can color a source.
#[derive(Debug, Clone, Copy)]
pub struct Language(&'static SyntaxReference);

impl Language {
    /// The name of the grammar, for example `Rust`.
    pub fn name(&self) -> &str {
        &self.0.name
    }
}

/// Wraps a grammar. Gives `None` for the plain text grammar, because it has no colors.
fn language(syntax: Option<&'static SyntaxReference>) -> Option<Language> {
    let plain = SYNTAXES.find_syntax_plain_text();
    syntax.filter(|syntax| !std::ptr::eq(*syntax, plain)).map(Language)
}

/// Finds the grammar for a file from its name, its extension, or its first line.
pub fn language_for_path(path: &Path, first_line: &str) -> Option<Language> {
    let syntaxes: &'static SyntaxSet = &SYNTAXES;
    let file_name = path.file_name().and_then(|name| name.to_str());
    let extension = path.extension().and_then(|extension| extension.to_str());
    let syntax = file_name
        .and_then(|name| syntaxes.find_syntax_by_extension(name))
        .or_else(|| extension.and_then(|extension| syntaxes.find_syntax_by_extension(extension)))
        .or_else(|| syntaxes.find_syntax_by_first_line(first_line));
    language(syntax)
}

/// The language word of the info string of a Markdown code fence: its first word.
///
/// A comma or a space ends the word, so `rust,ignore` gives `rust`. `None` for an empty info string.
pub fn fence_word(info: &str) -> Option<&str> {
    info.trim().split(|c: char| c == ',' || c.is_whitespace()).next().filter(|word| !word.is_empty())
}

/// Finds the grammar for the info string of a Markdown code fence.
///
/// Only the first word counts (see [`fence_word`]), so `rust,ignore` gives Rust.
pub fn language_for_fence(info: &str) -> Option<Language> {
    let syntaxes: &'static SyntaxSet = &SYNTAXES;
    language(syntaxes.find_syntax_by_token(fence_word(info)?))
}

/// Loads the grammars and the theme now. The first load takes a long time in a debug build, so the
/// viewer calls this on a thread when it starts. A later call does nothing.
pub fn warm_up() {
    LazyLock::force(&SYNTAXES);
    LazyLock::force(&THEME);
}

/// Colors `source`. Gives one list for each line of `source`, split on `\n`.
///
/// Each list holds byte ranges in its line, without the newline, and their styles. A range with
/// no color and no modifier is not in the list. Gives `None` when the source is larger than
/// [`COLOR_FILE_LIMIT`], when a line is longer than [`COLOR_LINE_LIMIT`], or when the grammar
/// fails.
pub fn highlight(language: &Language, source: &str) -> Option<Vec<LineStyles>> {
    if source.len() > COLOR_FILE_LIMIT || source.split('\n').any(|line| line.len() > COLOR_LINE_LIMIT) {
        return None;
    }
    #[cfg(test)]
    RUNS.with(|runs| runs.set(runs.get() + 1));
    let mut highlighter = HighlightLines::new(language.0, &THEME);
    let mut buffer = String::new();
    let mut lines = Vec::new();
    for line in source.split('\n') {
        buffer.clear();
        buffer.push_str(line);
        buffer.push('\n');
        let pieces = highlighter.highlight_line(&buffer, &SYNTAXES).ok()?;
        let mut ranges = Vec::new();
        let mut start = 0;
        for (piece_style, text) in pieces {
            let end = (start + text.len()).min(line.len());
            let style = to_style(piece_style);
            if start < end && style != Style::default() {
                ranges.push((start..end, style));
            }
            start += text.len();
        }
        lines.push(ranges);
    }
    Some(lines)
}

/// Converts a syntect style to a ratatui style. Never sets a background.
fn to_style(style: syntect::highlighting::Style) -> Style {
    let mut out = Style::default();
    if let Some(color) = ansi_color(style.foreground) {
        out = out.fg(color);
    }
    for (font, modifier) in [
        (FontStyle::BOLD, Modifier::BOLD),
        (FontStyle::ITALIC, Modifier::ITALIC),
        (FontStyle::UNDERLINE, Modifier::UNDERLINED),
    ] {
        if style.font_style.contains(font) {
            out = out.add_modifier(modifier);
        }
    }
    out
}

// Ported from bat, `src/terminal.rs`, function `to_ansi_color`.
// Copyright (c) 2018-2023 bat-developers (https://github.com/sharkdp/bat). Used under the MIT
// License. Annorex gives a ratatui color and always gives RGB for a true color.
/// Converts a theme color with the bat rule. Alpha 0 gives the palette index in `r`. Alpha 1
/// gives the terminal default, so no color. Other alpha values give RGB.
fn ansi_color(color: syntect::highlighting::Color) -> Option<Color> {
    match color.a {
        0 => Some(Color::Indexed(color.r)),
        1 => None,
        _ => Some(Color::Rgb(color.r, color.g, color.b)),
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::indexing_slicing, reason = "tests assert by panicking")]
mod tests {
    use super::*;

    fn rust() -> Language {
        language_for_fence("rust").expect("Rust grammar")
    }

    /// The style of the range that contains the byte `at`.
    fn style_at(ranges: &[(Range<usize>, Style)], at: usize) -> Option<Style> {
        ranges.iter().find(|(range, _)| range.contains(&at)).map(|(_, style)| *style)
    }

    #[test]
    fn rust_tokens_get_palette_colors() {
        let source = r#"fn main() { let s = "x"; } // c"#;
        let lines = highlight(&rust(), source).expect("colors");
        assert_eq!(lines.len(), 1);
        let ranges = &lines[0];
        let keyword = style_at(ranges, 0).expect("a range on fn");
        let string = style_at(ranges, source.find('x').expect("x")).expect("a range on the string");
        assert!(keyword.fg.is_some());
        assert!(string.fg.is_some());
        assert_ne!(keyword.fg, string.fg);
        for (_, style) in ranges {
            assert!(matches!(style.fg, None | Some(Color::Indexed(_))), "{style:?}");
        }
    }

    #[test]
    fn language_from_extension_name_and_shebang() {
        let name =
            |path: &str, first: &str| language_for_path(Path::new(path), first).map(|l| l.name().to_owned());
        assert_eq!(name("src/a.rs", "").as_deref(), Some("Rust"));
        assert_eq!(name("a.ts", "").as_deref(), Some("TypeScript"));
        assert_eq!(name("Dockerfile", "").as_deref(), Some("Dockerfile"));
        assert_eq!(name("Cargo.toml", "").as_deref(), Some("TOML"));
        let shell = name("run", "#!/bin/sh").expect("a shell grammar");
        assert_eq!(shell, "Bourne Again Shell (bash)");
        assert_eq!(name("a.unknown", ""), None);
    }

    #[test]
    fn fence_info_with_attributes() {
        let name = |info: &str| language_for_fence(info).map(|l| l.name().to_owned());
        assert_eq!(name("rust,ignore").as_deref(), Some("Rust"));
        assert_eq!(name(" python ").as_deref(), Some("Python"));
        assert_eq!(name("ts").as_deref(), Some("TypeScript"));
        assert_eq!(name("foo"), None);
        assert_eq!(name("txt"), None, "plain text has no colors");
    }

    #[test]
    fn fence_word_is_the_first_word() {
        assert_eq!(fence_word("rust,ignore"), Some("rust"));
        assert_eq!(fence_word("  python title=x "), Some("python"));
        assert_eq!(fence_word("  "), None);
    }

    #[test]
    fn warm_up_twice() {
        warm_up();
        warm_up();
        assert!(language_for_fence("rust").is_some());
    }

    #[test]
    fn guard_on_large_file_and_long_line() {
        let big = "a\n".repeat(COLOR_FILE_LIMIT / 2) + "a";
        assert_eq!(big.len(), COLOR_FILE_LIMIT + 1);
        assert!(highlight(&rust(), &big).is_none());
        let long = format!("let a = 1;\n{}\n", "a".repeat(COLOR_LINE_LIMIT + 1));
        assert!(highlight(&rust(), &long).is_none());
        let fits = format!("{}\n", "a".repeat(COLOR_LINE_LIMIT));
        assert!(highlight(&rust(), &fits).is_some());
    }

    #[test]
    fn ranges_are_on_char_boundaries() {
        let source = "let é = \"ü\";\nlet ü = 'é';\n";
        let lines = highlight(&rust(), source).expect("colors");
        let texts: Vec<&str> = source.split('\n').collect();
        assert_eq!(lines.len(), texts.len());
        assert!(lines.iter().any(|ranges| !ranges.is_empty()));
        for (ranges, text) in lines.iter().zip(texts) {
            for (range, _) in ranges {
                assert!(range.start < range.end && range.end <= text.len(), "{range:?} in {text:?}");
                assert!(text.is_char_boundary(range.start) && text.is_char_boundary(range.end));
            }
        }
    }

    #[test]
    fn block_comment_state_carries_to_the_next_line() {
        let lines = highlight(&rust(), "/* one\ntwo */ fn").expect("colors");
        let first = style_at(&lines[0], 3).expect("a comment range on line 1");
        let second = style_at(&lines[1], 0).expect("a comment range on line 2");
        assert!(first.fg.is_some());
        assert_eq!(second, first);
        let keyword = style_at(&lines[1], 7).expect("a range on fn");
        assert_ne!(keyword, first);
    }

    #[test]
    fn font_styles_become_modifiers() {
        use syntect::highlighting::{Color as Syn, Style as SynStyle};
        let plain = Syn { r: 0, g: 0, b: 0, a: 1 };
        let style = |font_style| to_style(SynStyle { foreground: plain, background: plain, font_style });
        assert_eq!(style(FontStyle::empty()), Style::default());
        assert_eq!(style(FontStyle::BOLD), Style::default().add_modifier(Modifier::BOLD));
        assert_eq!(style(FontStyle::ITALIC), Style::default().add_modifier(Modifier::ITALIC));
        assert_eq!(style(FontStyle::UNDERLINE), Style::default().add_modifier(Modifier::UNDERLINED));
        let all = style(FontStyle::BOLD | FontStyle::ITALIC | FontStyle::UNDERLINE);
        assert_eq!(
            all,
            Style::default().add_modifier(Modifier::BOLD | Modifier::ITALIC | Modifier::UNDERLINED)
        );
        let red = to_style(SynStyle {
            foreground: Syn { r: 1, g: 0, b: 0, a: 0 },
            background: plain,
            font_style: FontStyle::empty(),
        });
        assert_eq!(red, Style::default().fg(Color::Indexed(1)));
    }

    #[test]
    fn ansi_rule_of_bat() {
        use syntect::highlighting::Color as Syn;
        assert_eq!(ansi_color(Syn { r: 4, g: 0, b: 0, a: 0 }), Some(Color::Indexed(4)));
        assert_eq!(ansi_color(Syn { r: 4, g: 0, b: 0, a: 1 }), None);
        assert_eq!(ansi_color(Syn { r: 1, g: 2, b: 3, a: 0xff }), Some(Color::Rgb(1, 2, 3)));
    }
}
