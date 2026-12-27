use std::sync::OnceLock;

use ratatui::style::{Color, Modifier, Style};
use syntect::{
    highlighting::{
        HighlightIterator, HighlightState, Highlighter as SyntectHighlighterInner, StyleModifier,
        Theme, ThemeItem, ThemeSettings,
    },
    parsing::{ParseState, ScopeStack, SyntaxDefinition, SyntaxSet},
};

use crate::highlight::{Highlighter, StyledRun, SYNTAX_SCOPES};

static SYNTAX_SET: OnceLock<SyntaxSet> = OnceLock::new();

fn syntax_set() -> &'static SyntaxSet {
    SYNTAX_SET.get_or_init(|| {
        // Start from two-face's bundled syntaxes, then merge in any custom
        // definitions that two-face does not ship (e.g. Gleam).
        let mut builder = two_face::syntax::extra_newlines().into_builder();
        let gleam_syntax = include_str!("../../resources/gleam.sublime-syntax");
        if let Ok(def) = SyntaxDefinition::load_from_str(gleam_syntax, false, None) {
            builder.add(def);
        }
        builder.build()
    })
}

/// Syntax highlighter backed by syntect.
pub struct SyntectHighlighter {
    parse_state: Option<ParseState>,
    highlight_state: Option<HighlightState>,
    theme: Theme,
}

impl SyntectHighlighter {
    /// Build a palette from shared theme tokens resolved to packed RGB colors.
    pub fn from_theme_tokens(resolve: impl Fn(&str) -> u32) -> Self {
        let color = |token| {
            let rgb = resolve(token);
            syntect::highlighting::Color {
                r: (rgb >> 16) as u8,
                g: (rgb >> 8) as u8,
                b: rgb as u8,
                a: 255,
            }
        };
        Self::new(Theme {
            settings: ThemeSettings {
                foreground: Some(color("foreground")),
                ..Default::default()
            },
            scopes: SYNTAX_SCOPES
                .iter()
                .map(|(scope, token)| ThemeItem {
                    scope: scope.parse().expect("built-in syntax scopes are valid"),
                    style: StyleModifier {
                        foreground: Some(color(token)),
                        ..Default::default()
                    },
                })
                .collect(),
            ..Default::default()
        })
    }

    pub fn new(theme: Theme) -> Self {
        Self {
            parse_state: None,
            highlight_state: None,
            theme,
        }
    }
}

impl Default for SyntectHighlighter {
    fn default() -> Self {
        Self::new(default_theme())
    }
}

fn default_theme() -> Theme {
    let bytes = include_bytes!("../../resources/theme.tmTheme");
    let mut cursor = std::io::Cursor::new(bytes.as_slice());
    syntect::highlighting::ThemeSet::load_from_reader(&mut cursor)
        .expect("embedded theme.tmTheme should be valid")
}

impl Highlighter for SyntectHighlighter {
    fn begin_block(&mut self, lang: Option<&str>) {
        let ss = syntax_set();
        let syntax = lang
            .and_then(|l| ss.find_syntax_by_token(l))
            .unwrap_or_else(|| ss.find_syntax_plain_text());

        self.parse_state = Some(ParseState::new(syntax));

        let highlighter = SyntectHighlighterInner::new(&self.theme);
        self.highlight_state = Some(HighlightState::new(&highlighter, ScopeStack::new()));
    }

    fn end_block(&mut self) {
        self.parse_state = None;
        self.highlight_state = None;
    }

    fn highlight_line(&mut self, _lang: Option<&str>, line: &str) -> Vec<StyledRun> {
        let Some(parse_state) = self.parse_state.as_mut() else {
            return vec![(line.to_string(), Style::default())];
        };
        let Some(highlight_state) = self.highlight_state.as_mut() else {
            return vec![(line.to_string(), Style::default())];
        };

        let had_newline = line.ends_with('\n');
        let line_buf: std::borrow::Cow<'_, str> = if had_newline {
            std::borrow::Cow::Borrowed(line)
        } else {
            // `extra_newlines()` syntaxes expect `\n`-terminated lines to close
            // single-line constructs such as `//` and `#` comments.
            std::borrow::Cow::Owned(format!("{line}\n"))
        };
        let ss = syntax_set();
        let ops = match parse_state.parse_line(&line_buf, ss) {
            Ok(ops) => ops,
            Err(_) => return vec![(line.to_string(), Style::default())],
        };

        let highlighter = SyntectHighlighterInner::new(&self.theme);

        let iter = HighlightIterator::new(highlight_state, &ops[..], &line_buf, &highlighter);
        let mut runs: Vec<StyledRun> = iter
            .map(|(style, text)| {
                let mut ratatui_style = Style::default();

                // Foreground only — code fence background is handled by the caller.
                let fg = style.foreground;
                if fg.a > 0 {
                    ratatui_style = ratatui_style.fg(Color::Rgb(fg.r, fg.g, fg.b));
                }

                // Font style (bold, italic, underline)
                let font_style = style.font_style;
                if font_style.contains(syntect::highlighting::FontStyle::BOLD) {
                    ratatui_style = ratatui_style.add_modifier(Modifier::BOLD);
                }
                if font_style.contains(syntect::highlighting::FontStyle::ITALIC) {
                    ratatui_style = ratatui_style.add_modifier(Modifier::ITALIC);
                }
                if font_style.contains(syntect::highlighting::FontStyle::UNDERLINE) {
                    ratatui_style = ratatui_style.add_modifier(Modifier::UNDERLINED);
                }

                (text.to_string(), ratatui_style)
            })
            .collect();
        if !had_newline {
            if let Some((text, _)) = runs.last_mut() {
                if text.ends_with('\n') {
                    text.pop();
                }
                if text.is_empty() {
                    runs.pop();
                }
            }
        }
        runs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_theme_tokens_color_plain_text_and_syntax() {
        let mut highlighter = SyntectHighlighter::from_theme_tokens(|token| match token {
            "foreground" => 0x112233,
            "syntax.string" => 0x445566,
            _ => 0x778899,
        });
        highlighter.begin_block(None);
        assert_eq!(
            highlighter.highlight_line(None, "plain code")[0].1.fg,
            Some(Color::Rgb(0x11, 0x22, 0x33))
        );
        highlighter.begin_block(Some("rust"));
        let runs = highlighter.highlight_line(Some("rust"), "let message = \"hello\";");
        let (_, string) = runs
            .iter()
            .find(|(text, _)| text.contains("hello"))
            .unwrap();
        assert_eq!(string.fg, Some(Color::Rgb(0x44, 0x55, 0x66)));
    }

    #[test]
    fn test_wgsl_highlighting_produces_styles() {
        let mut highlighter = SyntectHighlighter::default();
        highlighter.begin_block(Some("wgsl"));

        let line = "@vertex\n";
        let runs = highlighter.highlight_line(None, line);

        assert!(!runs.is_empty(), "should produce runs for wgsl");

        let has_styled = runs.iter().any(|(_, style)| {
            style.fg.is_some() || style.add_modifier != ratatui::style::Modifier::empty()
        });
        assert!(has_styled, "wgsl @vertex should be syntax-highlighted");
    }

    #[test]
    fn test_gleam_highlighting_produces_styles() {
        let mut highlighter = SyntectHighlighter::default();
        highlighter.begin_block(Some("gleam"));

        let line = "pub fn main() {\n";
        let runs = highlighter.highlight_line(None, line);

        assert!(!runs.is_empty(), "should produce runs for gleam");

        let has_styled = runs.iter().any(|(_, style)| {
            style.fg.is_some() || style.add_modifier != ratatui::style::Modifier::empty()
        });
        assert!(has_styled, "gleam `pub fn` should be syntax-highlighted");
    }

    #[test]
    fn single_line_comment_does_not_bleed_without_trailing_newline() {
        let mut highlighter = SyntectHighlighter::default();
        highlighter.begin_block(Some("rust"));

        let comment_runs = highlighter.highlight_line(Some("rust"), "// comment");
        let code_runs = highlighter.highlight_line(Some("rust"), "let x = 1;");

        let comment_fg = comment_runs
            .iter()
            .find(|(t, _)| !t.is_empty())
            .and_then(|(_, s)| s.fg);
        let let_fg = code_runs
            .iter()
            .find(|(t, _)| t.contains("let"))
            .and_then(|(_, s)| s.fg);
        assert!(comment_runs.iter().all(|(t, _)| !t.ends_with('\n')));
        assert_ne!(
            comment_fg, let_fg,
            "comment color must not bleed onto next line"
        );
    }
}
