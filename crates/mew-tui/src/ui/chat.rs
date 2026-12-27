use ansi_to_tui::IntoText as _;
use ratatui::style::Color;
use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState, Wrap},
    Frame,
};
use ratatui_mdstream::{LineMetadata, RenderedLines};
use std::rc::Rc;

use super::display_width;

use super::{
    BASH_LINES_COLLAPSED, BASH_LINES_EXPANDED, DIFF_LINES_MAX, TOOL_LINES_LIVE, TOOL_LINES_MAX,
};
use crate::app::{byte_at_display_offset, App, ToolDisplayState};
use mew_message::{Part, Role, ToolState};

/// State for tracking visual rows during chat rendering for drag-to-select.
struct ChatLineCtx<'t> {
    lines: &'t mut Vec<Line<'static>>,
    chat_rows: &'t mut Vec<String>,
    copy_metadata: &'t mut Vec<LineMetadata>,
    visual_row: usize,
    has_sel: bool,
    anchor_row: usize,
    anchor_col: usize,
    end_row: usize,
    end_col: usize,
    sel_fg: Color,
    sel_bg: Color,
    surface_bg: Color,
    chat_width: u16,
}

impl<'t> ChatLineCtx<'t> {
    fn push_line(&mut self, line: Line<'static>) {
        let mut end: usize = line.spans.iter().map(|span| span.content.len()).sum();
        for span in line.spans.iter().rev() {
            let trimmed = span.content.trim_end();
            end -= span.content.len() - trimmed.len();
            if !trimmed.is_empty() {
                break;
            }
        }
        let margin = line
            .spans
            .first()
            .map(|span| {
                if span.content.chars().all(|ch| ch == ' ') {
                    span.content.len()
                } else if span.content.starts_with("  ") {
                    2
                } else {
                    0
                }
            })
            .unwrap_or(0);
        let start = margin.min(end);
        self.push_copy_line(
            line,
            LineMetadata {
                content: start..end,
                continues_previous: false,
            },
        );
    }

    fn push_copy_line(&mut self, line: Line<'static>, metadata: LineMetadata) {
        // Wrap before indexing selection rows, carrying source bounds across
        // each visual continuation instead of turning it into a hard break.
        if self.chat_width > 0 && line.width() > self.chat_width as usize {
            let mut spans: Vec<Span<'static>> = Vec::new();
            let mut used = 0;
            let mut byte_start = 0;
            let mut byte_end = 0;
            let mut continuation = metadata.continues_previous;
            for grapheme in line.styled_graphemes(line.style) {
                let width = display_width(grapheme.symbol);
                if used + width > self.chat_width as usize && !spans.is_empty() {
                    let start = metadata.content.start.clamp(byte_start, byte_end) - byte_start;
                    let end = metadata.content.end.clamp(byte_start, byte_end) - byte_start;
                    self.push_copy_line(
                        Line::from(std::mem::take(&mut spans)),
                        LineMetadata {
                            content: start..end,
                            continues_previous: continuation,
                        },
                    );
                    continuation = true;
                    byte_start = byte_end;
                    used = 0;
                }
                let symbol = if width > self.chat_width as usize {
                    "�"
                } else {
                    grapheme.symbol
                };
                byte_end += symbol.len();
                used += display_width(symbol);
                if let Some(last) = spans.last_mut().filter(|span| span.style == grapheme.style) {
                    last.content.to_mut().push_str(symbol);
                } else {
                    spans.push(Span::styled(symbol.to_string(), grapheme.style));
                }
            }
            if !spans.is_empty() {
                let start = metadata.content.start.clamp(byte_start, byte_end) - byte_start;
                let end = metadata.content.end.clamp(byte_start, byte_end) - byte_start;
                self.push_copy_line(
                    Line::from(spans),
                    LineMetadata {
                        content: start..end,
                        continues_previous: continuation,
                    },
                );
            }
            return;
        }
        let mut line = if self.has_sel {
            self.apply_selection(line)
        } else {
            line
        };
        // Fill bg-less spans with the message surface background so that
        // wrapped continuation rows (and trailing cells on any row)
        // carry their surface rather than relying on ratatui's
        // Paragraph/Block to propagate it — which it does
        // inconsistently past the second wrapped line.
        //
        // Spans that already carry an explicit bg (tool blocks, code
        // fences, selection) are left
        // untouched.
        for span in &mut line.spans {
            if span.style.bg.is_none() {
                span.style = span.style.bg(self.surface_bg);
            }
        }
        // Pad to full chat width with the message surface so every
        // visual row fills the entire width.
        let used = line.width() as u16;
        if used < self.chat_width {
            line.spans.push(Span::styled(
                " ".repeat((self.chat_width - used) as usize),
                Style::default().bg(self.surface_bg),
            ));
        }
        let plain: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        self.chat_rows.push(plain);
        self.copy_metadata.push(metadata);
        self.lines.push(line);
        self.visual_row += 1;
    }

    fn push_tool_output(
        &mut self,
        width: u16,
        line: Line<'static>,
        indent: &str,
        background: Color,
    ) {
        let rendered = wrap_tool_line_with_metadata(width, line, indent, background);
        for (line, metadata) in rendered.lines.into_iter().zip(rendered.metadata) {
            self.push_copy_line(line, metadata);
        }
    }

    fn sel_range(&self) -> Option<(usize, usize)> {
        if !self.has_sel {
            return None;
        }
        let lo = self.anchor_row.min(self.end_row);
        let hi = self.anchor_row.max(self.end_row);
        let row = self.visual_row;
        if row < lo || row > hi {
            return None;
        }
        if lo == hi {
            let (a, b) = (self.anchor_col, self.end_col);
            Some((a.min(b), a.max(b)))
        } else if row == lo {
            let start = if self.anchor_row < self.end_row {
                self.anchor_col
            } else {
                self.end_col
            };
            Some((start, usize::MAX))
        } else if row == hi {
            let end = if self.anchor_row > self.end_row {
                self.anchor_col
            } else {
                self.end_col
            };
            Some((0, end))
        } else {
            Some((0, usize::MAX))
        }
    }

    fn apply_selection(&self, mut line: Line<'static>) -> Line<'static> {
        let (start_disp, end_disp) = match self.sel_range() {
            Some(r) => r,
            None => return line,
        };
        let full: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        let start = byte_at_display_offset(&full, start_disp);
        let end_excl = if end_disp == usize::MAX {
            full.len()
        } else {
            byte_at_display_offset(&full, end_disp)
        };
        if start >= end_excl {
            return line;
        }
        if start == 0 && end_excl == full.len() {
            for s in line.spans.iter_mut() {
                s.style = s.style.fg(self.sel_fg).bg(self.sel_bg);
            }
            return line;
        }
        let mut new_spans: Vec<Span<'static>> = Vec::new();
        let mut offset = 0usize;
        let sel_style = Style::default().fg(self.sel_fg).bg(self.sel_bg);
        for s in line.spans {
            let len = s.content.len();
            let span_end = offset + len;
            if span_end <= start || offset >= end_excl {
                new_spans.push(s);
            } else if offset >= start && span_end <= end_excl {
                new_spans.push(Span::styled(s.content, sel_style));
            } else {
                if offset < start && span_end <= end_excl {
                    let before = s.content[..start - offset].to_string();
                    let inside = s.content[start - offset..].to_string();
                    new_spans.push(Span::styled(before, s.style));
                    new_spans.push(Span::styled(inside, sel_style));
                } else if offset < start {
                    let before = s.content[..start - offset].to_string();
                    let inside = s.content[start - offset..end_excl - offset].to_string();
                    let after = s.content[end_excl - offset..].to_string();
                    new_spans.push(Span::styled(before, s.style));
                    new_spans.push(Span::styled(inside, sel_style));
                    new_spans.push(Span::styled(after, s.style));
                } else {
                    let inside = s.content[..end_excl - offset].to_string();
                    let after = s.content[end_excl - offset..].to_string();
                    new_spans.push(Span::styled(inside, sel_style));
                    new_spans.push(Span::styled(after, s.style));
                }
            }
            offset = span_end;
        }
        line.spans = new_spans;
        line
    }
}

pub(super) fn draw_chat(f: &mut Frame, app: &mut App, area: Rect) {
    // Reserve the rightmost 1 column for the scrollbar so tool blocks (which
    // paint app.theme.resolve("tool.background") across the full paragraph width) can't cover it. The
    // down-indicator then overlays the last column of the chat (like the
    // up-indicator at the top-left).
    let scrollbar_area = Rect {
        x: area.x + area.width.saturating_sub(1),
        y: area.y,
        width: 1.min(area.width),
        height: area.height,
    };
    let chat_inner = Rect {
        x: area.x,
        y: area.y,
        width: area.width.saturating_sub(scrollbar_area.width),
        height: area.height,
    };
    if chat_inner.width <= 2 || chat_inner.height == 0 {
        app.chat_content_area = Rect::default();
        return;
    }
    app.chat_content_area = chat_inner;
    // The chat indents every text part by 2 spaces ("  ") for a left
    // margin. The markdown renderer produces lines that, after prepending
    // that indent, are exactly `chat_inner.width` wide. User/reasoning text
    // is pre-wrapped to `md_width` so every line is ≤ chat_inner.width and
    // `Wrap` is a no-op — letting us slice the visible window directly.
    let md_width = chat_inner.width.saturating_sub(2);

    if app.last_md_width != md_width {
        app.rendered_md_cache.clear();
        app.last_md_width = md_width;
    }

    // Rebuild only when the rendered output changed (chat_dirty bumped or
    // width changed). Idle scroll frames skip the rebuild entirely.
    app.ensure_chat_rendered(md_width, chat_inner.width, chat_inner.height);

    let rc = match app.rendered_chat.as_ref() {
        Some(rc) => rc,
        None => return,
    };

    let max_scroll = rc.max_scroll;
    let total_lines = rc.total_wrapped;
    if app.auto_scroll {
        app.scroll = max_scroll;
    }
    let scroll_offset = app.scroll.min(max_scroll) as usize;
    app.chat_rendered_scroll = scroll_offset;

    // Visible window: each cached line is already ≤ chat_inner.width wide
    // (pre-wrapped), so without `Wrap` each line is exactly one visual row.
    // Slice [scroll_offset, scroll_offset + height) — O(visible) regardless
    // of scroll position or transcript size, killing ratatui's O(scroll.y)
    // skip walk.
    let visible_end = (scroll_offset + chat_inner.height as usize).min(rc.lines.len());
    let visible: Vec<ratatui::text::Line<'static>> = rc
        .lines
        .iter()
        .skip(scroll_offset)
        .take(visible_end.saturating_sub(scroll_offset))
        .cloned()
        .collect();
    // `Wrap` is kept on as a defensive safety net for any line that somehow
    // exceeds chat width after pre-wrapping. Since lines are pre-wrapped at build
    // time, `WordWrapper` returns immediately per line (1 iteration), so this
    // stays O(visible). The visible-window slice already eliminated ratatui's
    // O(scroll.y) skip — `scroll` is 0 here.
    let visible_rows = visible.len() as u16;
    let paragraph = Paragraph::new(Text::from(visible))
        .wrap(Wrap { trim: false })
        .scroll((0, 0));

    f.render_widget(paragraph, chat_inner);
    // Paragraph styles the leading cell of wide glyphs. Paint covered cells
    // too so background surfaces and selections fill the rendered frame.
    for y in chat_inner.y..chat_inner.y + visible_rows {
        let mut x = chat_inner.x;
        while x < chat_inner.right() {
            let cell = &f.buffer_mut()[(x, y)];
            let width = display_width(cell.symbol()).max(1) as u16;
            if width > 1 {
                let style = cell.style();
                f.buffer_mut().set_style(
                    Rect::new(x + 1, y, (width - 1).min(chat_inner.right() - x - 1), 1),
                    style,
                );
            }
            x += width;
        }
    }

    if total_lines > chat_inner.height {
        // ratatui's ScrollbarState only puts the thumb at the track end when
        // `position == content_length - 1`. Our scroll ranges 0..=max_scroll
        // (= total - viewport), so the content length must be max_scroll + 1
        // for the thumb to reach the bottom instead of stalling short of it.
        let mut scrollbar_state = ScrollbarState::new(max_scroll as usize + 1)
            .viewport_content_length(chat_inner.height as usize)
            .position(scroll_offset);
        let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(None)
            .end_symbol(None)
            .track_symbol(Some("│"))
            .thumb_symbol("█");
        f.render_stateful_widget(scrollbar, scrollbar_area, &mut scrollbar_state);
        app.chat_scrollbar = super::mouse_scrollbar(f, scrollbar_area, max_scroll as usize);
    }

    if app.scroll > 0 {
        let indicator = Span::styled("↑", Style::default().fg(app.theme.resolve("text.warning")));
        let indicator_area = Rect::new(area.x, area.y, 2, 1);
        f.render_widget(Paragraph::new(Line::from(indicator)), indicator_area);
    }
    if app.scroll < max_scroll {
        let indicator = Span::styled("↓", Style::default().fg(app.theme.resolve("text.warning")));
        let indicator_area = Rect::new(
            chat_inner.x + chat_inner.width - 1,
            area.y + area.height - 1,
            1,
            1,
        );
        f.render_widget(Paragraph::new(Line::from(indicator)), indicator_area);
    }
}

/// Build the full transcript as a flat `Vec<Line>` (one entry per visual
/// row, pre-wrapped to ≤ `chat_width`) plus the plain-text mirror used by
/// mouse selection. Called by `App::ensure_chat_rendered` only when the
/// cache is stale. Mutates `app.reasoning_header_rows`,
/// `app.tool_batch_header_rows`, `app.rendered_md_cache`, and
/// `app.pending_md_rerender` as side effects
/// (same as the old inline build loop).
pub(crate) fn build_chat_lines(
    app: &mut App,
    md_width: u16,
    chat_width: u16,
) -> crate::app::BuiltChat {
    let mut lines: Vec<ratatui::text::Line<'static>> = Vec::new();
    let mut chat_rows: Vec<String> = Vec::new();
    let mut copy_metadata = Vec::new();
    let tool_bg = app.theme.resolve("tool.background");
    let tool_bg_style = Style::default().bg(tool_bg);
    let msg_count = app.messages.len();
    let tool_width = chat_width;
    let recent_python: std::collections::HashSet<_> = app
        .messages
        .iter()
        .rev()
        .flat_map(|message| message.parts.iter().rev())
        .filter_map(|part| match part {
            Part::ToolCall(call)
                if call.tool_name == "python"
                    && call
                        .state
                        .input()
                        .get("source")
                        .and_then(|source| source.as_str())
                        .is_some_and(|source| source.len() <= MAX_PYTHON_DISPLAY_BYTES) =>
            {
                Some(call.base.id)
            }
            _ => None,
        })
        .take(MAX_CACHED_PYTHON_CELLS)
        .collect();
    app.python_render_cache
        .get_mut()
        .retain(|id, _| recent_python.contains(id));
    app.reasoning_header_rows.clear();
    app.tool_batch_header_rows.clear();
    app.compaction_header_rows.clear();
    let mut sel_ctx = ChatLineCtx {
        lines: &mut lines,
        chat_rows: &mut chat_rows,
        copy_metadata: &mut copy_metadata,
        visual_row: 0,
        has_sel: app.sel_anchor_row.is_some() && app.sel_end_row.is_some(),
        anchor_row: app.sel_anchor_row.unwrap_or(0),
        anchor_col: app.sel_anchor_col.unwrap_or(0),
        end_row: app.sel_end_row.unwrap_or(0),
        end_col: app.sel_end_col.unwrap_or(0),
        sel_fg: app.theme.resolve("selection.foreground"),
        sel_bg: app.theme.resolve("selection.background"),
        surface_bg: app.theme.resolve("chat.surface.background"),
        chat_width,
    };

    let mut cached_highlighter = app.md_highlighter_cache.borrow_mut();
    let needs_rebuild = cached_highlighter
        .as_ref()
        .is_none_or(|(name, _)| name != &app.theme.name);
    if needs_rebuild {
        let built = ratatui_mdstream::highlight::SyntectHighlighter::from_theme_tokens(|token| {
            match app.theme.resolve(token) {
                Color::Rgb(r, g, b) => ((r as u32) << 16) | ((g as u32) << 8) | b as u32,
                _ => 0,
            }
        });
        *cached_highlighter = Some((app.theme.name.clone(), built));
    }
    let md_highlighter = &mut cached_highlighter.as_mut().expect("highlighter cached").1;

    for (msg_idx, msg) in app.messages.iter().enumerate() {
        if msg.role == Role::System {
            if let Some(compaction) = msg.parts.iter().find_map(|part| match part {
                Part::Compaction(compaction) => Some(compaction),
                _ => None,
            }) {
                let header_row = render_compaction_block(
                    &mut sel_ctx,
                    app,
                    compaction,
                    chat_width.saturating_sub(2),
                    tool_bg_style,
                );
                app.compaction_header_rows
                    .push((compaction.base.id, header_row));
                sel_ctx.push_line(Line::from(""));
            }
            continue;
        }
        let is_last = msg_idx + 1 == msg_count;
        let is_streaming = app.streaming && is_last;
        sel_ctx.surface_bg = app.theme.resolve(if msg.role == Role::User {
            "chat.user.background"
        } else {
            "chat.surface.background"
        });
        // Guidance keeps an arrow to distinguish steering the active turn.
        let is_guidance = msg.role == Role::User
            && msg.parts.iter().any(|p| {
                matches!(
                    p,
                    Part::Text(mew_message::TextPart {
                        synthetic: true,
                        ..
                    })
                )
            });
        let (prefix, prefix_color, content_style) = if is_guidance {
            (
                "→",
                app.theme.resolve("text.warning"),
                Style::default().fg(app.theme.resolve("text.muted")),
            )
        } else {
            match msg.role {
                Role::User => (
                    " ",
                    app.theme.resolve("text.accent"),
                    Style::default().fg(app.theme.resolve("foreground")),
                ),
                Role::Assistant => (
                    "",
                    app.theme.resolve("text.muted"),
                    Style::default().fg(app.theme.resolve("foreground")),
                ),
                Role::System => unreachable!("system messages are hidden above"),
            }
        };

        let mut message_had_content = false;

        if msg.role == Role::Assistant {
            if let Some(ref meta) = msg.assistant {
                if !meta.provider_id.is_empty() && !meta.model_id.is_empty() {
                    let header = format!("{} / {}", meta.provider_id, meta.model_id);
                    let header_w = chat_width.saturating_sub(2);
                    for chunk in wrap_text_to_width(&header, header_w) {
                        sel_ctx.push_line(Line::from(vec![
                            Span::raw("  "),
                            Span::styled(
                                chunk,
                                Style::default().fg(app.theme.resolve("text.muted")),
                            ),
                        ]));
                    }
                    message_had_content = true;
                }
            }
        }

        let last_text_part_idx = msg.parts.iter().rposition(|p| matches!(p, Part::Text(_)));

        let mut part_idx = 0usize;
        while part_idx < msg.parts.len() {
            let part = &msg.parts[part_idx];

            // Check if this starts a run of consecutive ToolCall parts.
            if matches!(part, Part::ToolCall(_)) {
                // Find the end of the consecutive ToolCall run.
                let run_start = part_idx;
                while part_idx < msg.parts.len() && matches!(msg.parts[part_idx], Part::ToolCall(_))
                {
                    part_idx += 1;
                }
                let run_end = part_idx; // exclusive
                let run_len = run_end - run_start;

                // Determine batch expansion state.
                let first_id = if let Part::ToolCall(tc) = &msg.parts[run_start] {
                    tc.base.id
                } else {
                    unreachable!()
                };
                let is_expanded = app.tool_batch_expanded.contains(&first_id);
                let is_active = run_end == msg.parts.len() && is_streaming;
                let show_expanded = is_expanded || is_active || run_len <= 1;

                if show_expanded {
                    // When the user manually expanded a batch, keep a header
                    // row above the individual calls so it can be collapsed
                    // again (click or Ctrl-G).
                    if is_expanded && !is_active && run_len > 1 {
                        let mut seen = std::collections::HashSet::new();
                        let nested = msg
                            .assistant
                            .as_ref()
                            .map_or(&[][..], |meta| meta.nested_tool_calls.as_slice());
                        let unique_names: Vec<&str> = msg.parts[run_start..run_end]
                            .iter()
                            .flat_map(|p| {
                                if let Part::ToolCall(tc) = p {
                                    tool_display_names(tc, nested)
                                } else {
                                    Vec::new()
                                }
                            })
                            .filter(|n| seen.insert(*n))
                            .collect();
                        let names_str = if unique_names.len() <= 3 {
                            unique_names.join(", ")
                        } else {
                            format!("{}, +{}", unique_names[0], unique_names.len() - 1)
                        };
                        app.tool_batch_header_rows
                            .push((first_id, sel_ctx.visual_row));
                        sel_ctx.push_line(push_tool_line(
                            tool_width,
                            vec![
                                Span::styled("  ", tool_bg_style),
                                Span::styled(
                                    format!("▾ {} tool calls: {}", run_len, names_str),
                                    Style::default()
                                        .fg(app.theme.resolve("text.muted"))
                                        .bg(tool_bg)
                                        .add_modifier(Modifier::BOLD),
                                ),
                                Span::styled(
                                    "  (click or Ctrl-G to collapse)",
                                    Style::default()
                                        .fg(app.theme.resolve("text.muted"))
                                        .bg(tool_bg),
                                ),
                            ],
                            tool_bg_style,
                        ));
                    }
                    // Render each tool call individually (the original
                    // inline rendering path). For a single tool call, this
                    // is identical to the old behavior.
                    for part in &msg.parts[run_start..run_end] {
                        let tc = if let Part::ToolCall(tc) = part {
                            tc
                        } else {
                            unreachable!()
                        };
                        let nested = msg
                            .assistant
                            .as_ref()
                            .map_or(&[][..], |meta| meta.nested_tool_calls.as_slice());
                        render_single_tool_call(
                            &mut sel_ctx,
                            app,
                            tc,
                            nested,
                            recent_python.contains(&tc.base.id),
                            tool_width,
                            tool_bg_style,
                        );
                    }
                } else {
                    // Collapsed batch summary row.
                    let nested = msg
                        .assistant
                        .as_ref()
                        .map_or(&[][..], |meta| meta.nested_tool_calls.as_slice());
                    let tool_names: Vec<&str> = msg.parts[run_start..run_end]
                        .iter()
                        .flat_map(|p| {
                            if let Part::ToolCall(tc) = p {
                                tool_display_names(tc, nested)
                            } else {
                                unreachable!()
                            }
                        })
                        .collect();
                    let all_completed = msg.parts[run_start..run_end].iter().all(|p| {
                        if let Part::ToolCall(tc) = p {
                            matches!(tc.state, ToolState::Completed(_))
                        } else {
                            unreachable!()
                        }
                    });
                    let any_error = msg.parts[run_start..run_end].iter().any(|p| {
                        if let Part::ToolCall(tc) = p {
                            matches!(tc.state, ToolState::Error(_))
                        } else {
                            unreachable!()
                        }
                    });
                    let any_running = msg.parts[run_start..run_end].iter().any(|p| {
                        if let Part::ToolCall(tc) = p {
                            matches!(tc.state, ToolState::Running(_))
                        } else {
                            unreachable!()
                        }
                    });

                    let state_glyph = if any_error {
                        "✗"
                    } else if any_running {
                        "◐"
                    } else if all_completed {
                        "✓"
                    } else {
                        "○"
                    };
                    let state_color = if any_error {
                        app.theme.resolve("text.error")
                    } else if any_running {
                        app.theme.resolve("text.warning")
                    } else {
                        app.theme.resolve("text.success")
                    };

                    // Deduplicate tool names for the summary.
                    let mut seen = std::collections::HashSet::new();
                    let unique_names: Vec<&str> = tool_names
                        .iter()
                        .filter(|n| seen.insert(**n))
                        .copied()
                        .collect();
                    let names_str = if unique_names.len() <= 3 {
                        unique_names.join(", ")
                    } else {
                        format!("{}, +{}", unique_names[0], unique_names.len() - 1)
                    };

                    if let Some(line) = push_tool_edge(tool_width, true, tool_bg) {
                        sel_ctx.push_line(line);
                    }
                    // Record the visual row so mouse clicks and Ctrl-G can
                    // map back to this batch.
                    app.tool_batch_header_rows
                        .push((first_id, sel_ctx.visual_row));
                    sel_ctx.push_line(push_tool_line(
                        tool_width,
                        vec![
                            Span::styled("  ", tool_bg_style),
                            Span::styled(
                                format!("{} {} tool calls: {}", state_glyph, run_len, names_str),
                                Style::default()
                                    .fg(state_color)
                                    .bg(tool_bg)
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                "  (click or Ctrl-G to expand)",
                                Style::default()
                                    .fg(app.theme.resolve("text.muted"))
                                    .bg(tool_bg),
                            ),
                        ],
                        tool_bg_style,
                    ));
                    if let Some(line) = push_tool_edge(tool_width, false, tool_bg) {
                        sel_ctx.push_line(line);
                    }
                    message_had_content = true;
                }
                continue; // part_idx already advanced past the run
            }

            match part {
                Part::Text(tp) => {
                    if prefix.is_empty() {
                        let use_streaming = is_streaming && Some(part_idx) == last_text_part_idx;
                        let md_theme = app.theme.md_theme();
                        let md_lines: RenderedLines = if use_streaming {
                            // Use incremental RenderCache: cache committed blocks,
                            // only render the pending block each frame.
                            app.md_render_cache.extend(
                                app.md_state.committed(),
                                md_width,
                                &md_theme,
                                md_highlighter,
                            );
                            let mut lines = app.md_render_cache.collect_with_metadata();
                            // Render only the pending block incrementally.
                            if let Some(pending) = app.md_state.pending() {
                                let pending_ref = mdstream::PendingBlockRef {
                                    id: pending.id,
                                    kind: pending.kind,
                                    raw: &pending.raw,
                                    display: pending.display.as_deref(),
                                };
                                let pending_lines =
                                    ratatui_mdstream::render::render_pending_with_metadata(
                                        &pending_ref,
                                        md_width,
                                        &md_theme,
                                        md_highlighter,
                                        &ratatui_mdstream::pending::FullPending,
                                    );
                                if !lines.lines.is_empty() && !pending_lines.lines.is_empty() {
                                    lines.lines.push(Line::from(""));
                                    let continues_previous = lines
                                        .metadata
                                        .last()
                                        .is_some_and(|row| row.content.is_empty());
                                    lines.metadata.push(LineMetadata {
                                        content: 0..0,
                                        continues_previous,
                                    });
                                }
                                lines.lines.extend(pending_lines.lines);
                                lines.metadata.extend(pending_lines.metadata);
                            }
                            lines
                        } else {
                            let force_rerender = app.pending_md_rerender == Some(msg.id);
                            if force_rerender {
                                app.rendered_md_cache.remove(&tp.base.id);
                            }
                            let cache = &mut app.rendered_md_cache;
                            if let Some((cached_width, cached_text, cached_lines)) =
                                cache.get(&tp.base.id)
                            {
                                if cached_text == &tp.text && *cached_width == md_width {
                                    Rc::unwrap_or_clone(Rc::clone(cached_lines))
                                } else {
                                    cache.remove(&tp.base.id);
                                    let expanded = tp.text.replace('\u{2014}', "— ");
                                    let lines =
                                        ratatui_mdstream::render_markdown_with_metadata_and_highlighter(
                                            &expanded,
                                            md_width,
                                            &md_theme,
                                            md_highlighter,
                                        );
                                    let rc = Rc::new(lines);
                                    cache.insert(
                                        tp.base.id,
                                        (md_width, tp.text.clone(), Rc::clone(&rc)),
                                    );
                                    Rc::unwrap_or_clone(rc)
                                }
                            } else {
                                let expanded = tp.text.replace('\u{2014}', "— ");
                                let lines =
                                    ratatui_mdstream::render_markdown_with_metadata_and_highlighter(
                                        &expanded,
                                        md_width,
                                        &md_theme,
                                        md_highlighter,
                                    );
                                let rc = Rc::new(lines);
                                cache.insert(
                                    tp.base.id,
                                    (md_width, tp.text.clone(), Rc::clone(&rc)),
                                );
                                Rc::unwrap_or_clone(rc)
                            }
                        };
                        for (mut line, mut metadata) in
                            md_lines.lines.into_iter().zip(md_lines.metadata)
                        {
                            line.spans.insert(0, Span::raw("  "));
                            metadata.content.start += 2;
                            metadata.content.end += 2;
                            sel_ctx.push_copy_line(line, metadata);
                        }
                    } else {
                        // Pre-wrap user text to `md_width` so every line is
                        // ≤ chat_inner.width and `Wrap` is a no-op (lets us
                        // slice the visible window without ratatui re-wrapping).
                        // Keep two columns of padding on either side.
                        let prefix_str = format!("{} ", prefix);
                        let prefix_w = display_width(&prefix_str) as u16;
                        let content_w = md_width.saturating_sub(prefix_w);
                        for src_line in tp.text.lines() {
                            let expanded = src_line.replace('\u{2014}', "— ");
                            for (index, chunk) in wrap_text_to_width(&expanded, content_w)
                                .into_iter()
                                .enumerate()
                            {
                                let metadata = LineMetadata {
                                    content: prefix_str.len()..prefix_str.len() + chunk.len(),
                                    continues_previous: index > 0,
                                };
                                let spans = vec![
                                    Span::styled(
                                        prefix_str.clone(),
                                        Style::default().fg(prefix_color),
                                    ),
                                    Span::styled(chunk, content_style),
                                ];
                                sel_ctx.push_copy_line(Line::from(spans), metadata);
                            }
                        }
                    }
                    message_had_content = true;
                }
                Part::Reasoning(rp) => {
                    // Encrypted reasoning (OpenAI Responses Lite) arrives as
                    // opaque `encrypted_content` only — there is no readable
                    // trace to show, so skip the block entirely rather than
                    // rendering an empty "thinking" header.
                    if !rp.text.trim().is_empty() {
                        let trace_count = rp.text.lines().count();
                        let is_expanded = app.reasoning_expanded.contains(&rp.base.id);
                        let dur_text = app.reasoning_elapsed.get(&rp.base.id).map(|d| {
                            let secs = d.as_secs_f64();
                            if secs < 0.1 {
                                format!("{}ms", d.as_millis())
                            } else {
                                format!("{:.1}s", secs)
                            }
                        });
                        let header = if is_expanded {
                            "\u{25bc} thinking  [click or Ctrl-Alt-T to collapse]".to_string()
                        } else if let Some(dur) = dur_text {
                            format!(
                                "\u{25b8} thought for {} \u{00b7} {}",
                                dur,
                                trace_label(trace_count)
                            )
                        } else {
                            format!("\u{25b8} thinking \u{00b7} {}", trace_label(trace_count))
                        };
                        // Record the visual row of this header so mouse clicks
                        // can map back to this reasoning block.
                        app.reasoning_header_rows
                            .push((rp.base.id, sel_ctx.visual_row));
                        sel_ctx.push_line(Line::from(vec![
                            Span::raw("  "),
                            Span::styled(
                                header,
                                Style::default().fg(app.theme.resolve("text.muted")),
                            ),
                        ]));
                        if is_expanded {
                            // Pre-wrap reasoning text to `md_width` so each line
                            // is one visual row (same rationale as user text).
                            for src_line in rp.text.lines() {
                                for (index, chunk) in wrap_text_to_width(src_line, md_width)
                                    .into_iter()
                                    .enumerate()
                                {
                                    let metadata = LineMetadata {
                                        content: 2..2 + chunk.len(),
                                        continues_previous: index > 0,
                                    };
                                    sel_ctx.push_copy_line(
                                        Line::from(vec![
                                            Span::raw("  "),
                                            Span::styled(
                                                chunk,
                                                Style::default()
                                                    .fg(app.theme.resolve("text.muted")),
                                            ),
                                        ]),
                                        metadata,
                                    );
                                }
                            }
                        }
                        message_had_content = true;
                    }
                }
                // ToolCall parts are handled by the batching logic above.
                Part::ToolCall(_) => unreachable!(),
                Part::File(fp) => {
                    let name = fp
                        .filename
                        .as_deref()
                        .or_else(|| fp.url.rsplit('/').next())
                        .unwrap_or("file");
                    sel_ctx.push_line(Line::from(vec![
                        Span::raw("  "),
                        Span::styled(
                            "[image]  ",
                            Style::default().fg(app.theme.resolve("text.muted")),
                        ),
                        Span::styled(
                            name.to_string(),
                            Style::default().fg(app.theme.resolve("text.accent")),
                        ),
                    ]));
                    message_had_content = true;
                }
                Part::Artifact(artifact) => {
                    sel_ctx.push_line(Line::from(vec![
                        Span::raw("  "),
                        Span::styled(
                            "[artifact]  ",
                            Style::default().fg(app.theme.resolve("text.muted")),
                        ),
                        Span::styled(
                            artifact.title.clone(),
                            Style::default().fg(app.theme.resolve("text.accent")),
                        ),
                    ]));
                    message_had_content = true;
                }
                Part::ToolResult(_) => {}
                _ => {}
            }
            part_idx += 1;
        }
        if app.pending_md_rerender == Some(msg.id) {
            app.pending_md_rerender = None;
        }

        sel_ctx.surface_bg = app.theme.resolve("chat.surface.background");
        if message_had_content {
            sel_ctx.push_line(Line::from(""));
        }
    }
    #[allow(clippy::drop_non_drop)]
    drop(sel_ctx);
    crate::app::BuiltChat {
        lines,
        chat_rows,
        copy_metadata,
    }
}

/// Pluralised label for the number of visible reasoning lines.
fn trace_label(count: usize) -> String {
    if count == 1 {
        "1 trace".to_string()
    } else {
        format!("{count} traces")
    }
}

fn tool_display_names<'a>(
    tc: &'a mew_message::ToolCallPart,
    nested: &'a [mew_message::NestedToolCall],
) -> Vec<&'a str> {
    let mut names = Vec::new();
    if tc.tool_name == "python" {
        for call in nested
            .iter()
            .filter(|call| call.parent_call_id == tc.call_id)
        {
            if !names.contains(&call.tool_name.as_str()) {
                names.push(call.tool_name.as_str());
            }
        }
    }
    if names.is_empty() {
        names.push(&tc.tool_name);
    }
    names
}

const MAX_PYTHON_DISPLAY_BYTES: usize = 16 * 1024;
const MAX_CACHED_PYTHON_CELLS: usize = 256;

/// Reindent syntactically complete cells for display while preserving strings.
fn python_display_source(source: &str) -> String {
    if source.len() > MAX_PYTHON_DISPLAY_BYTES {
        return source.to_owned();
    }
    let mut parser = tree_sitter::Parser::new();
    if parser
        .set_language(&tree_sitter_python::LANGUAGE.into())
        .is_err()
    {
        return source.to_owned();
    }
    let Some(tree) = parser.parse(source, None) else {
        return source.to_owned();
    };
    if tree.root_node().has_error() {
        return source.to_owned();
    }
    fn collect_strings(node: tree_sitter::Node<'_>, ranges: &mut Vec<std::ops::Range<usize>>) {
        if node.kind() == "string" {
            ranges.push(node.byte_range());
            return;
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            collect_strings(child, ranges);
        }
    }
    let mut strings = Vec::new();
    collect_strings(tree.root_node(), &mut strings);
    let mut offset = 0;
    let mut string_index = 0;
    let mut indents = Vec::new();
    for line in source.split('\n') {
        while string_index < strings.len() && strings[string_index].end <= offset {
            string_index += 1;
        }
        let in_string = strings
            .get(string_index)
            .is_some_and(|range| range.start < offset && offset < range.end);
        offset += line.len() + 1;
        if in_string || line.trim().is_empty() {
            indents.push(None);
            continue;
        }
        let indent = line
            .bytes()
            .take_while(|b| *b == b' ' || *b == b'\t')
            .count();
        if line.as_bytes()[..indent].contains(&b'\t') {
            return source.to_owned();
        }
        indents.push(Some(indent));
    }
    let Some(unit) = indents.iter().flatten().copied().filter(|n| *n > 0).min() else {
        return source.to_owned();
    };
    if indents.iter().flatten().any(|n| n % unit != 0) {
        return source.to_owned();
    }
    source
        .split('\n')
        .zip(indents)
        .map(|(line, indent)| match indent {
            Some(n) if n > 0 => format!("{}{}", " ".repeat(n / unit * 2), &line[n..]),
            _ => line.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn python_render_lines(
    app: &App,
    part_id: mew_message::PartId,
    source: &str,
    tool_bg: Color,
    cacheable: bool,
) -> (Rc<Vec<Line<'static>>>, usize) {
    use ratatui_mdstream::highlight::{Highlighter, SYNTAX_SCOPES};
    if !cacheable {
        let mut lines = source.lines();
        let limit = if app.bash_expanded {
            usize::MAX
        } else {
            TOOL_LINES_MAX
        };
        let rendered = Rc::new(
            lines
                .by_ref()
                .take(limit)
                .map(|line| Line::raw(line.to_owned()))
                .collect(),
        );
        return (rendered, lines.count());
    }
    let palette: Vec<_> = std::iter::once(app.theme.resolve("foreground"))
        .chain(
            SYNTAX_SCOPES
                .iter()
                .map(|(_, token)| app.theme.resolve(token)),
        )
        .chain(std::iter::once(tool_bg))
        .collect();
    if let Some(entry) = app.python_render_cache.borrow().get(&part_id) {
        if entry.source == source && entry.palette == palette && entry.expanded == app.bash_expanded
        {
            return (Rc::clone(&entry.lines), entry.remaining);
        }
    }
    let limit = if app.bash_expanded {
        usize::MAX
    } else {
        TOOL_LINES_MAX
    };
    let formatted;
    let display = if app.bash_expanded || source.len() > MAX_PYTHON_DISPLAY_BYTES {
        source
    } else {
        formatted = python_display_source(source);
        &formatted
    };
    let mut highlighter = (source.len() <= MAX_PYTHON_DISPLAY_BYTES).then(|| {
        let mut highlighter =
            ratatui_mdstream::highlight::SyntectHighlighter::from_theme_tokens(|token| {
                match app.theme.resolve(token) {
                    Color::Rgb(r, g, b) => ((r as u32) << 16) | ((g as u32) << 8) | b as u32,
                    _ => 0,
                }
            });
        highlighter.begin_block(Some("py"));
        highlighter
    });
    let mut source_lines = display.lines();
    let lines = Rc::new(
        source_lines
            .by_ref()
            .take(limit)
            .map(|line| {
                let spans = if let Some(highlighter) = &mut highlighter {
                    highlighter
                        .highlight_line(Some("py"), line)
                        .into_iter()
                        .map(|(text, style)| Span::styled(text, style.bg(tool_bg)))
                        .collect::<Vec<_>>()
                } else {
                    vec![Span::raw(line.to_owned())]
                };
                Line::from(spans)
            })
            .collect(),
    );
    if let Some(highlighter) = &mut highlighter {
        highlighter.end_block();
    }
    let remaining = source_lines.count();
    if source.len() <= MAX_PYTHON_DISPLAY_BYTES {
        let mut cache = app.python_render_cache.borrow_mut();
        if cache.len() < MAX_CACHED_PYTHON_CELLS || cache.contains_key(&part_id) {
            cache.insert(
                part_id,
                crate::app::PythonRenderCacheEntry {
                    source: source.to_owned(),
                    palette,
                    expanded: app.bash_expanded,
                    lines: Rc::clone(&lines),
                    remaining,
                },
            );
        }
    }
    (lines, remaining)
}

fn render_single_tool_call(
    sel_ctx: &mut ChatLineCtx<'_>,
    app: &App,
    tc: &mew_message::ToolCallPart,
    nested_calls: &[mew_message::NestedToolCall],
    cacheable: bool,
    tool_width: u16,
    tool_bg_style: Style,
) {
    let tool_bg = app.theme.resolve("tool.background");
    let (state_label, state_color) = tool_call_label_and_color(app, tc);
    let calls = nested_calls
        .iter()
        .filter(|call| call.parent_call_id == tc.call_id);
    let label = tool_display_names(tc, nested_calls).join(", ");

    if let Some(line) = push_tool_edge(tool_width, true, tool_bg) {
        sel_ctx.push_line(line);
    }

    sel_ctx.push_line(push_tool_line(
        tool_width,
        vec![
            Span::styled("  ", tool_bg_style),
            Span::styled(
                format!("{} {}", state_label, label),
                Style::default()
                    .fg(state_color)
                    .bg(tool_bg)
                    .add_modifier(Modifier::BOLD),
            ),
        ],
        tool_bg_style,
    ));

    if let Some(args) = tool_call_args_summary(tc) {
        sel_ctx.push_line(push_tool_line(
            tool_width,
            vec![
                Span::styled("      ", tool_bg_style),
                Span::styled(
                    args,
                    Style::default()
                        .fg(app.theme.resolve("text.muted"))
                        .bg(tool_bg),
                ),
            ],
            tool_bg_style,
        ));
    }

    if tc.tool_name == "python" {
        if let Some(source) = tc
            .state
            .input()
            .get("source")
            .and_then(|value| value.as_str())
        {
            let (lines, remaining) =
                python_render_lines(app, tc.base.id, source, tool_bg, cacheable);
            for line in lines.iter() {
                sel_ctx.push_tool_output(tool_width, line.clone(), "  ", tool_bg);
            }
            if remaining > 0 {
                sel_ctx.push_tool_output(
                    tool_width,
                    Line::raw(format!("... ({remaining} more lines; ctrl-o to expand)")),
                    "  ",
                    tool_bg,
                );
            }
        }
    }

    if !app.bash_expanded && calls.clone().next().is_some() {
        sel_ctx.push_tool_output(
            tool_width,
            Line::styled(
                "nested tools · ctrl-o for details",
                Style::default().fg(app.theme.resolve("text.muted")),
            ),
            "  ",
            tool_bg,
        );
    }
    for call in calls {
        let (label, color) = match call.status {
            mew_message::NestedToolStatus::Running => ("▶", app.theme.resolve("text.warning")),
            mew_message::NestedToolStatus::Completed => ("✓", app.theme.resolve("text.success")),
            mew_message::NestedToolStatus::Error => ("✗", app.theme.resolve("text.error")),
        };
        let args = tool_args_summary(&call.tool_name, &call.input).unwrap_or_else(|| {
            let json = call.input.to_string();
            let (head, truncated) = truncate_chars(&json, 80);
            if truncated {
                format!("{head}...")
            } else {
                head
            }
        });
        let output_size = call
            .output_bytes
            .map(|size| format!(" · {size} B"))
            .unwrap_or_default();
        sel_ctx.push_tool_output(
            tool_width,
            Line::from(vec![
                Span::styled(
                    format!("↳ {label} {}", call.tool_name),
                    Style::default().fg(color),
                ),
                Span::styled(
                    format!(" {args}{output_size}"),
                    Style::default().fg(app.theme.resolve("text.muted")),
                ),
            ]),
            "  ",
            tool_bg,
        );
        if app.bash_expanded {
            if let Ok(input) = serde_json::to_string_pretty(&call.input) {
                for line in input.lines() {
                    sel_ctx.push_tool_output(
                        tool_width,
                        Line::raw(line.to_owned()),
                        "    ",
                        tool_bg,
                    );
                }
            }
        }
        if let Some(error) = &call.error {
            for line in error.lines() {
                sel_ctx.push_tool_output(
                    tool_width,
                    Line::styled(
                        line.to_owned(),
                        Style::default().fg(app.theme.resolve("text.error")),
                    ),
                    "    ",
                    tool_bg,
                );
            }
        }
    }

    if let ToolState::Running(ref running) = tc.state {
        if !running.output.is_empty() {
            let parsed = running.output.as_str().into_text().unwrap_or_default();
            let lines = parsed.lines;
            let skip = lines.len().saturating_sub(TOOL_LINES_LIVE);
            for line in lines.into_iter().skip(skip) {
                sel_ctx.push_tool_output(tool_width, line, "      ", tool_bg);
            }
        }
    }

    let completed = match app.tool_states.get(&tc.base.id) {
        Some(ToolDisplayState::Completed { output, diff }) => {
            Some((output.as_str(), diff.as_deref()))
        }
        None => match &tc.state {
            ToolState::Completed(state) => Some((state.output.as_str(), state.diff.as_deref())),
            _ => None,
        },
        _ => None,
    };
    if let Some((output, diff)) = completed {
        if !output.is_empty() {
            let parsed = output.into_text().unwrap_or_default();
            let is_bash = tc.tool_name == "bash";
            let lines = parsed.lines;
            let line_count = lines.len();

            if is_bash {
                let limit = if app.bash_expanded {
                    BASH_LINES_EXPANDED
                } else {
                    BASH_LINES_COLLAPSED
                };
                let skip = line_count.saturating_sub(limit);
                if skip > 0 {
                    sel_ctx.push_line(push_tool_line(
                        tool_width,
                        vec![
                            Span::styled("      ", tool_bg_style),
                            Span::styled(
                                format!("... ({} earlier lines)", skip),
                                Style::default()
                                    .fg(app.theme.resolve("text.muted"))
                                    .bg(tool_bg),
                            ),
                        ],
                        tool_bg_style,
                    ));
                }
                for line in lines.into_iter().skip(skip) {
                    sel_ctx.push_tool_output(tool_width, line, "      ", tool_bg);
                }
            } else {
                for line in lines.into_iter().take(TOOL_LINES_MAX) {
                    sel_ctx.push_tool_output(tool_width, line, "      ", tool_bg);
                }
                if line_count > TOOL_LINES_MAX {
                    sel_ctx.push_line(push_tool_line(
                        tool_width,
                        vec![
                            Span::styled("      ", tool_bg_style),
                            Span::styled(
                                format!("... ({} more lines)", line_count - TOOL_LINES_MAX),
                                Style::default()
                                    .fg(app.theme.resolve("text.muted"))
                                    .bg(tool_bg),
                            ),
                        ],
                        tool_bg_style,
                    ));
                }
            }
        }
        if let Some(diff) = diff {
            for line in diff.lines().take(DIFF_LINES_MAX) {
                let style = if line.starts_with('+') {
                    Style::default()
                        .fg(app.theme.resolve("text.success"))
                        .bg(tool_bg)
                } else if line.starts_with('-') {
                    Style::default()
                        .fg(app.theme.resolve("text.error"))
                        .bg(tool_bg)
                } else {
                    Style::default()
                        .fg(app.theme.resolve("text.muted"))
                        .bg(tool_bg)
                };
                sel_ctx.push_line(push_tool_line(
                    tool_width,
                    vec![
                        Span::styled("      ", tool_bg_style),
                        Span::styled(line.to_string(), style),
                    ],
                    tool_bg_style,
                ));
            }
            let diff_lines = diff.lines().count();
            if diff_lines > DIFF_LINES_MAX {
                sel_ctx.push_line(push_tool_line(
                    tool_width,
                    vec![
                        Span::styled("      ", tool_bg_style),
                        Span::styled(
                            format!("... ({} more lines)", diff_lines - DIFF_LINES_MAX),
                            Style::default()
                                .fg(app.theme.resolve("text.muted"))
                                .bg(tool_bg),
                        ),
                    ],
                    tool_bg_style,
                ));
            }
        }
    }
    let error = match app.tool_states.get(&tc.base.id) {
        Some(ToolDisplayState::Error(error)) => Some(error.as_str()),
        None => match &tc.state {
            ToolState::Error(state) => Some(state.error.as_str()),
            _ => None,
        },
        _ => None,
    };
    if let Some(err) = error {
        if !err.is_empty() {
            let parsed = err.into_text().unwrap_or_default();
            for line in parsed.lines {
                sel_ctx.push_tool_output(tool_width, line, "      ", tool_bg);
            }
        }
    }

    if let Some(line) = push_tool_edge(tool_width, false, tool_bg) {
        sel_ctx.push_line(line);
    }
}

/// Render a `CompactionPart` as a tool-call-style collapsible block. Visually
/// matches a tool call so the user can scan it the same way: a header line
/// ("context compacted · 12 messages") with an expand chevron, and the
/// summary text body when expanded. Collapsed by default since the summary
/// is usually long and not interesting at a glance.
fn render_compaction_block(
    sel_ctx: &mut ChatLineCtx<'_>,
    app: &App,
    compaction: &mew_message::CompactionPart,
    tool_width: u16,
    tool_bg_style: Style,
) -> usize {
    let tool_bg = app.theme.resolve("tool.background");
    let is_expanded = app.tool_batch_expanded.contains(&compaction.base.id);
    let chevron = if is_expanded { "▼" } else { "▶" };

    // Header: "context compacted · N messages" (auto/forced distinguishes
    // automatic vs invoked by the user).
    let removed = compaction.removed_count.unwrap_or(0);
    let label = if compaction.auto {
        "context compacted"
    } else {
        "context compacted (forced)"
    };
    let count_text = if removed == 1 {
        "1 message".to_string()
    } else {
        format!("{removed} messages")
    };

    if let Some(line) = push_tool_edge(tool_width, true, tool_bg) {
        sel_ctx.push_line(line);
    }
    let header_row = sel_ctx.visual_row;
    sel_ctx.push_line(push_tool_line(
        tool_width,
        vec![
            Span::styled("  ", tool_bg_style),
            Span::styled(
                chevron,
                Style::default()
                    .fg(app.theme.resolve("text.muted"))
                    .bg(tool_bg),
            ),
            Span::styled(" ", tool_bg_style),
            Span::styled(
                label,
                Style::default()
                    .fg(app.theme.resolve("text.accent"))
                    .bg(tool_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" · {count_text}"),
                Style::default()
                    .fg(app.theme.resolve("text.muted"))
                    .bg(tool_bg),
            ),
        ],
        tool_bg_style,
    ));
    if is_expanded {
        if let Some(summary) = compaction.summary.as_ref() {
            if !summary.is_empty() {
                for line in summary.lines() {
                    sel_ctx.push_tool_output(
                        tool_width,
                        Line::from(line.to_string()),
                        "      ",
                        tool_bg,
                    );
                }
            }
        } else {
            // Older sessions or runs that didn't capture a summary — show
            // a placeholder so the user knows the body is intentionally
            // empty, not missing.
            sel_ctx.push_line(push_tool_line(
                tool_width,
                vec![Span::styled(
                    "      (no summary captured)",
                    Style::default()
                        .fg(app.theme.resolve("text.muted"))
                        .bg(tool_bg),
                )],
                tool_bg_style,
            ));
        }
    }

    if let Some(line) = push_tool_edge(tool_width, false, tool_bg) {
        sel_ctx.push_line(line);
    }
    header_row
}

fn push_tool_line(width: u16, mut spans: Vec<Span<'static>>, pad_style: Style) -> Line<'static> {
    // Force pad_style's bg on every span so wrapped continuation rows
    // inherit the tool fill (see `push_ansi_line` for the full rationale).
    let tool_bg = pad_style.bg;
    for span in &mut spans {
        if let Some(bg) = tool_bg {
            span.style = span.style.bg(bg);
        }
    }
    let mut line = Line::from(spans);
    let used = line.width() as u16;
    if used < width {
        line.spans
            .push(Span::styled(" ".repeat((width - used) as usize), pad_style));
    }
    line
}

fn push_tool_edge(width: u16, is_top: bool, tool_bg: Color) -> Option<Line<'static>> {
    if width == 0 {
        return None;
    }
    let ch = if is_top { '▄' } else { '▀' };
    let style = Style::default().fg(tool_bg);
    Some(Line::from(vec![Span::styled(
        ch.to_string().repeat(width as usize),
        style,
    )]))
}

/// Wrap a tool output line to `width` columns with the given indent and
/// tool bg. Word-aware: prefers breaking at whitespace, falls back to
/// hard-breaking if a single word is wider than the available content
/// width. Returns one `Line` per visual row, each padded to exactly
/// `width` so the paragraph never wraps a tool line (which would leak
/// the chat bg on the continuation row's trailing cells).
pub(crate) fn wrap_tool_line(
    width: u16,
    line: Line<'static>,
    indent: &str,
    tool_bg: Color,
) -> Vec<Line<'static>> {
    wrap_tool_line_with_metadata(width, line, indent, tool_bg).lines
}

fn wrap_tool_line_with_metadata(
    width: u16,
    line: Line<'static>,
    indent: &str,
    tool_bg: Color,
) -> RenderedLines {
    let indent_w = display_width(indent) as u16;
    let content_w = width.saturating_sub(indent_w);
    if content_w == 0 {
        return RenderedLines {
            lines: vec![blank_tool_line(width, indent, tool_bg)],
            metadata: vec![LineMetadata {
                content: indent.len()..indent.len(),
                continues_previous: false,
            }],
        };
    }

    let full: String = line.spans.iter().map(|s| s.content.as_ref()).collect();

    let chunks = wrap_text_to_width(&full, content_w);
    if chunks.is_empty() {
        return RenderedLines {
            lines: vec![blank_tool_line(width, indent, tool_bg)],
            metadata: vec![LineMetadata {
                content: indent.len()..indent.len(),
                continues_previous: false,
            }],
        };
    }

    let mut rendered = RenderedLines::default();
    let mut source_offset = 0;
    for (index, chunk) in chunks.into_iter().enumerate() {
        rendered.metadata.push(LineMetadata {
            content: indent.len()..indent.len() + chunk.len(),
            continues_previous: index > 0,
        });
        let end = source_offset + chunk.len();
        let mut offset = 0;
        let mut spans = vec![Span::styled(
            indent.to_owned(),
            Style::default().bg(tool_bg),
        )];
        for span in &line.spans {
            let span_end = offset + span.content.len();
            let start = source_offset.max(offset);
            let stop = end.min(span_end);
            if start < stop {
                spans.push(Span::styled(
                    span.content[start - offset..stop - offset].to_owned(),
                    span.style.bg(tool_bg),
                ));
            }
            offset = span_end;
            if offset >= end {
                break;
            }
        }
        let used = indent_w as usize + display_width(&chunk);
        if used < width as usize {
            spans.push(Span::styled(
                " ".repeat(width as usize - used),
                Style::default().bg(tool_bg),
            ));
        }
        rendered.lines.push(Line::from(spans));
        source_offset = end;
    }
    rendered
}

fn blank_tool_line(width: u16, indent: &str, tool_bg: Color) -> Line<'static> {
    build_tool_row(width, indent, "", Style::default().bg(tool_bg), tool_bg)
}

fn build_tool_row(
    width: u16,
    prefix: &str,
    content: &str,
    content_style: Style,
    tool_bg: Color,
) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    if !prefix.is_empty() {
        spans.push(Span::styled(
            prefix.to_string(),
            Style::default().bg(tool_bg),
        ));
    }
    if !content.is_empty() {
        spans.push(Span::styled(content.to_string(), content_style));
    }
    let used: u16 = spans
        .iter()
        .map(|s| display_width(s.content.as_ref()) as u16)
        .sum();
    if used < width {
        spans.push(Span::styled(
            " ".repeat((width - used) as usize),
            Style::default().bg(tool_bg),
        ));
    }
    Line::from(spans)
}

/// Word-aware wrap `text` into chunks of at most `max_width` display
/// columns each. Prefers breaking at whitespace; hard-breaks a single
/// oversized word across chunks. Shared by the chat surface, the picker
/// list, and the permission modal so scroll math and rendering agree.
pub(crate) fn wrap_text_to_width(text: &str, max_width: u16) -> Vec<String> {
    if max_width == 0 {
        return vec![text.to_string()];
    }
    let max = max_width as usize;
    let mut chunks: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut current_w = 0usize;

    for word in text.split_inclusive(' ') {
        let word_w = display_width(word);

        // If the word alone overflows, flush current and hard-break.
        if word_w > max {
            if !current.is_empty() {
                chunks.push(std::mem::take(&mut current));
                current_w = 0;
            }
            let mut buf = String::new();
            let mut buf_w = 0;
            for ch in word.chars() {
                let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
                if buf_w + cw > max {
                    chunks.push(std::mem::take(&mut buf));
                    buf_w = 0;
                }
                buf.push(ch);
                buf_w += cw;
            }
            if !buf.is_empty() {
                current.push_str(&buf);
                current_w = buf_w;
            }
            continue;
        }

        // If adding the word (plus a space if not first) overflows, flush.
        let needed = if current.is_empty() {
            word_w
        } else {
            current_w + word_w
        };
        if needed > max {
            chunks.push(std::mem::take(&mut current));
            current.push_str(word);
            current_w = word_w;
        } else {
            current.push_str(word);
            current_w += word_w;
        }
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    if chunks.is_empty() {
        chunks.push(String::new());
    }
    chunks
}

fn tool_call_label_and_color(app: &App, tc: &mew_message::ToolCallPart) -> (&'static str, Color) {
    match app.tool_states.get(&tc.base.id) {
        Some(ToolDisplayState::Running) => ("▶", app.theme.resolve("text.warning")),
        Some(ToolDisplayState::Completed { .. }) => ("✓", app.theme.resolve("text.success")),
        Some(ToolDisplayState::Error(_)) => ("✗", app.theme.resolve("text.error")),
        None => match &tc.state {
            ToolState::Pending(_) => ("○", app.theme.resolve("text.warning")),
            ToolState::Running(_) => ("▶", app.theme.resolve("text.warning")),
            ToolState::Completed(_) => ("✓", app.theme.resolve("text.success")),
            ToolState::Error(_) => ("✗", app.theme.resolve("text.error")),
        },
    }
}

/// Split `s` into (head, truncated) with at most `max` chars in head.
/// Counts chars, not bytes: byte slicing panics when a multibyte char
/// straddles the cut point.
fn truncate_chars(s: &str, max: usize) -> (String, bool) {
    // Fast path: byte length <= max implies char count <= max.
    if s.len() <= max {
        return (s.to_string(), false);
    }
    let head: String = s.chars().take(max).collect();
    let truncated = head.len() < s.len();
    (head, truncated)
}

fn tool_call_args_summary(tc: &mew_message::ToolCallPart) -> Option<String> {
    tool_args_summary(&tc.tool_name, tc.state.input())
}

fn tool_args_summary(name: &str, input: &serde_json::Value) -> Option<String> {
    match name {
        "read" | "write" | "edit" => input
            .get("path")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        "bash" => input.get("command").and_then(|v| v.as_str()).map(|s| {
            let (head, truncated) = truncate_chars(s, 50);
            if truncated {
                format!("{head}...")
            } else {
                head
            }
        }),
        "grep" => input.get("pattern").and_then(|v| v.as_str()).map(|s| {
            let (head, truncated) = truncate_chars(s, 40);
            if truncated {
                format!("'{head}...'")
            } else {
                format!("'{head}'")
            }
        }),
        "glob" => input
            .get("pattern")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        "echo" => input.get("input").and_then(|v| v.as_str()).map(|s| {
            let (head, truncated) = truncate_chars(s, 40);
            if truncated {
                format!("'{head}...'")
            } else {
                format!("'{head}'")
            }
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_output_preserves_span_colors_across_wrapping() {
        let lines = wrap_tool_line(
            8,
            Line::from(vec![
                Span::styled("alpha ", Style::default().fg(Color::Red)),
                Span::styled("beta", Style::default().fg(Color::Blue)),
            ]),
            "  ",
            Color::Black,
        );
        assert_eq!(lines.len(), 2);
        assert!(lines[0]
            .spans
            .iter()
            .any(|span| span.content.contains("alpha") && span.style.fg == Some(Color::Red)));
        assert!(lines[1]
            .spans
            .iter()
            .any(|span| span.content.contains("beta") && span.style.fg == Some(Color::Blue)));
    }

    #[test]
    fn test_wrap_tool_line_short_returns_one_row() {
        let tool_bg = Color::Rgb(50, 50, 56);
        let content = Line::from("hello world");
        let rows = wrap_tool_line(80, content, "      ", tool_bg);
        assert_eq!(rows.len(), 1);
        // Every row is exactly `width` wide so the paragraph never wraps.
        assert_eq!(rows[0].width(), 80);
    }

    #[test]
    fn test_wrap_tool_line_long_wraps_at_word_boundary() {
        let tool_bg = Color::Rgb(50, 50, 56);
        // "hello world foo bar" is 19 chars; with indent 6 and width 16,
        // content_w = 10. Should wrap to: "hello " (6) + "world " (6) +
        // "foo bar" (7) → fits in chunks of ≤10. "hello world " is 12 > 10
        // so it breaks to "hello " (6) then "world foo " (10) then "bar".
        let content = Line::from("hello world foo bar");
        let rows = wrap_tool_line(16, content, "      ", tool_bg);
        // Every row exactly `width` wide, with the first row carrying the
        // indent and continuation rows left-aligned to the content.
        assert!(rows.len() >= 2);
        for row in &rows {
            assert_eq!(row.width(), 16);
        }
    }

    #[test]
    fn test_wrap_tool_line_hard_breaks_oversized_word() {
        let tool_bg = Color::Rgb(50, 50, 56);
        // A 20-char word at width 10 must hard-break into chunks of 10.
        let content = Line::from("a".repeat(20));
        let rows = wrap_tool_line(10, content, "", tool_bg);
        assert_eq!(rows.len(), 2);
        for row in &rows {
            assert_eq!(row.width(), 10);
        }
    }

    #[test]
    fn test_wrap_tool_line_continuation_rows_have_indent() {
        let tool_bg = Color::Rgb(50, 50, 56);
        // Indent is 6, width 16, content_w 10. "one two three" is 14
        // chars — wraps to "one two " (8) and "three" (5). Both rows
        // start with the indent so wrapped text aligns with the first row's
        // content rather than flush left.
        let content = Line::from("one two three");
        let rows = wrap_tool_line(16, content, "      ", tool_bg);
        assert!(rows.len() >= 2);
        for row in &rows {
            assert_eq!(row.spans[0].content, "      ");
        }
    }

    #[test]
    fn test_wrap_tool_line_every_row_has_tool_bg() {
        let tool_bg = Color::Rgb(50, 50, 56);
        let content = Line::from("hello world foo bar baz qux");
        let rows = wrap_tool_line(14, content, "      ", tool_bg);
        for row in &rows {
            for span in &row.spans {
                assert_eq!(
                    span.style.bg,
                    Some(tool_bg),
                    "span missing tool bg: {:?}",
                    span.content
                );
            }
        }
    }

    #[test]
    fn test_wrap_text_to_width_basic() {
        let chunks = wrap_text_to_width("the quick brown fox", 10);
        // "the quick " is 10 → fits. "brown fox" is 9 → fits.
        assert_eq!(chunks, vec!["the quick ", "brown fox"]);
    }

    #[test]
    fn test_wrap_text_to_width_hard_break() {
        let chunks = wrap_text_to_width("aaaaaaaaaa", 5);
        assert_eq!(chunks, vec!["aaaaa", "aaaaa"]);
    }

    #[test]
    fn test_em_dash_expansion_fits_within_width() {
        // Em-dash (U+2014, width 1) is expanded to "— " (width 2) before
        // wrapping. Verify that the expanded text wraps to chunks that each
        // fit within the target width — no post-wrap overflow.
        let text = "hello — world — this is a test of em-dash expansion";
        let expanded = text.replace('\u{2014}', "— ");
        let width = 20u16;
        for chunk in wrap_text_to_width(&expanded, width) {
            let w = super::display_width(&chunk);
            assert!(
                w <= width as usize,
                "chunk width {w} exceeds {width}: {chunk:?}"
            );
        }
    }

    #[test]
    fn test_em_dash_expansion_before_markdown_wrap() {
        // Regression for the bottom-clipping bug: em-dashes were expanded
        // after markdown wrapping, so a line that fit `md_width` before
        // expansion became 1 cell too wide afterwards and the Paragraph
        // safety-net re-wrapped it, pushing the last row under the input box.
        // The fix expands em-dashes before the markdown renderer wraps the
        // text, so every produced line fits inside the chat area.
        use crate::app::App;
        use mew_message::{Message, Part, Role, TextPart};

        let mut app = App::new();
        let chat_width = 12u16;
        let md_width = chat_width - 2;

        // Original display width is exactly md_width (10). After em-dash
        // expansion it would be 11, so it must wrap *before* expansion.
        let text = "abcd — def";
        let msg_id = ulid::Ulid::new();
        app.push_message(Message {
            id: msg_id,
            session_id: ulid::Ulid::new(),
            role: Role::Assistant,
            parts: vec![Part::Text(TextPart {
                base: mew_message::PartBase {
                    id: ulid::Ulid::new(),
                    message_id: msg_id,
                    session_id: ulid::Ulid::new(),
                },
                text: text.to_string(),
                synthetic: false,
            })],
            time: mew_message::Time {
                created: 0,
                completed: None,
            },
            assistant: None,
        });

        let built = build_chat_lines(&mut app, md_width, chat_width);
        assert!(
            !built.lines.is_empty(),
            "expected at least one rendered line"
        );
        for (i, line) in built.lines.iter().enumerate() {
            let line_width = line.width();
            assert!(
                line_width <= chat_width as usize,
                "line {i} width {line_width} exceeds chat_width {chat_width}: {line:?}"
            );
        }
    }

    #[test]
    fn test_compaction_block_renders_in_transcript_order_with_clickable_header() {
        // A `CompactionPart` with a `None` summary should still render a
        // hit-testable header line ("context compacted · N messages") and
        // a "(no summary captured)" placeholder when expanded. The header
        // row must be recorded in `app.compaction_header_rows` so click
        // hit-testing can find it.
        use crate::app::App;
        use mew_message::{CompactionPart, Message, Part, PartBase, Role};

        let mut app = App::new();
        app.push_user("prompt before compaction".into(), vec![]);
        let msg_id = ulid::Ulid::new();
        let part_id = ulid::Ulid::new();
        app.push_message(Message {
            id: msg_id,
            session_id: ulid::Ulid::new(),
            role: Role::System,
            parts: vec![Part::Compaction(CompactionPart {
                base: PartBase {
                    id: part_id,
                    message_id: msg_id,
                    session_id: ulid::Ulid::new(),
                },
                auto: true,
                overflow: false,
                tail_start_id: None,
                summary: None,
                removed_count: Some(7),
                preserved_context: Vec::new(),
            })],
            time: mew_message::Time {
                created: 0,
                completed: None,
            },
            assistant: None,
        });
        app.push_synthetic_message("reply after compaction".into());

        let chat_width = 60u16;
        let built = build_chat_lines(&mut app, chat_width - 2, chat_width);

        let row = |label: &str| {
            built
                .chat_rows
                .iter()
                .position(|text| text.contains(label))
                .unwrap_or_else(|| panic!("missing transcript row: {label}"))
        };
        let header = row("context compacted");
        assert!(row("prompt before compaction") < header);
        assert!(header < row("reply after compaction"));
        assert_eq!(app.compaction_header_rows, vec![(part_id, header)]);

        // The header text "context compacted" should appear in the rendered
        // output.
        let combined: String = built
            .lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            combined.contains("context compacted"),
            "header label missing from rendered chat: {combined:?}"
        );
        assert!(
            combined.contains("7 messages"),
            "removed count missing from rendered chat: {combined:?}"
        );

        // Expansion is off by default; the placeholder should NOT be visible.
        assert!(
            !combined.contains("(no summary captured)"),
            "placeholder should be hidden when collapsed: {combined:?}"
        );

        // Toggle expansion and re-render. The placeholder should now appear.
        app.tool_batch_expanded.insert(part_id);
        let built = build_chat_lines(&mut app, chat_width - 2, chat_width);
        let combined: String = built
            .lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            combined.contains("(no summary captured)"),
            "placeholder should be visible when expanded: {combined:?}"
        );
    }

    #[test]
    fn test_compaction_block_renders_summary_body_when_expanded() {
        // When the compaction has a summary, the body should appear inside
        // the rendered block once it's expanded.
        use crate::app::App;
        use mew_message::{CompactionPart, Message, Part, PartBase, Role};

        let mut app = App::new();
        let msg_id = ulid::Ulid::new();
        let part_id = ulid::Ulid::new();
        let summary = "Refactored read tool to return images. Fixed wire-builder pairing bug.";
        app.push_message(Message {
            id: msg_id,
            session_id: ulid::Ulid::new(),
            role: Role::System,
            parts: vec![Part::Compaction(CompactionPart {
                base: PartBase {
                    id: part_id,
                    message_id: msg_id,
                    session_id: ulid::Ulid::new(),
                },
                auto: true,
                overflow: false,
                tail_start_id: None,
                summary: Some(summary.to_string()),
                removed_count: Some(3),
                preserved_context: Vec::new(),
            })],
            time: mew_message::Time {
                created: 0,
                completed: None,
            },
            assistant: None,
        });

        let chat_width = 80u16;
        app.tool_batch_expanded.insert(part_id);
        let built = build_chat_lines(&mut app, chat_width - 2, chat_width);

        let combined: String = built
            .lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            combined.contains(summary),
            "summary body should appear when expanded: {combined:?}"
        );
    }

    #[test]
    fn test_chat_lines_padded_to_full_width_with_bg() {
        // Every line produced by build_chat_lines must be padded to the
        // full chat_width so wrapped continuation rows carry the chat
        // surface background rather than relying on ratatui's Paragraph
        // to propagate the Block bg (which it does inconsistently past
        // the second wrapped line).
        use crate::app::App;
        use mew_message::{Message, Part, Role, TextPart};

        let mut app = App::new();
        let chat_width = 40u16;
        let md_width = chat_width - 2;

        // Long assistant text that will wrap to multiple lines.
        let long_text = "This is a long paragraph that will definitely wrap across multiple lines when rendered at a narrow width to test background padding on continuation rows.";
        let msg_id = ulid::Ulid::new();
        app.push_message(Message {
            id: msg_id,
            session_id: ulid::Ulid::new(),
            role: Role::Assistant,
            parts: vec![Part::Text(TextPart {
                base: mew_message::PartBase {
                    id: ulid::Ulid::new(),
                    message_id: msg_id,
                    session_id: ulid::Ulid::new(),
                },
                text: long_text.to_string(),
                synthetic: false,
            })],
            time: mew_message::Time {
                created: 0,
                completed: None,
            },
            assistant: None,
        });

        let built = build_chat_lines(&mut app, md_width, chat_width);
        let chat_bg = app.theme.resolve("chat.surface.background");

        assert!(
            built.lines.len() > 3,
            "expected multiple wrapped lines, got {}",
            built.lines.len()
        );

        for (i, line) in built.lines.iter().enumerate() {
            let line_width = line.width();
            assert_eq!(
                line_width, chat_width as usize,
                "line {i} width {line_width} != chat_width {chat_width}"
            );
            // The last span (padding) must carry the chat bg.
            let has_bg = line.spans.iter().any(|s| s.style.bg == Some(chat_bg));
            assert!(has_bg, "line {i} has no span with chat surface bg");
        }
    }

    #[test]
    fn test_reasoning_headers_use_per_part_elapsed() {
        use crate::app::App;
        use mew_message::{Message, Part, ReasoningPart, Role};

        let mut app = App::new();
        let chat_width = 80u16;
        let md_width = chat_width - 2;

        let session_id = ulid::Ulid::new();
        let msg_id = ulid::Ulid::new();
        let reasoning1_id = ulid::Ulid::new();
        let reasoning2_id = ulid::Ulid::new();

        app.push_message(Message {
            id: msg_id,
            session_id,
            role: Role::Assistant,
            parts: vec![
                Part::Reasoning(ReasoningPart {
                    base: mew_message::PartBase {
                        id: reasoning1_id,
                        message_id: msg_id,
                        session_id,
                    },
                    text: "first thought".to_string(),
                    signature: None,
                    encrypted_content: None,
                    provider_item_id: None,
                }),
                Part::Reasoning(ReasoningPart {
                    base: mew_message::PartBase {
                        id: reasoning2_id,
                        message_id: msg_id,
                        session_id,
                    },
                    text: "second thought".to_string(),
                    signature: None,
                    encrypted_content: None,
                    provider_item_id: None,
                }),
            ],
            time: mew_message::Time {
                created: 0,
                completed: None,
            },
            assistant: None,
        });

        // Simulate two different recorded durations for each reasoning block.
        app.reasoning_elapsed
            .insert(reasoning1_id, std::time::Duration::from_secs(1));
        app.reasoning_elapsed
            .insert(reasoning2_id, std::time::Duration::from_secs(5));

        let built = build_chat_lines(&mut app, md_width, chat_width);
        let header_lines: Vec<String> = built
            .lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .filter(|s| s.contains("thought for"))
            .collect();

        assert_eq!(header_lines.len(), 2, "expected two reasoning headers");
        assert!(
            header_lines[0].contains("thought for 1.0s"),
            "first header should show 1.0s: {}",
            header_lines[0]
        );
        assert!(
            header_lines[1].contains("thought for 5.0s"),
            "second header should show 5.0s: {}",
            header_lines[1]
        );
    }

    fn tool_call_part(tool_name: &str, input: serde_json::Value) -> mew_message::ToolCallPart {
        let msg_id = ulid::Ulid::new();
        mew_message::ToolCallPart {
            base: mew_message::PartBase {
                id: ulid::Ulid::new(),
                message_id: msg_id,
                session_id: ulid::Ulid::new(),
            },
            tool_name: tool_name.to_string(),
            call_id: "call-1".to_string(),
            state: mew_message::ToolState::Pending(mew_message::ToolStatePending {
                input,
                time: mew_message::ToolTime {
                    start: 0,
                    end: None,
                },
            }),
            raw_input: String::new(),
        }
    }

    #[test]
    fn python_display_reindents_blocks_without_changing_multiline_strings() {
        let source = "if ready:\n    text = \"\"\"first\n    keep this indentation\n    \"\"\"\n    if text:\n        print(text)";
        assert_eq!(python_display_source(source), "if ready:\n  text = \"\"\"first\n    keep this indentation\n    \"\"\"\n  if text:\n    print(text)");
        for source in ["if x:\n\tprint(x)", "if x:\n    print("] {
            assert_eq!(python_display_source(source), source);
        }
        let source = "if ready:\n    s = f\"\"\"hello\n    {name}\n    more\"\"\"\n    print(s)";
        assert_eq!(
            python_display_source(source),
            "if ready:\n  s = f\"\"\"hello\n    {name}\n    more\"\"\"\n  print(s)"
        );
        let large = format!("if ready:\n{}", "    print('hello')\n".repeat(2000));
        assert_eq!(python_display_source(&large), large);
    }

    #[test]
    fn python_cell_renders_source_and_nested_permission_failure() {
        let mut app = App::new();
        let python = tool_call_part("python", serde_json::json!({"source": "text('hello')"}));
        app.push_message(mew_message::Message {
            id: ulid::Ulid::new(),
            session_id: ulid::Ulid::new(),
            role: mew_message::Role::Assistant,
            parts: vec![Part::ToolCall(python)],
            time: mew_message::Time {
                created: 0,
                completed: None,
            },
            assistant: Some(mew_message::AssistantMeta {
                nested_tool_calls: vec![mew_message::NestedToolCall {
                    parent_call_id: "call-1".into(),
                    call_id: "call-1:0".into(),
                    tool_name: "read".into(),
                    input: serde_json::json!({"path": "input.txt"}),
                    status: mew_message::NestedToolStatus::Completed,
                    error: None,
                    output_bytes: Some(4),
                }, mew_message::NestedToolCall {
                    parent_call_id: "call-1".into(),
                    call_id: "call-1:1".into(),
                    tool_name: "write".into(),
                    input: serde_json::json!({"path": "blocked.txt", "content": "expanded-only"}),
                    status: mew_message::NestedToolStatus::Error,
                    error: Some("permission denied\nrule blocked".into()),
                    output_bytes: None,
                }],
                ..Default::default()
            }),
        });
        let built = build_chat_lines(&mut app, 78, 80);
        let rendered = built
            .lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains("text('hello')"), "{rendered}");
        assert!(
            built.lines.iter().any(|line| {
                line.spans
                    .iter()
                    .any(|span| span.content.contains("hello") && span.style.fg.is_some())
            }),
            "Python string should have syntax color"
        );
        assert!(rendered.contains("read, write"), "{rendered}");
        assert!(!rendered.contains("▶ python"), "{rendered}");
        assert!(rendered.contains("4 B"), "{rendered}");
        assert!(rendered.contains("write"), "{rendered}");
        assert!(rendered.contains("blocked.txt"), "{rendered}");
        assert!(rendered.contains("permission denied"), "{rendered}");
        assert!(
            built.lines.iter().any(|line| {
                let text = line
                    .spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>();
                text.contains("rule blocked") && !text.contains("permission denied")
            }),
            "{rendered}"
        );
        assert!(!rendered.contains("expanded-only"), "{rendered}");
        app.toggle_bash_expanded();
        let expanded = build_chat_lines(&mut app, 78, 80)
            .lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(expanded.contains("expanded-only"), "{expanded}");
    }

    #[test]
    fn python_render_cache_prioritizes_recent_cells() {
        let mut app = App::new();
        let mut ids = Vec::new();
        for _ in 0..257 {
            let call = tool_call_part(
                "python",
                serde_json::json!({"source": "if ready:\n    print('x')"}),
            );
            ids.push(call.base.id);
            app.push_message(mew_message::Message {
                id: ulid::Ulid::new(),
                session_id: ulid::Ulid::new(),
                role: mew_message::Role::Assistant,
                parts: vec![Part::ToolCall(call)],
                time: mew_message::Time {
                    created: 0,
                    completed: None,
                },
                assistant: None,
            });
        }
        let _ = build_chat_lines(&mut app, 78, 80);
        let cache = app.python_render_cache.borrow();
        assert!(!cache.contains_key(&ids[0]));
        assert!(cache.contains_key(&ids[256]));
        assert_eq!(cache.len(), 256);
    }

    #[test]
    fn python_render_follows_source_and_theme_changes() {
        let mut app = App::new();
        app.theme = crate::theme::Theme::load("codex-light");
        let python = tool_call_part("python", serde_json::json!({"source": "text('first')"}));
        app.push_message(mew_message::Message {
            id: ulid::Ulid::new(),
            session_id: ulid::Ulid::new(),
            role: mew_message::Role::Assistant,
            parts: vec![Part::ToolCall(python)],
            time: mew_message::Time {
                created: 0,
                completed: None,
            },
            assistant: None,
        });
        let _ = build_chat_lines(&mut app, 78, 80);
        app.theme = crate::theme::Theme::load("codex-dark");
        let expected = app.theme.resolve("syntax.string");
        let themed = build_chat_lines(&mut app, 78, 80);
        assert!(themed.lines.iter().any(|line| line
            .spans
            .iter()
            .any(|span| span.content.contains("first") && span.style.fg == Some(expected))));
        if let Part::ToolCall(call) = &mut app.messages[0].parts[0] {
            if let ToolState::Pending(state) = &mut call.state {
                state.input = serde_json::json!({"source": "text('second')"});
            }
        }
        let built = build_chat_lines(&mut app, 78, 80);
        assert!(built.lines.iter().any(|line| line
            .spans
            .iter()
            .any(|span| span.content.contains("second") && span.style.fg == Some(expected))));
        assert!(!built
            .lines
            .iter()
            .any(|line| line.spans.iter().any(|span| span.content.contains("first"))));
    }

    #[test]
    fn python_highlighting_uses_active_theme() {
        let mut app = App::new();
        app.theme = crate::theme::Theme::load("codex-light");
        let expected = app.theme.resolve("syntax.string");
        let python = tool_call_part("python", serde_json::json!({"source": "text('hello')"}));
        app.push_message(mew_message::Message {
            id: ulid::Ulid::new(),
            session_id: ulid::Ulid::new(),
            role: mew_message::Role::Assistant,
            parts: vec![Part::ToolCall(python)],
            time: mew_message::Time {
                created: 0,
                completed: None,
            },
            assistant: None,
        });
        let built = build_chat_lines(&mut app, 78, 80);
        assert!(
            built.lines.iter().any(|line| line
                .spans
                .iter()
                .any(|span| span.content.contains("hello") && span.style.fg == Some(expected))),
            "expected {expected:?}: {:?}",
            built.lines
        );
    }

    #[test]
    fn python_batch_summary_names_executed_tools() {
        let mut app = App::new();
        let first = tool_call_part("python", serde_json::json!({"source": "tools.read({})"}));
        let first_id = first.base.id;
        let mut second = tool_call_part("python", serde_json::json!({"source": "tools.write({})"}));
        second.call_id = "call-2".into();
        app.push_message(mew_message::Message {
            id: ulid::Ulid::new(),
            session_id: ulid::Ulid::new(),
            role: mew_message::Role::Assistant,
            parts: vec![Part::ToolCall(first), Part::ToolCall(second)],
            time: mew_message::Time {
                created: 0,
                completed: None,
            },
            assistant: Some(mew_message::AssistantMeta {
                nested_tool_calls: vec![
                    mew_message::NestedToolCall {
                        parent_call_id: "call-1".into(),
                        call_id: "n1".into(),
                        tool_name: "read".into(),
                        input: serde_json::json!({}),
                        status: mew_message::NestedToolStatus::Completed,
                        error: None,
                        output_bytes: None,
                    },
                    mew_message::NestedToolCall {
                        parent_call_id: "call-2".into(),
                        call_id: "n2".into(),
                        tool_name: "write".into(),
                        input: serde_json::json!({}),
                        status: mew_message::NestedToolStatus::Completed,
                        error: None,
                        output_bytes: None,
                    },
                ],
                ..Default::default()
            }),
        });
        let rendered = build_chat_lines(&mut app, 78, 80)
            .lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains("2 tool calls: read, write"), "{rendered}");
        app.tool_batch_expanded.insert(first_id);
        let expanded = build_chat_lines(&mut app, 78, 80)
            .lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(expanded.contains("2 tool calls: read, write"), "{expanded}");
    }

    #[test]
    fn python_source_can_be_expanded() {
        let mut app = App::new();
        let source = (0..25)
            .map(|i| format!("line_{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let python = tool_call_part("python", serde_json::json!({"source": source}));
        app.push_message(mew_message::Message {
            id: ulid::Ulid::new(),
            session_id: ulid::Ulid::new(),
            role: mew_message::Role::Assistant,
            parts: vec![Part::ToolCall(python)],
            time: mew_message::Time {
                created: 0,
                completed: None,
            },
            assistant: None,
        });
        let text = |app: &mut App| {
            build_chat_lines(app, 78, 80)
                .lines
                .iter()
                .map(|line| {
                    line.spans
                        .iter()
                        .map(|span| span.content.as_ref())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert!(!text(&mut app).contains("line_24"));
        app.toggle_bash_expanded();
        assert!(text(&mut app).contains("line_24"));
    }

    #[test]
    fn expanded_tool_batch_renders_each_call_in_order() {
        use mew_message::{Message, Part, Role};

        let mut app = App::new();
        let first = tool_call_part("read", serde_json::json!({ "path": "alpha.txt" }));
        let second = tool_call_part("grep", serde_json::json!({ "pattern": "beta" }));
        let third = tool_call_part("glob", serde_json::json!({ "pattern": "gamma*" }));
        app.tool_batch_expanded.insert(first.base.id);
        app.push_message(Message {
            id: ulid::Ulid::new(),
            session_id: ulid::Ulid::new(),
            role: Role::Assistant,
            parts: vec![
                Part::ToolCall(first),
                Part::ToolCall(second),
                Part::ToolCall(third),
            ],
            time: mew_message::Time {
                created: 0,
                completed: None,
            },
            assistant: None,
        });

        let built = build_chat_lines(&mut app, 78, 80);
        let rendered = built
            .lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        let positions: Vec<_> = ["alpha.txt", "'beta'", "gamma*"]
            .iter()
            .map(|text| {
                rendered
                    .find(text)
                    .expect("tool arguments should be visible")
            })
            .collect();
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn test_args_summary_bash_em_dash_at_cut_point() {
        // Em dash (3 bytes) at bytes 49..52 straddles the 50-char cut point.
        let command = format!("{}— {}", "a".repeat(49), "tail");
        let part = tool_call_part("bash", serde_json::json!({ "command": command }));
        let summary = tool_call_args_summary(&part).expect("bash summary");
        assert_eq!(summary, format!("{}—...", "a".repeat(49)));
    }

    #[test]
    fn test_args_summary_grep_em_dash_at_cut_point() {
        // Em dash (3 bytes) at bytes 39..42 straddles the 40-char cut point.
        let pattern = format!("{}—{}", "a".repeat(39), "tail");
        let part = tool_call_part("grep", serde_json::json!({ "pattern": pattern }));
        let summary = tool_call_args_summary(&part).expect("grep summary");
        assert_eq!(summary, format!("'{}—...'", "a".repeat(39)));
    }

    #[test]
    fn test_args_summary_echo_em_dash_at_cut_point() {
        let input = format!("{}—{}", "b".repeat(39), "tail");
        let part = tool_call_part("echo", serde_json::json!({ "input": input }));
        let summary = tool_call_args_summary(&part).expect("echo summary");
        assert_eq!(summary, format!("'{}—...'", "b".repeat(39)));
    }

    #[test]
    fn test_args_summary_multibyte_within_char_limit_not_truncated() {
        // 20 em dashes = 60 bytes > 50, but only 20 chars → no truncation.
        let command = "\u{2014}".repeat(20);
        let part = tool_call_part("bash", serde_json::json!({ "command": command }));
        let summary = tool_call_args_summary(&part).expect("bash summary");
        assert_eq!(summary, command);
    }
}
