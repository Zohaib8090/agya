//! Terminal screen: list of accounts with one key per action.

use crate::core::{self, Res};
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, Paragraph, Row, Table, TableState, Wrap};
use ratatui::{DefaultTerminal, Frame};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const KEYS: &str = "↑↓ choose   a add account   b browser   l sign in   s session (new window)   h session here\n\
                    c continue a conversation   u use first   n note   r check one   R check all   q quit";

#[derive(Clone, Copy)]
enum Ask {
    Note,
    Window,
    Here,
    Continue,
}

fn ended(name: &str, used: Option<String>) -> String {
    match used {
        Some(id) => format!("Session for {name} ended. Conversation: {id}\nTo continue it on another account: select it and press c, then Enter."),
        None => format!("Session for {name} ended."),
    }
}

struct App {
    state: core::State,
    names: Vec<String>,
    table: TableState,
    message: String,
    input: Option<(Ask, String)>,
    checking: usize,
    done: Receiver<String>,
    report: Sender<String>,
    folder: String,
}

impl App {
    fn new() -> Res<Self> {
        let (report, done) = channel();
        let folder = std::env::current_dir().map_or_else(|_| ".".into(), |d| d.display().to_string());
        let mut app = App {
            state: core::State::default(),
            names: Vec::new(),
            table: TableState::default().with_selected(0),
            message: "Welcome. Press R to check quota.".into(),
            input: None,
            checking: 0,
            done,
            report,
            folder,
        };
        app.reload()?;
        Ok(app)
    }

    fn reload(&mut self) -> Res<()> {
        self.state = core::with_state(|s| core::State { accounts: s.accounts.clone(), preferred: s.preferred.clone() })?;
        self.names = self.state.accounts.keys().cloned().collect();
        let last = self.names.len().saturating_sub(1);
        self.table.select(Some(self.table.selected().unwrap_or(0).min(last)));
        Ok(())
    }

    fn selected(&self) -> Res<String> {
        self.table
            .selected()
            .and_then(|i| self.names.get(i))
            .cloned()
            .ok_or_else(|| "No account yet. Press a to add one.".into())
    }

    /// Check quota in the background, at most four accounts at a time.
    fn refresh(&mut self, names: Vec<String>) {
        self.checking += names.len();
        let queue = Arc::new(Mutex::new(names));
        for _ in 0..4 {
            let (queue, report) = (queue.clone(), self.report.clone());
            thread::spawn(move || loop {
                let Some(name) = queue.lock().ok().and_then(|mut q| q.pop()) else { break };
                let line = match core::check(&name, "gemini") {
                    Ok(info) => format!("{name}: {} {}", info.status, core::percent(info.left)),
                    Err(error) => format!("{name}: {error}"),
                };
                let _ = report.send(line);
            });
        }
    }

    fn draw(&mut self, frame: &mut Frame) {
        let [top, bottom, keys] =
            Layout::vertical([Constraint::Min(5), Constraint::Length(4), Constraint::Length(4)]).areas(frame.area());
        let rows = self.names.iter().map(|name| {
            let info = self.state.accounts.get(name).cloned().unwrap_or_default();
            let star = if self.state.preferred.as_ref() == Some(name) { "★" } else { " " };
            let color = match info.status.as_str() {
                core::OK => Color::Green,
                core::EXHAUSTED => Color::Red,
                core::SIGN_IN => Color::Yellow,
                _ => Color::Reset,
            };
            Row::new([
                format!("{star} {name}"),
                info.label.unwrap_or_default(),
                info.status,
                core::percent(info.left),
                info.resets.unwrap_or_else(|| "-".into()),
                if core::in_use(name) { "yes".into() } else { String::new() },
            ])
            .style(Style::new().fg(color))
        });
        let widths = [
            Constraint::Length(12),
            Constraint::Min(8),
            Constraint::Length(15),
            Constraint::Length(5),
            Constraint::Length(21),
            Constraint::Length(6),
        ];
        let table = Table::new(rows, widths)
            .header(Row::new(["  Account", "Note", "Status", "Left", "Resets (UTC)", "In use"]).style(Style::new().add_modifier(Modifier::BOLD)))
            .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED))
            .block(Block::bordered().title(" agya — Antigravity accounts "));
        frame.render_stateful_widget(table, top, &mut self.table);

        let text = match &self.input {
            Some((ask, value)) => {
                let label = match ask {
                    Ask::Note => "Note for this account",
                    Ask::Window | Ask::Here => "Project folder",
                    Ask::Continue => "Conversation to continue (the newest is filled in; others: agya conversations)",
                };
                format!("{label} (Enter = OK, Esc = cancel):\n{value}█")
            }
            None if self.checking > 0 => format!("Checking {} account(s)…\n{}", self.checking, self.message),
            None => self.message.clone(),
        };
        frame.render_widget(Paragraph::new(text).wrap(Wrap { trim: false }).block(Block::bordered()), bottom);
        frame.render_widget(Paragraph::new(KEYS).wrap(Wrap { trim: true }).block(Block::bordered()), keys);
    }

    /// Leave the screen, run something that needs the whole terminal, come back.
    fn outside<T>(terminal: &mut DefaultTerminal, work: impl FnOnce() -> Res<T>) -> Res<T> {
        ratatui::restore();
        let result = work();
        *terminal = ratatui::init();
        let _ = terminal.clear();
        result
    }

    fn submit(&mut self, ask: Ask, value: String, terminal: &mut DefaultTerminal) -> Res<()> {
        let name = self.selected()?;
        match ask {
            Ask::Note => {
                core::set_label(&name, &value)?;
                self.message = format!("Note saved for {name}.");
            }
            Ask::Window => {
                core::session_window(&name, &PathBuf::from(&value), &[])?;
                self.folder = value;
                self.message = format!("Opening a session for {name} in a new window.");
            }
            Ask::Continue => {
                if !core::valid_conversation_id(value.trim()) {
                    return Err("That is not a conversation ID; list them with: agya conversations".into());
                }
                let args = ["--conversation".to_string(), value.trim().to_string()];
                let dir = PathBuf::from(&self.folder);
                let (_, used) = Self::outside(terminal, || core::session(&name, &dir, &args))?;
                self.message = ended(&name, used);
                self.refresh(vec![name]);
            }
            Ask::Here => {
                let dir = PathBuf::from(&value);
                let (_, used) = Self::outside(terminal, || core::session(&name, &dir, &[]))?;
                self.folder = value;
                self.message = ended(&name, used);
                self.refresh(vec![name]);
            }
        }
        Ok(())
    }

    /// Returns false when the user quits.
    fn key(&mut self, key: KeyEvent, terminal: &mut DefaultTerminal) -> Res<bool> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return Ok(false);
        }
        if let Some((ask, mut value)) = self.input.take() {
            match key.code {
                KeyCode::Enter => self.submit(ask, value, terminal)?,
                KeyCode::Esc => self.message = "Cancelled.".into(),
                code => {
                    match code {
                        KeyCode::Backspace => {
                            value.pop();
                        }
                        KeyCode::Char(c) => value.push(c),
                        _ => {}
                    }
                    self.input = Some((ask, value));
                }
            }
            return Ok(true);
        }
        let step = |app: &mut App, by: isize| {
            let count = app.names.len().max(1) as isize;
            let now = app.table.selected().unwrap_or(0) as isize;
            app.table.select(Some((now + by).rem_euclid(count) as usize));
        };
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => return Ok(false),
            KeyCode::Down | KeyCode::Char('j') => step(self, 1),
            KeyCode::Up | KeyCode::Char('k') => step(self, -1),
            KeyCode::Char('a') => {
                let name = core::next_name()?;
                core::add(&name)?;
                self.reload()?;
                self.table.select(self.names.iter().position(|n| *n == name));
                self.message = format!("Added {name}. Press b to open its browser, then l to sign in.");
            }
            KeyCode::Char('b') => {
                let name = self.selected()?;
                core::open_browser(&name)?;
                self.message = format!("Browser opened for {name}. Sign in to Google there, then press l.");
            }
            KeyCode::Char('l') => {
                let name = self.selected()?;
                let info = Self::outside(terminal, || core::login(&name))?;
                self.message = format!("{name}: {}", info.status);
            }
            KeyCode::Char('s') => {
                self.selected()?;
                self.input = Some((Ask::Window, self.folder.clone()));
            }
            KeyCode::Char('h') => {
                self.selected()?;
                self.input = Some((Ask::Here, self.folder.clone()));
            }
            KeyCode::Char('c') => {
                self.selected()?;
                // The newest conversation is filled in: just press Enter to continue it.
                let newest = core::latest_conversation().unwrap_or_default();
                self.input = Some((Ask::Continue, newest));
            }
            KeyCode::Char('n') => {
                let name = self.selected()?;
                let old = self.state.accounts.get(&name).and_then(|i| i.label.clone());
                self.input = Some((Ask::Note, old.unwrap_or_default()));
            }
            KeyCode::Char('u') => {
                let name = self.selected()?;
                core::set_preferred(&name)?;
                self.message = format!("Tasks now use {name} first.");
            }
            KeyCode::Char('r') => {
                let name = self.selected()?;
                self.refresh(vec![name]);
            }
            KeyCode::Char('R') => self.refresh(self.names.clone()),
            _ => {}
        }
        Ok(true)
    }

    fn events(&mut self, terminal: &mut DefaultTerminal) -> Res<()> {
        loop {
            while let Ok(line) = self.done.try_recv() {
                self.checking = self.checking.saturating_sub(1);
                self.message = line;
            }
            self.reload()?;
            terminal.draw(|frame| self.draw(frame)).map_err(|e| e.to_string())?;
            if !event::poll(Duration::from_millis(500)).map_err(|e| e.to_string())? {
                continue;
            }
            if let Event::Key(key) = event::read().map_err(|e| e.to_string())? {
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                match self.key(key, terminal) {
                    Ok(true) => {}
                    Ok(false) => return Ok(()),
                    Err(error) => self.message = error,
                }
            }
        }
    }
}

pub fn start() -> Res<()> {
    use std::io::IsTerminal;
    if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
        return Err("the screen needs a terminal; see: agya help".into());
    }
    let mut app = App::new()?;
    let mut terminal = ratatui::init();
    let result = app.events(&mut terminal);
    ratatui::restore();
    result
}
