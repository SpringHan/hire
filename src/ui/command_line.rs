//! The bottom band: the file state line and the command line.

use std::path::PathBuf;

use ratatui::{
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style, Stylize},
    widgets::{Block, Paragraph, Widget},
    text::{Line, Span, Text},
    Frame,
};

use crate::app::{App, MacroStatus};
use crate::utils::{
    cursor_insertion_point,
    display_width,
    visual_cursor_position,
    visual_line_ranges,
    CmdContent,
    CursorPos,
};

use super::utils::shorten_path;

const WORKING_DIR_MAX_LEN: usize = 28;

/// The left state line, and the labels on its right.
pub struct StateLine<'a> {
    left_side: Line<'a>,
    right_side: Option<Line<'a>>
}

impl<'a> StateLine<'a> {
    // Callers pass two lines; an empty list would panic on `lines[0]`.
    pub fn new(lines: Vec<Line<'a>>) -> Self {
        let right_side = if lines.len() < 2 {
            None
        } else {
            Some(lines[1].to_owned())
        };

        Self {
            left_side: lines[0].to_owned(),
            right_side
        }
    }
}

impl<'a> Widget for StateLine<'a> {
    fn render(self, area: Rect, buf: &mut ratatui::prelude::Buffer)
    where Self: Sized
    {
        if self.right_side.is_none() {
            self.left_side.render(area, buf);
            return ()
        }

        let right_side = self.right_side.unwrap();

        let layout = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Percentage(100),
                Constraint::Min(right_side.width() as u16)
            ])
            .split(area);

        self.left_side.render(layout[0], buf);
        right_side.render(layout[1], buf);
    }
}

pub fn render_command_line<'a>(
    app: &App,
    frame: &mut Frame,
    area: Rect
)
{
    use crate::utils::Block as AppBlock;

    match app.selected_block {
        AppBlock::Browser(_) => {
            let mut lines: Vec<Line> = Vec::new();

            let _selected_file = app.get_file_saver();
            if let Some(selected_file) = _selected_file {
                if selected_file.cannot_read {
                    lines.push(Line::styled(
                        "DENIED",
                        Style::default().red()
                    ).alignment(Alignment::Left));
                } else if selected_file.dangling_symlink {
                    lines.push(Line::styled(
                        "DANGLING_SYMLINK",
                        app.term_colors.orphan_style
                    ).alignment(Alignment::Left));
                } else {
                    // The mode is one styled span per character, so it cannot
                    // be a single element of the line.
                    let mut spans = selected_file.mode_spans();

                    spans.push(Span::raw(" "));
                    spans.push(selected_file.owner_span());
                    spans.push(Span::raw(" "));
                    spans.push(selected_file.modified_span());
                    spans.push(Span::raw(" "));
                    spans.push(selected_file.size_span());
                    spans.push(Span::raw(" "));
                    spans.push(selected_file.symlink_span(
                        app.term_colors.symlink_style
                    ));

                    lines.push(
                        Line::from(spans).alignment(Alignment::Left)
                    );
                }
            } else {
                lines.push(Line::raw("").alignment(Alignment::Left));
            }

            let labels = state_labels(app);
            if !labels.is_empty() {
                lines.push(Line::from(labels).alignment(Alignment::Right));
            }

            frame.render_widget(
                StateLine::new(lines),
                area
            );
        },

        AppBlock::CommandLine(ref input, cursor) => {
            let block = Block::default();
            let mut para = if let CmdContent::Text(text) = input {
                Paragraph::new(text.to_owned())
            } else {
                Paragraph::new(Line::from(
                    get_command_line_span_list(
                        input,
                        cursor,
                        app.command_error
                    )
                ))
            }
            .block(block);

            if let CmdContent::String(text) = input {
                if cursor != CursorPos::None {
                    let offset = command_line_offset(
                        text,
                        cursor,
                        area.width
                    );
                    para = para.scroll((0, offset));
                }
            }

            frame.render_widget(para, area);
        },

        AppBlock::Shell(_) => {
            let lines = super::shell_block::shell_status_lines(app);

            if lines.is_empty() {
                return
            }

            frame.render_widget(StateLine::new(lines), area);
        }
    }
}

/// The labels at the right side of the state line, in the order drawn.
///
/// Every label is only included when its condition holds.
fn state_labels(app: &App) -> Vec<Span<'static>> {
    let mut labels: Vec<Span> = Vec::new();

    if let Some(working_dir) = app.working_directory.as_ref() {
        let mut style = app.term_colors.dir_style;
        if style.bg.is_some() {
            style.bg = None;
        }

        let home = std::env::var_os("HOME").map(PathBuf::from);
        labels.push(
            Span::styled(
                format!(
                    "{}",
                    shorten_path(
                        working_dir,
                        home.as_deref(),
                        WORKING_DIR_MAX_LEN
                    )
                ),
                style.add_modifier(Modifier::BOLD)
            )
        );
    }

    if app.mark_expand {
        let mut style = app.term_colors.marked_style;
        if style.bg.is_some() {
            style.bg = None;
        }

        labels.push(
            Span::styled("EXPAND", style.add_modifier(Modifier::BOLD))
        );
    }

    if app.macro_attri.status == MacroStatus::Recording {
        labels.push(
            Span::styled(
                "-- RECORDING --",
                Style::default().red().add_modifier(Modifier::BOLD)
            )
        );
    }

    if app.quit_after_output {
        let mut style = app.term_colors.symlink_style;
        if style.bg.is_some() {
            style.bg = None;
        }

        labels.push(
            Span::styled("QUIT", style.add_modifier(Modifier::BOLD))
        );
    }

    if labels.len() < 2 {
        return labels
    }

    let mut separated: Vec<Span> = Vec::new();
    for (idx, label) in labels.into_iter().enumerate() {
        if idx != 0 {
            separated.push(Span::raw(" "));
        }

        separated.push(label);
    }

    separated
}

/// The horizontal display offset which keeps the cursor inside the command
/// line when it is not expanded.
///
/// The offset is recomputed from the cursor at draw time; the command itself
/// always stays one string, so no width has to be remembered between frames.
fn command_line_offset(
    content: &str,
    cursor: CursorPos,
    width: u16
) -> u16 {
    let Some(pos) = cursor_insertion_point(content, cursor) else {
        return 0
    };

    let mut cursor_width = 1;
    if let Some(_char) = content[pos..].chars().next() {
        cursor_width = display_width(&_char.to_string()).max(1);
    }

    let cursor_column = display_width(&content[..pos]);
    let offset = (cursor_column + cursor_width)
        .saturating_sub((width as usize).max(1));

    u16::try_from(offset).unwrap_or(u16::MAX)
}

/// Split the styled command-line spans into the visual lines of the wrapped
/// editor.
///
/// The break rule mirrors `utils::visual_line_ranges`, which the vertical
/// cursor movement uses; keeping the two in step is what lets `Ctrl-p` /
/// `Ctrl-n` land on the line the user sees.
fn wrap_command_line_spans<'a>(
    spans: Vec<Span<'a>>,
    width: u16
) -> Vec<Line<'static>> {
    let width = (width as usize).max(1);
    let mut lines: Vec<Vec<Span<'static>>> = Vec::new();
    let mut line: Vec<Span<'static>> = Vec::new();
    let mut line_width = 0;
    let mut has_chars = false;

    for span in spans {
        let style = span.style;
        let mut piece = String::new();

        for _char in span.content.chars() {
            let char_width = display_width(&_char.to_string());

            if has_chars && line_width + char_width > width {
                if !piece.is_empty() {
                    line.push(Span::styled(
                        std::mem::take(&mut piece),
                        style
                    ));
                }

                lines.push(std::mem::take(&mut line));
                line_width = 0;
            }

            piece.push(_char);
            line_width += char_width;
            has_chars = true;
        }

        if !piece.is_empty() {
            line.push(Span::styled(piece, style));
        }
    }

    lines.push(line);
    lines.into_iter().map(Line::from).collect()
}

/// Keep the expanded editor's viewport on the cursor while it is being
/// edited.
///
/// `Ctrl-p` / `Ctrl-n` move the cursor between wrapped lines instead of
/// scrolling the page, so the offset which makes the cursor visible is kept
/// here, where the draw size is known. A block which only shows an error
/// message keeps using `command_scroll` as its scroll position.
pub fn sync_expanded_command_line(
    app: &mut App,
    width: u16,
    height: u16
) {
    let (content, cursor) = match &app.selected_block {
        crate::utils::Block::CommandLine(
            CmdContent::String(content),
            cursor
        ) => {
            (content, *cursor)
        },
        _ => return
    };

    let Some((row, _column)) = visual_cursor_position(
        content,
        cursor,
        width as usize
    ) else {
        return
    };

    let line_count = visual_line_ranges(content, width as usize).len();
    // The cursor at the end of a full last line is drawn on an extra visual
    // line, so the viewport has to be able to reach it.
    let total_rows = if row >= line_count {
        line_count + 1
    } else {
        line_count
    };

    let viewport = (height as usize).max(1);
    let max_scroll = total_rows.saturating_sub(viewport);
    let mut scroll = app.command_scroll
        .map(|(row, _column)| row as usize)
        .unwrap_or(0)
        .min(max_scroll);

    if row < scroll {
        scroll = row;
    } else if row >= scroll + viewport {
        scroll = row + 1 - viewport;
    }

    scroll = scroll.min(max_scroll);
    app.command_scroll = Some((
        u16::try_from(scroll).unwrap_or(u16::MAX),
        0
    ));
}

/// The command line paragraph, red when it holds an error message.
pub fn get_command_line_style<'a>(
    app: &'a App,
    content: &'a CmdContent,
    cursor: CursorPos,
    width: u16
) -> Paragraph<'a>
{
    if let CursorPos::None = cursor {
        let temp = Paragraph::new(
            content.into_text()
        )
            .scroll(app.command_scroll.unwrap());

        if app.command_error {
            return temp.red()
        }

        temp
    } else {
        let lines = wrap_command_line_spans(
            get_command_line_span_list(
                content,
                cursor,
                app.command_error
            ),
            width
        );
        let (row, _column) = app.command_scroll.unwrap_or((0, 0));

        Paragraph::new(Text::from(lines)).scroll((row, 0))
    }
}

/// Build the command line spans with the character under the cursor
/// highlighted.
///
/// The cursor is a byte offset on a character boundary, so the text is walked
/// with `char_indices()` and compared by byte position: a character count
/// would be wrong once the content holds multi-byte characters (e.g. CJK).
fn get_command_line_span_list<'a>(
    command_cont: &'a CmdContent,
    cursor: CursorPos,
    eye_catching: bool
) -> Vec<Span<'a>>
{
    if let CursorPos::Index(idx) = cursor {
        let content = command_cont.get();
        let mut span_list: Vec<Span> = Vec::new();
        let mut cursor_drawn = false;

        for (byte_start, _char) in content.char_indices() {
            let char_len = _char.len_utf8();

            // A cursor placed inside a character (which shouldn't happen, but
            // is handled gracefully) belongs to that character.
            if idx >= byte_start && idx < byte_start + char_len {
                cursor_drawn = true;
                span_list.push(
                    Span::raw(_char.to_string())
                        .fg(Color::Black)
                        .bg(Color::White)
                );
            } else {
                span_list.push(
                    Span::raw(_char.to_string()).fg(Color::White)
                );
            }
        }

        // The cursor may be placed at the end of the line, and it has to stay
        // visible in that case.
        if !cursor_drawn {
            span_list.push(
                Span::raw(" ").fg(Color::Black).bg(Color::White)
            );
        }

        return span_list
    }

    let mut span_list: Vec<Span> = Vec::new();
    span_list.push(Span::from(command_cont.get()).fg(if eye_catching {
        Color::Red
    } else {
        Color::White
    }));

    if let CursorPos::End = cursor {
        span_list.push(Span::from(" ").fg(Color::Black).bg(Color::White));
    }

    span_list
}

#[cfg(test)]
mod test {
    use ratatui::{backend::TestBackend, Terminal};

    use super::*;

    /// Return the content of the spans which are drawn as the cursor.
    fn highlighted(spans: &[Span]) -> Vec<String> {
        spans
            .iter()
            .filter(|span| span.style.bg == Some(Color::White))
            .map(|span| span.content.to_string())
            .collect()
    }

    #[test]
    fn test_command_line_cursor_with_multibyte_content() {
        let content = CmdContent::String(String::from("中文"));

        let list = get_command_line_span_list(
            &content,
            CursorPos::Index(0),
            false
        );
        assert_eq!(highlighted(&list), vec![String::from("中")]);

        let list = get_command_line_span_list(
            &content,
            CursorPos::Index(3),
            false
        );
        assert_eq!(highlighted(&list), vec![String::from("文")]);

        let list = get_command_line_span_list(&content, CursorPos::End, false);
        assert_eq!(highlighted(&list), vec![String::from(" ")]);

        // A cursor at the end of the content stays visible.
        let list = get_command_line_span_list(
            &content,
            CursorPos::Index(6),
            false
        );
        assert_eq!(highlighted(&list), vec![String::from(" ")]);
    }

    #[test]
    fn test_command_line_cursor_with_ascii_content() {
        let content = CmdContent::String(String::from(":rename"));
        let list = get_command_line_span_list(
            &content,
            CursorPos::Index(1),
            false
        );

        assert_eq!(highlighted(&list), vec![String::from("r")]);
    }

    #[test]
    fn test_command_line_offset_keeps_the_cursor_visible() {
        assert_eq!(command_line_offset("abcdef", CursorPos::End, 4), 3);
        assert_eq!(
            command_line_offset("abcdef", CursorPos::Index(1), 4),
            0
        );
        assert_eq!(command_line_offset("中文", CursorPos::End, 4), 1);
        assert_eq!(command_line_offset("abc", CursorPos::None, 4), 0);
    }

    #[test]
    fn test_unexpanded_command_line_scrolls_to_the_cursor() {
        let mut app = App::default();
        app.selected_block.set_command_line(
            String::from("abcdefghijklmnopqrstuvwxyz"),
            CursorPos::End
        );

        let mut terminal = Terminal::new(TestBackend::new(20, 1)).unwrap();
        terminal
            .draw(|frame| {
                let area = frame.area();
                render_command_line(&app, frame, area);
            })
            .unwrap();

        let buffer = terminal.backend().buffer();
        assert_eq!(buffer[(19, 0)].symbol(), " ");
        assert_eq!(buffer[(19, 0)].bg, Color::White);
    }

    #[test]
    fn test_command_line_spans_wrap_and_move_the_cursor() {
        let content = CmdContent::String(String::from("abcdef"));
        let spans = get_command_line_span_list(
            &content,
            CursorPos::Index(5),
            false
        );
        let lines = wrap_command_line_spans(spans, 4);

        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].width(), 4);
        assert_eq!(lines[1].width(), 2);
        assert!(
            lines[1].spans.iter().any(|span| {
                span.content == "f" && span.style.bg == Some(Color::White)
            })
        );

        // The fake cursor cell wraps onto a line of its own when the last
        // line is exactly full.
        let content = CmdContent::String(String::from("abcd"));
        let spans = get_command_line_span_list(
            &content,
            CursorPos::End,
            false
        );
        let lines = wrap_command_line_spans(spans, 4);

        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1].spans.len(), 1);
        assert_eq!(lines[1].spans[0].content, " ");
        assert_eq!(lines[1].spans[0].style.bg, Some(Color::White));
    }

    #[test]
    fn test_expanded_command_line_scroll_follows_the_cursor() {
        let mut app = App::default();
        app.selected_block.set_command_line(
            String::from("abcdefghij"),
            CursorPos::End
        );

        sync_expanded_command_line(&mut app, 4, 2);
        assert_eq!(app.command_scroll, Some((1, 0)));

        app.selected_block.set_command_line(
            String::from("abcdefghij"),
            CursorPos::Index(0)
        );
        sync_expanded_command_line(&mut app, 4, 2);
        assert_eq!(app.command_scroll, Some((0, 0)));
    }

    #[test]
    fn test_working_dir_label() {
        let mut app = App::default();
        assert!(state_labels(&app).is_empty());

        app.working_directory = Some(PathBuf::from("/home/user/dev/hire"));
        let labels = state_labels(&app);
        assert_eq!(labels.len(), 1);
        assert!(labels[0].content.ends_with("hire"));
    }
}
