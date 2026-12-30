//! Vim-style keys for the workspace. `reduce` and `submit` change the workspace and return the
//! commands to run (load a page, cancel, check a value, save, copy, quit). Keys are named as
//! `keys::name` names them: "j", "G", "ctrl-d", "space", "escape", "enter", "tab".

use crate::db::catalog::{Catalog, Incoming, Oid, Table};
use crate::db::rows::{MAX_CELL, Match, PageRequest, Paging, View, ident, literal, paging_of};
use crate::state::row_buffer::RowBuffer;
use crate::state::table_finder;
use crate::state::workspace::{Command, Edit, Focus, Mode, Prefix, Viewport, Workspace, edit_mode, sheet_order};

pub struct Context<'a> {
    pub catalog: &'a Catalog,
    pub viewport: Viewport,
    /// Name of the database, which `:unlock` asks to type.
    pub database: &'a str,
}

/// Commands to run, collected as a step goes.
type Out = Vec<Command>;

/// Any change may leave the cursor near the edge of what is loaded, or open a table with
/// nothing loaded yet.
fn finish(ctx: &Context, ws: &mut Workspace, mut out: Out) -> Out {
    out.extend(ws.prefetch(ctx.catalog));
    out
}

pub fn reduce(ctx: &Context, ws: &mut Workspace, key: &str) -> Out {
    let mut out = Vec::new();
    step(ctx, ws, key, &mut out);
    finish(ctx, ws, out)
}

/// Enter in a text field: the `:` and `/` lines, the table finder, the cell editor, `:unlock`.
pub fn submit(ctx: &Context, ws: &mut Workspace, text: &str) -> Out {
    let mode = std::mem::replace(&mut ws.mode, Mode::Normal);
    let mut out = Vec::new();
    match mode {
        Mode::Command => command(ctx, ws, text, &mut out),
        Mode::Search if !text.is_empty() => {
            ws.search = Some(text.to_owned());
            find_next(ctx, ws, false, &mut out);
        }
        Mode::Search => {}
        Mode::Finder { selected, .. } => pick_table(ctx, ws, text, selected),
        Mode::Edit(edit) => commit_edit(ctx, ws, &edit, text, &mut out),
        Mode::Unlock if text.trim() != ctx.database => ws.toast = "No coincide con el nombre de la base: sigue bloqueada".into(),
        Mode::Unlock => {
            ws.locked = false;
            ws.toast = "Editable hasta cerrar la sesión".into();
        }
        other => {
            ws.mode = other;
            return out;
        }
    }
    finish(ctx, ws, out)
}

/// The finder's field changed: the selection starts over at the best match.
pub fn typed(ws: &mut Workspace, text: &str) {
    if let Mode::Finder { selected, query } = &mut ws.mode
        && query != text
    {
        *query = text.to_owned();
        *selected = 0;
    }
}

/// What the mouse did, in the workspace's terms. The mouse only helps: each one does what a
/// key does.
#[derive(Clone, Copy, Debug)]
pub enum Pointer {
    /// A press on a grid cell; `edit` on the second press of a double click.
    Cell { row: isize, col: usize, edit: bool },
    /// A press on a table in the list.
    Table(Oid),
    /// The wheel, in rows and columns (positive: down and right).
    Scroll { rows: isize, cols: isize },
    /// A press on an item of a list in a modal: the finder's tables, `gr`'s references.
    Pick(usize),
    /// A press on an attribute of the row sheet.
    Field(usize),
    /// A press outside a modal, on the dim around it: esc.
    Dismiss,
}

pub fn pointer(ctx: &Context, ws: &mut Workspace, p: Pointer) -> Out {
    let mut out = Vec::new();
    let on_grid = matches!(ws.mode, Mode::Normal | Mode::Visual { .. }) && !ws.sheet;
    match p {
        Pointer::Dismiss => step(ctx, ws, "escape", &mut out),
        Pointer::Cell { row, col, edit } if on_grid => {
            (ws.row, ws.col, ws.focus, ws.prefix) = (row, col, Focus::Grid, Prefix::None);
            ws.toast.clear();
            ws.settle(ctx.catalog, &ctx.viewport);
            if edit && ws.mode == Mode::Normal {
                begin_edit(ctx, ws, false, &mut out);
            }
        }
        Pointer::Table(oid) if on_grid => {
            (ws.focus, ws.prefix) = (Focus::Tables, Prefix::None);
            if ws.table != Some(oid) {
                ws.open(oid);
            }
        }
        // On the grid the wheel scrolls and the cursor goes along, as ^e ^y with it on screen.
        Pointer::Scroll { rows, cols } if on_grid => {
            if ws.row >= 0 {
                ws.top = ws.top.saturating_add_signed(rows);
                ws.row = (ws.row + rows).max(0);
            }
            ws.col = ws.col.saturating_add_signed(cols);
            ws.prefix = Prefix::None;
            ws.settle(ctx.catalog, &ctx.viewport);
        }
        // Over a modal it moves as ↑ ↓ do there.
        Pointer::Scroll { rows, .. } => {
            let key = if rows > 0 { "down" } else { "up" };
            for _ in 0..rows.unsigned_abs() {
                step(ctx, ws, key, &mut out);
            }
        }
        Pointer::Pick(i) => match &mut ws.mode {
            // The app submits the finder's field after this.
            Mode::Finder { selected, .. } => *selected = i,
            Mode::References { selected } => {
                *selected = i;
                step(ctx, ws, "enter", &mut out);
            }
            _ => {}
        },
        Pointer::Field(col) if ws.sheet => ws.col = col,
        _ => {}
    }
    finish(ctx, ws, out)
}

pub fn unsaved(ws: &Workspace) -> String {
    let n = ws.changes.len();
    format!("{n} {} sin guardar: :w guarda, :q! sale sin guardar", if n == 1 { "cambio" } else { "cambios" })
}

/// `:` commands. `ws` is already back in normal mode.
fn command(ctx: &Context, ws: &mut Workspace, input: &str, out: &mut Out) {
    let input = input.trim();
    let (name, arg) = input.split_once(char::is_whitespace).map_or((input, ""), |(n, a)| (n, a.trim()));
    match name {
        "" => {}
        "q" | "quit" if !ws.changes.is_empty() => ws.toast = unsaved(ws),
        "q" | "quit" | "q!" => out.push(Command::Quit),
        "connections" if !ws.changes.is_empty() => ws.toast = "Hay cambios sin guardar: :w guarda, :e! los descarta".into(),
        "connections" => out.push(Command::Connections),
        "w" if ws.saving => ws.toast = "Guardando…".into(),
        "w" if ws.changes.is_empty() => ws.toast = "No hay cambios".into(),
        "w" => {
            ws.mode = Mode::Review { scroll: 0 };
            ws.toast.clear();
        }
        "e!" => {
            let toast = if ws.changes.is_empty() { "" } else { "Cambios descartados" };
            ws.changes = Default::default();
            ws.history.clear();
            out.extend(ws.restart(PageRequest::First));
            ws.toast = toast.into();
        }
        "unlock" if ws.locked => ws.mode = Mode::Unlock,
        "unlock" => ws.toast = "La conexión ya es editable".into(),
        "where" => re_view(ws, View { filter: (!arg.is_empty()).then(|| arg.to_owned()), ..ws.view.clone() }, out),
        "sort" => sort_by(ctx, ws, arg, out),
        "e" => out.extend(ws.restart(PageRequest::First)),
        "theme" => out.push(Command::Theme(arg.to_owned())),
        _ => ws.toast = format!("Comando desconocido: {name}"),
    }
}

fn re_view(ws: &mut Workspace, view: View, out: &mut Out) {
    if ws.table.is_some() {
        ws.view = view;
        out.extend(ws.restart(PageRequest::First));
    }
}

/// `:sort col [asc|desc]`; `:sort` alone goes back to key order.
fn sort_by(ctx: &Context, ws: &mut Workspace, arg: &str, out: &mut Out) {
    let Some(table) = ws.table(ctx.catalog) else { return };
    if arg.is_empty() {
        return re_view(ws, View { sort: None, ..ws.view.clone() }, out);
    }
    let words: Vec<&str> = arg.split_whitespace().collect();
    let last = words.last().map(|w| w.to_lowercase());
    let direction = (words.len() > 1 && matches!(last.as_deref(), Some("asc" | "desc"))).then(|| last.clone().unwrap_or_default());
    let name = if direction.is_some() { words[..words.len() - 1].join(" ") } else { arg.to_owned() };
    let column = table.column_index(&name).or_else(|| table.columns.iter().position(|c| c.name.to_lowercase() == name.to_lowercase()));
    let Some(column) = column else {
        ws.toast = format!("No hay ninguna columna «{name}» en {}", table.name);
        return;
    };
    ws.col = column;
    let sort = Some(crate::db::rows::Sort { column, desc: direction.as_deref() == Some("desc") });
    re_view(ws, View { sort, ..ws.view.clone() }, out);
}

/// Keys that move the cursor while V selects rows.
const VISUAL_MOVES: [&str; 10] = ["j", "k", "down", "up", "G", "g", "ctrl-d", "ctrl-u", "ctrl-f", "ctrl-b"];

fn step(ctx: &Context, ws: &mut Workspace, key: &str, out: &mut Out) {
    let catalog = ctx.catalog;
    if key == "ctrl-c" {
        if ws.changes.is_empty() { out.push(Command::Quit) } else { ws.toast = unsaved(ws) }
        return;
    }
    match &ws.mode {
        Mode::Help { scroll } => {
            let scroll = *scroll;
            match key {
                "escape" | "q" | "?" => ws.mode = Mode::Normal,
                "j" | "down" => ws.mode = Mode::Help { scroll: scroll + 1 },
                "k" | "up" => ws.mode = Mode::Help { scroll: scroll.saturating_sub(1) },
                _ => {}
            }
            return;
        }
        Mode::Command | Mode::Search | Mode::Unlock => {
            if key == "escape" {
                ws.mode = Mode::Normal;
            }
            return;
        }
        Mode::Finder { .. } => return finder_key(ctx, ws, key),
        Mode::References { selected } => {
            let selected = *selected;
            return references_key(ctx, ws, selected, key, out);
        }
        // Typing stays in the field; the app commits esc with the field's text (`escape_edit`).
        Mode::Edit(_) => return,
        Mode::Review { scroll } => {
            let scroll = *scroll;
            return review_key(ws, scroll, key, out);
        }
        Mode::Visual { anchor } => {
            let anchor = *anchor;
            if key == "d" {
                return delete_rows(ctx, ws, anchor);
            }
            if key == "escape" || key == "V" {
                ws.mode = Mode::Normal;
                return;
            }
            // After g only gg moves; the rest leave the rows being selected.
            if ws.prefix == Prefix::G && key != "g" {
                ws.prefix = Prefix::None;
                return;
            }
            if !VISUAL_MOVES.contains(&key) {
                return;
            }
        }
        Mode::Normal => {}
    }

    let fit = |ws: &mut Workspace| ws.settle(catalog, &ctx.viewport);
    let move_by = |ws: &mut Workspace, d_row: isize, d_col: isize| {
        // Leaving the pinned new rows lands on the first row on screen, wherever it is scrolled.
        ws.row = if ws.row < 0 && ws.row + d_row >= 0 { ws.top as isize + ws.row + d_row } else { ws.row + d_row };
        ws.col = (ws.col as isize + d_col).max(0) as usize;
        ws.prefix = Prefix::None;
        ws.toast.clear();
        ws.settle(catalog, &ctx.viewport);
    };

    let prefix = std::mem::take(&mut ws.prefix);
    match prefix {
        Prefix::G => {
            match key {
                "g" => to_start(ctx, ws, out),
                "t" => step_table(ctx, ws, 1),
                "T" => step_table(ctx, ws, -1),
                "d" => follow(ctx, ws, out),
                "r" => references(ctx, ws),
                _ => {}
            }
            return;
        }
        Prefix::D => {
            if key == "d" {
                toggle_delete(ctx, ws);
            }
            return;
        }
        Prefix::Space => {
            match key {
                "space" => ws.mode = Mode::Finder { selected: 0, query: String::new() },
                "n" => set_null(ctx, ws),
                "d" => set_default(ctx, ws),
                "e" => {
                    ws.sidebar = !ws.sidebar;
                    ws.focus = Focus::Grid;
                    fit(ws);
                }
                "?" => ws.mode = Mode::Help { scroll: 0 },
                _ => {}
            }
            return;
        }
        Prefix::None => {}
    }

    // Row sheet: j/k walk the attributes, h/l the rows. Other keys work as on the grid.
    if ws.sheet {
        match key {
            "escape" | "q" | "K" => {
                ws.sheet = false;
                ws.toast.clear();
                return fit(ws);
            }
            "j" | "down" => return move_sheet(ctx, ws, 1),
            "k" | "up" => return move_sheet(ctx, ws, -1),
            "h" | "left" => return move_by(ws, -1, 0),
            "l" | "right" => return move_by(ws, 1, 0),
            "tab" => return,
            _ => {}
        }
    }
    if key == "K" {
        if !ws.buffer.rows.is_empty() {
            ws.sheet = true;
            ws.focus = Focus::Grid;
            ws.toast.clear();
        }
        return;
    }

    // Tab moves between the table list and the grid; it also brings back a hidden list.
    if key == "tab" {
        if ws.sidebar {
            ws.focus = if ws.focus == Focus::Grid { Focus::Tables } else { Focus::Grid };
        } else {
            ws.sidebar = true;
            ws.focus = Focus::Tables;
        }
        return;
    }
    if ws.focus == Focus::Tables && ws.sidebar {
        match key {
            "j" | "down" => return step_table(ctx, ws, 1),
            "k" | "up" => return step_table(ctx, ws, -1),
            "enter" | "l" | "right" => {
                ws.focus = Focus::Grid;
                return;
            }
            _ => {}
        }
    }

    let rows = ctx.viewport.rows as isize;
    let half = (rows / 2).max(1);
    match key {
        "j" | "down" => move_by(ws, 1, 0),
        "k" | "up" => move_by(ws, -1, 0),
        "h" | "left" => move_by(ws, 0, -1),
        "l" | "right" => move_by(ws, 0, 1),
        "w" => move_by(ws, 0, 5),
        "b" => move_by(ws, 0, -5),
        "0" => {
            ws.col = 0;
            fit(ws);
        }
        "$" => {
            ws.col = ws.table(catalog).map_or(1, |t| t.columns.len()).saturating_sub(1);
            fit(ws);
        }
        "G" => to_end(ctx, ws, out),
        "ctrl-d" => {
            ws.top += half as usize;
            ws.row += half;
            fit(ws);
        }
        "ctrl-u" => {
            ws.top = ws.top.saturating_sub(half as usize);
            ws.row -= half;
            fit(ws);
        }
        "ctrl-f" => move_by(ws, rows, 0),
        "ctrl-b" => move_by(ws, -rows, 0),
        // No `fit`: the place was settled when it was left.
        "ctrl-o" => out.extend(ws.travel(true)),
        "ctrl-i" => out.extend(ws.travel(false)),
        "i" | "enter" => begin_edit(ctx, ws, false, out),
        "c" => begin_edit(ctx, ws, true, out),
        "o" => add_row(ctx, ws),
        "d" => ws.prefix = Prefix::D,
        "V" => {
            if ws.row >= 0 && !ws.buffer.rows.is_empty() {
                ws.mode = Mode::Visual { anchor: ws.row };
                ws.focus = Focus::Grid;
            }
        }
        "u" => match ws.history.pop() {
            Some(previous) => {
                ws.changes = previous;
                ws.toast = "Deshecho".into();
                fit(ws);
            }
            None => ws.toast = "Nada que deshacer".into(),
        },
        "g" => ws.prefix = Prefix::G,
        "space" => ws.prefix = Prefix::Space,
        ":" => ws.mode = Mode::Command,
        "/" => {
            ws.mode = Mode::Search;
            ws.focus = Focus::Grid;
        }
        "R" => out.extend(ws.reload(catalog)),
        "n" => find_next(ctx, ws, false, out),
        "N" => find_next(ctx, ws, true, out),
        "?" => ws.mode = Mode::Help { scroll: 0 },
        "y" => copy_cell(ctx, ws, out),
        "escape" => cancel(ws, out),
        _ => {}
    }
}

/// y: copies the cell as shown, pending change included. A value the grid shows cut is read
/// whole first; without a key its row can't be found again.
fn copy_cell(ctx: &Context, ws: &mut Workspace, out: &mut Out) {
    let (Some(table), Some(target)) = (ws.table(ctx.catalog), ws.target_at(ctx.catalog, ws.row)) else { return };
    let typed = ws.changes.get(&target.id).is_some_and(|p| p.change.cell(ws.col).is_some());
    match ws.cell_value(&target, ws.col) {
        None => ws.toast = "DEFAULT no se copia".into(),
        Some(None) => ws.toast = "NULL no se copia".into(),
        Some(Some(value)) if !typed && value.chars().count() > MAX_CELL => {
            if table.key.is_empty() {
                ws.toast = format!("Copiado solo el principio ({MAX_CELL} caracteres): sin clave no se puede leer entero");
                out.push(Command::Copy(value.chars().take(MAX_CELL).collect()));
            } else {
                ws.toast = "Leyendo el valor completo…".into();
                out.push(Command::CopyValue { target, col: ws.col });
            }
        }
        Some(Some(value)) => {
            ws.toast = "Copiado".into();
            out.push(Command::Copy(value));
        }
    }
}

/// V selects rows in memory: whether a jump that would replace them has to wait.
fn held_by_visual(ws: &mut Workspace) -> bool {
    let held = matches!(ws.mode, Mode::Visual { .. });
    if held {
        ws.toast = "La selección no llega hasta ahí: esas filas no están en memoria".into();
    }
    held
}

/// esc while reading: stops the read. A cancelled page stays failed until the view changes.
fn cancel(ws: &mut Workspace, out: &mut Out) {
    let Some(pending) = &ws.buffer.pending else {
        ws.toast.clear();
        return;
    };
    if matches!(pending.request, PageRequest::Seek { .. }) {
        ws.buffer.pending = None;
        ws.toast = "Búsqueda cancelada".into();
    } else if pending.reload.is_some() {
        ws.buffer.pending = None;
        ws.toast = "Actualización cancelada".into();
    } else {
        ws.buffer.failed("Lectura cancelada");
        ws.toast.clear();
    }
    out.push(Command::Cancel);
}

/// gg: the first row, reloading from the start if it is not in memory.
fn to_start(ctx: &Context, ws: &mut Workspace, out: &mut Out) {
    let from = ws.here();
    if ws.buffer.at_start || ws.table.is_none() {
        ws.row = 0;
        ws.settle(ctx.catalog, &ctx.viewport);
    } else if held_by_visual(ws) {
        return;
    } else {
        out.extend(ws.restart(PageRequest::First));
    }
    ws.mark_jump(from);
}

/// G: the last row, reading the end of the table if it is not in memory.
fn to_end(ctx: &Context, ws: &mut Workspace, out: &mut Out) {
    let from = ws.here();
    let Some(table) = ws.table(ctx.catalog) else { return };
    if ws.buffer.at_end {
        ws.row = ws.buffer.rows.len() as isize - 1;
        ws.settle(ctx.catalog, &ctx.viewport);
    } else if paging_of(table) == Paging::Offset {
        ws.toast = "Sin clave ni orden: no se puede saltar al final".into();
        return;
    } else if held_by_visual(ws) {
        return;
    } else if let Some((pending, command)) = ws.load(PageRequest::Last) {
        ws.buffer = RowBuffer::reset(pending);
        ws.row = 0;
        ws.toast.clear();
        out.push(command);
    }
    ws.mark_jump(from);
}

/// n / N: the next match after the cursor (before it, with N): in the rows in memory first,
/// then on the server.
fn find_next(ctx: &Context, ws: &mut Workspace, backwards: bool, out: &mut Out) {
    let (Some(search), Some(table)) = (ws.search.clone(), ws.table(ctx.catalog)) else { return };
    let matching = Match::text(&search);
    let width = table.columns.len() as isize;
    let rows = ws.buffer.rows.len() as isize;
    let dir = if backwards { -1 } else { 1 };
    // Cell by cell, row after row, starting next to the cursor.
    let found = 'search: {
        let (mut r, mut c) = (ws.row, ws.col as isize + dir);
        while r >= 0 && r < rows {
            let cells = &ws.buffer.rows[r as usize].cells;
            while c >= 0 && c < width {
                if matching.found_in(cells.get(c as usize).and_then(Option::as_deref)) {
                    break 'search Some((r, c as usize));
                }
                c += dir;
            }
            r += dir;
            c = if backwards { width - 1 } else { 0 };
        }
        None
    };
    if let Some((r, c)) = found {
        let from = ws.here();
        (ws.row, ws.col) = (r, c);
        ws.toast.clear();
        ws.settle(ctx.catalog, &ctx.viewport);
        return ws.mark_jump(from);
    }
    let b = &ws.buffer;
    if if backwards { b.at_start } else { b.at_end } {
        ws.toast = format!("Sin más coincidencias de «{search}»");
        return;
    }
    if paging_of(table) == Paging::Offset {
        ws.toast = "Sin clave: solo se busca en las filas cargadas".into();
        return;
    }
    let edge = if backwards { b.rows.first() } else { b.rows.last() };
    let request = PageRequest::Seek { matching, from: edge.map(|r| r.key.clone()), backwards };
    let from = ws.here();
    if let Some((pending, command)) = ws.load(request) {
        ws.buffer.pending = Some(pending);
        ws.buffer.error = None;
        ws.toast.clear();
        out.push(command);
    }
    ws.mark_jump(from);
}

/// gd: opens the row this foreign key points at, in the whole referenced table.
fn follow(ctx: &Context, ws: &mut Workspace, out: &mut Out) {
    let (Some(table), Some(row)) = (ws.table(ctx.catalog), ws.row_at(ws.row).cloned()) else { return };
    let Some(fk) = table.foreign_keys.iter().find(|f| f.columns.contains(&ws.col)) else {
        ws.toast = "Esta columna no es una clave foránea".into();
        return;
    };
    let target = ctx.catalog.table(fk.table);
    let columns: Option<Vec<usize>> = target.and_then(|t| fk.target_columns.iter().map(|n| t.column_index(n)).collect());
    let (Some(target), Some(columns)) = (target, columns) else {
        ws.toast = "La tabla referenciada no está en el catálogo".into();
        return;
    };
    let values: Option<Vec<String>> = fk.columns.iter().map(|&i| row.cells.get(i).cloned().flatten()).collect();
    let Some(values) = values else {
        ws.toast = "NULL: no apunta a ninguna fila".into();
        return;
    };
    let from = ws.here();
    let col = columns.first().copied().unwrap_or(0);
    ws.open(target.oid);
    if let Some((pending, command)) = ws.load(PageRequest::Seek { matching: Match::Equals { columns, values }, from: None, backwards: false }) {
        ws.buffer = RowBuffer::reset(pending);
        out.push(command);
    }
    ws.col = col;
    ws.focus = Focus::Grid;
    ws.mark_jump(from);
}

/// gr: the rows elsewhere that point at this one. With several foreign keys, asks which.
fn references(ctx: &Context, ws: &mut Workspace) {
    let Some(oid) = ws.table.filter(|_| ws.row_at(ws.row).is_some()) else { return };
    let incoming = ctx.catalog.incoming(oid);
    match incoming {
        [] => ws.toast = "Ninguna tabla apunta a esta".into(),
        [only] => follow_incoming(ctx, ws, only),
        _ => ws.mode = Mode::References { selected: 0 },
    }
}

/// Opens the table behind `incoming`, filtered to the rows pointing at the cursor row.
fn follow_incoming(ctx: &Context, ws: &mut Workspace, incoming: &Incoming) {
    let (Some(table), Some(source), Some(row)) = (ws.table(ctx.catalog), ctx.catalog.table(incoming.table), ws.row_at(ws.row).cloned()) else { return };
    let fk = &incoming.foreign_key;
    let values: Option<Vec<String>> = fk.target_columns.iter().map(|n| table.column_index(n).and_then(|i| row.cells.get(i).cloned().flatten())).collect();
    let Some(values) = values else {
        ws.toast = "NULL: ninguna fila puede apuntar aquí".into();
        return;
    };
    let names: Vec<String> = fk.columns.iter().filter_map(|&i| source.columns.get(i)).map(|c| ident(&c.name)).collect();
    // A plain `:where`, so it shows in the status line and can be edited.
    let filter = if names.len() == 1 {
        format!("{} = {}", names[0], literal(&values[0]))
    } else {
        format!("({}) = ({})", names.join(", "), values.iter().map(|v| literal(v)).collect::<Vec<_>>().join(", "))
    };
    let from = ws.here();
    ws.open(source.oid);
    ws.view = View { filter: Some(filter), sort: None };
    ws.col = fk.columns.first().copied().unwrap_or(0);
    ws.focus = Focus::Grid;
    ws.mode = Mode::Normal;
    ws.mark_jump(from);
}

fn references_key(ctx: &Context, ws: &mut Workspace, selected: usize, key: &str, _: &mut Out) {
    let incoming = ws.table.map_or(&[][..], |t| ctx.catalog.incoming(t));
    match key {
        "j" | "down" => ws.mode = Mode::References { selected: (selected + 1).min(incoming.len().saturating_sub(1)) },
        "k" | "up" => ws.mode = Mode::References { selected: selected.saturating_sub(1) },
        "enter" => {
            ws.mode = Mode::Normal;
            if let Some(chosen) = incoming.get(selected) {
                follow_incoming(ctx, ws, chosen);
            }
        }
        "escape" | "q" => ws.mode = Mode::Normal,
        _ => {}
    }
}

/// Keys that reach the finder past its text field: moving through the matches and closing it.
fn finder_key(ctx: &Context, ws: &mut Workspace, key: &str) {
    let Mode::Finder { selected, query } = &mut ws.mode else { return };
    match key {
        "escape" => ws.mode = Mode::Normal,
        "down" | "ctrl-n" | "ctrl-j" => *selected = (*selected + 1).min(table_finder::find(ctx.catalog, query).len().saturating_sub(1)),
        "up" | "ctrl-p" | "ctrl-k" => *selected = selected.saturating_sub(1),
        _ => {}
    }
}

fn pick_table(ctx: &Context, ws: &mut Workspace, query: &str, selected: usize) {
    ws.focus = Focus::Grid;
    let Some(chosen) = table_finder::find(ctx.catalog, query).get(selected).map(|t| t.oid) else {
        ws.toast = format!("Ninguna tabla coincide con «{query}»");
        return;
    };
    if ws.table == Some(chosen) {
        return;
    }
    let from = ws.here();
    ws.open(chosen);
    ws.mark_jump(from);
}

fn step_table(ctx: &Context, ws: &mut Workspace, delta: isize) {
    let tables = &ctx.catalog.tables;
    if tables.is_empty() {
        return;
    }
    let at = ws.table.and_then(|t| ctx.catalog.position(t)).map_or(-1, |i| i as isize);
    let next = (at + delta).clamp(0, tables.len() as isize - 1);
    if let Some(next) = usize::try_from(next).ok().and_then(|i| tables.get(i))
        && Some(next.oid) != ws.table
    {
        ws.open(next.oid);
    }
}

fn move_sheet(ctx: &Context, ws: &mut Workspace, delta: isize) {
    let Some(table) = ws.table(ctx.catalog) else { return };
    let order = sheet_order(table);
    if order.is_empty() {
        return;
    }
    let at = order.iter().position(|&c| c == ws.col).unwrap_or(0) as isize;
    ws.col = order[(at + delta).clamp(0, order.len() as isize - 1) as usize];
}

// ── Editing ───────────────────────────────────────────────────────────────────

/// Why the cursor's table can't take changes right now, or None.
fn cannot_edit(table: Option<&Table>, ws: &Workspace) -> Option<String> {
    let Some(table) = table else { return Some("No hay ninguna tabla abierta".into()) };
    if ws.locked {
        return Some("Conexión prod bloqueada: :unlock para editar".into());
    }
    if ws.saving {
        return Some("Guardando…".into());
    }
    table.why_read_only().map(|why| format!("{} no se puede editar: {why}", table.name))
}

/// i / ⏎: edits the cell under the cursor; c types it anew. A value the grid shows cut is read
/// whole first.
fn begin_edit(ctx: &Context, ws: &mut Workspace, blank: bool, out: &mut Out) {
    let table = ws.table(ctx.catalog);
    if let Some(why) = cannot_edit(table, ws) {
        ws.toast = why;
        return;
    }
    let (Some(column), Some(target)) = (table.and_then(|t| t.columns.get(ws.col)), ws.target_at(ctx.catalog, ws.row)) else { return };
    if column.generated {
        ws.toast = format!("{} es una columna generada: la calcula PostgreSQL", column.name);
        return;
    }
    let pending = ws.changes.get(&target.id);
    if pending.is_some_and(|p| p.change.is_delete()) {
        ws.toast = "Fila marcada para borrar: dd la recupera".into();
        return;
    }
    let typed = pending.is_some_and(|p| p.change.cell(ws.col).is_some());
    let value = ws.cell_value(&target, ws.col).flatten();
    ws.sheet = false;
    ws.toast.clear();
    ws.settle(ctx.catalog, &ctx.viewport);
    if !blank && !typed && value.as_ref().is_some_and(|v| v.chars().count() > MAX_CELL) {
        ws.toast = "Leyendo el valor completo…".into();
        out.push(Command::FetchValue { target, col: ws.col });
        return;
    }
    ws.mode = Mode::Edit(edit_mode(target, ws.col, value, blank));
}

/// Esc or Enter in the cell editor: the text becomes a pending change, and the server is asked
/// whether it fits the type.
pub fn commit_edit(ctx: &Context, ws: &mut Workspace, edit: &Edit, text: &str, out: &mut Out) {
    ws.mode = Mode::Normal;
    let Some(table) = ctx.catalog.table(edit.target.table) else { return };
    // Nothing typed over a NULL (or a DEFAULT) leaves it as it was.
    if text == edit.initial.as_deref().unwrap_or("") {
        return;
    }
    ws.change(|c| c.set_cell(table, &edit.target.id, edit.target.original.as_ref(), edit.col, Some(text.to_owned())));
    if let Some(column) = table.columns.get(edit.col) {
        out.push(Command::Check { id: edit.target.id.clone(), col: edit.col, value: text.to_owned(), ty: column.ty.clone() });
    }
}

/// Esc in the cell editor: keeps what was typed (u takes it back).
pub fn escape_edit(ctx: &Context, ws: &mut Workspace, text: &str) -> Out {
    let Mode::Edit(edit) = std::mem::replace(&mut ws.mode, Mode::Normal) else { return Vec::new() };
    let mut out = Vec::new();
    commit_edit(ctx, ws, &edit, text, &mut out);
    finish(ctx, ws, out)
}

/// o: a new row, pinned above the grid, editing its first column that has no default.
fn add_row(ctx: &Context, ws: &mut Workspace) {
    let table = ws.table(ctx.catalog);
    if let Some(why) = cannot_edit(table, ws) {
        ws.toast = why;
        return;
    }
    let Some(table) = table else { return };
    ws.added += 1;
    let id = crate::domain::change_set::new_row_id(table, ws.added);
    let col = table.columns.iter().position(|c| !c.generated && !c.identity && c.default_expr.is_none()).unwrap_or(0);
    (ws.row, ws.col, ws.sheet, ws.focus) = (-1, col, false, Focus::Grid);
    ws.toast.clear();
    ws.change(|c| c.insert(table, &id));
    ws.settle(ctx.catalog, &ctx.viewport);
    let target = crate::state::workspace::Target { table: table.oid, id, original: None };
    ws.mode = Mode::Edit(edit_mode(target, col, None, false));
}

/// dd: marks the row for deletion, or takes the mark back; a new row just goes.
fn toggle_delete(ctx: &Context, ws: &mut Workspace) {
    let table = ws.table(ctx.catalog);
    if let Some(why) = cannot_edit(table, ws) {
        ws.toast = why;
        return;
    }
    let (Some(table), Some(target)) = (table, ws.target_at(ctx.catalog, ws.row)) else { return };
    ws.change(|c| c.toggle_delete(table, &target.id, target.original.as_ref()));
    ws.settle(ctx.catalog, &ctx.viewport);
}

/// V … d: marks every row in the selection for deletion.
fn delete_rows(ctx: &Context, ws: &mut Workspace, anchor: isize) {
    ws.mode = Mode::Normal;
    let table = ws.table(ctx.catalog);
    if let Some(why) = cannot_edit(table, ws) {
        ws.toast = why;
        return;
    }
    let Some(table) = table else { return };
    let targets: Vec<_> = (anchor.min(ws.row)..=anchor.max(ws.row)).filter_map(|r| ws.target_at(ctx.catalog, r)).collect();
    ws.change(|c| {
        for t in &targets {
            if !c.get(&t.id).is_some_and(|p| p.change.is_delete()) {
                c.toggle_delete(table, &t.id, t.original.as_ref());
            }
        }
    });
    ws.settle(ctx.catalog, &ctx.viewport);
}

/// ␣n: NULL in the cell. A NOT NULL column is marked right away.
fn set_null(ctx: &Context, ws: &mut Workspace) {
    let table = ws.table(ctx.catalog);
    if let Some(why) = cannot_edit(table, ws) {
        ws.toast = why;
        return;
    }
    let (Some(table), Some(target)) = (table, ws.target_at(ctx.catalog, ws.row)) else { return };
    let Some(column) = table.columns.get(ws.col) else { return };
    if column.generated {
        ws.toast = format!("{} es una columna generada: la calcula PostgreSQL", column.name);
        return;
    }
    let col = ws.col;
    ws.change(|c| {
        c.set_cell(table, &target.id, target.original.as_ref(), col, None);
        if !column.nullable {
            c.checked(&target.id, col, None, Some(format!("{} no admite NULL", column.name)));
        }
    });
}

/// ␣d: the column's DEFAULT, in a new row.
fn set_default(ctx: &Context, ws: &mut Workspace) {
    match ws.target_at(ctx.catalog, ws.row) {
        Some(target) if target.original.is_none() => {
            let col = ws.col;
            ws.change(|c| c.set_default(&target.id, col));
        }
        _ => ws.toast = "DEFAULT solo en filas nuevas".into(),
    }
}

/// The :w panel: ⏎ saves, j k scroll, esc goes back to editing.
fn review_key(ws: &mut Workspace, scroll: usize, key: &str, out: &mut Out) {
    if ws.saving {
        return;
    }
    match key {
        "escape" | "q" => ws.mode = Mode::Normal,
        "j" | "down" => ws.mode = Mode::Review { scroll: scroll + 1 },
        "k" | "up" => ws.mode = Mode::Review { scroll: scroll.saturating_sub(1) },
        "enter" if ws.changes.has_invalid() => ws.toast = "Hay valores que PostgreSQL no acepta: corrígelos antes de guardar".into(),
        "enter" => {
            ws.saving = true;
            ws.toast = "Guardando…".into();
            out.push(Command::Save);
        }
        _ => {}
    }
}
