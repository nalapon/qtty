//! The running application: which screen is up, connecting (and asking for a password when
//! needed), and running what the key handler asks for. Work off the UI thread (connecting,
//! reads, saves) hands its answer back through the `Inbox`, which `poll` drains.

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rune::{TextEdit, Tx, Waker, WheelEvent};

use crate::config::{Aws, Env, Profile, Secret, Target, credentials, profiles, settings};
use crate::db::edits::{self, SaveError};
use crate::db::rows::{self, PAGE_SIZE};
use crate::db::session::{ConnectError, FailReason, Session};
use crate::db::sql::describe;
use crate::domain::change_set::RowChange;
use crate::db::catalog::Oid;
use crate::keys::vim::{self, Pointer};
use crate::keys;
use crate::state::workspace::{Command, Mode, Workspace};
use crate::ui::layout;
use crate::ui::theme::{M, Style};

pub enum Screen {
    Connections { profiles: Vec<Profile>, selected: usize, error: Option<String> },
    Password { target: Target, error: Option<String> },
    Connecting { target: Target },
    Workspace(Box<Open>),
}

/// A database open in the workspace.
pub struct Open {
    /// Tells this session's answers from an earlier one's.
    pub id: u64,
    pub session: Session,
    pub ws: Workspace,
}

type Update = Box<dyn FnOnce(&mut App, &mut Tx) + Send>;

/// Where other threads leave state changes for the UI thread; waking the window drains it.
#[derive(Clone, Default)]
pub struct Inbox(Arc<Mutex<(Vec<Update>, Option<Waker>)>>);

impl Inbox {
    pub fn send(&self, update: impl FnOnce(&mut App, &mut Tx) + Send + 'static) {
        let mut inner = self.0.lock().unwrap();
        inner.0.push(Box::new(update));
        if let Some(wake) = &inner.1 {
            wake();
        }
    }

    pub fn connect(&self, waker: Waker) {
        self.0.lock().unwrap().1 = Some(waker);
    }

    fn take(&self) -> Vec<Update> {
        std::mem::take(&mut self.0.lock().unwrap().0)
    }
}

/// What to open first, from the command line.
#[derive(Clone, Debug)]
pub enum Start {
    List,
    Url(Box<Target>),
    /// A profile id or name.
    Profile(String),
}

pub struct App {
    pub style: Style,
    pub screen: Screen,
    /// The text field open now: the password, the `:` and `/` lines, the table finder, the
    /// cell editor or `:unlock`. One at a time.
    pub field: TextEdit,
    /// The grid's size in points, as last laid out: the keys need to know what fits.
    pub grid: Cell<[f32; 2]>,
    /// Wheel travel not yet a whole row or column.
    wheel: [f32; 2],
    pub inbox: Inbox,
    pub profiles_file: PathBuf,
    /// Numbers connection attempts and sessions.
    attempt: u64,
    start: Option<Start>,
}

impl App {
    pub fn new(start: Start) -> App {
        let style = settings::load().theme.as_deref().and_then(Style::parse).unwrap_or_default();
        App {
            style,
            screen: Screen::Connections { profiles: Vec::new(), selected: 0, error: None },
            field: TextEdit::new(""),
            grid: Cell::new([0.0, 0.0]),
            wheel: [0.0; 2],
            inbox: Inbox::default(),
            profiles_file: profiles::file(),
            attempt: 0,
            start: Some(start),
        }
    }

    /// After the first frame: open what the command line asked for.
    pub fn begin(&mut self) {
        match self.start.take() {
            None => {}
            Some(Start::List) => self.show_connections(None),
            Some(Start::Url(target)) => self.connect(*target, None),
            Some(Start::Profile(name)) => match profiles::list(&self.profiles_file).unwrap_or_default().into_iter().find(|p| p.id == name || p.name == name) {
                Some(profile) => self.connect(Target::saved(profile), None),
                None => self.show_connections(Some(format!("No hay ningún perfil llamado «{name}»"))),
            },
        }
    }

    /// Applies what other threads sent; true when anything changed.
    pub fn drain(&mut self, tx: &mut Tx) -> bool {
        let updates = self.inbox.take();
        let any = !updates.is_empty();
        for update in updates {
            update(self, tx);
        }
        any
    }

    fn show_connections(&mut self, error: Option<String>) {
        self.screen = match profiles::list(&self.profiles_file) {
            Ok(profiles) => Screen::Connections { profiles, selected: 0, error },
            Err(e) => Screen::Connections { profiles: Vec::new(), selected: 0, error: Some(e) },
        };
    }

    fn open_field(&mut self, text: &str) {
        self.field = TextEdit::new(text);
        let end = self.field.text.len();
        (self.field.anchor, self.field.focus) = (end, end);
        self.field.focused = true;
    }

    // ── Connecting ─────────────────────────────────────────────────────────

    fn connect(&mut self, target: Target, typed: Option<Secret>) {
        self.attempt += 1;
        let attempt = self.attempt;
        self.screen = Screen::Connecting { target: target.clone() };
        let inbox = self.inbox.clone();
        std::thread::spawn(move || {
            let (result, had_password, saved) = match &target.profile.aws {
                Some(aws) => (connect_with_aws(aws, &target), true, None),
                None => {
                    let password = typed.clone().or_else(|| target.password.clone()).or_else(|| credentials::lookup(&target.profile));
                    let had_password = password.is_some();
                    let result = Session::connect(target.clone(), password);
                    let saved = match (&result, &typed) {
                        (Ok(_), Some(typed)) if !target.from_url => Some(credentials::remember(&target.profile, typed)),
                        _ => None,
                    };
                    (result, had_password, saved)
                }
            };
            inbox.send(move |app, tx| app.connected(attempt, target, had_password, result, saved, tx));
        });
    }

    fn connected(&mut self, attempt: u64, target: Target, had_password: bool, result: Result<Session, ConnectError>, saved: Option<Result<(), String>>, tx: &mut Tx) {
        // Esc while connecting, or a newer attempt: this answer is for nobody.
        if attempt != self.attempt || !matches!(self.screen, Screen::Connecting { .. }) {
            return;
        }
        let session = match result {
            Err(e) if e.reason == FailReason::Password => {
                self.screen = Screen::Password { target, error: had_password.then_some(e.message) };
                return self.open_field("");
            }
            Err(e) => return self.show_connections(Some(format!("{}: {}", target.profile.name, e.message))),
            Ok(session) => session,
        };
        let mut ws = Workspace::new(&session.catalog, target.profile.env == Env::Prod);
        ws.toast = match saved {
            Some(Ok(())) => "Contraseña guardada en el llavero".into(),
            Some(Err(e)) => e,
            None => String::new(),
        };
        let first = ws.prefetch(&session.catalog);
        tx.set_title(format!("qtty · {}", target.profile.name));
        self.screen = Screen::Workspace(Box::new(Open { id: attempt, session, ws }));
        self.run(first.into_iter().collect(), tx);
    }

    // ── Keys and fields ────────────────────────────────────────────────────

    /// A key no field took; true when it did something.
    pub fn press(&mut self, key: &str, tx: &mut Tx) -> bool {
        if key == "ctrl-c" && !matches!(self.screen, Screen::Workspace(_)) {
            tx.quit();
            return true;
        }
        match &mut self.screen {
            Screen::Connections { profiles, selected, .. } => match key {
                "j" | "down" => *selected = (*selected + 1).min(profiles.len().saturating_sub(1)),
                "k" | "up" => *selected = selected.saturating_sub(1),
                "q" => tx.quit(),
                "enter" => {
                    let Some(profile) = profiles.get(*selected).cloned() else { return false };
                    self.connect(Target::saved(profile), None);
                }
                _ => return false,
            },
            Screen::Password { .. } | Screen::Connecting { .. } if key == "escape" => {
                self.attempt += 1;
                self.show_connections(None);
            }
            Screen::Password { .. } | Screen::Connecting { .. } => return false,
            Screen::Workspace(_) => self.workspace_key(key, tx),
        }
        true
    }

    fn workspace_key(&mut self, key: &str, tx: &mut Tx) {
        let size = self.grid.get();
        let Screen::Workspace(open) = &mut self.screen else { return };
        let (ctx, ws) = context(open, size);
        vim::typed(ws, &self.field.text);
        let before = ws.mode.clone();
        let editing = matches!(ws.mode, Mode::Edit(_));
        let mut commands = Vec::new();
        if editing && matches!(key, "escape" | "ctrl-c") {
            commands = vim::escape_edit(&ctx, ws, &self.field.text);
        }
        // ^c leaves the cell as esc does, then quits if that left nothing unsaved.
        if !(editing && key == "escape") {
            commands.extend(vim::reduce(&ctx, ws, key));
        }
        self.settle();
        self.after_step(&before);
        self.run(commands, tx);
    }

    /// Scrolls the cursor into sight, measuring the table open now: a step may have changed it.
    fn settle(&mut self) {
        let size = self.grid.get();
        let Screen::Workspace(open) = &mut self.screen else { return };
        let (ctx, ws) = context(open, size);
        ws.settle(ctx.catalog, &ctx.viewport);
    }

    /// The window is about to close or the app to quit, not from a key of ours: false keeps it
    /// open, to warn of unsaved changes. A save in flight doesn't hold it, since it may never end.
    pub fn may_close(&mut self, tx: &mut Tx) -> bool {
        let Screen::Workspace(open) = &mut self.screen else { return true };
        if open.ws.saving {
            return true;
        }
        let (ctx, ws) = context(open, self.grid.get());
        let commands = if matches!(ws.mode, Mode::Edit(_)) { vim::escape_edit(&ctx, ws, &self.field.text) } else { Vec::new() };
        let free = ws.changes.is_empty();
        if !free {
            // Back where the status line shows the message.
            ws.mode = Mode::Normal;
            ws.toast = vim::unsaved(ws);
        }
        self.run(commands, tx);
        free
    }

    // ── Mouse ──────────────────────────────────────────────────────────────

    /// A press, a double press or the wheel on the workspace (`vim::pointer`). A press while a
    /// cell is being edited leaves the cell first, as esc does.
    pub fn pointer(&mut self, p: Pointer, tx: &mut Tx) {
        let size = self.grid.get();
        let Screen::Workspace(open) = &mut self.screen else { return };
        let (ctx, ws) = context(open, size);
        let mut commands = Vec::new();
        if matches!(ws.mode, Mode::Edit(_)) && matches!(p, Pointer::Cell { .. } | Pointer::Table(_)) {
            commands = vim::escape_edit(&ctx, ws, &self.field.text);
        }
        let before = ws.mode.clone();
        commands.extend(vim::pointer(&ctx, ws, p));
        let picked = matches!(p, Pointer::Pick(_)) && matches!(ws.mode, Mode::Finder { .. });
        self.settle();
        self.after_step(&before);
        self.run(commands, tx);
        if picked {
            self.submit(tx);
        }
    }

    /// The wheel: whole rows and columns, the rest kept for the next turn (a trackpad sends
    /// fractions). True when it took it.
    pub fn wheel(&mut self, e: WheelEvent, tx: &mut Tx) -> bool {
        let m = M::now();
        self.wheel[0] -= e.dy / m.rh;
        self.wheel[1] -= e.dx / m.cols(4.0);
        let whole = self.wheel.map(f32::trunc);
        self.wheel = [self.wheel[0] - whole[0], self.wheel[1] - whole[1]];
        let (rows, cols) = (whole[0] as isize, whole[1] as isize);
        match &mut self.screen {
            Screen::Connections { profiles, selected, .. } if rows != 0 => {
                *selected = selected.saturating_add_signed(rows).min(profiles.len().saturating_sub(1));
            }
            Screen::Workspace(_) if rows != 0 || cols != 0 => self.pointer(Pointer::Scroll { rows, cols }, tx),
            _ => {}
        }
        true
    }

    /// A press on a saved connection selects it; a double press connects.
    pub fn pick_connection(&mut self, i: usize, connect: bool) {
        let Screen::Connections { profiles, selected, .. } = &mut self.screen else { return };
        *selected = i;
        if let Some(profile) = profiles.get(i).filter(|_| connect).cloned() {
            self.connect(Target::saved(profile), None);
        }
    }

    /// A drag on a column's right edge: `start` is its width when the drag began, in cells; a
    /// cancelled drag puts it back. `None` goes back to the width from its type.
    pub fn resize(&mut self, table: Oid, col: usize, width: Option<f32>) {
        let size = self.grid.get();
        let Screen::Workspace(open) = &mut self.screen else { return };
        match width {
            Some(w) => open.ws.widths.insert((table, col), w.round().clamp(4.0, 120.0)),
            None => open.ws.widths.remove(&(table, col)),
        };
        let vp = layout::viewport(&open.session.catalog, &open.ws, size, M::now());
        open.ws.settle(&open.session.catalog, &vp);
    }

    /// A key in the open field, before the field edits with it: esc and ^c leave or close what
    /// the field belongs to, and in the finder ↑ ↓ ^n ^p ^j ^k move through the matches. The
    /// rest is typing. True when it took the key.
    pub fn field_key(&mut self, event: &rune::KeyEvent, tx: &mut Tx) -> bool {
        let Some(key) = keys::name(event) else { return false };
        let finder = matches!(&self.screen, Screen::Workspace(open) if matches!(open.ws.mode, Mode::Finder { .. }));
        let ours = match key.as_str() {
            "escape" | "ctrl-c" => true,
            "up" | "down" | "ctrl-n" | "ctrl-p" | "ctrl-j" | "ctrl-k" => finder,
            _ => false,
        };
        ours && self.press(&key, tx)
    }

    /// Return in the open field.
    pub fn submit(&mut self, tx: &mut Tx) {
        let text = self.field.text.clone();
        self.field.clear();
        match &mut self.screen {
            Screen::Password { target, .. } => {
                let target = target.clone();
                self.connect(target, Some(Secret::new(text)));
            }
            Screen::Workspace(open) => {
                let (ctx, ws) = context(open, self.grid.get());
                vim::typed(ws, &text);
                let before = ws.mode.clone();
                let commands = vim::submit(&ctx, ws, &text);
                self.settle();
                self.after_step(&before);
                self.run(commands, tx);
            }
            _ => {}
        }
    }

    /// A step that opened a mode with a text field opens the field.
    fn after_step(&mut self, before: &Mode) {
        let Screen::Workspace(open) = &self.screen else { return };
        let now = &open.ws.mode;
        if !now.has_field() || std::mem::discriminant(now) == std::mem::discriminant(before) {
            return;
        }
        let text = match now {
            Mode::Edit(edit) => edit.text.clone(),
            _ => String::new(),
        };
        self.open_field(&text);
    }

    // ── Commands ───────────────────────────────────────────────────────────

    pub fn run(&mut self, commands: Vec<Command>, tx: &mut Tx) {
        for command in commands {
            self.run_one(command, tx);
        }
    }

    fn run_one(&mut self, command: Command, tx: &mut Tx) {
        match command {
            Command::Copy(text) => return tx.copy(text),
            Command::Quit => return tx.quit(),
            Command::Theme(name) => return self.set_theme(&name),
            Command::Connections => return self.leave(tx),
            _ => {}
        }
        let Screen::Workspace(open) = &mut self.screen else { return };
        let (id, inbox, catalog) = (open.id, self.inbox.clone(), open.session.catalog.clone());
        // Runs `f` on this session's workspace when the answer arrives.
        let on_ws = move |f: Update| inbox.send(move |app, tx| if app.session_id() == Some(id) { f(app, tx) });
        match command {
            Command::Load { table, view, pending } => {
                let request = pending.request.clone();
                open.session.read(
                    pending.id,
                    move |client| {
                        let Some(t) = catalog.table(table) else { return Ok(rows::Page { rows: Vec::new(), complete: true }) };
                        rows::fetch(client, t, &view, &request, PAGE_SIZE)
                    },
                    move |result| on_ws(Box::new(move |app, tx| app.loaded(table, pending.id, result, tx))),
                );
            }
            Command::Cancel => {
                open.ws.reads += 1;
                open.session.cancel_reads(open.ws.reads);
            }
            Command::Check { id: row, col, value, ty } => open.session.aux(move |client| {
                let problem = edits::check(client, &ty, &value);
                on_ws(Box::new(move |app, _| app.with_ws(|ws, _| ws.checked(&row, col, &value, problem))));
            }),
            Command::FetchValue { target, col } => open.session.aux(move |client| {
                let read = catalog.table(target.table).zip(target.original.as_ref()).map(|(t, row)| edits::full_value(client, t, row, col));
                on_ws(Box::new(move |app, _| {
                    app.with_ws(|ws, _| match read {
                        Some(Ok(Some(value))) => ws.value_fetched(target, col, value),
                        Some(Ok(None)) => ws.toast = "La fila ya no existe".into(),
                        Some(Err(e)) => ws.toast = format!("No se pudo leer el valor: {}", describe(&e)),
                        None => {}
                    });
                    app.after_step(&Mode::Normal);
                }));
            }),
            Command::CopyValue { target, col } => open.session.aux(move |client| {
                let read = catalog.table(target.table).zip(target.original.as_ref()).map(|(t, row)| edits::full_value(client, t, row, col));
                on_ws(Box::new(move |app, tx| {
                    app.with_ws(|ws, _| match read {
                        Some(Ok(Some(Some(value)))) => {
                            tx.copy(value);
                            ws.toast = "Copiado".into();
                        }
                        Some(Ok(Some(None))) => ws.toast = "NULL no se copia".into(),
                        Some(Ok(None)) => ws.toast = "La fila ya no existe".into(),
                        Some(Err(e)) => ws.toast = format!("No se pudo leer el valor: {}", describe(&e)),
                        None => {}
                    });
                }));
            }),
            Command::Save => {
                let statements = edits::statements(&catalog, &open.ws.changes);
                let writable = !open.ws.locked;
                // What to reread if the save conflicts: each change's row as it was read.
                let originals: Vec<_> = open.ws.changes.iter().filter_map(|(id, p)| match &p.change {
                    RowChange::Update { original, .. } | RowChange::Delete { original } => Some((id.clone(), p.table, original.clone())),
                    _ => None,
                }).collect();
                open.session.aux(move |client| {
                    let outcome = match edits::save(client, &statements, writable) {
                        Ok(()) => Saved::Done,
                        Err(SaveError::Refused { id, message }) => Saved::Refused(id, message),
                        Err(SaveError::Conflict(ids)) => {
                            let reread: Result<Vec<_>, _> = originals
                                .iter()
                                .filter(|(id, ..)| ids.contains(id))
                                .filter_map(|(id, table, row)| catalog.table(*table).map(|t| rows::reread(client, t, row).map(|now| (id.clone(), now))))
                                .collect();
                            match reread {
                                Ok(now) => Saved::Conflicted(now),
                                Err(e) => Saved::Refused(None, describe(&e)),
                            }
                        }
                    };
                    on_ws(Box::new(move |app, tx| app.saved(outcome, tx)));
                });
            }
            Command::Copy(_) | Command::Quit | Command::Theme(_) | Command::Connections => {}
        }
    }

    /// Back to the list of connections, on the one just left.
    fn leave(&mut self, tx: &mut Tx) {
        let Screen::Workspace(open) = &mut self.screen else { return };
        // Nobody will see the read in flight.
        open.session.cancel_reads(open.ws.reads + 1);
        let left = open.session.target.profile.id.clone();
        self.show_connections(None);
        if let Screen::Connections { profiles, selected, .. } = &mut self.screen {
            *selected = profiles.iter().position(|p| p.id == left).unwrap_or(0);
        }
        tx.set_title("qtty");
    }

    fn session_id(&self) -> Option<u64> {
        match &self.screen {
            Screen::Workspace(open) => Some(open.id),
            _ => None,
        }
    }

    /// Changes the open workspace, if any; `f` also gets the catalog.
    fn with_ws(&mut self, f: impl FnOnce(&mut Workspace, &crate::db::catalog::Catalog)) {
        if let Screen::Workspace(open) = &mut self.screen {
            f(&mut open.ws, &open.session.catalog);
        }
    }

    fn loaded(&mut self, table: u32, id: u64, result: Result<rows::Page, postgres::Error>, tx: &mut Tx) {
        let Screen::Workspace(open) = &mut self.screen else { return };
        match result {
            Ok(page) => open.ws.loaded(table, id, page),
            Err(e) => open.ws.load_failed(table, id, describe(&e)),
        }
        self.settle();
        let Screen::Workspace(open) = &mut self.screen else { return };
        // Holding j past the loaded rows keeps pages coming without another key press.
        let next = open.ws.prefetch(&open.session.catalog);
        self.run(next.into_iter().collect(), tx);
    }

    fn saved(&mut self, outcome: Saved, tx: &mut Tx) {
        let Screen::Workspace(open) = &mut self.screen else { return };
        let catalog = open.session.catalog.clone();
        match outcome {
            Saved::Done => {
                let next = open.ws.saved(&catalog);
                self.run(next.into_iter().collect(), tx);
            }
            Saved::Refused(id, message) => open.ws.save_refused(id.as_deref(), message),
            Saved::Conflicted(now) => open.ws.conflicted(&catalog, now),
        }
    }

    fn set_theme(&mut self, name: &str) {
        let toast = match Style::parse(name) {
            Some(style) => {
                self.style = style;
                settings::save(settings::Settings { theme: Some(style.name().into()) });
                format!("Tema {}", style.name())
            }
            None => format!("Temas: {}", Style::ALL.map(Style::name).join(", ")),
        };
        self.with_ws(|ws, _| ws.toast = toast);
    }
}

/// How a save ended.
enum Saved {
    Done,
    Refused(Option<String>, String),
    /// Rows that changed on the server, with what it has now.
    Conflicted(Vec<(String, Option<rows::Row>)>),
}

/// Keys from rune, named and routed.
/// Connects with a fresh RDS IAM token. A rejected token isn't a password the user could type,
/// so every failure goes back to the list with its message.
fn connect_with_aws(aws: &Aws, target: &Target) -> Result<Session, ConnectError> {
    let token = credentials::aws_token(aws, &target.profile).map_err(|message| ConnectError { reason: FailReason::Connect, message })?;
    Session::connect(target.clone(), Some(token)).map_err(|e| ConnectError { reason: FailReason::Connect, ..e })
}

pub fn on_key(app: &mut App, event: &rune::KeyEvent, tx: &mut Tx) -> bool {
    keys::name(event).is_some_and(|key| app.press(&key, tx))
}

/// What the vim reducer reads: the catalog, what fits on the grid and the database's name.
/// Split from the workspace it changes.
fn context(open: &mut Open, grid: [f32; 2]) -> (vim::Context<'_>, &mut Workspace) {
    let viewport = layout::viewport(&open.session.catalog, &open.ws, grid, M::now());
    (vim::Context { catalog: &open.session.catalog, viewport, database: &open.session.target.profile.database }, &mut open.ws)
}
