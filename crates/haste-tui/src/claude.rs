//! The Claude panel: Claude Code running in a pseudo-terminal, drawn inside the TUI (screen 8).
//!
//! `Panel` owns the child process and takes keys; `Screen` is the cheap handle the drawing code
//! reads (the terminal emulator's state). The daemon is not involved: what Claude Code may do is
//! set by the agent token and the tool rules it is started with, see `launch`.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};

use crate::settings::ClaudeSettings;

/// The program that is started; `HASTE_CLAUDE_COMMAND` replaces it.
pub const PROGRAM: &str = "claude";
/// Lines of scrollback the emulator keeps.
const SCROLLBACK: usize = 2000;
/// How long a freshly started Claude Code gets before text is typed into it.
const START_WAIT: std::time::Duration = std::time::Duration::from_secs(4);
/// What the reader thread takes from the pseudo-terminal at once.
const READ_CHUNK: usize = 8192;
/// Allowed without asking: read threads, reminders and events from haste, create a draft, an
/// event or a task, look things up on the web, and (only when haste has nothing) read Gmail and
/// Google Calendar. Editing a reminder or an event (`haste reminder complete`, `haste event
/// update`), other commands, file edits (except in `cases/`, the agent's own area) and anything
/// outside the work folder ask first.
const ALLOWED_TOOLS: [&str; 22] = [
    "Bash(haste thread:*)",
    "Bash(haste reminder list:*)",
    "Bash(haste event list:*)",
    "Bash(haste proposal status:*)",
    "Bash(haste draft:*)",
    "Bash(haste reminder create:*)",
    "Bash(haste event create:*)",
    // fill a document with the user's personal data; the CLI never prints a value
    "Bash(haste-secret list:*)",
    "Bash(haste-secret check:*)",
    "Bash(haste-secret fill:*)",
    "WebSearch",
    "WebFetch",
    "Edit(cases/**)",
    "mcp__claude_ai_Gmail__search_threads",
    "mcp__claude_ai_Gmail__get_thread",
    "mcp__claude_ai_Gmail__get_message",
    "mcp__claude_ai_Gmail__list_labels",
    "mcp__claude_ai_Gmail__download_gmail_attachment",
    "mcp__claude_ai_Google_Calendar__list_calendars",
    "mcp__claude_ai_Google_Calendar__list_events",
    "mcp__claude_ai_Google_Calendar__get_event",
    "mcp__claude_ai_Google_Calendar__search_events",
];
/// Never usable here, not even after asking: everything in the connected Gmail and Google
/// Calendar that sends or writes (drafts are made with `haste draft` so they reach the Outbox),
/// and the browser.
const DENIED_TOOLS: [&str; 37] = [
    "mcp__claude_ai_Gmail__send_message",
    "mcp__claude_ai_Gmail__reply",
    "mcp__claude_ai_Gmail__forward",
    "mcp__claude_ai_Gmail__create_draft",
    "mcp__claude_ai_Gmail__update_draft",
    "mcp__claude_ai_Gmail__delete_draft",
    "mcp__claude_ai_Gmail__get_draft",
    "mcp__claude_ai_Gmail__list_drafts",
    "mcp__claude_ai_Gmail__create_label",
    "mcp__claude_ai_Gmail__update_label",
    "mcp__claude_ai_Gmail__delete_label",
    "mcp__claude_ai_Gmail__label_message",
    "mcp__claude_ai_Gmail__label_thread",
    "mcp__claude_ai_Gmail__unlabel_message",
    "mcp__claude_ai_Gmail__unlabel_thread",
    "mcp__claude_ai_Gmail__update_message_labels",
    "mcp__claude_ai_Gmail__apply_sensitive_message_label",
    "mcp__claude_ai_Gmail__apply_sensitive_thread_label",
    "mcp__claude_ai_Gmail__mark_message_spam",
    "mcp__claude_ai_Gmail__mark_thread_spam",
    "mcp__claude_ai_Gmail__unmark_message_spam",
    "mcp__claude_ai_Gmail__unmark_thread_spam",
    "mcp__claude_ai_Gmail__trash_message",
    "mcp__claude_ai_Gmail__trash_thread",
    "mcp__claude_ai_Gmail__untrash_message",
    "mcp__claude_ai_Gmail__untrash_thread",
    "mcp__claude_ai_Google_Calendar__create_event",
    "mcp__claude_ai_Google_Calendar__update_event",
    "mcp__claude_ai_Google_Calendar__delete_event",
    "mcp__claude_ai_Google_Calendar__respond_to_event",
    "mcp__claude_ai_Google_Calendar__suggest_time",
    "mcp__claude-in-chrome",
    "mcp__claude_ai_Todoist",
    // the personal-data values: not to read, list, search or change (Edit covers Write too)
    "Read(secrets/**)",
    "Edit(secrets/**)",
    // the filled copies hold the values too
    "Read(filled/**)",
    "Edit(filled/**)",
];
/// What the `claude` agent may ask haste for. Editing a reminder or an event is granted but not
/// pre-approved in Claude Code, so the panel asks the user first.
pub const AGENT_ACTIONS: [&str; 6] = [
    "read",
    "draft",
    "reminder.create",
    "calendar.create",
    "reminder.complete",
    "calendar.update",
];
/// The agent the panel runs as: its token is `<haste home>/tokens/claude`.
pub const AGENT_ID: &str = "claude";
/// Where the agent-facing `haste` build is installed (no send, approve or manage verbs).
pub const AGENT_BIN: &str = ".haste-agent/bin";
/// Claude Code's switches for telemetry, error reports and surveys, all turned off in the panel.
/// Whether the account's conversations may be used for training is an account setting at claude.ai.
const PRIVACY_ENV: [&str; 3] = [
    "DISABLE_TELEMETRY",
    "DISABLE_ERROR_REPORTING",
    "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
];
/// The terminal state the drawing code reads.
#[derive(Clone)]
pub struct Screen {
    parser: Arc<Mutex<vt100::Parser>>,
    alive: Arc<AtomicBool>,
}

impl std::fmt::Debug for Screen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Screen")
            .field("alive", &self.alive())
            .finish_non_exhaustive()
    }
}

impl Screen {
    /// Whether the child process still runs.
    #[must_use]
    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    /// Copies the terminal into `buf` inside `area` and returns where the cursor is.
    pub fn render(&self, buf: &mut Buffer, area: Rect) -> Option<(u16, u16)> {
        let Ok(parser) = self.parser.lock() else {
            return None;
        };
        let screen = parser.screen();
        for row in 0..area.height {
            for col in 0..area.width {
                let Some(cell) = screen.cell(row, col) else {
                    continue;
                };
                if cell.is_wide_continuation() {
                    continue;
                }
                let target = &mut buf[(area.x + col, area.y + row)];
                let text = cell.contents();
                target.set_symbol(if text.is_empty() { " " } else { &text });
                target.set_style(cell_style(cell));
            }
        }
        if screen.hide_cursor() {
            return None;
        }
        let (row, col) = screen.cursor_position();
        (row < area.height && col < area.width).then_some((area.x + col, area.y + row))
    }
}

fn color(c: vt100::Color) -> Color {
    match c {
        vt100::Color::Default => Color::Reset,
        vt100::Color::Idx(i) => Color::Indexed(i),
        vt100::Color::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

fn cell_style(cell: &vt100::Cell) -> Style {
    let (mut fg, mut bg) = (color(cell.fgcolor()), color(cell.bgcolor()));
    if cell.inverse() {
        std::mem::swap(&mut fg, &mut bg);
    }
    let mut style = Style::new().fg(fg).bg(bg);
    for (on, modifier) in [
        (cell.bold(), Modifier::BOLD),
        (cell.italic(), Modifier::ITALIC),
        (cell.underline(), Modifier::UNDERLINED),
    ] {
        if on {
            style = style.add_modifier(modifier);
        }
    }
    style
}

/// Claude Code in a pseudo-terminal.
pub struct Panel {
    screen: Screen,
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
    size: (u16, u16),
    started: std::time::Instant,
}

/// The agent's token file, which has to exist before the panel starts.
#[must_use]
pub fn token_path(base: &Path) -> PathBuf {
    base.join("tokens").join(AGENT_ID)
}

/// The environment of the panel: it is the `claude` agent, and the `haste` it finds first on the
/// path is the agent build. The human token is never named.
#[must_use]
pub fn agent_env(workdir: &Path, secrets_dir: &Path) -> Vec<(String, String)> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let mut paths = vec![home.join(AGENT_BIN)];
    paths.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    let path = std::env::join_paths(paths).unwrap_or_default();
    let mut env = vec![
        ("HASTE_AGENT".to_string(), AGENT_ID.to_string()),
        // where `haste-secret` finds the vault
        (
            "HASTE_WORKDIR".to_string(),
            workdir.to_string_lossy().into_owned(),
        ),
        (
            "HASTE_SECRETS_DIR".to_string(),
            secrets_dir.to_string_lossy().into_owned(),
        ),
        ("PATH".to_string(), path.to_string_lossy().into_owned()),
    ];
    // no telemetry, error reports or surveys from the panel's sessions
    env.extend(
        PRIVACY_ENV
            .iter()
            .map(|k| ((*k).to_string(), "1".to_string())),
    );
    env
}

/// Makes sure the `claude` agent is registered with [`AGENT_ACTIONS`] and its token is on disk:
/// registers it when the token file is missing or the rights changed since it was written.
///
/// # Errors
/// The daemon refused, or the token could not be written.
pub fn ensure_agent(client: &crate::client::Client, base: &Path) -> io::Result<()> {
    use haste_proto::{RequestBody, Response};
    let token = token_path(base);
    let marker = token.with_extension("actions");
    let wanted = AGENT_ACTIONS.join(",");
    if token.exists() && std::fs::read_to_string(&marker).is_ok_and(|m| m.trim() == wanted) {
        return Ok(());
    }
    let answer = client
        .call(RequestBody::RegisterPrincipal {
            principal_id: AGENT_ID.to_string(),
            kind: haste_core::policy::PrincipalKind::Agent,
            allowed_actions: AGENT_ACTIONS.iter().map(|a| (*a).to_string()).collect(),
        })
        .map_err(io::Error::other)?;
    let Response::Registered { token: secret, .. } = answer else {
        return Err(io::Error::other("the daemon did not register the agent"));
    };
    if let Some(dir) = token.parent() {
        std::fs::create_dir_all(dir)?;
    }
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&token)?;
        file.write_all(secret.as_bytes())?;
    }
    std::fs::write(marker, wanted)
}

/// Makes sure the work folder is an Obsidian vault with the agent's instructions (see
/// [`crate::vault`]); nothing that exists is changed.
///
/// # Errors
/// The folder or a file cannot be created.
pub fn prepare(workdir: &Path, secrets_dir: &Path) -> io::Result<()> {
    crate::vault::ensure(workdir, secrets_dir)
}

/// A path as a Claude Code permission rule: `~/…` under the home folder, `//…` elsewhere.
#[must_use]
pub fn path_rule(path: &Path) -> String {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    match path.strip_prefix(&home) {
        Ok(rest) if !home.as_os_str().is_empty() => format!("~/{}", rest.display()),
        _ => format!("/{}", path.display()),
    }
}

/// The command line: the program, the cheap model, manual mode and the commands allowed in advance.
#[must_use]
pub fn launch(settings: &ClaudeSettings) -> (String, Vec<String>) {
    let program = std::env::var("HASTE_CLAUDE_COMMAND").unwrap_or_else(|_| PROGRAM.to_string());
    // the secrets folder is outside the work folder: closed by its own path as well
    let secrets = path_rule(&settings.secrets_path());
    let mut denied: Vec<String> = DENIED_TOOLS.iter().map(|t| (*t).to_string()).collect();
    denied.push(format!("Read({secrets}/**)"));
    denied.push(format!("Edit({secrets}/**)"));
    let args = vec![
        "--model".to_string(),
        settings.model.clone(),
        "--permission-mode".to_string(),
        settings.permission_mode.clone(),
        "--allowedTools".to_string(),
        ALLOWED_TOOLS.join(","),
        "--disallowedTools".to_string(),
        denied.join(","),
    ];
    (program, args)
}

impl Panel {
    /// Starts `program` in a pseudo-terminal of `rows` x `cols`, in `cwd`.
    pub fn spawn(
        program: &str,
        args: &[String],
        env: &[(String, String)],
        cwd: &Path,
        rows: u16,
        cols: u16,
    ) -> io::Result<Self> {
        let pair = native_pty_system()
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(io::Error::other)?;
        let mut cmd = CommandBuilder::new(program);
        cmd.args(args);
        cmd.cwd(cwd);
        cmd.env("TERM", "xterm-256color");
        cmd.env_remove("HASTE_TOKEN_FILE");
        for (key, value) in env {
            cmd.env(key, value);
        }
        let child = pair.slave.spawn_command(cmd).map_err(io::Error::other)?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().map_err(io::Error::other)?;
        let writer = pair.master.take_writer().map_err(io::Error::other)?;
        let screen = Screen {
            parser: Arc::new(Mutex::new(vt100::Parser::new(rows, cols, SCROLLBACK))),
            alive: Arc::new(AtomicBool::new(true)),
        };
        let (parser, alive) = (screen.parser.clone(), screen.alive.clone());
        std::thread::spawn(move || {
            let mut chunk = [0_u8; READ_CHUNK];
            while let Ok(n) = reader.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                if let Ok(mut p) = parser.lock() {
                    p.process(&chunk[..n]);
                }
            }
            alive.store(false, Ordering::Relaxed);
        });
        Ok(Self {
            screen,
            master: pair.master,
            writer,
            child,
            size: (rows, cols),
            started: std::time::Instant::now(),
        })
    }

    /// The handle the drawing code reads.
    #[must_use]
    pub fn screen(&self) -> Screen {
        self.screen.clone()
    }

    /// Follows the size of the screen it is drawn in.
    pub fn resize(&mut self, rows: u16, cols: u16) {
        if (rows, cols) == self.size || rows == 0 || cols == 0 {
            return;
        }
        self.size = (rows, cols);
        let _ = self.master.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        });
        if let Ok(mut p) = self.screen.parser.lock() {
            p.set_size(rows, cols);
        }
    }

    /// Claude Code has had time to start and read its input.
    #[must_use]
    pub fn ready(&self) -> bool {
        self.started.elapsed() >= START_WAIT
    }

    /// Types `text` into Claude Code's input as a paste, without pressing Enter.
    pub fn paste(&mut self, text: &str) {
        let _ = self.writer.write_all(b"\x1b[200~");
        let _ = self.writer.write_all(text.as_bytes());
        let _ = self.writer.write_all(b"\x1b[201~");
        let _ = self.writer.flush();
    }

    /// Sends one key to Claude Code.
    pub fn send_key(&mut self, key: KeyEvent) {
        let bytes = key_bytes(key);
        if !bytes.is_empty() {
            let _ = self.writer.write_all(&bytes);
            let _ = self.writer.flush();
        }
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

/// The key that leaves the panel (Ctrl-]; terminals without key enhancement report it as Ctrl-5).
#[must_use]
pub fn is_exit_key(key: KeyEvent) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char(']' | '5'))
}

/// The bytes a terminal sends for `key`.
#[must_use]
pub fn key_bytes(key: KeyEvent) -> Vec<u8> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let mut out: Vec<u8> = Vec::new();
    if alt {
        out.push(0x1b);
    }
    match key.code {
        KeyCode::Char(c) if ctrl && c.is_ascii_alphabetic() => {
            out.push(c.to_ascii_lowercase() as u8 - b'a' + 1);
        }
        KeyCode::Char(' ') if ctrl => out.push(0),
        KeyCode::Char(c) => {
            let mut buf = [0_u8; 4];
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        }
        KeyCode::Enter => out.push(b'\r'),
        KeyCode::Tab => out.push(b'\t'),
        KeyCode::BackTab => out.extend_from_slice(b"\x1b[Z"),
        KeyCode::Backspace => out.push(0x7f),
        KeyCode::Esc => out.push(0x1b),
        KeyCode::Up => out.extend_from_slice(b"\x1b[A"),
        KeyCode::Down => out.extend_from_slice(b"\x1b[B"),
        KeyCode::Right => out.extend_from_slice(b"\x1b[C"),
        KeyCode::Left => out.extend_from_slice(b"\x1b[D"),
        KeyCode::Home => out.extend_from_slice(b"\x1b[H"),
        KeyCode::End => out.extend_from_slice(b"\x1b[F"),
        KeyCode::PageUp => out.extend_from_slice(b"\x1b[5~"),
        KeyCode::PageDown => out.extend_from_slice(b"\x1b[6~"),
        KeyCode::Delete => out.extend_from_slice(b"\x1b[3~"),
        KeyCode::Insert => out.extend_from_slice(b"\x1b[2~"),
        _ => return Vec::new(),
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn keys_become_terminal_bytes() {
        assert_eq!(key_bytes(key(KeyCode::Char('a'), KeyModifiers::NONE)), b"a");
        assert_eq!(
            key_bytes(key(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            [3]
        );
        assert_eq!(key_bytes(key(KeyCode::Enter, KeyModifiers::ALT)), b"\x1b\r");
        assert_eq!(key_bytes(key(KeyCode::Up, KeyModifiers::NONE)), b"\x1b[A");
        assert_eq!(
            key_bytes(key(KeyCode::Char('é'), KeyModifiers::NONE)),
            "é".as_bytes()
        );
        assert!(key_bytes(key(KeyCode::F(1), KeyModifiers::NONE)).is_empty());
    }

    #[test]
    fn ctrl_bracket_leaves_the_panel() {
        assert!(is_exit_key(key(KeyCode::Char(']'), KeyModifiers::CONTROL)));
        assert!(is_exit_key(key(KeyCode::Char('5'), KeyModifiers::CONTROL)));
        assert!(!is_exit_key(key(KeyCode::Char(']'), KeyModifiers::NONE)));
    }

    #[test]
    fn the_launch_is_cheap_manual_and_allows_only_the_haste_commands_and_the_web() {
        let (_, args) = launch(&ClaudeSettings::default());
        assert_eq!(
            &args[..4],
            ["--model", "haiku", "--permission-mode", "default"]
        );
        assert_eq!(args[6], "--disallowedTools");
        let denied = &args[7];
        for want in [
            "Gmail__send_message",
            "Gmail__create_draft",
            "Calendar__create_event",
            "claude-in-chrome",
        ] {
            assert!(denied.contains(want), "{want}");
        }
        let allowed = &args[5];
        // editing a reminder or an event is not pre-approved: Claude Code asks
        assert!(!allowed.contains("reminder complete") && !allowed.contains("event update"));
        for want in [
            "haste thread",
            "haste reminder list",
            "haste event list",
            "haste-secret fill",
            "Gmail__search_threads",
            "Calendar__list_events",
            "haste draft",
            "haste reminder create",
            "haste event create",
            "WebSearch",
            "WebFetch",
        ] {
            assert!(allowed.contains(want), "{want}");
        }
        assert!(!allowed.contains("send") && !allowed.contains("Edit(people"));
    }

    #[test]
    fn the_panel_runs_as_the_claude_agent_with_the_agent_build_first_on_the_path() {
        let env = agent_env(Path::new("/w"), Path::new("/s"));
        assert!(env.contains(&("HASTE_AGENT".to_string(), "claude".to_string())));
        assert!(env.contains(&("HASTE_WORKDIR".to_string(), "/w".to_string())));
        assert!(env.contains(&("HASTE_SECRETS_DIR".to_string(), "/s".to_string())));
        let path = &env.iter().find(|(k, _)| k == "PATH").unwrap().1;
        assert!(path.contains(".haste-agent/bin"));
        assert!(env.contains(&("DISABLE_TELEMETRY".to_string(), "1".to_string())));
        assert!(token_path(Path::new("/h")).ends_with("tokens/claude"));
    }

    #[test]
    fn cases_are_the_agents_to_write_and_the_secrets_are_closed() {
        let (_, args) = launch(&ClaudeSettings::default());
        // an Edit rule covers every tool that changes files, Write included
        assert!(args[5].contains("Edit(cases/**)") && !args[5].contains("Write("));
        for want in [
            "Read(secrets/**)",
            "Edit(secrets/**)",
            "Read(filled/**)",
            "Edit(filled/**)",
        ] {
            assert!(args[7].contains(want), "{want}");
        }
        // the secrets folder is closed by its own path too, wherever it is
        assert!(args[7].contains("Read(~/haste-home/secrets/**)"));
        assert!(args[7].contains("Edit(~/haste-home/secrets/**)"));
        // the people and the rules still ask before they are edited
        assert!(!args[5].contains("people") && !args[5].contains("Edit,"));
    }

    #[test]
    fn a_path_becomes_a_permission_rule() {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        assert_eq!(path_rule(&home.join("x/y")), "~/x/y");
        assert_eq!(path_rule(Path::new("/srv/a")), "//srv/a");
    }

    #[test]
    fn output_of_the_program_reaches_the_screen() {
        let mut panel = Panel::spawn(
            "/bin/echo",
            &["hello".to_string()],
            &[],
            &std::env::temp_dir(),
            5,
            20,
        )
        .expect("spawn");
        let screen = panel.screen();
        for _ in 0..50 {
            if !screen.alive() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 5));
        screen.render(&mut buf, Rect::new(0, 0, 20, 5));
        let first: String = (0..5).map(|x| buf[(x, 0)].symbol().to_string()).collect();
        assert_eq!(first, "hello");
        panel.resize(6, 30);
    }
}
