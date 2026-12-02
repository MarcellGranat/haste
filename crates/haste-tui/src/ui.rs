//! Drawing. All state lives in [`crate::app::App`]. Colours come from [`crate::theme`].

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{
    Block, Clear, List, ListItem, ListState, Paragraph, Scrollbar, ScrollbarOrientation,
    ScrollbarState, Wrap,
};
use ratatui::Frame;

use crate::app::{summary, App, Key, Mode, TodayFocus, View};
use crate::inbox::{self, CHANNELS};
use crate::theme;
use haste_core::proposal::ProposalState;
use haste_proto::ThreadView;

/// What a click on a screen area does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    /// The same as pressing this key (the header's tabs).
    Key(Key),
    /// A list row this many rows from the selected one: negative is above it.
    Row(isize),
}

thread_local! {
    /// The click targets of the frame drawn last, newest (topmost) last.
    static HITS: std::cell::RefCell<Vec<(Rect, Hit)>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn add_hit(rect: Rect, hit: Hit) {
    HITS.with(|h| h.borrow_mut().push((rect, hit)));
}

/// The click target under a terminal cell, if any.
#[must_use]
pub fn hit_at(x: u16, y: u16) -> Option<Hit> {
    HITS.with(|h| {
        h.borrow()
            .iter()
            .rev()
            .find(|(r, _)| x >= r.x && x < r.right() && y >= r.y && y < r.bottom())
            .map(|(_, hit)| *hit)
    })
}

pub fn draw(frame: &mut Frame<'_>, app: &App) {
    HITS.with(|h| h.borrow_mut().clear());
    frame.render_widget(Block::new().style(theme::text()), frame.area());
    // under the emoji keyboard the screen it was opened from stays as it was
    let base = match &app.mode {
        Mode::Emoji { back } => back.as_ref(),
        other => other,
    };
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(2),
    ])
    .areas(frame.area());

    draw_header(frame, app, header);
    match app.view {
        View::Today => draw_today(frame, app, body),
        View::Channels => draw_channels(frame, app, body),
        View::Calendar => draw_calendar(frame, app, body),
        View::Later => draw_later(frame, app, body),
        View::Muted => draw_muted(frame, app, body),
        View::Logs => draw_logs(frame, app, body),
        View::Claude => draw_claude(frame, app, body),
        View::Approvals => draw_approvals(frame, app, body),
    }
    if let Mode::Detail(id) = &base {
        draw_detail(frame, app, id, body);
    }
    if matches!(
        base,
        Mode::Read | Mode::Attachments | Mode::Preview | Mode::React { .. }
    ) {
        draw_reader(frame, app, body);
    }
    if matches!(base, Mode::React { .. }) {
        draw_emoji(frame, frame.area(), " React · press a key · Esc ");
    }
    if matches!(base, Mode::Attachments | Mode::Preview) {
        draw_attachments(frame, app, frame.area());
    }
    if *base == Mode::Preview {
        draw_preview(frame, app, frame.area());
    }
    if *base == Mode::RemindForm {
        draw_remind(frame, app, frame.area());
    }
    if *base == Mode::NewMessage {
        draw_new_message(frame, app, frame.area());
    }
    if *base == Mode::EventEdit {
        draw_event_edit(frame, app, frame.area());
    }
    if *base == Mode::NewEvent {
        draw_new_event(frame, app, frame.area());
    }
    if *base == Mode::TaskDuration {
        draw_task_duration(frame, app, frame.area());
    }
    if let Mode::SendAt { input, pick, .. } = base {
        draw_send_at(frame, app, frame.area(), input, *pick);
    }
    if let Mode::Snooze {
        thread_id,
        input,
        todo,
        pick,
    } = base
    {
        draw_snooze(frame, app, frame.area(), (thread_id, input, *todo, *pick));
    }
    if matches!(
        base,
        Mode::Compose | Mode::Rewrite | Mode::ConfirmDiscardCompose | Mode::ConfirmReply
    ) || (matches!(base, Mode::SendAt { .. }) && app.compose.is_some())
    {
        let replying = app
            .compose
            .as_ref()
            .is_some_and(|c| matches!(c.kind, crate::compose::ComposeKind::Reply { .. }))
            && app.reader.is_some();
        if replying {
            // the thread on top, the editor docked at the bottom: reply with the thread in view
            let editor_h = (body.height / 3)
                .clamp(9, 16)
                .min(body.height.saturating_sub(4));
            let [top, bottom] =
                Layout::vertical([Constraint::Min(3), Constraint::Length(editor_h)]).areas(body);
            draw_reader(frame, app, top);
            draw_compose(frame, app, bottom, true);
        } else {
            draw_compose(frame, app, frame.area(), false);
        }
    }
    if *base == Mode::Rewrite {
        draw_rewrite(frame, app, frame.area());
    }
    if *base == Mode::Label {
        draw_labels(frame, app, frame.area());
    }
    draw_footer(frame, app, footer);
    if matches!(app.mode, Mode::Emoji { .. }) {
        draw_emoji(frame, frame.area(), " Emoji · press a key · Esc goes back ");
    }
}

/// A rectangle `w` x `h` (clamped) in the middle of `area`.
fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}

/// The few keys a reply box shows: the editor, send, and the list of the rest.
fn reply_hint_line() -> Line<'static> {
    let key = |k: &'static str| {
        Span::styled(
            k,
            Style::new()
                .fg(theme::HINT_KEY)
                .add_modifier(Modifier::BOLD),
        )
    };
    let text = |t: &'static str| Span::styled(t, Style::new().fg(theme::HINT_TEXT));
    Line::from(vec![
        text(" "),
        key("Ctrl-g"),
        text(" edit in $EDITOR · "),
        key("Enter"),
        text(" send · "),
        key("Ctrl-r"),
        text(" rewrite · "),
        key("Ctrl-h"),
        text(" more keys "),
    ])
}

/// The list of every key of the reply box, over it, closed by any key.
fn draw_reply_help(frame: &mut Frame<'_>, over: Rect) {
    const KEYS: [(&str, &str); 15] = [
        ("Enter", "send (asks y or n first; only y sends)"),
        ("Tab / Right", "take the suggested reply (dimmed text)"),
        ("Ctrl-r", "rewrite the reply with the local model"),
        ("Ctrl-z", "put back the text from before a rewrite"),
        ("Ctrl-j / Alt-Enter", "new line"),
        ("Ctrl-a / Ctrl-e", "start / end of the line"),
        ("Ctrl-u", "delete from here to the start of the line"),
        ("Ctrl-o", "emoji keyboard"),
        ("Ctrl-l", "send later, at a time you choose"),
        ("Ctrl-f", "attach a file"),
        ("Ctrl-x", "remove the last attached file"),
        ("Ctrl-s", "keep it as a draft"),
        ("Ctrl-g", "write it in $EDITOR"),
        ("Esc", "close the box (keep a draft, or discard)"),
        ("any key", "closes this list"),
    ];
    let height = u16::try_from(KEYS.len() + 2).unwrap_or(14);
    let rect = centered(over, 64.min(over.width.saturating_sub(4)), height);
    frame.render_widget(Clear, rect);
    let block = theme::panel(" Reply keys ").border_style(pane_border(true));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let lines: Vec<Line<'_>> = KEYS
        .iter()
        .map(|(k, what)| {
            Line::from(vec![
                Span::styled(
                    format!(" {k:<18}"),
                    Style::new()
                        .fg(theme::HINT_KEY)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(*what, Style::new().fg(theme::TEXT)),
            ])
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
}

/// The rewrite popup over the reply box.
fn draw_rewrite(frame: &mut Frame<'_>, app: &App, area: Rect) {
    use crate::rewrite::{Phase, OPTIONS};
    let Some(form) = &app.rewrite else {
        return;
    };
    let rect = centered(area, 64.min(area.width.saturating_sub(4)), 14);
    frame.render_widget(Clear, rect);
    let block = theme::panel(" Rewrite the reply · local model ").border_style(pane_border(true));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let key = Style::new()
        .fg(theme::HINT_KEY)
        .add_modifier(Modifier::BOLD);
    let dim = Style::new().fg(theme::OVERLAY0);
    let text = Style::new().fg(theme::TEXT);
    let picked = Style::new()
        .fg(theme::BASE)
        .bg(theme::MAUVE)
        .add_modifier(Modifier::BOLD);
    let mut lines: Vec<Line<'_>> = Vec::new();
    match &form.phase {
        Phase::Choose => {
            for (i, (name, _)) in OPTIONS.iter().enumerate() {
                let on = i == form.selected;
                lines.push(Line::from(vec![
                    Span::styled(format!(" {} ", i + 1), key),
                    Span::styled(format!(" {name:<40}"), if on { picked } else { text }),
                ]));
            }
            lines.push(Line::raw(""));
            lines.push(Line::from(Span::styled(
                "  ↑↓ choose · Enter or 1-5 runs · Esc goes back",
                dim,
            )));
        }
        Phase::Instruction => {
            lines.push(Line::from(Span::styled(" What should the model do?", dim)));
            lines.push(Line::from(vec![
                Span::styled(" › ", key),
                Span::styled(inbox::sanitize(&form.instruction), text),
                Span::styled("▏", Style::new().fg(theme::MAUVE)),
            ]));
            lines.push(Line::raw(""));
            lines.push(Line::from(Span::styled(
                "  Enter runs · Esc goes back to the choices",
                dim,
            )));
        }
        Phase::Working => {
            lines.push(Line::from(Span::styled(" rewriting …", text)));
            lines.push(Line::raw(""));
            lines.push(Line::from(Span::styled("  Esc stops waiting", dim)));
        }
        Phase::Preview(result) => {
            for l in result.lines().take(8) {
                lines.push(Line::from(Span::styled(
                    format!(" {}", inbox::sanitize(l)),
                    text,
                )));
            }
            lines.push(Line::raw(""));
            lines.push(Line::from(Span::styled(
                "  Enter takes it (Ctrl-Z in the reply undoes) · Esc keeps your text",
                dim,
            )));
        }
    }
    if let Some(message) = &form.message {
        lines.push(Line::from(Span::styled(
            format!(" {}", inbox::sanitize(message)),
            Style::new().fg(theme::YELLOW),
        )));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_compose(frame: &mut Frame<'_>, app: &App, area: Rect, docked: bool) {
    let Some(c) = &app.compose else {
        return;
    };
    let rect = if docked {
        area
    } else {
        centered(area, 90, area.height.saturating_sub(4).max(12))
    };
    frame.render_widget(Clear, rect);
    let heading = format!(" {} ", c.heading);
    // a reply has a colour of its own, so it cannot be mistaken for the thread above it
    let reply = matches!(c.kind, crate::compose::ComposeKind::Reply { .. });
    let accent = if reply {
        theme::REPLY
    } else {
        theme::BORDER_ACTIVE
    };
    let block = theme::panel(&heading)
        .border_style(Style::new().fg(accent))
        .title_style(Style::new().fg(accent).add_modifier(Modifier::BOLD));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let attach_rows = u16::try_from(c.attachments.len().min(4)).unwrap_or(4) + 1;
    let mut constraints: Vec<Constraint> = c
        .fields
        .iter()
        .map(|f| {
            if f.area.lines().len() == 1
                && !f.label.starts_with("Note")
                && !f.label.starts_with("Add")
            {
                Constraint::Length(3)
            } else {
                Constraint::Min(5)
            }
        })
        .collect();
    constraints.push(Constraint::Length(attach_rows));
    constraints.push(Constraint::Length(1));
    let areas = Layout::vertical(constraints).split(inner);
    for (i, f) in c.fields.iter().enumerate() {
        let focused = i == c.focus;
        let box_area = areas[i];
        let label = format!(" {} ", f.label);
        let b = theme::panel(&label).border_style(if reply && focused {
            Style::new().fg(accent)
        } else {
            pane_border(focused)
        });
        let text_area = b.inner(box_area);
        frame.render_widget(b, box_area);
        let mut lines: Vec<Line<'_>> = f
            .area
            .lines()
            .iter()
            .map(|l| {
                Line::from(Span::styled(
                    inbox::sanitize(l),
                    Style::new().fg(theme::TEXT),
                ))
            })
            .collect();
        // the suggested reply, dimmed: in the empty box, or on the lines after the text
        if let (true, Some(s)) = (reply && focused, c.suggestion.as_deref()) {
            let ghost = Style::new().fg(theme::OVERLAY0);
            if f.area.is_empty() {
                lines.clear();
            }
            lines.extend(
                s.lines()
                    .map(|l| Line::from(Span::styled(inbox::sanitize(l), ghost))),
            );
        }
        // keep the cursor row visible
        let rows = usize::from(text_area.height).max(1);
        let top = f.area.row.saturating_sub(rows - 1);
        let scroll = u16::try_from(top).unwrap_or(0);
        frame.render_widget(Paragraph::new(lines).scroll((scroll, 0)), text_area);
        if focused && c.picker.is_none() {
            // columns, not characters: an emoji or a wide letter is two cells wide
            let before: String = f
                .area
                .lines()
                .get(f.area.row)
                .map(|l| l.chars().take(f.area.col).collect())
                .unwrap_or_default();
            let x = text_area.x
                + u16::try_from(inbox::width(&inbox::sanitize(&before)))
                    .unwrap_or(0)
                    .min(text_area.width.saturating_sub(1));
            let y = text_area.y + u16::try_from(f.area.row - top).unwrap_or(0);
            frame.set_cursor_position((x, y));
        }
    }
    let n = c.fields.len();
    let mut attach: Vec<Line<'_>> = vec![Line::from(Span::styled(
        format!(
            "attachments: {}",
            if c.attachments.is_empty() { "none" } else { "" }
        ),
        theme::muted(),
    ))];
    for p in c.attachments.iter().take(4) {
        attach.push(Line::from(Span::styled(
            format!("  📎 {}", p.display()),
            Style::new().fg(theme::SUBTEXT0),
        )));
    }
    frame.render_widget(Paragraph::new(attach), areas[n]);
    if matches!(c.kind, crate::compose::ComposeKind::Reply { .. }) {
        // a reply shows three keys, in the place the thread's keys had (under the thread);
        // with no thread on screen they are here. Ctrl-h lists the others.
        if app.reader.is_none() {
            frame.render_widget(Paragraph::new(reply_hint_line()), areas[n + 1]);
        }
        if c.help {
            draw_reply_help(frame, rect);
        }
        return;
    }
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                "Ctrl-S",
                Style::new()
                    .fg(theme::HINT_KEY)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" save  ", Style::new().fg(theme::HINT_TEXT)),
            Span::styled(
                "Tab",
                Style::new()
                    .fg(theme::HINT_KEY)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" next field  ", Style::new().fg(theme::HINT_TEXT)),
            Span::styled(
                "Ctrl-G",
                Style::new()
                    .fg(theme::HINT_KEY)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" open in $EDITOR  ", Style::new().fg(theme::HINT_TEXT)),
            Span::styled(
                "Ctrl-F",
                Style::new()
                    .fg(theme::HINT_KEY)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" attach  ", Style::new().fg(theme::HINT_TEXT)),
            Span::styled(
                "Ctrl-X",
                Style::new()
                    .fg(theme::HINT_KEY)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" unattach  ", Style::new().fg(theme::HINT_TEXT)),
            Span::styled(
                "Esc",
                Style::new()
                    .fg(theme::HINT_KEY)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" cancel", Style::new().fg(theme::HINT_TEXT)),
        ])),
        areas[n + 1],
    );
    if let Some(picker) = &c.picker {
        let prect = centered(area, 80, area.height.saturating_sub(8).max(8));
        frame.render_widget(Clear, prect);
        let matches = picker.matches();
        let title = format!(
            " Attach a file · {} found · Enter takes it, Esc closes ",
            matches.len()
        );
        let block = theme::panel(&title).border_style(pane_border(true));
        let inner = block.inner(prect);
        frame.render_widget(block, prect);
        let [q, list] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("> ", Style::new().fg(theme::MAUVE)),
                Span::styled(picker.query.clone(), Style::new().fg(theme::TEXT)),
            ])),
            q,
        );
        let home = std::env::var("HOME").unwrap_or_default();
        let items: Vec<ListItem<'_>> = matches
            .iter()
            .map(|p| {
                let shown = p.to_string_lossy().replacen(&home, "~", 1);
                ListItem::new(Span::styled(
                    inbox::sanitize(&shown),
                    Style::new().fg(theme::TEXT),
                ))
            })
            .collect();
        let mut st =
            ListState::default().with_selected((!items.is_empty()).then_some(picker.selected));
        frame.render_stateful_widget(
            List::new(items)
                .highlight_style(theme::selected())
                .highlight_symbol("▌ "),
            list,
            &mut st,
        );
        frame.set_cursor_position((
            q.x + 2 + u16::try_from(inbox::width(&picker.query)).unwrap_or(0),
            q.y,
        ));
    }
}

/// The attachments of the message under the cursor; while choosing where to save, the folder
/// picker on top.
/// The emoji keyboard: every letter and digit key but `y` and `z`, each with its emoji. `title`
/// says what a key does here (react, or type into the text).
fn draw_emoji(frame: &mut Frame<'_>, area: Rect, title: &str) {
    use unicode_width::UnicodeWidthStr;
    const KEY_W: usize = 7;
    let rows = crate::emoji::ROWS;
    let widest = rows.iter().map(|r| r.len()).max().unwrap_or(10);
    let w = u16::try_from(widest * KEY_W + 12).unwrap_or(80);
    let h = u16::try_from(rows.len() * 3 + 4).unwrap_or(16);
    let rect = centered(area, w.min(area.width), h.min(area.height));
    frame.render_widget(Clear, rect);
    let block = theme::panel(title).border_style(pane_border(true));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let edge = Style::new().fg(theme::SURFACE2);
    let key_style = Style::new().fg(theme::MAUVE).add_modifier(Modifier::BOLD);
    let mut lines: Vec<Line<'static>> = vec![Line::default()];
    for (r, row) in rows.iter().enumerate() {
        // a keyboard's rows are shifted a little more each: 0, 2, 4, 6 columns
        let pad = " ".repeat(2 + r * 2);
        let top: String = row
            .iter()
            .map(|_| format!("┌{}┐", "─".repeat(KEY_W - 2)))
            .collect();
        let bottom: String = row
            .iter()
            .map(|_| format!("└{}┘", "─".repeat(KEY_W - 2)))
            .collect();
        lines.push(Line::from(Span::styled(format!("{pad}{top}"), edge)));
        let mut mid = vec![Span::raw(pad.clone())];
        for (key, emoji) in row.iter() {
            // letter, then the emoji centred in what is left of the key
            let space = (KEY_W - 2).saturating_sub(2 + emoji.width());
            mid.push(Span::styled("│", edge));
            mid.push(Span::styled(format!(" {key}"), key_style));
            mid.push(Span::raw(format!("{emoji}{}", " ".repeat(space))));
            mid.push(Span::styled("│", edge));
        }
        lines.push(Line::from(mid));
        lines.push(Line::from(Span::styled(format!("{pad}{bottom}"), edge)));
    }
    lines.push(Line::from(Span::styled(
        "  a key picks its emoji · Esc goes back without one",
        theme::muted(),
    )));
    frame.render_widget(Paragraph::new(lines), inner);
}

/// The new-message picker: the channels, then the people (or chats) to choose from.
fn draw_new_message(frame: &mut Frame<'_>, app: &App, area: Rect) {
    use crate::newmessage::{Step, VISIBLE};
    let Some(picker) = &app.new_message else {
        return;
    };
    let rows = match picker.step {
        Step::Channel => picker.channels.len(),
        _ => picker.matches().len().min(VISIBLE),
    };
    let height = u16::try_from(rows).unwrap_or(8) + 6;
    let rect = centered(area, 72, height.min(area.height));
    frame.render_widget(Clear, rect);
    let title = match picker.step {
        Step::Channel => " New message · channel · Enter · Esc ",
        Step::Recipients => " New email · type to find · Enter adds · empty Enter goes on · Esc ",
        Step::Chat => " Open a chat · type to find · Enter opens · Esc ",
    };
    let block = theme::panel(title).border_style(pane_border(true));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let mut lines: Vec<Line<'_>> = Vec::new();
    if picker.step != Step::Channel {
        let mut spans = Vec::new();
        for who in &picker.chosen {
            spans.push(Span::styled(
                format!(" {who} "),
                Style::new().fg(theme::BASE).bg(theme::MAUVE),
            ));
            spans.push(Span::raw(" "));
        }
        spans.push(Span::styled("› ", Style::new().fg(theme::MAUVE)));
        spans.push(Span::styled(
            picker.input.clone(),
            Style::new().fg(theme::TEXT),
        ));
        lines.push(Line::from(spans));
        lines.push(Line::raw(""));
    }
    let items: Vec<(String, String)> = match picker.step {
        Step::Channel => picker
            .channels
            .iter()
            .map(|c| (c.label.to_owned(), String::new()))
            .collect(),
        _ => picker.matches().into_iter().take(VISIBLE).collect(),
    };
    let selected = match picker.step {
        Step::Channel => picker.channel,
        _ => picker.selected,
    };
    for (i, (shown, _)) in items.iter().enumerate() {
        let style = if i == selected {
            theme::selected()
        } else {
            Style::new().fg(theme::TEXT)
        };
        lines.push(Line::from(Span::styled(
            format!("{} {shown}", if i == selected { "▌" } else { " " }),
            style,
        )));
    }
    if items.is_empty() && picker.step != Step::Channel {
        lines.push(Line::from(Span::styled(
            "nobody fits: type a full address and press Enter",
            theme::muted(),
        )));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_attachments(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let Some(menu) = &app.attach else {
        return;
    };
    let height = u16::try_from(menu.files.len().min(12)).unwrap_or(12) + 4;
    let rect = centered(area, 84, height.min(area.height));
    frame.render_widget(Clear, rect);
    let block = theme::panel(" Attachments · p preview · Enter/d download · D all · Esc ")
        .border_style(pane_border(true));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let items: Vec<ListItem<'_>> = menu
        .files
        .iter()
        .map(|f| {
            let mut text = inbox::sanitize(&f.name).replace('\n', " ");
            if !f.mime.is_empty() {
                text.push_str(&format!(" · {}", inbox::sanitize(&f.mime)));
            }
            if f.bytes > 0 {
                text.push_str(&format!(" · {}", crate::chat::human_size(f.bytes)));
            }
            let can_preview = crate::extract::kind_of(&f.name, &f.mime).is_some();
            ListItem::new(Line::from(vec![
                Span::styled("◫ ", Style::new().fg(theme::PEACH)),
                Span::styled(text, Style::new().fg(theme::TEXT)),
                Span::styled(
                    if can_preview { "  (preview)" } else { "" },
                    Style::new().fg(theme::MUTED),
                ),
            ]))
        })
        .collect();
    let mut st = ListState::default().with_selected(Some(menu.selected));
    frame.render_stateful_widget(
        List::new(items)
            .highlight_style(theme::selected())
            .highlight_symbol("▌ "),
        inner,
        &mut st,
    );
    if let Some((picker, indices)) = &menu.picker {
        let prect = centered(area, 80, area.height.saturating_sub(8).max(8));
        frame.render_widget(Clear, prect);
        let matches = picker.matches();
        let what = if indices.len() == 1 {
            "1 file".to_owned()
        } else {
            format!("{} files", indices.len())
        };
        let title = format!(
            " Save {what} to a folder · {} found · Enter chooses, Esc back ",
            matches.len()
        );
        let block = theme::panel(&title).border_style(pane_border(true));
        let pinner = block.inner(prect);
        frame.render_widget(block, prect);
        let [q, list] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(pinner);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("> ", Style::new().fg(theme::MAUVE)),
                Span::styled(picker.query.clone(), Style::new().fg(theme::TEXT)),
            ])),
            q,
        );
        let home = std::env::var("HOME").unwrap_or_default();
        let rows: Vec<ListItem<'_>> = matches
            .iter()
            .map(|p| {
                let shown = p.to_string_lossy().replacen(&home, "~", 1);
                ListItem::new(Span::styled(
                    inbox::sanitize(&shown),
                    Style::new().fg(theme::TEXT),
                ))
            })
            .collect();
        let mut pst =
            ListState::default().with_selected((!rows.is_empty()).then_some(picker.selected));
        frame.render_stateful_widget(
            List::new(rows)
                .highlight_style(theme::selected())
                .highlight_symbol("▌ "),
            list,
            &mut pst,
        );
        frame.set_cursor_position((
            q.x + 2 + u16::try_from(inbox::width(&picker.query)).unwrap_or(0),
            q.y,
        ));
    }
}

/// An attachment in a large popup: a picture as half-block art, or text in a reading column
/// with page rules, a scroll bar and the place in the file.
fn draw_preview(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let Some(p) = &app.preview else {
        return;
    };
    let w = area.width.saturating_sub(8).max(30);
    let h = area.height.saturating_sub(4).max(8);
    let rect = centered(area, w, h);
    frame.render_widget(Clear, rect);
    if let Some(img) = &p.image {
        let title = format!(
            " {} · {}x{} px · Esc closes ",
            p.name, img.width, img.height
        );
        let block = theme::panel(&title).border_style(pane_border(true));
        let inner = block.inner(rect);
        frame.render_widget(block, rect);
        let cells = img.fit(usize::from(inner.width), usize::from(inner.height));
        let top = usize::from(inner.height).saturating_sub(cells.len()) / 2;
        let lines: Vec<Line<'_>> = std::iter::repeat_n(Line::default(), top)
            .chain(cells.iter().map(|row| {
                let pad = usize::from(inner.width).saturating_sub(row.len()) / 2;
                let mut spans = vec![Span::raw(" ".repeat(pad))];
                spans.extend(row.iter().map(|(up, down)| {
                    Span::styled(
                        "▀",
                        Style::new().fg(theme::pixel(*up)).bg(theme::pixel(*down)),
                    )
                }));
                Line::from(spans)
            }))
            .collect();
        frame.render_widget(Paragraph::new(lines), inner);
        return;
    }
    let total = p.lines.len().max(1);
    let percent = ((p.scroll + 1) * 100 / total).min(100);
    let title = format!(
        " {} · line {}/{} · {percent}% · j/k scroll · Space/b page · g/G ends · Esc closes ",
        p.name,
        p.scroll + 1,
        total
    );
    let block = theme::panel(&title).border_style(pane_border(true));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let rows = usize::from(inner.height);
    // a reading column, centred, with room for the scroll bar
    let col = usize::from(inner.width.saturating_sub(2)).min(crate::app::PREVIEW_WIDTH + 2);
    let column = Rect {
        x: inner.x
            + u16::try_from((usize::from(inner.width).saturating_sub(col + 2)) / 2).unwrap_or(0),
        y: inner.y,
        width: u16::try_from(col).unwrap_or(inner.width),
        height: inner.height,
    };
    let lines: Vec<Line<'_>> = p
        .lines
        .iter()
        .skip(p.scroll)
        .take(rows)
        .map(|l| {
            if l.starts_with("── ") {
                Line::from(Span::styled(
                    l.clone(),
                    Style::new()
                        .fg(theme::LAVENDER)
                        .add_modifier(Modifier::BOLD),
                ))
            } else {
                Line::from(Span::styled(l.clone(), Style::new().fg(theme::TEXT)))
            }
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), column);
    let mut bar = ScrollbarState::new(total.saturating_sub(rows)).position(p.scroll);
    frame.render_stateful_widget(
        Scrollbar::new(ScrollbarOrientation::VerticalRight),
        inner,
        &mut bar,
    );
}

fn draw_labels(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let Some(p) = &app.labeler else {
        return;
    };
    let rect = centered(area, 60, area.height.saturating_sub(6).clamp(8, 22));
    frame.render_widget(Clear, rect);
    let block = theme::panel(" Labels · Enter sets or clears · type a new one · Esc closes ")
        .border_style(pane_border(true));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let [q, list] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("> ", Style::new().fg(theme::MAUVE)),
            Span::styled(p.input.clone(), Style::new().fg(theme::TEXT)),
        ])),
        q,
    );
    let rows = p.rows();
    let items: Vec<ListItem<'_>> = rows
        .iter()
        .map(|r| {
            ListItem::new(Line::from(vec![
                Span::styled(
                    if r.on { "● " } else { "○ " },
                    Style::new().fg(if r.on { theme::GREEN } else { theme::MUTED }),
                ),
                Span::styled(inbox::sanitize(&r.label), Style::new().fg(theme::TEXT)),
            ]))
        })
        .collect();
    let mut st = ListState::default().with_selected((!items.is_empty()).then_some(p.selected));
    frame.render_stateful_widget(
        List::new(items)
            .highlight_style(theme::selected())
            .highlight_symbol("▌ "),
        list,
        &mut st,
    );
    frame.set_cursor_position((
        q.x + 2 + u16::try_from(inbox::width(&p.input)).unwrap_or(0),
        q.y,
    ));
}

fn draw_header(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let tab = |name: &str, active: bool| {
        if active {
            Span::styled(
                format!(" {name} "),
                Style::new()
                    .fg(theme::BASE)
                    .bg(theme::MAUVE)
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            Span::styled(format!(" {name} "), Style::new().fg(theme::SUBTEXT0))
        }
    };
    let mut spans = vec![
        Span::styled(
            " haste ",
            Style::new().fg(theme::MAUVE).add_modifier(Modifier::BOLD),
        ),
        tab("1 Today", app.view == View::Today),
        tab("2 Channels", app.view == View::Channels),
        tab("3 Calendar", app.view == View::Calendar),
        tab(
            &format!("4 Later {}", app.later_threads().len()),
            app.view == View::Later,
        ),
        Span::styled(" │ ", theme::muted()),
    ];
    let pending = app.proposals.len();
    let approvals = format!("5 Outbox {pending}");
    spans.push(if pending > 0 && app.view != View::Approvals {
        Span::styled(
            format!(" {approvals} "),
            Style::new().fg(theme::PEACH).add_modifier(Modifier::BOLD),
        )
    } else {
        tab(&approvals, app.view == View::Approvals)
    });
    spans.push(tab(
        &format!("6 Muted {}", app.muted_threads().len()),
        app.view == View::Muted,
    ));
    spans.push(tab("7 Logs", app.view == View::Logs));
    spans.push(tab("0 Claude", app.view == View::Claude));
    // a click on a tab is the key in front of its name
    let mut x = area.x;
    for span in &spans {
        let w = u16::try_from(inbox::width(&span.content)).unwrap_or(0);
        let mut chars = span.content.trim_start().chars();
        if let (Some(d), Some(' ')) = (chars.next(), chars.next()) {
            if d.is_ascii_digit() {
                add_hit(Rect::new(x, area.y, w, 1), Hit::Key(Key::Char(d)));
            }
        }
        x = x.saturating_add(w);
    }
    frame.render_widget(Paragraph::new(Line::from(spans)).style(theme::text()), area);
}

/// `(key, what)` hints for the footer, depending on where the cursor is.
fn hints(app: &App) -> Vec<(&'static str, &'static str)> {
    if app.mode == Mode::NewMessage {
        return vec![("Enter", "choose"), ("Esc", "cancel")];
    }
    // after `c`: what the next key copies
    if app.copy_pending {
        return vec![
            ("c", "sender + subject / title"),
            ("b", "everything (markdown)"),
            ("l", "last message / notes"),
            ("a", "to the agent"),
            ("Esc", "cancel"),
        ];
    }
    if app.mode == Mode::Read {
        return vec![
            ("j/k", "message"),
            ("o", "older"),
            ("g/G", "first/last"),
            ("r", "reply"),
            ("e", "archive"),
            ("Esc", "close"),
        ];
    }
    let thread_keys = vec![
        ("Enter", "open"),
        ("e", "archive"),
        ("r", "reply"),
        ("l", "label"),
        ("g", "aside"),
        ("p", "priority"),
        ("P", "priority sender"),
        ("u", "read/unread"),
        ("s", "snooze"),
        ("t", "remind"),
        ("x", "mute"),
        ("b", "accept sender"),
        ("f", "filter"),
        ("n", "new message"),
        ("c", "copy"),
    ];
    match app.view {
        View::Today if app.today_focus == TodayFocus::Todo => {
            vec![
                ("Enter", "edit"),
                ("d", "duration"),
                ("n", "new"),
                ("Space", "select"),
                ("e", "done + follow-up"),
                ("E", "done, no follow-up"),
                ("Tab", "to incoming"),
                ("j/k", "move"),
            ]
        }
        View::Today => {
            let mut h = thread_keys;
            h.push(("Tab", "to TODOs"));
            h
        }
        View::Channels if app.channel_inner => {
            let mut h = thread_keys;
            h.push(("Esc", "back"));
            h
        }
        View::Channels => vec![
            ("Enter", "open"),
            ("j/k", "move"),
            ("Tab", "channels/threads"),
            ("/", "search"),
            ("A", "archived"),
            ("u", "refresh"),
            ("R", "release a stopped one"),
            ("E", "stop one"),
        ],
        View::Calendar => {
            let mut h = vec![
                ("j/k", "move"),
                ("n", "new event"),
                ("x", "delete (local only)"),
                ("[ ]", "week"),
                ("T", "this week"),
            ];
            if app
                .agenda()
                .get(app.calendar_selected)
                .is_some_and(|r| matches!(r, crate::app::AgendaItem::Task { .. }))
            {
                h.extend([
                    ("Enter", "edit"),
                    ("d", "duration"),
                    ("e", "done (10 s to undo)"),
                ]);
            }
            h.push(("Tab", "next tab"));
            h
        }
        View::Later if app.later_focus == TodayFocus::Todo => vec![
            ("Enter", "edit"),
            ("d", "duration"),
            ("n", "new"),
            ("Space", "select"),
            ("e", "done + follow-up"),
            ("E", "done, no follow-up"),
            ("Tab", "to threads"),
            ("j/k", "move"),
        ],
        View::Claude => vec![("Ctrl-]", "back"), ("0", "open again")],
        View::Logs => vec![
            ("j/k", "scroll"),
            ("G", "follow the end"),
            ("g", "top"),
            ("w", "warnings only"),
            ("Esc", "back"),
        ],
        View::Muted => vec![
            ("b", "let the sender back"),
            ("d", "delete this mail"),
            ("Enter", "open (read only)"),
            ("Esc", "back"),
            ("j/k", "move"),
        ],
        View::Later => vec![
            ("Enter", "open"),
            ("g", "back to inbox"),
            ("s", "snooze again"),
            ("e", "archive"),
            ("u", "read/unread"),
            ("Tab", "to TODOs"),
            ("j/k", "move"),
        ],
        View::Approvals => vec![
            ("s", "send now"),
            ("t", "send later"),
            ("u", "no send time"),
            ("d", "discard"),
            ("m/b", "settle NEEDS CHECK"),
            ("Esc", "back"),
        ],
    }
}

fn draw_footer(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let prompt = app
        .confirm_prompt()
        .or_else(|| (app.mode == Mode::Filter).then(|| format!("/{}", app.filter)));
    let mut lines = vec![Line::from(match prompt {
        Some(p) => Span::styled(
            p,
            Style::new().fg(theme::WARNING).add_modifier(Modifier::BOLD),
        ),
        None => {
            let mut spans = Vec::new();
            // a text box on screen (a reply over its thread, a note, a TODO) shows its own keys:
            // none here, and none from the thread behind it
            let own_keys = app.compose.is_some();
            for (k, what) in if own_keys { Vec::new() } else { hints(app) } {
                spans.push(Span::styled(
                    format!(" {k}"),
                    Style::new()
                        .fg(theme::HINT_KEY)
                        .add_modifier(Modifier::BOLD),
                ));
                spans.push(Span::styled(
                    format!(" {what} "),
                    Style::new().fg(theme::HINT_TEXT),
                ));
            }
            if !own_keys {
                spans.push(Span::styled(" q quit ", theme::muted()));
            }
            if !app.status.is_empty() {
                spans.push(Span::styled(
                    format!("  {}", app.status),
                    Style::new().fg(theme::TEXT),
                ));
            }
            return_footer(frame, app, area, spans);
            return;
        }
    })];
    if let Some(warning) = app.send_warning() {
        lines.push(Line::from(Span::styled(
            format!("⚠ {warning}"),
            Style::new().fg(theme::WARNING).add_modifier(Modifier::BOLD),
        )));
    } else if let Some(notice) = app.notices.last() {
        lines.push(Line::from(Span::styled(
            format!("! {notice}"),
            Style::new().fg(theme::DANGER),
        )));
    }
    frame.render_widget(Paragraph::new(lines).style(theme::text()), area);
}

fn return_footer(frame: &mut Frame<'_>, app: &App, area: Rect, spans: Vec<Span<'static>>) {
    let mut lines = vec![Line::from(spans)];
    if let Some(warning) = app.send_warning() {
        lines.push(Line::from(Span::styled(
            format!("⚠ {warning}"),
            Style::new().fg(theme::WARNING).add_modifier(Modifier::BOLD),
        )));
    } else if let Some(notice) = app.notices.last() {
        lines.push(Line::from(Span::styled(
            format!("! {notice}"),
            Style::new().fg(theme::DANGER),
        )));
    } else if let Some(e) = &app.filter_error {
        lines.push(Line::from(Span::styled(
            format!("filters.json: {e}"),
            Style::new().fg(theme::WARNING),
        )));
    }
    frame.render_widget(Paragraph::new(lines).style(theme::text()), area);
}

/// `45s`, `12m`, `3h`, `2d`.
fn human_duration(secs: i64) -> String {
    match secs {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

/// One character per channel, plain Unicode so it draws in any terminal font.
#[must_use]
pub fn source_icon(source: &str) -> &'static str {
    match source {
        "gmail" => "✉",
        "icloud" => "☁",
        "whatsapp" => "✆",
        "messenger" => "◉",
        "imessage" => "✎",
        "googlechat" => "▣",
        _ => "•",
    }
}

fn thread_line(
    t: &ThreadView,
    now: i64,
    priority: bool,
    blocked: bool,
    tag: Option<String>,
    draft: bool,
    expanded: bool,
) -> ListItem<'static> {
    let source = t.thread.source.as_name();
    let star = if priority { "★" } else { " " };
    let aside = if t.triage.set_aside { "◌ " } else { "" };
    let age = human_duration(now.saturating_sub(t.thread.last_activity_at));
    let is_mail = inbox::is_mail(&source);
    // Mail: who wrote the last message, then the subject. Chats: the chat name is the subject.
    let sender = t
        .last
        .as_ref()
        .and_then(|l| l.sender.as_deref())
        .map(inbox::short_sender)
        .unwrap_or_default();
    // unread mail: a thin bar at the left edge of the row, and bold text
    let unread = t.unread && !blocked;
    let mut spans = vec![
        Span::styled(if unread { "▎" } else { " " }, Style::new().fg(theme::BLUE)),
        Span::styled(
            format!("{} ", if blocked { "⊘" } else { star }),
            Style::new().fg(if blocked {
                theme::DANGER
            } else if priority {
                theme::PEACH
            } else {
                theme::PRIORITY
            }),
        ),
        Span::styled(
            format!("{} ", source_icon(&source)),
            Style::new().fg(theme::channel_colour(&source)),
        ),
    ];
    // why it is on the Later tab (back at ..., set aside) comes first, where a long row
    // cannot cut it off
    if draft {
        spans.push(Span::styled(
            "[draft]  ",
            Style::new().fg(theme::GREEN).add_modifier(Modifier::BOLD),
        ));
    }
    if let Some(tag) = tag {
        spans.push(Span::styled(
            format!("{tag}  "),
            Style::new()
                .fg(theme::LAVENDER)
                .add_modifier(Modifier::BOLD),
        ));
    }
    if is_mail && !sender.is_empty() {
        let style = if (priority || unread) && !blocked {
            Style::new().fg(theme::TEXT).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(theme::SUBTEXT0)
        };
        spans.push(Span::styled(format!("{sender} "), style));
    }
    let subject_style = if blocked {
        Style::new().fg(theme::DANGER)
    } else if priority {
        Style::new().fg(theme::TEXT).add_modifier(Modifier::BOLD)
    } else if t.unread {
        Style::new().fg(theme::UNREAD).add_modifier(Modifier::BOLD)
    } else {
        Style::new().fg(theme::UNREAD)
    };
    spans.push(Span::styled(t.thread.subject.clone(), subject_style));
    if blocked {
        spans.push(Span::styled(" blocked", Style::new().fg(theme::DANGER)));
    }
    if let Some(last) = &t.last {
        let who = if is_mail {
            String::new()
        } else {
            last.sender
                .as_deref()
                .map(inbox::short_sender)
                .map(|s| format!("{s}: "))
                .unwrap_or_default()
        };
        if last.has_attachment {
            spans.push(Span::styled(" ◫", Style::new().fg(theme::PEACH)));
        }
        if !expanded {
            spans.push(Span::styled(
                format!("  {aside}{who}{}", inbox::sanitize(&last.snippet)),
                Style::new().fg(theme::MUTED),
            ));
        }
    } else if !aside.is_empty() {
        spans.push(Span::styled(
            format!(" {aside}"),
            Style::new().fg(theme::MUTED),
        ));
    }
    spans.push(Span::styled(
        format!("  {age}"),
        Style::new().fg(theme::MUTED),
    ));
    // on the vivid orange of a priority row every word is dark
    if priority && !blocked {
        for s in &mut spans {
            s.style.fg = Some(if s.style.fg == Some(theme::MUTED) {
                theme::PRIORITY_INK_SOFT
            } else {
                theme::PRIORITY_INK
            });
        }
    }
    // The row under the cursor is a bigger box: the line itself, then the start of the newest
    // message in full width and a blank line to breathe. (A terminal has one font size, so
    // the box is what can grow.)
    let item = if expanded {
        let preview = t.last.as_ref().map_or_else(String::new, |l| {
            let who = if is_mail {
                String::new()
            } else {
                l.sender
                    .as_deref()
                    .map(inbox::short_sender)
                    .map(|s| format!("{s}: "))
                    .unwrap_or_default()
            };
            format!("{aside}{who}{}", inbox::sanitize(&l.snippet))
        });
        let ink = if priority && !blocked {
            theme::PRIORITY_INK
        } else {
            theme::TEXT
        };
        ListItem::new(Text::from(vec![
            Line::from(spans),
            Line::from(Span::styled(
                format!("      {preview}"),
                Style::new().fg(ink),
            )),
            Line::default(),
        ]))
    } else {
        ListItem::new(Line::from(spans))
    };
    // one background per row: blocked, priority, answered, unread, in that order of weight
    if blocked {
        item.style(Style::new().bg(theme::BLOCKED_BG))
    } else if priority {
        item.style(Style::new().bg(theme::PRIORITY_BG))
    } else if t.replied {
        item.style(Style::new().bg(theme::REPLIED_BG))
    } else if t.unread {
        item.style(Style::new().bg(theme::UNREAD_BG))
    } else {
        item
    }
}

fn filter_title(app: &App, what: &str) -> String {
    format!(
        " {what} · filter: {} ({}/{}){} ",
        app.active_filter().name,
        app.filter_index + 1,
        app.filters.len(),
        search_suffix(app)
    )
}

/// ` · /text` while a search is active.
fn search_suffix(app: &App) -> String {
    if app.searching() {
        format!(" · /{}", inbox::sanitize(app.filter.trim()))
    } else {
        String::new()
    }
}

/// The mark of an archived thread in a list.
fn archived_tag(t: &ThreadView) -> Option<String> {
    t.triage.archived.then(|| "⌂ archived".to_owned())
}

fn pane_border(active: bool) -> Style {
    Style::new().fg(if active {
        theme::BORDER_ACTIVE
    } else {
        theme::BORDER
    })
}

/// Lines the selected thread row takes: the row, its preview and a blank one.
const THREAD_ROW_LINES: usize = 3;

/// A scrolling list: the window start is remembered in `offset` so the list moves only when the
/// cursor leaves the visible rows.
#[allow(clippy::too_many_arguments)]
fn draw_scrolling(
    frame: &mut Frame<'_>,
    area: Rect,
    block: Block<'_>,
    items: Vec<ListItem<'_>>,
    selected: Option<usize>,
    offset: &std::cell::Cell<usize>,
    rows_out: &std::cell::Cell<usize>,
    selected_lines: usize,
) {
    let rows = usize::from(area.height.saturating_sub(2));
    rows_out.set(rows);
    // the selected item may be taller than the others: keep all of it on screen
    let start = inbox::window_start(
        offset.get(),
        selected.unwrap_or(0),
        rows.saturating_sub(selected_lines.saturating_sub(1)).max(1),
    );
    offset.set(start);
    // a click on a row moves the selection there (and on the selected row opens it)
    {
        let mut y = area.y.saturating_add(1);
        let bottom = area.bottom().saturating_sub(1);
        for (i, item) in items.iter().enumerate().skip(start) {
            let h = u16::try_from(item.height()).unwrap_or(1).max(1);
            if y >= bottom {
                break;
            }
            let h = h.min(bottom - y);
            let delta = isize::try_from(i).unwrap_or(0)
                - isize::try_from(selected.unwrap_or(i)).unwrap_or(0);
            add_hit(
                Rect::new(area.x.saturating_add(1), y, area.width.saturating_sub(2), h),
                Hit::Row(delta),
            );
            y = y.saturating_add(h);
        }
    }
    let mut state = ListState::default()
        .with_offset(start)
        .with_selected(selected);
    frame.render_stateful_widget(
        List::new(items).block(block).highlight_symbol("▌ "),
        area,
        &mut state,
    );
    // The selected row keeps the colour of its kind (priority, unread, blocked...) but lighter,
    // in bold, with grey text turned readable: a plain grey highlight left the greyed words of
    // the row unreadable.
    if let Some(sel) = selected {
        let y = usize::from(area.y) + 1 + sel.saturating_sub(start);
        if sel >= start && sel - start < rows {
            if let Ok(y) = u16::try_from(y) {
                let buf = frame.buffer_mut();
                for row in 0..u16::try_from(selected_lines).unwrap_or(1) {
                    for x in area.x.saturating_add(1)..area.right().saturating_sub(1) {
                        if let Some(cell) = buf.cell_mut((x, y.saturating_add(row))) {
                            let style = cell.style();
                            cell.set_style(
                                Style::new()
                                    .bg(theme::lifted(
                                        style.bg.unwrap_or(ratatui::style::Color::Reset),
                                    ))
                                    .add_modifier(Modifier::BOLD),
                            );
                            if let Some(fg) = theme::readable_on_selection(style.fg) {
                                cell.set_fg(fg);
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The reminder popup: title (with the dim suggestion), date, repeat, notes, labels, files.
fn draw_remind(frame: &mut Frame<'_>, app: &App, area: Rect) {
    use crate::remind::{DatePart, Field};
    let Some(form) = &app.remind else {
        return;
    };
    let rect = centered(area, 76.min(area.width.saturating_sub(4)), 15);
    frame.render_widget(Clear, rect);
    let heading = match form.ai_note {
        Some(note) => format!(" New reminder · {note} · Tab next · Enter saves · Esc cancels "),
        None => " New reminder · Tab next · Enter saves · Esc cancels ".to_owned(),
    };
    let block = theme::panel(&heading).border_style(pane_border(true));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let label = |name: &str, field: Field| {
        let on = form.field == field;
        Span::styled(
            format!("{} {name:<8}", if on { "▌" } else { " " }),
            if on {
                Style::new().fg(theme::MAUVE).add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(theme::SUBTEXT0)
            },
        )
    };
    let text = Style::new().fg(theme::TEXT);
    let dim = Style::new().fg(theme::OVERLAY0);
    let picked = Style::new()
        .fg(theme::BASE)
        .bg(theme::MAUVE)
        .add_modifier(Modifier::BOLD);
    let mut lines: Vec<Line<'_>> = Vec::new();
    // title: what was typed, or the suggestion dimmed (Right takes it as text)
    let mut title = vec![label("Title", Field::Title)];
    if form.title.is_empty() {
        title.push(Span::styled(
            inbox::sanitize(&form.suggestion).replace('\n', " "),
            dim,
        ));
        title.push(Span::styled("   → edit  Tab/Enter use", dim));
    } else {
        // the words that gave the date or the repeat stand out
        let found = Style::new()
            .fg(theme::SAPPHIRE)
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
        let mut at = 0;
        for &(s, e) in &form.marks {
            if s >= at && e <= form.title.len() {
                title.push(Span::styled(inbox::sanitize(&form.title[at..s]), text));
                title.push(Span::styled(inbox::sanitize(&form.title[s..e]), found));
                at = e;
            }
        }
        title.push(Span::styled(inbox::sanitize(&form.title[at..]), text));
    }
    lines.push(Line::from(title));
    // date: day │ hour │ minute
    let mut when = vec![label("When", Field::Date)];
    match form.date_parts() {
        Some((day, hour, minute)) => {
            let part = |s: String, p: DatePart| {
                let on = form.field == Field::Date && form.part == p;
                Span::styled(format!(" {s} "), if on { picked } else { text })
            };
            when.push(part(day, DatePart::Day));
            when.push(Span::styled("│", dim));
            when.push(part(hour, DatePart::Hour));
            when.push(Span::styled(":", dim));
            when.push(part(minute, DatePart::Minute));
            if form.field == Field::Date {
                when.push(Span::styled(
                    "  ←→ part  ↑↓ change  type a number  ⌫ no date",
                    dim,
                ));
            } else if form.due_from_title {
                when.push(Span::styled("  ← from the title", dim));
            }
        }
        None => when.push(Span::styled(
            "no date  (↑ or ↓ sets one)",
            if form.field == Field::Date { text } else { dim },
        )),
    }
    lines.push(Line::from(when));
    let mut early = vec![label("Early", Field::Early)];
    early.push(match (form.early_minutes(), form.due) {
        (_, None) => Span::styled("needs a date", dim),
        (Some(m), _) => Span::styled(format!("{} before", crate::remind::early_text(m)), text),
        (None, _) => Span::styled("none", dim),
    });
    if form.field == Field::Early {
        early.push(Span::styled("  ↑↓ change · ⌫ none", dim));
    }
    lines.push(Line::from(early));
    let mut length = vec![label("Length", Field::Duration)];
    length.extend(duration_spans(
        &form.duration,
        form.field == Field::Duration,
    ));
    if form.field == Field::Duration {
        length.push(Span::styled("  ↑↓ steps · ←→ unit · type a number", dim));
    }
    lines.push(Line::from(length));
    let mut priority = vec![label("Priority", Field::Priority)];
    for p in haste_proto::TaskPriority::ALL {
        let on = p == form.priority;
        priority.push(Span::styled(
            format!(" {} ", p.label()),
            if on {
                Style::new()
                    .fg(theme::BASE)
                    .bg(priority_color(p))
                    .add_modifier(Modifier::BOLD)
            } else {
                dim
            },
        ));
    }
    if form.field == Field::Priority {
        priority.push(Span::styled("  ←→ change · l m h u", dim));
    }
    lines.push(Line::from(priority));
    let mut repeat = vec![label("Repeat", Field::Repeat)];
    repeat.push(match form.repeat {
        Some(r) => Span::styled(
            format!(
                "every {} {}{}",
                r.every,
                r.freq.as_str(),
                if r.every == 1 { "" } else { "s" }
            ),
            text,
        ),
        None => Span::styled("does not repeat", dim),
    });
    if form.field == Field::Repeat {
        repeat.push(Span::styled("  ←→ unit  ↑↓ every", dim));
    } else if form.repeat_from_title {
        repeat.push(Span::styled("  ← from the title", dim));
    }
    lines.push(Line::from(repeat));
    let mut notes = vec![label("Notes", Field::Notes)];
    notes.push(if form.notes.is_empty() {
        Span::styled("(type to add)", dim)
    } else {
        Span::styled(inbox::sanitize(&form.notes).replace('\n', " ⏎ "), text)
    });
    if form.field == Field::Notes {
        notes.push(Span::styled("  Ctrl-g opens the editor", dim));
    }
    lines.push(Line::from(notes));
    let mut labels = vec![label("Labels", Field::Labels)];
    if form.labels.is_empty() {
        labels.push(Span::styled("(no project labels yet)", dim));
    }
    if !form.label_query.is_empty() {
        labels.push(Span::styled(
            format!("/{} ", inbox::sanitize(&form.label_query)),
            Style::new()
                .fg(theme::SAPPHIRE)
                .add_modifier(Modifier::BOLD),
        ));
    }
    let shown = form.visible_labels();
    for (k, &i) in shown.iter().enumerate() {
        let (name, on) = &form.labels[i];
        let here = form.field == Field::Labels && form.label_cursor == k;
        labels.push(Span::styled(
            format!(" [{}] {name} ", if *on { "x" } else { " " }),
            if here {
                picked
            } else if *on {
                text
            } else {
                dim
            },
        ));
    }
    if !form.label_query.is_empty() && shown.is_empty() {
        labels.push(Span::styled("no match", dim));
    }
    if form.field == Field::Labels {
        labels.push(Span::styled(
            if form.label_query.is_empty() {
                " type to search · ←→ move · Space or Enter picks"
            } else {
                " ←→ move · Space or Enter picks · Esc clears"
            },
            dim,
        ));
    }
    lines.push(Line::from(labels));
    let mut files = vec![label("Files", Field::Files)];
    if form.attachments.is_empty() {
        files.push(Span::styled("none  (Ctrl-f adds a file)", dim));
    } else {
        let names: Vec<String> = form
            .attachments
            .iter()
            .map(|p| {
                p.file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
            })
            .collect();
        files.push(Span::styled(inbox::sanitize(&names.join(", ")), text));
        if form.field == Field::Files {
            files.push(Span::styled("  ⌫ removes the last", dim));
        }
    }
    lines.push(Line::from(files));
    frame.render_widget(Paragraph::new(lines), inner);
    // the cursor sits at the end of the typed title or notes, after the 10 columns of the label
    // (marker, space, name padded to 8) and as wide as the words are drawn
    let (row, typed) = match form.field {
        Field::Title => (0, Some(inbox::width(&inbox::sanitize(&form.title)))),
        Field::Notes => (
            6,
            Some(inbox::width(
                &inbox::sanitize(&form.notes).replace('\n', " ⏎ "),
            )),
        ),
        _ => (0, None),
    };
    if let Some(n) = typed {
        let x = (inner.x + 10 + u16::try_from(n).unwrap_or(0)).min(inner.right().saturating_sub(1));
        frame.set_cursor_position((x, inner.y + row));
    }
    if let Some(picker) = &form.picker {
        let prect = centered(area, 80, area.height.saturating_sub(8).max(8));
        frame.render_widget(Clear, prect);
        let matches = picker.matches();
        let ptitle = format!(
            " Attach a file · {} found · Enter takes it, Esc closes ",
            matches.len()
        );
        let block = theme::panel(&ptitle).border_style(pane_border(true));
        let pinner = block.inner(prect);
        frame.render_widget(block, prect);
        let [q, list] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(pinner);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("> ", Style::new().fg(theme::MAUVE)),
                Span::styled(picker.query.clone(), text),
            ])),
            q,
        );
        let home = std::env::var("HOME").unwrap_or_default();
        let items: Vec<ListItem<'_>> = matches
            .iter()
            .map(|p| {
                ListItem::new(Span::styled(
                    inbox::sanitize(&p.to_string_lossy().replacen(&home, "~", 1)),
                    text,
                ))
            })
            .collect();
        let mut st =
            ListState::default().with_selected((!items.is_empty()).then_some(picker.selected));
        frame.render_stateful_widget(
            List::new(items)
                .highlight_style(theme::selected())
                .highlight_symbol("▌ "),
            list,
            &mut st,
        );
    }
}

/// What the daemon has been doing, newest at the bottom; the cursor on the last line follows it.
/// The Claude panel: the terminal of Claude Code, with the cursor where it is.
fn draw_claude(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let Some(screen) = &app.claude else {
        frame.render_widget(
            Paragraph::new("Starting Claude Code…").style(theme::text()),
            area,
        );
        return;
    };
    let cursor = screen.render(frame.buffer_mut(), area);
    if screen.alive() {
        if let Some(pos) = cursor {
            frame.set_cursor_position(pos);
        }
    } else {
        let note = " Claude Code has stopped · Enter starts it again · Ctrl-] leaves ";
        let row = Rect::new(
            area.x,
            area.y + area.height.saturating_sub(1),
            area.width,
            1,
        );
        frame.render_widget(Paragraph::new(note).style(theme::text()), row);
    }
}

fn draw_logs(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let off = app.tz_offset;
    let lines = app.shown_logs();
    let title = format!(
        " Logs · {} lines{} · j/k scroll · G follows · w warnings only ",
        lines.len(),
        if app.logs_problems {
            " (warnings and errors)"
        } else {
            ""
        }
    );
    if lines.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "no log lines yet (is hasted running?)",
                theme::muted(),
            )))
            .block(theme::panel(&title).border_style(pane_border(true))),
            area,
        );
        return;
    }
    let items: Vec<ListItem<'_>> = lines
        .iter()
        .map(|l| {
            let local = l.at + off;
            let (_, _, _, h, m) = haste_core::time::to_civil(local);
            let s = local.rem_euclid(60);
            let level = match l.level.as_str() {
                "error" => Style::new().fg(theme::DANGER).add_modifier(Modifier::BOLD),
                "warn" => Style::new().fg(theme::WARNING),
                _ => theme::muted(),
            };
            let who = if l.proc == "hasted" {
                String::new()
            } else {
                format!("[{}] ", l.proc)
            };
            ListItem::new(Line::from(vec![
                Span::styled(format!("{h:02}:{m:02}:{s:02} "), theme::muted()),
                Span::styled(format!("{:<5} ", l.level), level),
                Span::styled(who, Style::new().fg(theme::LAVENDER)),
                Span::styled(
                    format!("{} ", inbox::sanitize(&l.component)),
                    Style::new().fg(theme::SAPPHIRE),
                ),
                Span::styled(
                    inbox::sanitize(&l.event),
                    Style::new().fg(theme::TEXT).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("  {}", inbox::sanitize(&l.fields)),
                    Style::new().fg(theme::SUBTEXT0),
                ),
            ]))
        })
        .collect();
    draw_scrolling(
        frame,
        area,
        theme::panel(&title).border_style(pane_border(true)),
        items,
        Some(app.logs_selected),
        &app.logs_offset,
        &app.list_rows,
        1,
    );
}

/// The last screen: mail from senders on the mute list, kept out of every other list.
fn draw_muted(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let now = haste_core::time::now_secs();
    let threads = app.muted_threads();
    let title = format!(
        " Muted · {} from muted senders · b lets the sender back · d deletes this mail ",
        threads.len()
    );
    if threads.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "nothing from a muted sender (x on a mail mutes its sender)",
                theme::muted(),
            )))
            .block(theme::panel(&title).border_style(pane_border(true))),
            area,
        );
        return;
    }
    let items: Vec<ListItem<'_>> = threads
        .iter()
        .enumerate()
        .map(|(i, t)| thread_line(t, now, false, true, None, false, i == app.muted_selected))
        .collect();
    draw_scrolling(
        frame,
        area,
        theme::panel(&title).border_style(pane_border(true)),
        items,
        Some(app.muted_selected),
        &app.muted_offset,
        &app.list_rows,
        THREAD_ROW_LINES,
    );
}

/// The Later tab: set-aside and snoozed threads on top, TODO items with a later date below.
fn draw_later(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let now = haste_core::time::now_secs();
    let [top, bottom] =
        Layout::vertical([Constraint::Percentage(60), Constraint::Percentage(40)]).areas(area);
    let inbox_focus = app.later_focus == TodayFocus::Inbox;
    let threads = app.later_threads();
    let items: Vec<ListItem<'_>> = threads
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let tag = match t.triage.snoozed_until {
                Some(until) if until > now => {
                    Some(format!("⏰ back {}", inbox::stamp(until, app.tz_offset)))
                }
                _ => Some("◌ set aside".to_owned()),
            };
            thread_line(
                t,
                now,
                app.is_priority(t),
                app.is_blocked(t),
                tag,
                app.draft_for(&t.thread.id).is_some(),
                inbox_focus && i == app.later_selected,
            )
        })
        .collect();
    let title = format!(
        " Later · {} set aside or snoozed · g brings back ",
        threads.len()
    );
    if items.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "nothing is set aside or snoozed: g sets a thread aside, s snoozes it",
                theme::muted(),
            )))
            .block(theme::panel(&title).border_style(pane_border(inbox_focus))),
            top,
        );
    } else {
        draw_scrolling(
            frame,
            top,
            theme::panel(&title).border_style(pane_border(inbox_focus)),
            items,
            (inbox_focus).then_some(app.later_selected),
            &app.later_offset,
            &app.list_rows,
            1,
        );
    }
    let todos = app.later_todos();
    let items = todo_items(app, &todos, now);
    let items = if items.is_empty() {
        vec![ListItem::new(Span::styled(
            "no TODO with a date after tomorrow",
            theme::muted(),
        ))]
    } else {
        items
    };
    let todo_title = format!(
        " TODO · later than tomorrow · {} · Tab switches pane ",
        todos.len()
    );
    draw_scrolling(
        frame,
        bottom,
        theme::panel(&todo_title).border_style(pane_border(!inbox_focus)),
        items,
        (!inbox_focus && !todos.is_empty()).then_some(app.later_todo_selected),
        &app.later_todo_offset,
        &app.list_rows,
        1,
    );
}

/// The colour of a priority: grey, none, orange, red.
fn priority_color(p: haste_proto::TaskPriority) -> ratatui::style::Color {
    use haste_proto::TaskPriority::{High, Low, Middle, Urgent};
    match p {
        Low => theme::OVERLAY0,
        Middle => theme::LAVENDER,
        High => theme::PEACH,
        Urgent => theme::DANGER,
    }
}

/// TODO rows: the box, the title, the due time (red when overdue) and a `tomorrow` label.
fn todo_items<'a>(app: &App, todos: &[&haste_proto::ReminderView], now: i64) -> Vec<ListItem<'a>> {
    let off = app.tz_offset;
    todos
        .iter()
        .map(|r| {
            // a late TODO says how late it is; otherwise the date
            let due = r.reminder.due_at.map_or_else(
                || "no date".to_owned(),
                |d| {
                    if d < now {
                        inbox::overdue_text(now - d)
                    } else {
                        inbox::stamp(d, off)
                    }
                },
            );
            let overdue = r.reminder.due_at.is_some_and(|d| d < now);
            if let Some(deadline) = app.pending_done.get(&r.reminder.id) {
                let left = deadline.saturating_duration_since(app.now).as_secs();
                return ListItem::new(Line::from(vec![
                    Span::styled("✓ ", Style::new().fg(theme::GREEN)),
                    Span::styled(
                        r.reminder.title.clone(),
                        Style::new()
                            .fg(theme::MUTED)
                            .add_modifier(Modifier::CROSSED_OUT),
                    ),
                    Span::styled(
                        format!("  done in {left}s · e undoes"),
                        Style::new().fg(theme::GREEN),
                    ),
                ]));
            }
            let marked = app.todo_marked.contains(&r.reminder.id);
            let due = if r.set_aside {
                format!("◌ set aside · {due}")
            } else if r.snoozed {
                format!("⏰ back {due}")
            } else {
                due
            };
            let mut spans = vec![
                Span::styled(
                    if marked { "▣ " } else { "☐ " },
                    Style::new().fg(if marked { theme::PEACH } else { theme::GREEN }),
                ),
                Span::styled(
                    inbox::sanitize(&r.reminder.title).replace('\n', " "),
                    Style::new().fg(theme::TEXT),
                ),
            ];
            // middle is the usual and says nothing
            match r.priority {
                haste_proto::TaskPriority::Middle => {}
                p => spans.push(Span::styled(
                    format!(
                        "  {}",
                        match p {
                            haste_proto::TaskPriority::Urgent => "‼ urgent",
                            haste_proto::TaskPriority::High => "! high",
                            _ => "↓ low",
                        }
                    ),
                    Style::new()
                        .fg(priority_color(p))
                        .add_modifier(Modifier::BOLD),
                )),
            }
            if !r.tags.is_empty() {
                spans.push(Span::styled(
                    format!("  #{}", r.tags.join(" #")),
                    Style::new().fg(theme::MAUVE),
                ));
            }
            if app.is_tomorrow(r) {
                spans.push(Span::styled(
                    "  tomorrow",
                    Style::new()
                        .fg(theme::LAVENDER)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            if let Some(rule) = r.repeat {
                spans.push(Span::styled(
                    format!(
                        "  ↻ every {}{}",
                        if rule.every == 1 {
                            String::new()
                        } else {
                            format!("{} ", rule.every)
                        },
                        rule.freq.as_str()
                    ),
                    Style::new().fg(theme::LAVENDER),
                ));
            }
            spans.push(Span::styled(
                format!("  {due}"),
                Style::new().fg(if overdue { theme::DANGER } else { theme::MUTED }),
            ));
            ListItem::new(Line::from(spans))
        })
        .collect()
}

fn draw_today(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let now = haste_core::time::now_secs();
    let [top, bottom] = Layout::vertical([
        Constraint::Max(u16::try_from(inbox::INBOX_ROWS + 2).unwrap_or(27)),
        Constraint::Min(6),
    ])
    .areas(area);
    let inbox_focus = app.today_focus == TodayFocus::Inbox;

    // incoming messages: ten rows, scrollable
    let threads = app.today_threads();
    let shown = if threads.len() > inbox::INBOX_ROWS {
        format!(
            "showing {} of {}, j/k scrolls",
            inbox::INBOX_ROWS,
            threads.len()
        )
    } else {
        format!("{}", threads.len())
    };
    let title = format!(
        " Incoming · {shown} · filter: {} ({}/{}){} ",
        app.active_filter().name,
        app.filter_index + 1,
        app.filters.len(),
        search_suffix(app)
    );
    let items: Vec<ListItem<'_>> = threads
        .iter()
        .enumerate()
        .map(|(i, t)| {
            thread_line(
                t,
                now,
                app.is_priority(t),
                app.is_blocked(t),
                archived_tag(t),
                app.draft_for(&t.thread.id).is_some(),
                inbox_focus && i == app.today_selected,
            )
        })
        .collect();
    draw_scrolling(
        frame,
        top,
        theme::panel(&title).border_style(pane_border(inbox_focus)),
        items,
        (inbox_focus && !threads.is_empty()).then_some(app.today_selected),
        &app.inbox_offset,
        &app.list_rows,
        THREAD_ROW_LINES,
    );

    // TODOs for today, tomorrow and without a date
    let todos = app.todos();
    let items = todo_items(app, &todos, now);
    let items = if items.is_empty() {
        vec![ListItem::new(Span::styled(
            "nothing due today or tomorrow, nothing without a date",
            theme::muted(),
        ))]
    } else {
        items
    };
    let todo_title = format!(
        " TODO · today, tomorrow and no date · {} · Tab switches pane ",
        todos.len()
    );
    draw_scrolling(
        frame,
        bottom,
        theme::panel(&todo_title).border_style(pane_border(!inbox_focus)),
        items,
        (!inbox_focus && !todos.is_empty()).then_some(app.todo_selected),
        &app.todo_offset,
        &app.list_rows,
        1,
    );
}

fn draw_channels(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let [left, right] =
        Layout::horizontal([Constraint::Length(34), Constraint::Min(20)]).areas(area);
    let now = haste_core::time::now_secs();
    let rows = app.channel_rows();
    let channel_items: Vec<ListItem<'_>> = rows
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let is_channel = i < CHANNELS.len();
            let n = app.channel_threads(i).len();
            // when the channel was last read: stopped, never since the start, or the time
            // (yellow once it is overdue: a poll is every five minutes)
            let (refreshed, colour) = match app.connectors.iter().find(|c| c.source == *name) {
                Some(c) if c.engaged => ("stopped".to_owned(), theme::DANGER),
                Some(c) => match c.last_synced {
                    Some(at) if now - at > 15 * 60 => (
                        inbox::refreshed_label(at, now, app.tz_offset),
                        theme::WARNING,
                    ),
                    Some(at) => (inbox::refreshed_label(at, now, app.tz_offset), theme::MUTED),
                    None => ("—".to_owned(), theme::MUTED),
                },
                None => (String::new(), theme::MUTED),
            };
            let count = if is_channel {
                format!("{n:>4}")
            } else {
                "    ".to_owned()
            };
            ListItem::new(Line::from(vec![
                Span::styled(
                    format!("● {name:<10}"),
                    Style::new().fg(if is_channel {
                        theme::channel_colour(name)
                    } else {
                        theme::SUBTEXT0
                    }),
                ),
                Span::styled(
                    count,
                    Style::new().fg(if n > 0 { theme::TEXT } else { theme::MUTED }),
                ),
                Span::styled(format!(" ↻ {refreshed:>7}"), Style::new().fg(colour)),
            ]))
        })
        .collect();
    let mut cs = ListState::default().with_selected(Some(app.channels_selected));
    frame.render_stateful_widget(
        List::new(channel_items)
            .block(
                theme::panel(&filter_title(app, "Channels"))
                    .border_style(pane_border(!app.channel_inner)),
            )
            .highlight_style(theme::selected())
            .highlight_symbol("▌ "),
        left,
        &mut cs,
    );
    if app.channels_selected >= CHANNELS.len() {
        draw_connector_detail(frame, app, right, &rows);
        return;
    }
    let threads = app.channel_threads(app.channels_selected);
    let items: Vec<ListItem<'_>> = threads
        .iter()
        .enumerate()
        .map(|(i, t)| {
            thread_line(
                t,
                now,
                app.is_priority(t),
                app.is_blocked(t),
                archived_tag(t),
                app.draft_for(&t.thread.id).is_some(),
                app.channel_inner && i == app.channel_thread_selected,
            )
        })
        .collect();
    let title = CHANNELS.get(app.channels_selected).copied().unwrap_or("");
    let archived = if app.show_archived {
        " · with archived"
    } else {
        ""
    };
    draw_scrolling(
        frame,
        right,
        theme::panel(&format!(" {title}{archived}{} ", search_suffix(app)))
            .border_style(pane_border(app.channel_inner)),
        items,
        (app.channel_inner && !threads.is_empty()).then_some(app.channel_thread_selected),
        &app.channel_offset,
        &app.list_rows,
        THREAD_ROW_LINES,
    );
}

/// One item of the week grid: where it sits and what it says.
struct Placed {
    day: usize,
    start: i64,
    end: i64,
    lane: usize,
    /// How many lanes the group of overlapping items it belongs to has.
    lanes: usize,
    label: String,
    task: bool,
    shifted: bool,
    /// The colour of the event's calendar; `None` for a task.
    colour: Option<Color>,
    index: usize,
}

/// Cut or pad a text to exactly `width` display columns.
fn fit(text: &str, width: usize) -> String {
    use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if used + w > width {
            break;
        }
        out.push(c);
        used += w;
    }
    out.push_str(&" ".repeat(width.saturating_sub(used.max(out.width()))));
    out
}

/// The calendar as a week: the next seven days without the weekend, one column each, hours
/// down the side, events and dated TODOs placed by their time, the selected one lit.
fn draw_calendar(frame: &mut Frame<'_>, app: &App, area: Rect) {
    use crate::app::AgendaItem;
    let off = app.tz_offset;
    let now = haste_core::time::now_secs();
    let today = inbox::day_start(now, off);
    let monday = inbox::week_start(now, off, app.calendar_week);
    let days: Vec<i64> = (0..inbox::WEEK_DAYS).map(|d| monday + d * 86_400).collect();
    let rows = app.agenda();
    let which = match app.calendar_week {
        0 => "this week".to_owned(),
        1 => "next week".to_owned(),
        -1 => "last week".to_owned(),
        n if n > 1 => format!("in {n} weeks"),
        n => format!("{} weeks ago", -n),
    };
    let title = format!(
        " Calendar · {} – {} · {which} · ←→ day · [ ] week · T today · Enter edits ",
        inbox::day_label(monday, off),
        inbox::day_label(monday + (inbox::WEEK_DAYS - 1) * 86_400, off),
    );
    let block = theme::panel(&title).border_style(Style::new().fg(theme::BORDER_ACTIVE));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if days.is_empty() || inner.height < 8 || inner.width < 30 {
        return;
    }
    // place the items: timed ones in the grid, all-day ones in the strip above it
    let mut placed: Vec<Placed> = Vec::new();
    let mut all_day: Vec<Vec<(String, usize, Color)>> = vec![Vec::new(); days.len()];
    for (index, row) in rows.iter().enumerate() {
        let at = row.at();
        let Some(day) = days.iter().position(|d| at >= *d && at < *d + 86_400) else {
            continue;
        };
        match row {
            AgendaItem::Event(e) if e.event.all_day => {
                all_day[day].push((
                    inbox::sanitize(&e.event.title).replace('\n', " "),
                    index,
                    app.calendar_colors
                        .colour(&e.event.calendar, &e.calendar_name),
                ));
            }
            AgendaItem::Event(e) => placed.push(Placed {
                day,
                start: e.event.start_at,
                end: e.event.end_at.max(e.event.start_at + 1_800),
                lane: 0,
                lanes: 1,
                label: inbox::sanitize(&e.event.title).replace('\n', " "),
                task: false,
                shifted: e.shifted,
                colour: Some(
                    app.calendar_colors
                        .colour(&e.event.calendar, &e.calendar_name),
                ),
                index,
            }),
            AgendaItem::Task { reminder, at } => placed.push(Placed {
                day,
                start: *at,
                end: *at + i64::from(reminder.minutes) * 60,
                lane: 0,
                lanes: 1,
                label: inbox::sanitize(&reminder.reminder.title).replace('\n', " "),
                task: true,
                shifted: false,
                colour: None,
                index,
            }),
        }
    }
    // lanes: items that overlap sit side by side; each group of overlapping items is split
    // among its own lanes, the others keep the whole column
    for d in 0..days.len() {
        let mut idx: Vec<usize> = (0..placed.len()).filter(|k| placed[*k].day == d).collect();
        idx.sort_by_key(|k| placed[*k].start);
        let mut cluster: Vec<usize> = Vec::new();
        let mut cluster_end = i64::MIN;
        let mut ends: Vec<i64> = Vec::new();
        let close = |cluster: &mut Vec<usize>, ends: &mut Vec<i64>, placed: &mut Vec<Placed>| {
            let lanes = ends.len().max(1);
            for k in cluster.drain(..) {
                placed[k].lanes = lanes;
            }
            ends.clear();
        };
        for k in idx {
            if !cluster.is_empty() && placed[k].start >= cluster_end {
                close(&mut cluster, &mut ends, &mut placed);
                cluster_end = i64::MIN;
            }
            let lane = match ends.iter().position(|e| *e <= placed[k].start) {
                Some(l) => l,
                None => {
                    ends.push(0);
                    ends.len() - 1
                }
            };
            ends[lane] = placed[k].end;
            placed[k].lane = lane;
            cluster_end = cluster_end.max(placed[k].end);
            cluster.push(k);
        }
        close(&mut cluster, &mut ends, &mut placed);
    }
    // the hours shown: the working day, wider when something sits outside it
    let minute_of = |t: i64, day: usize| ((t - days[day]) / 60).clamp(0, 24 * 60);
    let first = placed
        .iter()
        .map(|p| minute_of(p.start, p.day) / 60)
        .min()
        .map_or(8, |h| h.min(8));
    let last = placed
        .iter()
        .map(|p| (minute_of(p.end, p.day) + 59) / 60)
        .max()
        .map_or(18, |h| h.max(18))
        .min(24);
    let strip = all_day.iter().map(Vec::len).max().unwrap_or(0).min(2);
    let head = 1 + strip;
    let detail = 2;
    let grid_h = usize::from(inner.height)
        .saturating_sub(head + detail)
        .max(1);
    let span = usize::try_from((last - first) * 60).unwrap_or(600);
    let per_row = [15_usize, 30, 60, 120, 240]
        .into_iter()
        .find(|m| span.div_ceil(*m) <= grid_h)
        .unwrap_or(240);
    let n_rows = span.div_ceil(per_row);
    let gutter = 6_usize;
    let width = usize::from(inner.width);
    let col_w = ((width.saturating_sub(gutter)) / days.len()).max(8);
    let lane_text = |text: &str, w: usize| fit(text, w);

    let mut lines: Vec<Line<'static>> = Vec::new();
    // day names
    let mut head_spans = vec![Span::raw(" ".repeat(gutter))];
    for (d, day) in days.iter().enumerate() {
        let label = inbox::day_label(*day, off);
        let is_today = *day == today;
        let _ = d;
        head_spans.push(Span::styled(
            fit(
                &if is_today {
                    format!(" ● {label}")
                } else {
                    format!(" {label}")
                },
                col_w,
            ),
            if is_today {
                Style::new()
                    .fg(theme::BASE)
                    .bg(theme::MAUVE)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::new()
                    .fg(theme::LAVENDER)
                    .add_modifier(Modifier::BOLD)
            },
        ));
    }
    lines.push(Line::from(head_spans));
    // all-day strip
    for s in 0..strip {
        let mut spans = vec![Span::styled(
            fit(if s == 0 { "all d." } else { "" }, gutter),
            theme::muted(),
        )];
        for items in &all_day {
            let (text, index, colour) = match items.get(s) {
                Some((t, i, c)) if s + 1 == strip && items.len() > strip => {
                    (format!(" {t} +{}", items.len() - strip), Some(*i), *c)
                }
                Some((t, i, c)) => (format!(" {t}"), Some(*i), *c),
                None => (String::new(), None, theme::SAPPHIRE),
            };
            let selected = index == Some(app.calendar_selected);
            spans.push(Span::styled(
                fit(&text, col_w),
                if selected {
                    Style::new()
                        .fg(theme::BASE)
                        .bg(theme::MAUVE)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::new().fg(colour)
                },
            ));
        }
        lines.push(Line::from(spans));
    }
    // the grid
    for r in 0..n_rows.min(grid_h) {
        let row_start = first * 60 + i64::try_from(r * per_row).unwrap_or(0);
        let row_end = row_start + i64::try_from(per_row).unwrap_or(60);
        let on_hour = row_start % 60 == 0;
        // the row that holds the current time, drawn as a line across today's column
        let now_min = (now - today) / 60;
        let now_row = now_min >= row_start && now_min < row_end;
        let mut spans = vec![Span::styled(
            fit(
                &if now_row {
                    format!("{:02}:{:02}", now_min / 60, now_min % 60)
                } else if on_hour {
                    format!("{:02}:00", row_start / 60)
                } else {
                    String::new()
                },
                gutter,
            ),
            if now_row {
                Style::new().fg(theme::RED).add_modifier(Modifier::BOLD)
            } else {
                theme::muted()
            },
        )];
        for (d, _) in days.iter().enumerate() {
            let inner_w = col_w.saturating_sub(1);
            // today's column is tinted and has a lit edge
            let tint = if days[d] == today {
                Style::new().bg(theme::UNREAD_BG)
            } else {
                Style::new()
            };
            let now_here = now_row && days[d] == today;
            spans.push(if now_here {
                Span::styled("▶", Style::new().fg(theme::RED))
            } else {
                Span::styled(
                    "│",
                    Style::new().fg(if days[d] == today {
                        theme::MAUVE
                    } else {
                        theme::SURFACE1
                    }),
                )
            });
            // empty space in the column: the time line on the current row, else the tint
            let fill = |n: usize| {
                if now_here {
                    Span::styled(
                        "─".repeat(n),
                        Style::new().fg(theme::RED).bg(theme::UNREAD_BG),
                    )
                } else {
                    Span::styled(" ".repeat(n), tint)
                }
            };
            // the items on this row, left to right
            let mut hits: Vec<(usize, usize, &Placed)> = placed
                .iter()
                .filter(|p| {
                    p.day == d && minute_of(p.start, d) < row_end && minute_of(p.end, d) > row_start
                })
                .map(|p| {
                    let lane_w = (inner_w / p.lanes).max(1);
                    let x = p.lane * lane_w;
                    let w = if p.lane + 1 == p.lanes {
                        inner_w.saturating_sub(x)
                    } else {
                        lane_w
                    };
                    (x, w, p)
                })
                .collect();
            hits.sort_by_key(|(x, _, _)| *x);
            let mut at = 0;
            for (x, w, p) in hits {
                if x > at {
                    spans.push(fill(x - at));
                }
                let selected = p.index == app.calendar_selected;
                let begins = minute_of(p.start, d) >= row_start || r == 0;
                let (_, _, _, h, m) = haste_core::time::to_civil(p.start + off);
                let text = if begins {
                    format!(
                        "{}{}{h:02}:{m:02} {}",
                        if p.shifted { "↦" } else { "" },
                        if p.task { "☐ " } else { "" },
                        p.label
                    )
                } else {
                    String::new()
                };
                let style = if selected {
                    Style::new()
                        .fg(theme::BASE)
                        .bg(theme::MAUVE)
                        .add_modifier(Modifier::BOLD)
                } else if let Some(colour) = p.colour {
                    // an event in its calendar's colour: the colour on a tint of itself
                    Style::new()
                        .fg(colour)
                        .bg(crate::calendarcolors::tint(colour, 28))
                } else {
                    Style::new().fg(theme::PEACH).bg(theme::SURFACE0)
                };
                spans.push(Span::styled(lane_text(&text, w), style));
                at = x + w;
            }
            if at < inner_w {
                spans.push(fill(inner_w - at));
            }
        }
        lines.push(Line::from(spans));
    }
    // what is selected, in full
    while lines.len() < head + grid_h {
        lines.push(Line::default());
    }
    let selected = rows.get(app.calendar_selected);
    let describe = match selected {
        Some(AgendaItem::Event(e)) if e.event.all_day => format!(
            "{} · all day · {} · {}",
            inbox::day_label(e.event.start_at, 0),
            inbox::sanitize(&e.event.title).replace('\n', " "),
            calendar_label(e)
        ),
        Some(AgendaItem::Event(e)) => {
            let end = inbox::stamp(e.event.end_at, off);
            format!(
                "{} {}–{} · {} · {}{}",
                inbox::day_label(e.event.start_at, off),
                &inbox::stamp(e.event.start_at, off)[11..],
                &end[11..],
                inbox::sanitize(&e.event.title).replace('\n', " "),
                calendar_label(e),
                if e.shifted {
                    " · moved here only · R puts it back"
                } else {
                    ""
                }
            )
        }
        Some(AgendaItem::Task { reminder, at }) => format!(
            "{} {} · ☐ {}",
            inbox::day_label(*at, off),
            &inbox::stamp(*at, off)[11..],
            inbox::sanitize(&reminder.reminder.title).replace('\n', " ")
        ),
        None => "nothing on the calendar for these days (or Calendar is not authorized yet)".into(),
    };
    lines.push(Line::from(Span::styled(
        "─".repeat(width),
        Style::new().fg(theme::SURFACE1),
    )));
    lines.push(Line::from(Span::styled(
        fit(&describe, width),
        Style::new().fg(theme::TEXT),
    )));
    frame.render_widget(Paragraph::new(lines), inner);
}

/// The name of an event's calendar for the line under the grid: its name, else "local only"
/// for an event that lives only here, else its id.
fn calendar_label(e: &haste_proto::EventView) -> String {
    if !e.calendar_name.trim().is_empty() {
        inbox::sanitize(&e.calendar_name)
    } else if e.event.calendar == haste_core::model::LOCAL_CALENDAR {
        "local only".to_owned()
    } else {
        inbox::sanitize(&e.event.calendar)
    }
}

/// A length of time as it is edited: its text, then the unit digits are typed in (the picked
/// one lit while the field has the cursor).
fn duration_spans(edit: &crate::durfield::DurationEdit, focused: bool) -> Vec<Span<'static>> {
    use crate::durfield::Unit;
    let text = Style::new().fg(theme::TEXT);
    let dim = Style::new().fg(theme::OVERLAY0);
    let picked = Style::new()
        .fg(theme::BASE)
        .bg(theme::MAUVE)
        .add_modifier(Modifier::BOLD);
    let chip = |name: &str, unit: Unit| {
        Span::styled(
            format!(" {name} "),
            if focused && edit.unit == unit {
                picked
            } else {
                dim
            },
        )
    };
    vec![
        Span::styled(
            format!(" {} ", edit.text()),
            if focused { picked } else { text },
        ),
        Span::raw("  "),
        chip("h", Unit::Hours),
        chip("min", Unit::Minutes),
    ]
}

/// The popup that sets how long a task takes: 5 minutes up to 4 hours.
/// The snooze popup: quick choices with the time each wakes at, and a typed answer.
fn draw_snooze(frame: &mut Frame<'_>, app: &App, area: Rect, state: (&str, &str, bool, usize)) {
    let (id, input, todo, pick) = state;
    let title = if todo {
        app.reminder_list
            .iter()
            .find(|r| r.reminder.id == id)
            .map(|r| r.reminder.title.clone())
    } else {
        app.threads
            .iter()
            .find(|t| t.thread.id == id)
            .map(|t| t.thread.subject.clone())
    }
    .unwrap_or_default();
    let heading = if todo {
        " Snooze · the task's due time becomes when it returns "
    } else {
        " Snooze · back in the inbox at "
    };
    let now = haste_core::time::now_secs();
    draw_time_popup(
        frame,
        app,
        area,
        &TimePopup {
            heading,
            title: &title,
            presets: inbox::snooze_presets(now, app.tz_offset),
            input,
            pick,
            hint: "  ↑↓ choose · or type 3h, 2d, 1w (hours, days, weeks)",
            enter: "  Enter snoozes · Esc cancels",
        },
    );
}

/// The popup that picks when a reply is sent.
fn draw_send_at(frame: &mut Frame<'_>, app: &App, area: Rect, input: &str, pick: usize) {
    let now = haste_core::time::now_secs();
    let title = app
        .compose
        .as_ref()
        .map(|c| c.fields[0].area.text())
        .or_else(|| app.send_at_title())
        .unwrap_or_default();
    draw_time_popup(
        frame,
        app,
        area,
        &TimePopup {
            heading: " Send later · it goes out from the Outbox at ",
            title: &title,
            presets: inbox::send_presets(now, app.tz_offset),
            input,
            pick,
            hint: "  ↑↓ choose · or type 3h, 2d, tomorrow 14:30, 2026-11-20 09:00",
            enter: "  Enter schedules · Esc goes back",
        },
    );
}

struct TimePopup<'a> {
    heading: &'a str,
    title: &'a str,
    presets: [(&'static str, i64); 3],
    input: &'a str,
    pick: usize,
    hint: &'a str,
    enter: &'a str,
}

fn draw_time_popup(frame: &mut Frame<'_>, app: &App, area: Rect, spec: &TimePopup<'_>) {
    let TimePopup {
        heading,
        title,
        presets,
        input,
        pick,
        hint,
        enter,
    } = *spec;
    let rect = centered(area, 62.min(area.width.saturating_sub(4)), 12);
    frame.render_widget(Clear, rect);
    let block = theme::panel(heading).border_style(pane_border(true));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let dim = Style::new().fg(theme::OVERLAY0);
    let on = Style::new()
        .fg(theme::BASE)
        .bg(theme::MAUVE)
        .add_modifier(Modifier::BOLD);
    let mut lines = vec![
        Line::from(Span::styled(
            format!("  {}", inbox::sanitize(title).replace('\n', " ").trim()),
            Style::new().fg(theme::PEACH).add_modifier(Modifier::BOLD),
        )),
        Line::default(),
    ];
    for (i, (label, at)) in presets.into_iter().enumerate() {
        let row = format!(" {label:<20}{}", inbox::stamp(at, app.tz_offset));
        let style = if pick == i && input.is_empty() {
            on
        } else {
            Style::new().fg(theme::TEXT)
        };
        lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled(format!("{row:<56}"), style),
        ]));
    }
    let typed = pick == 3 || !input.is_empty();
    lines.push(Line::from(vec![
        Span::raw(" "),
        Span::styled(
            format!(
                " {:<56}",
                format!("Your own: {input}{}", if typed { "▏" } else { "" })
            ),
            if typed {
                on
            } else {
                Style::new().fg(theme::TEXT)
            },
        ),
    ]));
    lines.push(Line::default());
    lines.push(Line::from(Span::styled(hint, dim)));
    lines.push(Line::from(Span::styled(enter, dim)));
    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_task_duration(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let Some((_, title, edit)) = &app.task_duration else {
        return;
    };
    let rect = centered(area, 66.min(area.width.saturating_sub(4)), 8);
    frame.render_widget(Clear, rect);
    let block =
        theme::panel(" How long does it take? · here only ").border_style(pane_border(true));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let dim = Style::new().fg(theme::OVERLAY0);
    let mut row = vec![Span::raw("  ")];
    row.extend(duration_spans(edit, true));
    if !edit.typed().is_empty() {
        row.push(Span::styled(format!("  typed {}", edit.typed()), dim));
    }
    let lines = vec![
        Line::from(Span::styled(
            format!("  ☐ {}", inbox::sanitize(title)),
            Style::new().fg(theme::PEACH).add_modifier(Modifier::BOLD),
        )),
        Line::default(),
        Line::from(row),
        Line::default(),
        Line::from(Span::styled(
            "  ↑↓ steps: 10 min, 30 min, 1-4 h (the most) · ←→ unit",
            dim,
        )),
        Line::from(Span::styled(
            "  type a number · Enter keeps it · Esc cancels",
            dim,
        )),
    ];
    frame.render_widget(Paragraph::new(lines), inner);
}

/// The popup that moves or resizes the selected event here only.
fn draw_event_edit(frame: &mut Frame<'_>, app: &App, area: Rect) {
    use crate::eventedit::{Field, Part};
    let Some(form) = &app.event_form else {
        return;
    };
    let rect = centered(area, 64.min(area.width.saturating_sub(4)), 8);
    frame.render_widget(Clear, rect);
    let block = theme::panel(" Move or resize · here only, Google keeps its time ")
        .border_style(pane_border(true));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let text = Style::new().fg(theme::TEXT);
    let dim = Style::new().fg(theme::OVERLAY0);
    let picked = Style::new()
        .fg(theme::BASE)
        .bg(theme::MAUVE)
        .add_modifier(Modifier::BOLD);
    let label = |name: &str, on: bool| {
        Span::styled(
            format!("{} {name:<9}", if on { "▌" } else { " " }),
            if on {
                Style::new().fg(theme::MAUVE).add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(theme::SUBTEXT0)
            },
        )
    };
    let (day, hour, minute) = form.start_parts();
    let part = |s: String, p: Part| {
        let on = form.field == Field::Start && form.part == p;
        Span::styled(format!(" {s} "), if on { picked } else { text })
    };
    let end = inbox::stamp(form.end(), app.tz_offset);
    let lines = vec![
        Line::from(Span::styled(
            format!("  {}", inbox::sanitize(&form.title)),
            Style::new()
                .fg(theme::LAVENDER)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(vec![
            label("Starts", form.field == Field::Start),
            part(day, Part::Day),
            Span::styled("│", dim),
            part(hour, Part::Hour),
            Span::styled(":", dim),
            part(minute, Part::Minute),
        ]),
        {
            let mut row = vec![label("Lasts", form.field == Field::Duration)];
            row.extend(duration_spans(
                &form.duration,
                form.field == Field::Duration,
            ));
            row.push(Span::styled(format!("  ends {}", &end[11..]), dim));
            Line::from(row)
        },
        Line::default(),
        Line::from(Span::styled(
            "  Tab start/duration · ←→ part or unit · ↑↓ change · type a number · Enter saves",
            dim,
        )),
        Line::from(Span::styled(
            if form.shifted {
                "  R puts it back to Google's time"
            } else {
                ""
            },
            dim,
        )),
    ];
    frame.render_widget(Paragraph::new(lines), inner);
}

/// The popup that adds a calendar event: the calendar first, then what and when.
fn draw_new_event(frame: &mut Frame<'_>, app: &App, area: Rect) {
    use crate::eventedit::Part;
    use crate::eventnew::Field;
    let Some(form) = &app.new_event else {
        return;
    };
    let rect = centered(area, 72.min(area.width.saturating_sub(4)), 10);
    frame.render_widget(Clear, rect);
    let block = theme::panel(" New event ").border_style(pane_border(true));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let text = Style::new().fg(theme::TEXT);
    let dim = Style::new().fg(theme::OVERLAY0);
    let picked = Style::new()
        .fg(theme::BASE)
        .bg(theme::MAUVE)
        .add_modifier(Modifier::BOLD);
    let label = |name: &str, on: bool| {
        Span::styled(
            format!("{} {name:<9}", if on { "▌" } else { " " }),
            if on {
                Style::new().fg(theme::MAUVE).add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(theme::SUBTEXT0)
            },
        )
    };
    // the calendar: every choice in a row, the picked one lit
    let on_calendar = form.field == Field::Calendar;
    let mut calendar_row = vec![label("Calendar", on_calendar)];
    let local = (
        haste_core::model::LOCAL_CALENDAR.to_owned(),
        "local only".to_owned(),
    );
    let names = std::iter::once(&local).chain(form.calendars.iter());
    for (i, (id, name)) in names.enumerate() {
        let on = i == form.picked;
        // each calendar in its own colour, the picked one marked
        let colour = app.calendar_colors.colour(id, name);
        calendar_row.push(Span::styled(
            format!(" {} ", inbox::sanitize(name)),
            if on && on_calendar {
                Style::new()
                    .fg(theme::BASE)
                    .bg(colour)
                    .add_modifier(Modifier::BOLD)
            } else if on {
                Style::new().fg(colour).add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(colour)
            },
        ));
    }
    let (day, hour, minute) = form.start_parts();
    let part = |s: String, p: Part| {
        let on = form.field == Field::Start && form.part() == p;
        Span::styled(format!(" {s} "), if on { picked } else { text })
    };
    let end = inbox::stamp(form.end(), app.tz_offset);
    let on_title = form.field == Field::Title;
    let title_line = Line::from(vec![
        label("Title", on_title),
        Span::styled(
            if form.title.is_empty() && !on_title {
                "(what is it?)".to_owned()
            } else {
                inbox::sanitize(&form.title)
            },
            if form.title.is_empty() { dim } else { text },
        ),
        Span::styled(
            if on_title { "▏" } else { "" },
            Style::new().fg(theme::MAUVE),
        ),
    ]);
    let mut lasts = vec![label("Lasts", form.field == Field::Duration)];
    lasts.extend(duration_spans(
        form.duration(),
        form.field == Field::Duration,
    ));
    lasts.push(Span::styled(format!("  ends {}", &end[11..]), dim));
    let lines = vec![
        Line::from(calendar_row),
        Line::from(Span::styled(
            if form.picked == 0 {
                "           stays on this machine, nothing goes to Google"
            } else {
                "           created in that Google calendar (guests are not emailed)"
            },
            dim,
        )),
        title_line,
        Line::from(vec![
            label("Starts", form.field == Field::Start),
            part(day, Part::Day),
            Span::styled("│", dim),
            part(hour, Part::Hour),
            Span::styled(":", dim),
            part(minute, Part::Minute),
        ]),
        Line::from(lasts),
        Line::default(),
        Line::from(Span::styled(
            "  ←→ choose · Tab or Enter next · ↑↓ change · type a number · Enter on Lasts adds it",
            dim,
        )),
        Line::from(Span::styled("  Esc cancels", dim)),
    ];
    frame.render_widget(Paragraph::new(lines), inner);
}

/// The opened thread: every message, oldest first, wrapped to the panel and scrollable.
fn draw_reader(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let Some(reader) = &app.reader else {
        return;
    };
    let thread = &reader.view.thread;
    let source = thread.source.as_name();
    let labels = if reader.view.tags.is_empty() {
        String::new()
    } else {
        format!(" · {}", reader.view.tags.join(", "))
    };
    let title = format!(
        " {} {} · {} · {}/{}{labels} ",
        source_icon(&source),
        inbox::sanitize(&thread.subject).replace('\n', " "),
        source,
        reader.selected + 1,
        reader.messages.len()
    );
    frame.render_widget(Clear, area);
    let block = theme::panel(&title).border_style(pane_border(true));
    let inner = block.inner(area);
    let height = usize::from(inner.height);
    let first = reader.first_visible();
    let (mut lines, laid) = crate::chat::layout(
        &reader.messages[first..],
        &crate::chat::Layout {
            width: usize::from(inner.width),
            selected: reader.selected.saturating_sub(first),
            hidden: first,
            own: reader.own.as_deref(),
            tz_offset: app.tz_offset,
            now: haste_core::time::now_secs(),
            expanded: &reader.expanded,
        },
    );
    // a reply on its way (counting down, or sent and not confirmed yet) closes the thread
    let ghost = app.ghost_reply();
    // a reply that may not have gone out stays here, in red, until it is settled in the Outbox
    let unconfirmed = app.unconfirmed_replies();
    for body in &unconfirmed {
        lines.extend(crate::chat::pending_frame(
            usize::from(inner.width),
            body,
            "NOT CONFIRMED: check the chat · Outbox (5): m it arrived, b it did not",
            theme::DANGER,
        ));
    }
    if let Some((body, header)) = &ghost {
        lines.extend(crate::chat::pending_frame(
            usize::from(inner.width),
            body,
            header,
            theme::PEACH,
        ));
    }
    if lines.is_empty() {
        lines.push(Line::from(Span::styled(
            "no messages stored for this thread yet",
            theme::muted(),
        )));
    }
    let pages = reader.half_pages.replace(0);
    if pages != 0 {
        let step = isize::try_from((height / 2).max(1)).unwrap_or(1);
        let moved = isize::try_from(reader.scroll.get()).unwrap_or(0) + pages * step;
        reader.scroll.set(usize::try_from(moved).unwrap_or(0));
    }
    let scroll = match laid.get(reader.selected.saturating_sub(first)) {
        Some(l) => crate::chat::scroll_to(reader.scroll.get(), l, height, lines.len()),
        None => 0,
    };
    // reading the newest message: the reply on its way is in view too
    let scroll = if (ghost.is_some() || !unconfirmed.is_empty())
        && reader.selected + 1 >= reader.messages.len()
    {
        lines.len().saturating_sub(height)
    } else {
        scroll
    };
    reader.scroll.set(scroll);
    *reader.spans.borrow_mut() = laid.iter().map(|l| (l.start, l.end)).collect();
    reader.view_height.set(height);
    *reader.links.borrow_mut() = laid.iter().flat_map(|l| l.links.clone()).collect();
    let hint =
        " j/k message · C-d/C-u scroll · a attachments · C-o react · y copy · x fold · o older · r reply · l label · e archive · Esc ";
    frame.render_widget(
        Paragraph::new(lines)
            .scroll((u16::try_from(scroll).unwrap_or(u16::MAX), 0))
            .block(match &app.compose {
                // a reply box open under the thread: its keys take the place of the thread's
                Some(c) if matches!(c.kind, crate::compose::ComposeKind::Reply { .. }) => {
                    block.title_bottom(reply_hint_line())
                }
                // any other box has its own keys; the thread's would only be in the way
                Some(_) => block,
                None => block.title_bottom(hint),
            }),
        area,
    );
}

fn draw_approvals(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let items: Vec<ListItem<'_>> = app
        .proposals
        .iter()
        .map(|p| {
            let state = match p.state {
                ProposalState::Executing => "NEEDS CHECK",
                _ => "draft",
            };
            let when = app
                .scheduled
                .get(&p.id)
                .map(|at| format!("  ⏰ sends {}", inbox::stamp(*at, app.tz_offset)))
                .unwrap_or_default();
            let stale = if p.stale {
                "  STALE: the thread changed"
            } else {
                ""
            };
            let (to, body) = match &p.payload {
                haste_core::proposal::Payload::Draft { body, .. } => {
                    let to = p
                        .source_thread_id
                        .as_deref()
                        .and_then(|id| app.threads.iter().find(|t| t.thread.id == id))
                        .map_or_else(
                            || "a thread".to_owned(),
                            |t| inbox::sanitize(&t.thread.subject).replace('\n', " "),
                        );
                    (to, inbox::sanitize(body).replace('\n', " "))
                }
                _ => (String::new(), String::new()),
            };
            ListItem::new(Line::from(vec![
                Span::styled(
                    format!(" {state:<11}"),
                    Style::new().fg(theme::PEACH).add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("{to}  "), Style::new().fg(theme::TEXT)),
                Span::styled(body, Style::new().fg(theme::SUBTEXT0)),
                Span::styled(when, Style::new().fg(theme::GREEN)),
                Span::styled(stale, Style::new().fg(theme::WARNING)),
            ]))
        })
        .collect();
    let title = format!(
        " Outbox · {} · s send now · t send later · u no send time · d discard ",
        app.proposals.len()
    );
    if items.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "nothing waits here: Enter sends a reply (mail asks y first), Ctrl-s keeps it as a draft, Ctrl-l sends it later",
                theme::muted(),
            )))
            .block(theme::panel(&title)),
            area,
        );
        return;
    }
    draw_scrolling(
        frame,
        area,
        theme::panel(&title),
        items,
        Some(app.approvals_selected),
        &app.approvals_offset,
        &app.list_rows,
        1,
    );
}

/// The right pane for a row that is a connector and not a channel (calendar, reminders, ...).
fn draw_connector_detail(frame: &mut Frame<'_>, app: &App, area: Rect, rows: &[String]) {
    let name = rows.get(app.channels_selected).cloned().unwrap_or_default();
    let now = haste_core::time::now_secs();
    let mut lines: Vec<Line<'static>> = Vec::new();
    match app.connectors.iter().find(|c| c.source == name) {
        Some(c) => {
            let (state, colour) = if c.engaged {
                ("STOPPED (engaged): R releases it", theme::DANGER)
            } else {
                ("running", theme::OK)
            };
            lines.push(Line::from(Span::styled(
                state,
                Style::new().fg(colour).add_modifier(Modifier::BOLD),
            )));
            if !c.registered {
                lines.push(Line::from("not loaded in the daemon"));
            }
            lines.push(Line::from(match c.last_synced {
                Some(at) => format!(
                    "last read {} ({})",
                    inbox::refreshed_label(at, now, app.tz_offset),
                    inbox::smart_stamp(at, now, app.tz_offset)
                ),
                None => "not read since the daemon started".to_owned(),
            }));
            if let (Some(r), "reminders") = (&app.reminders, name.as_str()) {
                lines.push(Line::from(format!("{} open / {} total", r.open, r.total)));
                if r.permission != "granted" {
                    lines.push(Line::from(Span::styled(
                        format!("PERMISSION NEEDED ({})", r.permission),
                        Style::new().fg(theme::WARNING),
                    )));
                }
            }
        }
        None => lines.push(Line::from("no connector loaded")),
    }
    frame.render_widget(
        Paragraph::new(lines).block(
            theme::panel(&format!(" {name} · u refresh · R release · E stop "))
                .border_style(pane_border(false)),
        ),
        area,
    );
}

fn draw_detail(frame: &mut Frame<'_>, app: &App, id: &str, area: Rect) {
    let Some(p) = app.proposals.iter().find(|p| p.id == id) else {
        return;
    };
    let text = format!(
        "id: {}\nfrom: {}\nstate: {}{}\nexpires_at: {}\n\n{}",
        p.id,
        p.principal_id,
        p.state.as_str(),
        if p.stale {
            " (STALE: thread changed)"
        } else {
            ""
        },
        p.expires_at,
        summary(p),
    );
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(text)
            .wrap(Wrap { trim: false })
            .block(theme::panel("Proposal (Esc to close)")),
        area,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Key;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    #[test]
    fn a_selected_row_keeps_its_colour_and_its_grey_words_stay_readable() {
        use ratatui::style::Color;
        let mut terminal = Terminal::new(TestBackend::new(40, 6)).unwrap();
        let rows = |priority: bool| -> Vec<ListItem<'static>> {
            let fg = if priority {
                theme::PRIORITY_INK_SOFT
            } else {
                theme::MUTED
            };
            let bg = if priority {
                theme::PRIORITY_BG
            } else {
                theme::UNREAD_BG
            };
            vec![ListItem::new(Line::from(vec![
                Span::styled("word ", Style::new().fg(theme::TEXT)),
                Span::styled("grey", Style::new().fg(fg)),
            ]))
            .style(Style::new().bg(bg))]
        };
        for priority in [true, false] {
            terminal
                .draw(|f| {
                    draw_scrolling(
                        f,
                        f.area(),
                        theme::panel(" t "),
                        rows(priority),
                        Some(0),
                        &std::cell::Cell::new(0),
                        &std::cell::Cell::new(0),
                        1,
                    );
                })
                .unwrap();
            let buf = terminal.backend().buffer().clone();
            // row 1, after the border and the two-cell cursor; "grey" starts at x = 3 + 5
            let cell = buf.cell((9, 1)).unwrap();
            let base = if priority {
                theme::PRIORITY_BG
            } else {
                theme::UNREAD_BG
            };
            assert_eq!(
                cell.bg,
                theme::lifted(base),
                "a lighter shade of its own colour"
            );
            if priority {
                assert_eq!(cell.fg, theme::PRIORITY_INK_SOFT, "dark on the orange");
            } else {
                assert_eq!(cell.fg, theme::TEXT, "grey text is turned readable");
            }
            assert_ne!(cell.bg, Color::Reset);
        }
    }

    fn render(app: &App) -> String {
        let mut terminal = Terminal::new(TestBackend::new(100, 40)).unwrap();
        terminal.draw(|f| draw(f, app)).unwrap();
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect()
    }

    #[test]
    fn every_screen_renders_with_rounded_borders_and_the_tab_bar() {
        let mut app = App::new();
        for key in ['1', '2', '3', '4', '5', '6'] {
            app.handle_key(Key::Char(key));
            let text = render(&app);
            assert!(text.contains('╭') && text.contains('╯'), "{:?}", app.view);
            assert!(text.contains("Today") && text.contains("Calendar"));
        }
    }

    #[test]
    fn colours_come_only_from_the_theme() {
        for (name, src) in [
            ("ui.rs", include_str!("ui.rs")),
            ("app.rs", include_str!("app.rs")),
        ] {
            let body = src.split("#[cfg(test)]").next().unwrap();
            assert!(!body.contains("Color::Rgb"), "{name}");
            assert!(!body.contains("Color::Yellow"), "{name}");
        }
    }

    #[test]
    fn today_has_a_25_row_incoming_pane_above_the_todo_pane() {
        let mut app = App::new();
        app.set_threads(
            (0..40)
                .map(|i| {
                    let mut t = haste_core::model::Thread {
                        id: format!("t{i}"),
                        source: haste_core::model::Source::Gmail,
                        external_id: format!("g{i}"),
                        subject: format!("subject-{i:02}"),
                        participants: vec![],
                        last_activity_at: 1_000 + i64::from(i),
                        version: 1,
                    };
                    t.version = 1;
                    haste_proto::ThreadView {
                        triage: haste_core::model::Triage::new(
                            &t.id,
                            haste_core::model::ObjectKind::Thread,
                        ),
                        thread: t,
                        tags: vec![],
                        last: None,
                        unread: false,
                        replied: false,
                        sender_known: true,
                        sender: None,
                    }
                })
                .collect(),
        );
        let text = render(&app);
        assert!(text.contains("showing 25 of 40"), "{text}");
        assert!(text.contains("TODO"));
        // newest first: subject-39 is visible, the oldest are scrolled out. The row under the
        // cursor is a three-line box, so 23 rows fit with it.
        assert!(text.contains("subject-39") && text.contains("subject-17"));
        assert!(!text.contains("subject-16"), "only 23 rows are shown");
        // scrolling down to the 30th item brings it into view
        for _ in 0..29 {
            app.handle_key(Key::Char('j'));
        }
        let text = render(&app);
        assert!(text.contains("subject-10"), "scrolled to the cursor");
    }

    fn open_thread(app: &mut App, messages: Vec<haste_core::model::Message>) {
        let view = haste_proto::ThreadView {
            thread: haste_core::model::Thread {
                id: "t1".into(),
                source: haste_core::model::Source::Gmail,
                external_id: "g1".into(),
                subject: "Quarterly plan".into(),
                participants: vec![],
                last_activity_at: 1,
                version: 1,
            },
            triage: haste_core::model::Triage::new("t1", haste_core::model::ObjectKind::Thread),
            tags: vec![],
            last: None,
            unread: false,
            replied: false,
            sender_known: true,
            sender: None,
        };
        app.show_thread(view, messages, None);
    }

    fn msg(id: &str, text: &str, at: i64) -> haste_core::model::Message {
        haste_core::model::Message {
            id: id.into(),
            thread_id: "t1".into(),
            source: haste_core::model::Source::Gmail,
            external_id: id.into(),
            sender_person_id: None,
            sender_identifier: Some("ana@x.org".into()),
            body_text: text.into(),
            sent_at: at,
            is_own: false,
        }
    }

    #[test]
    fn the_reader_shows_messages_wrapped_and_without_terminal_escapes() {
        let mut app = App::new();
        open_thread(
            &mut app,
            vec![
                msg("m1", "hello there", 100),
                msg(
                    "m2",
                    "Kedves Marcell, k\u{1b}[2Jöszönöm \u{202E}a levelet",
                    200,
                ),
            ],
        );
        let text = render(&app);
        assert!(text.contains("Quarterly plan") && text.contains("2/2"));
        assert!(text.contains("ana@x.org") && text.contains("Kedves Marcell"));
        assert!(!text.contains('\u{1b}') && !text.contains('\u{202E}'));
        assert!(text.contains("köszönöm") || text.contains("k[2Jöszönöm"));
        assert!(text.contains("Esc") && text.contains("reply"));
    }

    #[test]
    fn the_later_tab_shows_why_a_thread_is_there_before_its_subject() {
        let mut t = haste_proto::ThreadView {
            thread: haste_core::model::Thread {
                id: "a".into(),
                source: haste_core::model::Source::Gmail,
                external_id: "a".into(),
                subject: "a-very-long-subject".into(),
                participants: vec![],
                last_activity_at: 1,
                version: 1,
            },
            triage: haste_core::model::Triage::new("a", haste_core::model::ObjectKind::Thread),
            tags: vec![],
            last: None,
            unread: false,
            replied: false,
            sender_known: true,
            sender: None,
        };
        t.triage.snoozed_until = Some(haste_core::time::now_secs() + 7_200);
        let mut app = App::new();
        app.set_threads(vec![t]);
        app.view = crate::app::View::Later;
        let text = render(&app);
        let (why, subject) = (
            text.find("back ").unwrap(),
            text.find("a-very-long").unwrap(),
        );
        assert!(why < subject, "{text}");
        app.threads[0].triage.snoozed_until = None;
        app.threads[0].triage.set_aside = true;
        let text = render(&app);
        assert!(text.find("set aside ").unwrap() < text.find("a-very-long").unwrap());
    }

    #[test]
    fn ctrl_d_and_ctrl_u_move_half_a_screen_in_the_inbox() {
        let mut app = App::new();
        app.set_threads(
            (0..60)
                .map(|i| {
                    let id = format!("t{i}");
                    haste_proto::ThreadView {
                        thread: haste_core::model::Thread {
                            id: id.clone(),
                            source: haste_core::model::Source::Gmail,
                            external_id: id.clone(),
                            subject: format!("subject-{i:02}"),
                            participants: vec![],
                            last_activity_at: 1000 - i64::from(i),
                            version: 1,
                        },
                        triage: haste_core::model::Triage::new(
                            &id,
                            haste_core::model::ObjectKind::Thread,
                        ),
                        tags: vec![],
                        last: None,
                        unread: false,
                        replied: false,
                        sender_known: true,
                        sender: None,
                    }
                })
                .collect(),
        );
        render(&app); // the draw tells the app how many rows the list shows
        let rows = app.list_rows.get();
        assert!(rows >= 4, "{rows}");
        app.handle_key(Key::Ctrl('d'));
        assert_eq!(app.today_selected, rows / 2);
        app.handle_key(Key::Ctrl('d'));
        assert_eq!(app.today_selected, 2 * (rows / 2));
        app.handle_key(Key::Ctrl('u'));
        assert_eq!(app.today_selected, rows / 2);
        for _ in 0..10 {
            app.handle_key(Key::Ctrl('u'));
        }
        assert_eq!(app.today_selected, 0, "stops at the top");
    }

    #[test]
    fn the_cursor_sits_right_after_the_typed_title_not_a_cell_further() {
        let mut app = App::new();
        app.view = crate::app::View::Today;
        app.today_focus = crate::app::TodayFocus::Todo;
        app.handle_key(Key::Char('n'));
        for c in "abc".chars() {
            app.handle_key(Key::Char(c));
        }
        let mut terminal = Terminal::new(TestBackend::new(100, 40)).unwrap();
        terminal.draw(|f| draw(f, &app)).unwrap();
        let buf = terminal.backend().buffer().clone();
        let pos = terminal.get_cursor_position().unwrap();
        // the cell under the cursor is the first one after "abc"; the cell before it holds "c"
        assert_eq!(buf.cell((pos.x - 1, pos.y)).unwrap().symbol(), "c");
        assert_eq!(buf.cell((pos.x - 3, pos.y)).unwrap().symbol(), "a");
        assert_eq!(buf.cell((pos.x, pos.y)).unwrap().symbol(), " ");
    }

    #[test]
    fn the_reminder_popup_shows_the_dim_suggestion_and_every_field() {
        let mut app = App::new();
        app.known_labels = vec!["haste".into()];
        app.set_threads(vec![haste_proto::ThreadView {
            thread: haste_core::model::Thread {
                id: "t1".into(),
                source: haste_core::model::Source::Gmail,
                external_id: "g1".into(),
                subject: "Quarterly plan".into(),
                participants: vec![],
                last_activity_at: 1,
                version: 1,
            },
            triage: haste_core::model::Triage::new("t1", haste_core::model::ObjectKind::Thread),
            tags: vec!["haste".into()],
            last: None,
            unread: false,
            replied: false,
            sender_known: true,
            sender: None,
        }]);
        app.handle_key(Key::Char('t'));
        let text = render(&app);
        for needle in [
            "New reminder",
            "Quarterly plan",
            "When",
            "Repeat",
            "Notes",
            "[x] haste",
            "Files",
        ] {
            assert!(text.contains(needle), "{needle}: {text}");
        }
        // a date typed in the title shows in the date row
        for c in "x every week".chars() {
            app.handle_key(Key::Char(c));
        }
        assert!(render(&app).contains("every 1 week"));
    }

    #[test]
    fn a_message_that_arrives_in_the_open_thread_is_drawn_on_the_next_frame() {
        let mut app = App::new();
        let view = ThreadView {
            thread: haste_core::model::Thread {
                id: "t1".into(),
                source: haste_core::model::Source::Whatsapp,
                external_id: "e".into(),
                subject: "Kata".into(),
                participants: vec![],
                last_activity_at: 1,
                version: 1,
            },
            triage: haste_core::model::Triage::new("t1", haste_core::model::ObjectKind::Thread),
            tags: vec![],
            last: None,
            unread: false,
            replied: false,
            sender_known: true,
            sender: None,
        };
        let mut first: Vec<_> = (0..12)
            .map(|i| {
                msg(
                    &format!("m{i}"),
                    &format!("old message number {i}"),
                    100 + i,
                )
            })
            .collect();
        app.show_thread(view, first.clone(), None);
        let mut terminal = Terminal::new(TestBackend::new(100, 40)).unwrap();
        let mut frame = |app: &App| -> String {
            terminal.draw(|f| draw(f, app)).unwrap();
            terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(ratatui::buffer::Cell::symbol)
                .collect()
        };
        assert!(frame(&app).contains("old message number 11"));
        first.push(msg("m99", "brand new arrival", 500));
        app.update_thread(first);
        let text = frame(&app);
        assert!(text.contains("brand new arrival"), "{text}");
    }

    #[test]
    fn a_reply_on_its_way_closes_the_open_thread_with_its_countdown() {
        let mut app = App::new();
        let view = ThreadView {
            thread: haste_core::model::Thread {
                id: "t1".into(),
                source: haste_core::model::Source::Messenger,
                external_id: "e".into(),
                subject: "Kata".into(),
                participants: vec![],
                last_activity_at: 1,
                version: 1,
            },
            triage: haste_core::model::Triage::new("t1", haste_core::model::ObjectKind::Thread),
            tags: vec![],
            last: None,
            unread: false,
            replied: false,
            sender_known: true,
            sender: None,
        };
        app.show_thread(view, vec![], None);
        app.pending_send = Some(crate::app::PendingSend {
            id: "p1".into(),
            recipients: vec!["Kata".into()],
            subject: String::new(),
            source: "messenger".into(),
            remaining: 4,
            recipients_digest: "d".into(),
            deadline: app.now + std::time::Duration::from_secs(5),
            restore: Some(crate::app::Restore {
                thread_id: "t1".into(),
                body: "Köszönöm szépen".into(),
                attachments: vec![],
            }),
        });
        let text = render(&app);
        assert!(
            text.contains("sending in 5s") && text.contains("Köszönöm szépen"),
            "{text}"
        );
    }

    #[test]
    fn a_reply_with_unknown_delivery_stays_in_the_thread_in_red_until_settled() {
        let mut app = App::new();
        let view = ThreadView {
            thread: haste_core::model::Thread {
                id: "t1".into(),
                source: haste_core::model::Source::Imessage,
                external_id: "e".into(),
                subject: "Kata".into(),
                participants: vec![],
                last_activity_at: 1,
                version: 1,
            },
            triage: haste_core::model::Triage::new("t1", haste_core::model::ObjectKind::Thread),
            tags: vec![],
            last: None,
            unread: false,
            replied: false,
            sender_known: true,
            sender: None,
        };
        app.show_thread(view, vec![], None);
        let mut p = crate::app::tests_support::executing_draft("t1", "Köszönöm szépen");
        app.set_proposals(vec![p.clone()]);
        let text = render(&app);
        assert!(
            text.contains("NOT CONFIRMED") && text.contains("Köszönöm szépen"),
            "{text}"
        );
        p.state = haste_core::proposal::ProposalState::Sent;
        app.set_proposals(vec![p]);
        assert!(!render(&app).contains("NOT CONFIRMED"));
    }

    #[test]
    fn a_waiting_send_warns_in_the_footer_and_send_later_has_a_popup() {
        let mut app = App::new();
        app.pending_send = Some(crate::app::PendingSend {
            id: "p1".into(),
            recipients: vec!["ana@x.org".into()],
            subject: "Re: plan".into(),
            source: "gmail".into(),
            remaining: 4,
            recipients_digest: "d".into(),
            deadline: app.now + std::time::Duration::from_secs(7),
            restore: None,
        });
        let text = render(&app);
        assert!(
            text.contains("SENDING to ana@x.org") && text.contains("U undoes"),
            "{text}"
        );
        assert!(text.contains("5 Outbox"), "{text}");
        let mut app = App::new();
        app.mode = Mode::SendAt {
            target: crate::app::SendAtTarget::Proposal("p1".into()),
            input: String::new(),
            pick: 0,
        };
        let text = render(&app);
        for needle in [
            "Send later",
            "In 1 hour",
            "Tomorrow morning",
            "Next Monday",
            "Your own",
        ] {
            assert!(text.contains(needle), "{needle}: {text}");
        }
    }

    #[test]
    fn a_thread_with_a_kept_draft_is_marked_in_the_inbox() {
        let t = haste_proto::ThreadView {
            thread: haste_core::model::Thread {
                id: "a".into(),
                source: haste_core::model::Source::Gmail,
                external_id: "a".into(),
                subject: "plan".into(),
                participants: vec![],
                last_activity_at: 1,
                version: 1,
            },
            triage: haste_core::model::Triage::new("a", haste_core::model::ObjectKind::Thread),
            tags: vec![],
            last: None,
            unread: false,
            replied: false,
            sender_known: true,
            sender: None,
        };
        let mut app = App::new();
        app.set_threads(vec![t]);
        assert!(!render(&app).contains("[draft]"));
        app.set_proposals(vec![haste_core::proposal::Proposal {
            id: "d1".into(),
            idempotency_key: "k".into(),
            principal_id: "me".into(),
            payload: haste_core::proposal::Payload::Draft {
                subject: None,
                source: None,
                to: None,
                body: "hi".into(),
                attachments: Vec::new(),
            },
            source_thread_id: Some("a".into()),
            source_thread_version: Some(1),
            state: ProposalState::Approved,
            stale: false,
            created_at: 0,
            updated_at: 0,
            expires_at: 100,
            result: None,
            project: None,
            origin_machine: None,
        }]);
        assert!(render(&app).contains("[draft]"));
    }

    #[test]
    fn a_bad_snooze_answer_on_a_todo_only_says_so() {
        let now = haste_core::time::now_secs();
        let mut app = App::new();
        let mut r = haste_proto::ReminderView {
            reminder: haste_core::model::Reminder {
                id: "r1".into(),
                external_id: "r1".into(),
                title: "task".into(),
                notes_snippet: String::new(),
                due_at: Some(now + 60),
                completed: false,
                list_name: "L".into(),
                remote_modified_at: 0,
                missing_since: None,
                version: 1,
            },
            tags: vec![],
            repeat: None,
            minutes: 30,
            priority: haste_proto::TaskPriority::Middle,
            early: None,
            set_aside: false,
            snoozed: false,
        };
        r.reminder.title = "task".into();
        app.set_reminder_list(vec![r]);
        app.today_focus = crate::app::TodayFocus::Todo;
        for c in "s1x".chars() {
            app.handle_key(Key::Char(c));
        }
        assert!(app.handle_key(Key::Enter).is_none());
        let text = render(&app);
        assert!(text.contains("Your own: 1x"), "{text}");
        assert!(matches!(app.mode, crate::app::Mode::Snooze { .. }));
    }

    #[test]
    fn today_labels_tomorrows_todos_and_later_has_the_far_ones() {
        let todo = |id: &str, due: i64| haste_proto::ReminderView {
            reminder: haste_core::model::Reminder {
                id: id.into(),
                external_id: id.into(),
                title: format!("task-{id}"),
                notes_snippet: String::new(),
                due_at: Some(due),
                completed: false,
                list_name: "L".into(),
                remote_modified_at: 0,
                missing_since: None,
                version: 1,
            },
            tags: vec![],
            repeat: None,
            minutes: 30,
            priority: haste_proto::TaskPriority::Middle,
            early: None,
            set_aside: false,
            snoozed: false,
        };
        let now = haste_core::time::now_secs();
        let mut app = App::new();
        let mut soon = todo("soon", now + 60);
        soon.tags = vec!["work".into(), "haste".into()];
        app.set_reminder_list(vec![
            soon,
            todo("next", now + 86_400),
            todo("far", now + 5 * 86_400),
        ]);
        let text = render(&app);
        assert!(
            text.contains("#work #haste"),
            "labels show on the row: {text}"
        );
        assert!(text.contains("task-soon") && text.contains("task-next"));
        // a late one says how late
        let mut late = todo("late", now - 3 * 86_400);
        late.reminder.title = "task-late".into();
        app.set_reminder_list(vec![late]);
        let text = render(&app);
        assert!(text.contains("3 days overdue"), "{text}");
        app.set_reminder_list(vec![
            {
                let mut s = todo("soon", now + 60);
                s.tags = vec!["work".into(), "haste".into()];
                s
            },
            todo("next", now + 86_400),
            todo("far", now + 5 * 86_400),
        ]);
        let text = render(&app);
        assert!(text.contains("tomorrow"), "{text}");
        assert!(!text.contains("task-far"), "later ones are not on Today");
        app.view = crate::app::View::Later;
        let text = render(&app);
        assert!(
            text.contains("task-far") && !text.contains("task-soon"),
            "{text}"
        );
    }

    #[test]
    fn strangers_are_last_in_the_inbox_and_muted_mail_is_on_the_last_screen() {
        let thread = |id: &str, known: bool, at: i64| haste_proto::ThreadView {
            thread: haste_core::model::Thread {
                id: id.into(),
                source: haste_core::model::Source::Gmail,
                external_id: id.into(),
                subject: format!("subject-{id}"),
                participants: vec![],
                last_activity_at: at,
                version: 1,
            },
            triage: haste_core::model::Triage::new(id, haste_core::model::ObjectKind::Thread),
            tags: vec![],
            last: None,
            unread: false,
            replied: false,
            sender_known: known,
            sender: Some(format!("{id}@x.org")),
        };
        let mut app = App::new();
        // the stranger is the newest, yet it is listed after the accepted one
        app.set_threads(vec![
            thread("friend", true, 1),
            thread("stranger", false, 9),
            thread("noisy", true, 5),
        ]);
        app.set_ignore(&["^noisy@x\\.org$".to_owned()], vec![]);
        let today = render(&app);
        let (friend, stranger) = (
            today.find("subject-friend").unwrap(),
            today.find("subject-stranger").unwrap(),
        );
        assert!(friend < stranger, "blocked mail is at the bottom: {today}");
        assert!(
            !today.contains("subject-noisy"),
            "muted mail is not in the inbox"
        );
        assert!(today.contains("6 Muted 1"), "{today}");
        app.view = crate::app::View::Muted;
        let muted = render(&app);
        assert!(muted.contains("subject-noisy") && !muted.contains("subject-friend"));
    }

    #[test]
    fn the_emoji_keyboard_shows_every_key_but_y_and_z_with_its_emoji() {
        let mut app = App::new();
        app.set_threads(vec![]);
        app.mode = Mode::Emoji {
            back: Box::new(Mode::Filter),
        };
        let text = render(&app);
        for (key, emoji) in crate::emoji::ROWS.iter().flat_map(|r| r.iter()) {
            assert!(text.contains(*emoji), "{key}: {emoji}");
        }
        assert!(text.contains("Esc"), "{text}");
        assert!(!text.contains(" y") && !text.contains(" z"));
    }

    #[test]
    fn the_logs_screen_lists_the_daemons_lines_with_their_level() {
        let mut app = App::new();
        app.view = crate::app::View::Logs;
        app.set_logs(vec![
            crate::logs::LogLine {
                at: 1_794_762_040,
                level: "warn".into(),
                proc: "hasted".into(),
                component: "connector".into(),
                event: "call".into(),
                fields: "source=imessage outcome=ambiguous".into(),
            },
            crate::logs::LogLine {
                at: 1_794_762_041,
                level: "info".into(),
                proc: "haste-tui".into(),
                component: "tui".into(),
                event: "send_requested".into(),
                fields: String::new(),
            },
        ]);
        let text = render(&app);
        assert!(text.contains("Logs · 2 lines"), "{text}");
        assert!(text.contains("connector") && text.contains("outcome=ambiguous"));
        assert!(
            text.contains("[haste-tui]"),
            "other programs are marked: {text}"
        );
    }

    #[test]
    fn the_calendar_is_a_week_grid_of_weekdays_with_events_where_their_time_is() {
        let mut app = App::new();
        let now = haste_core::time::now_secs();
        let weekday = |t: i64| (t.div_euclid(86_400) + 3).rem_euclid(7);
        // tomorrow or the next weekday: events earlier today would be past and not listed
        let mut day = now - now.rem_euclid(86_400) + 86_400;
        while weekday(day) >= 5 {
            day += 86_400;
        }
        // the week that holds that day, whichever day the test runs
        app.calendar_week = (inbox::week_start(day, app.tz_offset, 0)
            - inbox::week_start(now, app.tz_offset, 0))
            / (7 * 86_400);
        let at = |h: i64| day + h * 3_600;
        let ev = |id: &str, start: i64, mins: i64| haste_proto::EventView {
            event: haste_core::model::Event {
                id: id.into(),
                external_id: id.into(),
                calendar: "c".into(),
                title: format!("e-{id}"),
                start_at: start,
                end_at: start + mins * 60,
                all_day: false,
                status: "confirmed".into(),
                attendees: vec![],
                location: String::new(),
                description_snippet: String::new(),
                updated_at: 0,
                missing_since: None,
                version: 1,
            },
            tags: vec![],
            shifted: id == "moved",
            calendar_name: String::new(),
        };
        // two that overlap share the column; one is far outside the working day
        app.set_events(vec![
            ev("one", at(10), 60),
            ev("two", at(10) + 1_800, 60),
            ev("late", at(21), 60),
            ev("moved", at(14), 30),
        ]);
        app.view = crate::app::View::Calendar;
        let text = render(&app);
        for needle in ["e-late", "e-moved", "10:00", "10:30", "21:00"] {
            assert!(text.contains(needle), "{needle}: {text}");
        }
        assert!(text.contains("↦"), "a moved event is marked: {text}");
        assert!(
            !text.contains("Sat ") && !text.contains("Sun "),
            "no weekend: {text}"
        );
        assert!(text.contains("Enter edits"), "{text}");
    }

    /// The colour the text `needle` is drawn in on the screen, if it is there.
    fn colour_of(app: &App, needle: &str) -> Option<ratatui::style::Color> {
        let mut terminal = Terminal::new(TestBackend::new(100, 40)).unwrap();
        terminal.draw(|f| draw(f, app)).unwrap();
        let cells = terminal.backend().buffer().content().to_vec();
        let n = needle.chars().count();
        (0..cells.len().saturating_sub(n)).find_map(|i| {
            let text: String = cells[i..i + n].iter().map(|c| c.symbol()).collect();
            (text == needle).then(|| cells[i].fg)
        })
    }

    #[test]
    fn events_are_drawn_in_their_calendars_colour_from_the_file_or_the_palette() {
        use crate::calendarcolors::CalendarColors;
        let mut app = App::new();
        app.view = crate::app::View::Calendar;
        app.tz_offset = 0;
        let now = haste_core::time::now_secs();
        let weekday = |t: i64| (t.div_euclid(86_400) + 3).rem_euclid(7);
        let mut day = now - now.rem_euclid(86_400) + 86_400;
        while weekday(day) >= 5 {
            day += 86_400;
        }
        app.calendar_week =
            (inbox::week_start(day, 0, 0) - inbox::week_start(now, 0, 0)) / (7 * 86_400);
        let ev = |id: &str, calendar: &str, name: &str, hour: i64| haste_proto::EventView {
            event: haste_core::model::Event {
                id: id.into(),
                external_id: id.into(),
                calendar: calendar.into(),
                title: format!("t-{id}"),
                start_at: day + hour * 3_600,
                end_at: day + hour * 3_600 + 3_000,
                all_day: false,
                status: "confirmed".into(),
                attendees: vec![],
                location: String::new(),
                description_snippet: String::new(),
                updated_at: 0,
                missing_since: None,
                version: 1,
            },
            tags: vec![],
            shifted: false,
            calendar_name: name.into(),
        };
        app.set_events(vec![
            ev("w", "cal-w", "Work", 9),
            ev("h", "cal-h", "Home", 12),
            ev("l", "local", "", 15),
        ]);
        // move the cursor off the events so none is drawn as selected
        app.calendar_selected = 99;
        app.calendar_colors = CalendarColors::parse(r##"{ "Work": "#ff0000", "home": "green" }"##);
        let red = ratatui::style::Color::Rgb(255, 0, 0);
        assert_eq!(colour_of(&app, "t-w"), Some(red));
        assert_eq!(colour_of(&app, "t-h"), Some(crate::theme::GREEN));
        // a calendar the file does not name gets its own colour from the palette
        assert_eq!(colour_of(&app, "t-l"), Some(crate::theme::SKY));
    }

    #[test]
    fn the_channels_show_when_each_was_last_read() {
        let mut app = App::new();
        app.tz_offset = 0;
        let now = haste_core::time::now_secs();
        let view =
            |source: &str, engaged: bool, last_synced: Option<i64>| haste_proto::ConnectorView {
                source: source.into(),
                engaged,
                registered: true,
                last_synced,
            };
        app.set_connectors(vec![
            view("gmail", false, Some(now - 60)),
            view("icloud", true, Some(now - 60)),
            view("whatsapp", false, None),
            view("messenger", false, Some(now - 3 * 86_400)),
        ]);
        app.handle_key(crate::app::Key::Char('2'));
        let text = render(&app);
        assert!(
            text.contains("stopped"),
            "a stopped channel says so: {text}"
        );
        assert!(text.contains('—'), "never read since the start: {text}");
        assert!(text.contains('↻'), "{text}");
    }

    #[test]
    fn the_row_under_the_cursor_is_a_bigger_box_with_the_message_start_on_its_own_line() {
        let mut app = App::new();
        let thread = |id: &str, snippet: &str, at: i64| haste_proto::ThreadView {
            thread: haste_core::model::Thread {
                id: id.into(),
                source: haste_core::model::Source::Whatsapp,
                external_id: id.into(),
                subject: format!("subject-{id}"),
                participants: vec![],
                last_activity_at: at,
                version: 1,
            },
            triage: haste_core::model::Triage::new(id, haste_core::model::ObjectKind::Thread),
            tags: vec![],
            last: Some(haste_proto::LastMessage {
                sender: Some("Ana".into()),
                snippet: snippet.into(),
                has_attachment: false,
            }),
            unread: false,
            replied: false,
            sender_known: true,
            sender: None,
        };
        app.set_threads(vec![
            thread("one", "FIRST-PREVIEW", 20),
            thread("two", "SECOND-PREVIEW", 10),
        ]);
        let text = render(&app);
        // the cursor is on the newest: its preview has a line of its own, the other stays inline
        assert!(text.contains("│        Ana: FIRST-PREVIEW"), "{text}");
        assert!(!text.contains("│        Ana: SECOND-PREVIEW"), "{text}");
        assert!(text.contains("SECOND-PREVIEW"), "{text}");
        // moving the cursor moves the box
        app.handle_key(Key::Char('j'));
        let text = render(&app);
        assert!(text.contains("│        Ana: SECOND-PREVIEW"), "{text}");
        assert!(!text.contains("│        Ana: FIRST-PREVIEW"), "{text}");
    }

    #[test]
    fn a_reply_box_hides_the_keys_of_the_thread_and_of_the_footer_and_has_its_own_colour() {
        let mut app = App::new();
        app.set_threads(vec![]);
        open_thread(&mut app, vec![]);
        let before = render(&app);
        assert!(
            before.contains("r reply") && before.contains("o older"),
            "{before}"
        );
        app.open_reply_form("t1");
        let text = render(&app);
        assert!(
            !text.contains("o older") && !text.contains("q quit"),
            "{text}"
        );
        // the reply's keys sit where the thread's were, under the thread
        assert!(
            text.contains("Ctrl-g") && text.contains("$EDITOR") && text.contains("Ctrl-h"),
            "{text}"
        );
        // the box is drawn in the reply colour
        let mut terminal = Terminal::new(TestBackend::new(100, 40)).unwrap();
        terminal.draw(|f| draw(f, &app)).unwrap();
        let cells = terminal.backend().buffer().content().to_vec();
        assert!(
            cells
                .iter()
                .any(|c| c.fg == crate::theme::REPLY && c.symbol() == "╭"),
            "the reply box has its own colour"
        );
    }

    #[test]
    fn a_click_on_a_header_tab_is_its_number_key() {
        let mut app = App::new();
        app.set_threads(vec![]);
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal.draw(|f| draw(f, &app)).unwrap();
        let row: String = (0..100)
            .map(|x| {
                terminal
                    .backend()
                    .buffer()
                    .cell((x, 0))
                    .unwrap()
                    .symbol()
                    .to_owned()
            })
            .collect();
        let at = u16::try_from(row.find("2 Channels").unwrap()).unwrap();
        assert_eq!(hit_at(at + 2, 0), Some(Hit::Key(Key::Char('2'))));
        let at = u16::try_from(row.find("7 Logs").unwrap()).unwrap();
        assert_eq!(hit_at(at, 0), Some(Hit::Key(Key::Char('7'))));
        assert_eq!(hit_at(1, 0), None, "the name is not a tab");
    }

    #[test]
    fn the_cursor_after_an_emoji_sits_two_cells_further() {
        let mut app = App::new();
        app.set_threads(vec![]);
        app.compose = Some(Box::new(crate::compose::Compose::reply("t1", "Plan")));
        app.mode = crate::app::Mode::Compose;
        app.handle_key(Key::Char('a'));
        let mut terminal = Terminal::new(TestBackend::new(100, 40)).unwrap();
        terminal.draw(|f| draw(f, &app)).unwrap();
        let plain = terminal.get_cursor_position().unwrap();
        app.handle_key(Key::Char('\u{1F680}'));
        terminal.draw(|f| draw(f, &app)).unwrap();
        let after = terminal.get_cursor_position().unwrap();
        assert_eq!(after.y, plain.y);
        assert_eq!(after.x, plain.x + 2, "the emoji takes two columns");
    }

    #[test]
    fn the_reply_box_shows_only_send_and_more_keys_and_ctrl_h_lists_the_rest() {
        let mut app = App::new();
        app.set_threads(vec![]);
        app.compose = Some(Box::new(crate::compose::Compose::reply("t1", "Plan")));
        app.mode = crate::app::Mode::Compose;
        let text = render(&app);
        assert!(
            text.contains("Ctrl-g") && text.contains("send") && text.contains("Ctrl-h"),
            "{text}"
        );
        assert!(
            !text.contains("Ctrl-S") && !text.contains("Ctrl-F"),
            "{text}"
        );
        app.handle_key(Key::Ctrl('h'));
        let text = render(&app);
        for needle in [
            "Reply keys",
            "new line",
            "emoji keyboard",
            "send later",
            "only y sends",
        ] {
            assert!(text.contains(needle), "{needle}: {text}");
        }
        // any key closes the list again
        app.handle_key(Key::Char('x'));
        assert!(!render(&app).contains("Reply keys"));
    }

    #[test]
    fn an_archived_thread_is_marked_in_the_list_and_the_search_shows_in_the_footer_and_title() {
        let mut app = App::new();
        let mut old = haste_proto::ThreadView {
            thread: haste_core::model::Thread {
                id: "old".into(),
                source: haste_core::model::Source::Gmail,
                external_id: "old".into(),
                subject: "subject-old".into(),
                participants: vec![],
                last_activity_at: 5,
                version: 1,
            },
            triage: haste_core::model::Triage::new("old", haste_core::model::ObjectKind::Thread),
            tags: vec![],
            last: None,
            unread: false,
            replied: false,
            sender_known: true,
            sender: None,
        };
        old.triage.archived = true;
        app.set_threads(vec![old]);
        app.handle_key(Key::Char('2'));
        app.handle_key(Key::Char('A')); // they are listed by default; A hides them
        app.handle_key(Key::Enter);
        assert!(!render(&app).contains("subject-old"), "hidden after A");
        app.handle_key(Key::Esc);
        app.handle_key(Key::Char('A'));
        app.handle_key(Key::Enter);
        let text = render(&app);
        assert!(
            text.contains("subject-old") && text.contains("⌂ archived"),
            "{text}"
        );
        assert!(text.contains("with archived"), "{text}");
        // the typed search is in the footer, then in the title
        app.handle_key(Key::Char('/'));
        for c in "old".chars() {
            app.handle_key(Key::Char(c));
        }
        assert!(render(&app).contains("/old"), "typing shows the search");
        app.handle_key(Key::Enter);
        assert!(render(&app).contains("· /old"), "the title keeps it");
    }

    #[test]
    fn the_channels_tab_lists_the_other_connectors_and_shows_their_state() {
        let mut app = App::new();
        app.tz_offset = 0;
        let now = haste_core::time::now_secs();
        app.set_connectors(vec![
            haste_proto::ConnectorView {
                source: "gcal".into(),
                engaged: true,
                registered: true,
                last_synced: Some(now),
            },
            haste_proto::ConnectorView {
                source: "reminders".into(),
                engaged: false,
                registered: true,
                last_synced: None,
            },
        ]);
        app.handle_key(crate::app::Key::Char('2'));
        let text = render(&app);
        assert!(
            text.contains("gcal") && text.contains("reminders"),
            "{text}"
        );
        assert!(!text.contains("6 Connectors"), "{text}");
        // on the calendar row: its state and the keys
        for _ in 0..crate::inbox::CHANNELS.len() {
            app.handle_key(crate::app::Key::Char('j'));
        }
        let text = render(&app);
        assert!(
            text.contains("STOPPED") && text.contains("R release"),
            "{text}"
        );
    }

    #[test]
    fn the_new_event_popup_offers_local_only_first_and_says_what_it_does() {
        let mut app = App::new();
        app.view = crate::app::View::Calendar;
        app.handle_key(crate::app::Key::Char('n'));
        let text = render(&app);
        for needle in [
            "New event",
            "local only",
            "Title",
            "Starts",
            "Lasts",
            "Esc cancels",
        ] {
            assert!(text.contains(needle), "{needle}: {text}");
        }
        assert!(text.contains("nothing goes to Google"), "{text}");
    }

    #[test]
    fn the_calendar_shows_monday_to_friday_marks_today_and_steps_between_weeks() {
        let mut app = App::new();
        app.view = crate::app::View::Calendar;
        app.tz_offset = 0;
        let text = render(&app);
        // five day columns, Monday first, and no weekend
        let (mon, fri) = (text.find("Mon "), text.find("Fri "));
        assert!(mon.is_some() && fri.is_some() && mon < fri, "{text}");
        assert!(!text.contains("Sat ") && !text.contains("Sun "), "{text}");
        assert!(text.contains("this week"), "{text}");
        // today's column is marked with a dot, and only today's
        let now = haste_core::time::now_secs();
        let weekday = (now.div_euclid(86_400) + 3).rem_euclid(7);
        assert_eq!(
            text.matches('●').count(),
            usize::from(weekday < 5),
            "{text}"
        );
        // ] goes to the next week (no dot there), [ back, T returns to this one
        // the current time is a line across today's column, when it is inside the hours drawn
        let (h, m) = (
            (now.rem_euclid(86_400)) / 3_600,
            (now.rem_euclid(86_400)) / 60 % 60,
        );
        if weekday < 5 && (8..18).contains(&h) {
            assert!(text.contains('▶') && text.contains("──"), "{text}");
            assert!(text.contains(&format!("{h:02}:{m:02}")), "{text}");
        }
        app.handle_key(crate::app::Key::Char(']'));
        let next = render(&app);
        assert!(next.contains("next week") && !next.contains('●'), "{next}");
        app.handle_key(crate::app::Key::Char('['));
        app.handle_key(crate::app::Key::Char('['));
        assert!(render(&app).contains("last week"));
        app.handle_key(crate::app::Key::Char('T'));
        assert!(render(&app).contains("this week"));
    }

    #[test]
    fn the_duration_popup_shows_the_length_and_how_to_change_it() {
        let mut app = App::new();
        app.task_duration = Some((
            "r1".into(),
            "Pay rent".into(),
            crate::durfield::DurationEdit::new(120, 5, 240, true),
        ));
        app.mode = Mode::TaskDuration;
        let text = render(&app);
        for needle in [
            "How long",
            "Pay rent",
            "2 h",
            "10 min",
            "1-4 h (the most)",
            "type a number",
        ] {
            assert!(text.contains(needle), "{needle}: {text}");
        }
    }

    #[test]
    fn the_move_popup_shows_the_start_and_the_duration() {
        let mut app = App::new();
        app.event_form = Some(Box::new(crate::eventedit::EventForm::new(
            "e1",
            "Standup",
            1_794_744_000,
            1_794_744_000 + 5_400,
            true,
            3_600,
        )));
        app.mode = Mode::EventEdit;
        let text = render(&app);
        for needle in [
            "Move or resize",
            "Standup",
            "Starts",
            "Lasts",
            "1 h 30 min",
            "Google keeps",
        ] {
            assert!(text.contains(needle), "{needle}: {text}");
        }
        assert!(text.contains("R puts it back"), "{text}");
    }

    #[test]
    fn unread_mail_has_a_bar_at_the_row_edge() {
        let thread = |id: &str, unread: bool| haste_proto::ThreadView {
            thread: haste_core::model::Thread {
                id: id.into(),
                source: haste_core::model::Source::Gmail,
                external_id: id.into(),
                subject: format!("subject-{id}"),
                participants: vec![],
                last_activity_at: 1,
                version: 1,
            },
            triage: haste_core::model::Triage::new(id, haste_core::model::ObjectKind::Thread),
            tags: vec![],
            last: None,
            unread,
            replied: false,
            sender_known: true,
            sender: None,
        };
        let mut app = App::new();
        app.set_threads(vec![thread("a", true)]);
        assert!(render(&app).contains('▎'));
        app.set_threads(vec![thread("a", false)]);
        assert!(!render(&app).contains('▎'));
    }

    #[test]
    fn ctrl_d_and_ctrl_u_scroll_a_tall_message() {
        let mut app = App::new();
        let body: Vec<String> = (0..120).map(|i| format!("line-number-{i:03}")).collect();
        open_thread(&mut app, vec![msg("m1", &body.join("\n"), 100)]);
        let first = render(&app);
        assert!(
            first.contains("line-number-000"),
            "opens at the top of the message"
        );
        assert!(!first.contains("line-number-119"));
        app.handle_key(Key::Ctrl('d'));
        let after = render(&app);
        assert!(!after.contains("line-number-000"), "scrolled down: {after}");
        for _ in 0..20 {
            app.handle_key(Key::Ctrl('d'));
            render(&app);
        }
        let end = render(&app);
        assert!(end.contains("line-number-119"), "reaches the end: {end}");
        for _ in 0..30 {
            app.handle_key(Key::Ctrl('u'));
            render(&app);
        }
        assert!(render(&app).contains("line-number-000"), "and back up");
    }

    #[test]
    fn ctrl_d_and_ctrl_u_jump_over_many_small_messages() {
        let mut app = App::new();
        let many: Vec<_> = (0..40)
            .map(|i| {
                msg(
                    &format!("m{i}"),
                    &format!("tiny-{i:02}"),
                    100 + i64::from(i),
                )
            })
            .collect();
        open_thread(&mut app, many);
        app.handle_key(Key::Char('o')); // 12 shown
        app.handle_key(Key::Char('g'));
        render(&app);
        let before = app.reader.as_ref().unwrap().selected;
        app.handle_key(Key::Ctrl('d'));
        render(&app);
        let after = app.reader.as_ref().unwrap().selected;
        assert!(
            after >= before + 2,
            "jumped several messages: {before} -> {after}"
        );
        app.handle_key(Key::Ctrl('u'));
        render(&app);
        assert!(app.reader.as_ref().unwrap().selected < after);
    }

    #[test]
    fn a_long_thread_shows_the_newest_six_and_o_loads_older_ones() {
        let mut app = App::new();
        let many: Vec<_> = (0..40)
            .map(|i| {
                msg(
                    &format!("m{i}"),
                    &format!("body-number-{i:02}"),
                    100 + i64::from(i),
                )
            })
            .collect();
        open_thread(&mut app, many);
        let text = render(&app);
        assert!(text.contains("body-number-39"), "newest is visible");
        assert!(!text.contains("body-number-00"), "older ones are not shown");
        app.handle_key(Key::Char('g'));
        let text = render(&app);
        assert!(
            text.contains("body-number-34"),
            "g goes to the top of the shown ones"
        );
        assert!(!text.contains("body-number-00"));
        assert!(
            text.contains("34 older messages"),
            "a marker says what is hidden"
        );
        // `o` shows six more, from the stored copy
        app.handle_key(Key::Char('o'));
        app.handle_key(Key::Char('g'));
        let text = render(&app);
        assert!(text.contains("body-number-28") && text.contains("28 older messages"));
    }
}

/// One run of link text on screen that the terminal should make clickable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkRun {
    pub x: u16,
    pub y: u16,
    pub url: String,
    /// The cells' symbols and background colours, left to right.
    pub cells: Vec<(String, Color)>,
}

/// Find the drawn link text (blue and underlined) that equals a shown link, and say which
/// address each run opens. Only addresses of the message text are ever returned.
#[must_use]
pub fn link_runs(buf: &ratatui::buffer::Buffer, links: &[(String, String)]) -> Vec<LinkRun> {
    let mut out = Vec::new();
    if links.is_empty() {
        return out;
    }
    let is_link = |c: &ratatui::buffer::Cell| {
        c.fg == theme::BLUE && c.modifier.contains(ratatui::style::Modifier::UNDERLINED)
    };
    for y in 0..buf.area.height {
        let mut x = 0;
        while x < buf.area.width {
            if !is_link(&buf[(x, y)]) {
                x += 1;
                continue;
            }
            let start = x;
            let mut shown = String::new();
            let mut cells = Vec::new();
            while x < buf.area.width && is_link(&buf[(x, y)]) {
                let cell = &buf[(x, y)];
                shown.push_str(cell.symbol());
                cells.push((cell.symbol().to_owned(), cell.bg));
                x += 1;
            }
            if let Some((_, url)) = links.iter().find(|(s, _)| *s == shown) {
                out.push(LinkRun {
                    x: start,
                    y,
                    url: url.clone(),
                    cells,
                });
            }
        }
    }
    out
}

/// The terminal commands that turn `runs` into OSC 8 hyperlinks: the same characters are
/// printed again, wrapped in the hyperlink start and end. The cursor is put back afterwards.
#[must_use]
pub fn link_escape(runs: &[LinkRun]) -> String {
    let rgb = |c: Color| match c {
        Color::Rgb(r, g, b) => format!("\x1b[48;2;{r};{g};{b}m"),
        _ => "\x1b[49m".to_owned(),
    };
    let Color::Rgb(r, g, b) = theme::BLUE else {
        return String::new();
    };
    let mut out = String::from("\x1b7");
    for run in runs {
        // never put a control character into the escape: only plain web addresses get here
        if run.url.chars().any(char::is_control) {
            continue;
        }
        out.push_str(&format!("\x1b[{};{}H", run.y + 1, run.x + 1));
        out.push_str(&format!(
            "\x1b]8;;{}\x1b\\\x1b[38;2;{r};{g};{b}m\x1b[4m",
            run.url
        ));
        for (symbol, bg) in &run.cells {
            out.push_str(&rgb(*bg));
            out.push_str(symbol);
        }
        out.push_str("\x1b]8;;\x1b\\\x1b[0m");
    }
    out.push_str("\x1b8");
    out
}

#[cfg(test)]
mod link_tests {
    use super::*;
    use ratatui::buffer::Buffer;

    #[test]
    fn drawn_link_text_becomes_a_hyperlink_to_the_full_address() {
        let area = Rect::new(0, 0, 30, 2);
        let mut buf = Buffer::empty(area);
        let link = Style::new()
            .fg(theme::BLUE)
            .add_modifier(Modifier::UNDERLINED);
        buf.set_string(2, 1, "https://a.org/…", link);
        buf.set_string(0, 0, "https://plain.org", Style::new());
        let links = vec![(
            "https://a.org/…".to_owned(),
            "https://a.org/full?x=1".to_owned(),
        )];
        let runs = link_runs(&buf, &links);
        assert_eq!(runs.len(), 1);
        assert_eq!((runs[0].x, runs[0].y), (2, 1));
        assert_eq!(runs[0].url, "https://a.org/full?x=1");
        let escape = link_escape(&runs);
        assert!(
            escape.contains("\x1b]8;;https://a.org/full?x=1\x1b\\"),
            "{escape:?}"
        );
        assert!(escape.contains("\x1b]8;;\x1b\\"));
        assert!(escape.contains("\x1b[2;3H"), "{escape:?}");
        // blue text that is not a link of the message is left alone
        assert!(link_runs(&buf, &[]).is_empty());
    }
}
