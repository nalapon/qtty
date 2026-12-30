//! What the workspace screen shows: the open table and the view of it, the rows held in
//! memory, the cursor and scroll, which panels and modes are active, where ^o goes back to,
//! and the changes not saved yet. `keys::vim` turns key presses into changes of it and the
//! commands the app runs.
//!
//! New rows sit pinned above the grid; the cursor reaches them with negative row numbers (-1
//! is the one right above the first loaded row).

use std::collections::HashMap;

use crate::db::catalog::{Catalog, Oid, Table};
use crate::db::rows::{Match, PAGE_SIZE, Page, PageRequest, Paging, Row, View, paging_of};
use crate::domain::change_set::{self, ChangeSet, Pending as PendingChange};
use crate::state::row_buffer::{Pending, RowBuffer};

#[derive(Clone, Debug, PartialEq)]
pub enum Mode {
    Normal,
    /// The `:` line.
    Command,
    /// The `/` line.
    Search,
    /// ?: every key; `scroll` is the first group shown.
    Help { scroll: usize },
    /// ␣␣: pick a table by typing part of its name. `selected` counts for `query` only.
    Finder { selected: usize, query: String },
    /// gr with several foreign keys pointing at this table: which one to follow.
    References { selected: usize },
    /// Editing one cell.
    Edit(Edit),
    /// V: rows from `anchor` to the cursor.
    Visual { anchor: isize },
    /// :w: the changes and their SQL, before saving.
    Review { scroll: usize },
    /// :unlock on a prod connection: type the database name.
    Unlock,
}

impl Mode {
    /// Modes with a text field, which takes the keys it handles.
    pub fn has_field(&self) -> bool {
        matches!(self, Mode::Command | Mode::Search | Mode::Finder { .. } | Mode::Edit(_) | Mode::Unlock)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Edit {
    pub target: Target,
    pub col: usize,
    /// The value before editing; None for NULL or a new row's DEFAULT.
    pub initial: Option<String>,
    /// What the field starts with.
    pub text: String,
    /// A field that wraps: anything with line breaks or too long to read on one line.
    pub multiline: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Prefix {
    #[default]
    None,
    G,
    Space,
    D,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Grid,
    Tables,
}

/// The row a change applies to: one read from the table (`original`) or a new one (None).
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub table: Oid,
    pub id: String,
    pub original: Option<Row>,
}

/// A spot in the data to come back to: the table, its view, the rows loaded and the cursor.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub table: Option<Oid>,
    pub view: View,
    pub buffer: RowBuffer,
    pub row: isize,
    pub col: usize,
    pub top: usize,
    pub left: usize,
}

/// How much of the grid fits on screen: rows, and the width left for scrolled columns.
#[derive(Clone, Debug, PartialEq)]
pub struct Viewport {
    pub rows: usize,
    /// Width (in cells) beside the pinned first column.
    pub avail: f32,
    /// Every column's width, in cells.
    pub widths: Vec<f32>,
}

impl Viewport {
    /// Columns that fit when `left` is the first scrolled one.
    pub fn cols_from(&self, left: usize) -> usize {
        let (mut used, mut n) = (0.0, 0);
        for w in self.widths.iter().skip(left.max(1)) {
            used += w;
            if used > self.avail && n > 0 {
                break;
            }
            n += 1;
        }
        n
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Load { table: Oid, view: View, pending: Pending },
    /// Stop the read in flight; the server cancels its query.
    Cancel,
    /// Ask the server whether `value` reads as the column's type.
    Check { id: String, col: usize, value: String, ty: String },
    /// Read a value the grid shows cut, then copy it.
    CopyValue { target: Target, col: usize },
    /// Read a value the grid shows cut, then edit it.
    FetchValue { target: Target, col: usize },
    /// Save every change in one transaction.
    Save,
    Copy(String),
    /// `:theme name`.
    Theme(String),
    /// `:connections`: close this session and pick another.
    Connections,
    Quit,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Workspace {
    /// Open table; None when the database has no tables.
    pub table: Option<Oid>,
    pub view: View,
    pub buffer: RowBuffer,
    /// Cursor row, as an index into `buffer.rows`; negative on the pinned new rows.
    pub row: isize,
    pub col: usize,
    /// First visible row (buffer index).
    pub top: usize,
    /// First scrolled column; column 0 stays pinned on the left.
    pub left: usize,
    pub mode: Mode,
    pub prefix: Prefix,
    /// Which panel j/k drive.
    pub focus: Focus,
    pub sidebar: bool,
    /// Row sheet (K): the current row as a grouped sheet. j/k walk its attributes.
    pub sheet: bool,
    pub toast: String,
    /// The last `/` text, for n and N.
    pub search: Option<String>,
    /// Places ^o goes back to and ^i forward again to; the nearest last.
    pub back: Vec<Place>,
    pub ahead: Vec<Place>,
    pub changes: ChangeSet,
    /// Change sets before each change, for u.
    pub history: Vec<ChangeSet>,
    /// New rows made so far; numbers their ids.
    pub added: usize,
    /// A prod connection until `:unlock`: no editing, and the server refuses writes.
    pub locked: bool,
    pub saving: bool,
    /// Numbers reads, so an answer is matched to the read that asked for it.
    pub reads: u64,
    /// Column widths dragged by hand, in cells, per table and column.
    pub widths: HashMap<(Oid, usize), f32>,
}

/// Rows from the edge of the buffer at which the next page is requested.
pub const PREFETCH: isize = 60;
/// Places ^o remembers. Each keeps its rows, so going back is instant.
pub const MAX_JUMPS: usize = 30;
/// Changes u can take back.
pub const MAX_UNDO: usize = 200;

pub const SHEET_SECTIONS: [&str; 4] = ["Clave", "Relaciones", "Atributos", "Tiempos"];

impl Workspace {
    pub fn new(catalog: &Catalog, locked: bool) -> Workspace {
        Workspace {
            table: catalog.tables.first().map(|t| t.oid),
            view: View::default(),
            buffer: RowBuffer::default(),
            row: 0,
            col: 0,
            top: 0,
            left: 1,
            mode: Mode::Normal,
            prefix: Prefix::None,
            focus: Focus::Tables,
            sidebar: true,
            sheet: false,
            toast: String::new(),
            search: None,
            back: Vec::new(),
            ahead: Vec::new(),
            changes: ChangeSet::default(),
            history: Vec::new(),
            added: 0,
            locked,
            saving: false,
            reads: 0,
            widths: HashMap::new(),
        }
    }

    pub fn table<'a>(&self, catalog: &'a Catalog) -> Option<&'a Table> {
        self.table.and_then(|oid| catalog.table(oid))
    }

    /// New rows of the open table, pinned above the grid.
    pub fn new_rows(&self) -> Vec<(&String, &PendingChange)> {
        self.table.map_or_else(Vec::new, |t| self.changes.inserts_of(t).collect())
    }

    /// The loaded row at a cursor position, if it is one.
    pub fn row_at(&self, row: isize) -> Option<&Row> {
        usize::try_from(row).ok().and_then(|r| self.buffer.rows.get(r))
    }

    /// The row under `row`, as something a change can apply to.
    pub fn target_at(&self, catalog: &Catalog, row: isize) -> Option<Target> {
        let table = self.table(catalog)?;
        if row < 0 {
            let fresh = self.new_rows();
            let i = fresh.len() as isize + row;
            let (id, _) = fresh.get(usize::try_from(i).ok()?)?;
            return Some(Target { table: table.oid, id: (*id).clone(), original: None });
        }
        let original = self.row_at(row)?;
        Some(Target { table: table.oid, id: change_set::row_id(table, original), original: Some(original.clone()) })
    }

    /// What a cell shows: the pending value if there is one. The outer None is DEFAULT, in a
    /// new row; the inner one NULL.
    pub fn cell_value(&self, target: &Target, col: usize) -> Option<Option<String>> {
        if let Some(value) = self.changes.get(&target.id).and_then(|p| p.change.cell(col)) {
            return Some(value.map(str::to_owned));
        }
        target.original.as_ref().map(|row| row.cells.get(col).cloned().flatten())
    }

    /// Applies a change to the change set, remembering the one before for u.
    pub fn change(&mut self, f: impl FnOnce(&mut ChangeSet)) {
        let mut next = self.changes.clone();
        f(&mut next);
        if next == self.changes {
            return;
        }
        let before = std::mem::replace(&mut self.changes, next);
        self.history.push(before);
        if self.history.len() > MAX_UNDO {
            self.history.remove(0);
        }
    }

    /// Clamps the cursor to what exists and scrolls just enough to keep it on screen.
    pub fn settle(&mut self, catalog: &Catalog, viewport: &Viewport) {
        let col_count = self.table(catalog).map_or(0, |t| t.columns.len());
        let row_count = self.buffer.rows.len();
        let pinned = self.new_rows().len() as isize;
        self.row = self.row.clamp(-pinned, row_count.saturating_sub(1) as isize);
        self.col = self.col.min(col_count.saturating_sub(1));
        // Never scroll past the last loaded row: the bottom of the screen stays full.
        self.top = self.top.min(row_count.saturating_sub(viewport.rows));
        // New rows are pinned, so being on one scrolls nothing.
        if let Ok(row) = usize::try_from(self.row) {
            if row < self.top {
                self.top = row;
            }
            if row >= self.top + viewport.rows {
                self.top = row + 1 - viewport.rows;
            }
        }
        self.left = self.left.clamp(1, col_count.saturating_sub(1).max(1));
        if self.col >= 1 {
            self.left = self.left.min(self.col);
            while self.left < self.col && self.col >= self.left + viewport.cols_from(self.left) {
                self.left += 1;
            }
        }
    }

    /// Opens another table, all of it, at its first row.
    pub fn open(&mut self, table: Oid) {
        self.table = Some(table);
        self.view = View::default();
        self.buffer = RowBuffer::default();
        (self.row, self.col, self.top, self.left) = (0, 0, 0, 1);
        self.sheet = false;
        self.end_visual();
        self.toast.clear();
    }

    /// Leaves V: its rows are no longer the ones on screen.
    fn end_visual(&mut self) {
        if matches!(self.mode, Mode::Visual { .. }) {
            self.mode = Mode::Normal;
        }
    }

    /// A read of the open table through its view, with a new id.
    pub fn load(&mut self, request: PageRequest) -> Option<(Pending, Command)> {
        let table = self.table?;
        self.reads += 1;
        let pending = Pending { id: self.reads, request, reload: None };
        Some((pending.clone(), Command::Load { table, view: self.view.clone(), pending }))
    }

    /// Starts the open table over with `request`, e.g. after its view changed.
    pub fn restart(&mut self, request: PageRequest) -> Option<Command> {
        let (pending, command) = self.load(request)?;
        self.buffer = RowBuffer::reset(pending);
        (self.row, self.top) = (0, 0);
        self.toast.clear();
        Some(command)
    }

    /// Reads the open view again from the first row on screen, e.g. after a save. The rows
    /// above it come back as the cursor nears them.
    pub fn refresh(&mut self, catalog: &Catalog) -> Option<Command> {
        let table = self.table(catalog)?;
        let above = self.top.checked_sub(1).and_then(|i| self.buffer.rows.get(i)).cloned();
        let Some(above) = above.filter(|_| paging_of(table) == Paging::Keyset) else { return self.restart(PageRequest::First) };
        let base = self.buffer.base.map(|b| b + self.top);
        let (pending, command) = self.load(PageRequest::After(above.key.clone()))?;
        self.buffer = RowBuffer { base, ..RowBuffer::reset(pending) };
        self.row = (self.row - self.top as isize).max(0);
        self.top = 0;
        Some(command)
    }

    /// R: reads the rows again from the first one on screen. The ones there stay until the
    /// answer arrives, and the cursor stays on its row.
    pub fn reload(&mut self, catalog: &Catalog) -> Option<Command> {
        let table = self.table(catalog)?;
        if self.buffer.pending.is_some() {
            return None;
        }
        if self.buffer.rows.is_empty() {
            return self.restart(PageRequest::First);
        }
        if self.top == 0 && !self.buffer.at_start {
            // Reading from the first row takes the one above it: let the previous page come.
            self.buffer.error = None;
            self.toast = "Leyendo las filas de arriba: pulsa R otra vez".into();
            return None;
        }
        let base = self.buffer.base.map(|b| b + self.top);
        let request = match (paging_of(table), base) {
            (Paging::Offset, Some(offset)) => PageRequest::Offset { offset, limit: PAGE_SIZE },
            (Paging::Keyset, _) if self.top > 0 => PageRequest::After(self.buffer.rows[self.top - 1].key.clone()),
            _ => PageRequest::First,
        };
        let (pending, command) = self.load(request)?;
        self.buffer.pending = Some(Pending { reload: Some(base), ..pending });
        self.buffer.error = None;
        self.toast.clear();
        Some(command)
    }

    /// Replaces the rows with the ones R read, keeping the cursor's row where it was on screen.
    fn reloaded(&mut self, request: &PageRequest, base: Option<usize>, page: Page) {
        let row = self.row_at(self.row).cloned();
        // How far into the old rows the read started: the user may have scrolled meanwhile.
        let skipped = match request {
            PageRequest::After(key) => self.buffer.rows.iter().position(|r| r.key == *key).map_or(0, |i| i + 1),
            _ => base.zip(self.buffer.base).map_or(0, |(from, first)| from.saturating_sub(first)),
        };
        self.buffer = RowBuffer { base, at_start: base == Some(0), ..RowBuffer::default() };
        self.buffer.apply(request, page);
        let depth = self.row - self.top as isize;
        if self.row >= 0 {
            let same = row.filter(|r| !r.key.is_empty()).and_then(|r| self.buffer.rows.iter().position(|new| new.key == r.key));
            self.row = same.map_or_else(|| (self.row - skipped as isize).max(0), |i| i as isize);
            self.top = (self.row - depth).max(0) as usize;
        } else {
            self.top = self.top.saturating_sub(skipped);
        }
        self.end_visual();
        self.toast = "Tabla actualizada".into();
    }

    /// Asks for the next or previous page when the cursor gets near an edge of the buffer.
    pub fn prefetch(&mut self, catalog: &Catalog) -> Option<Command> {
        let offset = paging_of(self.table(catalog)?) == Paging::Offset;
        let b = &self.buffer;
        let request = (self.row >= b.rows.len() as isize - PREFETCH).then(|| b.next_request(offset)).flatten()
            .or_else(|| (self.row < PREFETCH).then(|| b.previous_request(offset)).flatten())?;
        let (pending, command) = self.load(request)?;
        self.buffer.pending = Some(pending);
        self.buffer.error = None;
        Some(command)
    }

    /// Applies a page if it answers the read in flight for the open table.
    pub fn loaded(&mut self, table: Oid, id: u64, page: Page) {
        let Some(pending) = self.buffer.pending.as_ref().filter(|p| self.table == Some(table) && p.id == id) else { return };
        let request = pending.request.clone();
        if let Some(base) = pending.reload {
            return self.reloaded(&request, base, page);
        }
        if let PageRequest::Seek { matching, backwards, .. } = &request {
            if page.rows.is_empty() {
                self.buffer.pending = None;
                self.toast = match matching {
                    Match::Text { text, .. } => format!("Sin más coincidencias de «{text}»"),
                    Match::Equals { .. } => "No se encontró la fila".into(),
                };
                return;
            }
            let col = matched_column(matching, page.rows.first(), *backwards);
            self.buffer.apply(&request, page);
            self.end_visual();
            self.top = 0;
            // A new row being edited keeps the cursor.
            if !(self.row < 0 && matches!(self.mode, Mode::Edit(_))) {
                self.row = 0;
                self.col = col.unwrap_or(self.col);
            }
            return;
        }
        let shift = self.buffer.apply(&request, page);
        // After jumping to the end, land on the last row.
        if request == PageRequest::Last {
            let last = self.buffer.rows.len().saturating_sub(1);
            self.top = last;
            // `o` while the page was coming moved the cursor to a new row.
            if self.row >= 0 {
                self.row = last as isize;
            }
            return;
        }
        // New rows are pinned: their negative numbers don't move with the rows read.
        if self.row >= 0 {
            self.row = (self.row + shift).max(0);
        }
        self.top = (self.top as isize + shift).max(0) as usize;
        if let Mode::Visual { anchor } = &mut self.mode {
            *anchor += shift;
            if *anchor < 0 || *anchor >= self.buffer.rows.len() as isize {
                self.end_visual();
                self.toast = "Selección anulada: su inicio ya no está en memoria".into();
            }
        }
    }

    pub fn load_failed(&mut self, table: Oid, id: u64, message: String) {
        if self.table == Some(table) && self.buffer.pending.as_ref().is_some_and(|p| p.id == id) {
            // The rows R was to replace are still good.
            if self.buffer.pending.take_if(|p| p.reload.is_some()).is_some() {
                self.toast = format!("No se pudo actualizar: {message}");
            } else {
                self.buffer.failed(message);
            }
        }
    }

    fn place(&self) -> Place {
        Place { table: self.table, view: self.view.clone(), buffer: self.buffer.clone(), row: self.row, col: self.col, top: self.top, left: self.left }
    }

    /// Remembers where the workspace is before it jumps away (`^o` comes back here).
    pub fn mark_jump(&mut self, from: Place) {
        self.back.push(from);
        if self.back.len() > MAX_JUMPS {
            self.back.remove(0);
        }
        self.ahead.clear();
    }

    /// The current place, to pass to `mark_jump` once the jump is made.
    pub fn here(&self) -> Place {
        self.place()
    }

    /// ^o and ^i. A place left with a read in flight asks for it again.
    pub fn travel(&mut self, back: bool) -> Option<Command> {
        let place = if back { self.back.pop() } else { self.ahead.pop() }?;
        let here = self.place();
        if back { self.ahead.push(here) } else { self.back.push(here) }
        let Place { table, view, buffer, row, col, top, left } = place;
        (self.table, self.view, self.buffer, self.row, self.col, self.top, self.left) = (table, view, buffer, row, col, top, left);
        self.sheet = false;
        self.toast.clear();
        let Pending { request, reload, .. } = self.buffer.pending.clone()?;
        let (pending, command) = self.load(request)?;
        self.buffer.pending = Some(Pending { reload, ..pending });
        Some(command)
    }

    /// Position of the cursor row in the view (1-based), when known.
    pub fn position(&self) -> Option<usize> {
        let row = usize::try_from(self.row).ok()?;
        self.buffer.base.map(|b| b + row + 1)
    }

    // ── Answers to edit commands ────────────────────────────────────────────

    pub fn checked(&mut self, id: &str, col: usize, value: &str, problem: Option<String>) {
        self.changes.checked(id, col, Some(value), problem);
    }

    /// The whole value arrived: edit it, unless the cursor moved on meanwhile.
    pub fn value_fetched(&mut self, target: Target, col: usize, value: Option<String>) {
        let same_row = match (self.row_at(self.row), &target.original) {
            (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
            _ => false,
        };
        if self.mode != Mode::Normal || self.col != col || !same_row {
            return;
        }
        self.mode = Mode::Edit(edit_mode(target, col, value, false));
        self.toast.clear();
    }

    pub fn saved(&mut self, catalog: &Catalog) -> Option<Command> {
        let count = self.changes.len();
        self.changes = ChangeSet::default();
        self.history.clear();
        self.saving = false;
        self.mode = Mode::Normal;
        let command = self.refresh(catalog);
        self.toast = format!("Guardado: {count} {}", if count == 1 { "cambio" } else { "cambios" });
        command
    }

    /// The server refused a statement: nothing was saved; the review shows why.
    pub fn save_refused(&mut self, id: Option<&str>, message: String) {
        self.saving = false;
        if let Some(id) = id {
            self.changes.refuse(id, &message);
        }
        self.toast = message;
    }

    /// Rows changed on the server since they were read: nothing was saved. `now` is what the
    /// server has for each (None when gone); the grid shows it under the changes, and the next
    /// save writes over it.
    pub fn conflicted(&mut self, catalog: &Catalog, now: Vec<(String, Option<Row>)>) {
        if let Some(table) = self.table(catalog) {
            for row in &mut self.buffer.rows {
                let id = change_set::row_id(table, row);
                if let Some((_, Some(fresh))) = now.iter().find(|(i, _)| *i == id) {
                    *row = fresh.clone();
                }
            }
        }
        for (id, row) in &now {
            self.changes.rebase(id, row.as_ref());
        }
        let gone = now.iter().filter(|(_, r)| r.is_none()).count();
        let n = now.len();
        self.toast = format!(
            "{n} {} en el servidor y se han recargado{}. :w guarda encima.",
            if n == 1 { "fila había cambiado" } else { "filas habían cambiado" },
            if gone > 0 { format!(" ({gone} ya no existen)") } else { String::new() }
        );
        self.saving = false;
        self.mode = Mode::Normal;
    }
}

/// The column to put the cursor on in a row found by a seek.
fn matched_column(matching: &Match, row: Option<&Row>, backwards: bool) -> Option<usize> {
    match matching {
        Match::Equals { columns, .. } => columns.first().copied(),
        Match::Text { .. } => {
            let cells = &row?.cells;
            let found = |v: &Option<String>| matching.found_in(v.as_deref());
            if backwards { cells.iter().rposition(found) } else { cells.iter().position(found) }
        }
    }
}

/// Editing `value`; `blank` (c) starts from an empty field instead.
pub fn edit_mode(target: Target, col: usize, value: Option<String>, blank: bool) -> Edit {
    let text = if blank { String::new() } else { value.clone().unwrap_or_default() };
    let multiline = text.contains('\n') || text.chars().count() > 120;
    Edit { target, col, initial: value, text, multiline }
}

/// Index into `SHEET_SECTIONS` for a column of the row sheet.
pub fn sheet_section(table: &Table, col: usize) -> usize {
    let Some(c) = table.columns.get(col) else { return 2 };
    if table.key.contains(&col) {
        0
    } else if table.foreign_keys.iter().any(|fk| fk.columns.contains(&col)) {
        1
    } else if c.ty.starts_with("timestamp") && matches!(c.name.as_str(), "created_at" | "updated_at" | "deleted_at") {
        3
    } else {
        2
    }
}

/// Attribute order in the row sheet: key, relations, attributes, timestamps.
pub fn sheet_order(table: &Table) -> Vec<usize> {
    let mut order: Vec<usize> = (0..table.columns.len()).collect();
    order.sort_by_key(|&i| (sheet_section(table, i), i));
    order
}
