//! The data grid. Only the visible rows and columns are built (plus one clipped column so it
//! reaches the right edge); column 0 stays pinned. New rows sit pinned under the header; pending
//! changes show over the values read, with a mark on the left: `+` new, `~` changed, `-` to
//! delete, `!` refused or invalid. Next to it goes the row's number, when known.
//!
//! The mouse: a press on a cell moves there, a double press edits it, and a column header's
//! right edge drags to resize the column.
//!
//! Each row is memoised on what it shows, so moving the cursor rebuilds two rows and scrolling
//! builds only the rows that come into view.

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use rune::{Align, Color, Cursor, Drag, El, Phase, col, el, memo, row, text};

use super::layout::{MARK, number_width};
use super::present::{display, short_type, value_color};
use super::theme::{M, Style, Theme, mono, ui};
use crate::app::App;
use crate::db::catalog::{Catalog, Oid, Table, ValueKind};
use crate::keys::vim::Pointer;
use crate::domain::change_set::{self, Pending, RowChange};
use crate::state::workspace::{Mode, Viewport, Workspace};

pub fn view(t: &Theme, m: M, style: Style, catalog: &Catalog, ws: &Workspace, vp: &Viewport) -> El {
    let frame = col().key("grid").grow(1.0).min_w(0.0).h_full().fill(t.bg).clip_rounded(0.0);
    let Some(table) = ws.table(catalog) else { return frame };
    let widths = &vp.widths;
    let left = ws.left.max(1);
    let count = (vp.cols_from(left) + 1).min(table.columns.len().saturating_sub(left));
    let mut visible: Vec<usize> = Vec::with_capacity(count + 1);
    if !table.columns.is_empty() {
        visible.push(0);
        visible.extend(left..left + count);
    }
    let selection = match ws.mode {
        Mode::Visual { anchor } => Some((anchor.min(ws.row), anchor.max(ws.row))),
        _ => None,
    };
    let selected = |r: isize| selection.is_some_and(|(a, b)| r >= a && r <= b);
    let fresh = ws.new_rows();
    let pinned = fresh.len() as isize;
    let rows = ws.buffer.rows.iter().enumerate().skip(ws.top).take(vp.rows);
    let ctx = RowCtx { t, m, style, table, widths, visible: &visible, number_w: number_width(ws), base: ws.buffer.base };

    frame
        .child(head(&ctx, catalog, ws.col))
        .child(el().w_full().h(m.hair).fill(t.line))
        .children(fresh.iter().enumerate().map(|(i, (id, pending))| {
            let r = i as isize - pinned;
            let cursor = (r == ws.row).then_some(ws.col);
            grid_row(&ctx, &format!("n{id}"), r, None, Some(pending), cursor, selected(r))
        }))
        .children(rows.map(|(i, read)| {
            let r = i as isize;
            let pending = if ws.changes.is_empty() { None } else { ws.changes.get(&change_set::row_id(table, read)) };
            let cursor = (r == ws.row).then_some(ws.col);
            grid_row(&ctx, &format!("r{i}"), r, Some(read), pending, cursor, selected(r))
        }))
        .children(ws.buffer.rows.is_empty().then(|| placeholder(t, m, ws)))
}

fn head(ctx: &RowCtx, catalog: &Catalog, current: usize) -> El {
    let RowCtx { t, m, table, widths, visible, number_w, .. } = *ctx;
    row().w_full().h(m.rows(2.0)).fill(t.panel)
        .child(el().w(m.cols(MARK + number_w)))
        .children(visible.iter().map(|&ci| {
            let column = &table.columns[ci];
            let active = ci == current;
            let key = table.key.contains(&ci);
            let below = match &column.references {
                Some((target, _)) => format!("→ {}", catalog.table(*target).map_or("?", |t| t.name.as_str())),
                None => short_type(&column.ty),
            };
            let label = col().grow(1.0).min_w(0.0).h_full().pl(m.cols(1.0)).justify_center()
                .child(row().gap(m.cols(1.0)).min_w(0.0)
                    .child(text(&column.name).font(ui(t, 12.0, if active { 700.0 } else { 600.0 })).color(if active { t.accent } else { t.text }).min_w(0.0).truncate())
                    .children(key.then(|| text("⚷").font(mono(11.0, 700.0)).color(t.warn)))
                    .children(column.references.is_some().then(|| text("↗").font(mono(11.0, 700.0)).color(t.fk))))
                .child(text(format!("{below}{}", if column.nullable { "" } else { " !" })).font(mono(10.5, 400.0)).color(if column.references.is_some() { t.fk } else { t.faint }).truncate());
            row().w(m.cols(widths[ci])).h_full().fill(if active { t.cursor_row } else { Color::TRANSPARENT })
                .child(label)
                .child(grip(t, m, table.oid, ci, widths[ci]))
        }))
}

/// The right edge of a column's header: dragging it sets the column's width, a double press
/// gives back the width from its type.
fn grip(t: &Theme, m: M, table: Oid, ci: usize, width: f32) -> El {
    let cw = m.cw;
    row().w(m.cols(1.0)).h_full().justify_end().cursor(Cursor::ResizeColumn)
        .child(el().w(1.0).h_full().fill(t.line))
        .on_drag(move |app: &mut App, d: &mut Drag, _| match d.phase {
            Phase::Down => d.data = width,
            Phase::Up if d.cancelled() => app.resize(table, ci, Some(d.data)),
            _ => app.resize(table, ci, Some(d.data + d.dx / cw)),
        })
        .on_double_press(move |app: &mut App| app.resize(table, ci, None))
}

struct RowCtx<'a> {
    t: &'a Theme,
    m: M,
    style: Style,
    table: &'a Table,
    widths: &'a [f32],
    visible: &'a [usize],
    number_w: f32,
    /// Position of the first loaded row in the view, when known.
    base: Option<usize>,
}

/// The gutter mark and its colour for a row with a pending change.
fn mark(t: &Theme, pending: Option<&Pending>) -> (&'static str, Color) {
    let Some(p) = pending else { return (" ", t.faint) };
    if p.refused.is_some() || !p.invalid.is_empty() || p.conflict {
        return ("!", t.danger);
    }
    match p.change {
        RowChange::Insert { .. } => ("+", t.add),
        RowChange::Delete { .. } => ("-", t.danger),
        RowChange::Update { .. } => ("~", t.warn),
    }
}

/// One row: what was read (`read`, None for a new row) with the pending change over it.
/// `r` is its row number for the cursor (negative for new rows). A press on a cell moves the
/// cursor there; a double press edits it.
fn grid_row(ctx: &RowCtx, id: &str, r: isize, read: Option<&crate::db::rows::Row>, pending: Option<&Pending>, cursor: Option<usize>, selected: bool) -> El {
    let number = ctx.base.zip(usize::try_from(r).ok()).map(|(base, r)| base + r + 1);
    let mut h = std::collections::hash_map::DefaultHasher::new();
    read.map(|r| Arc::as_ptr(r) as usize).hash(&mut h);
    pending.map(|p| format!("{p:?}")).hash(&mut h);
    (number, ctx.number_w.to_bits()).hash(&mut h);
    (r, cursor, selected, ctx.visible, ctx.style as u8, ctx.m.cw.to_bits(), ctx.table.oid).hash(&mut h);
    ctx.widths.iter().for_each(|w| w.to_bits().hash(&mut h));
    memo(id, h.finish(), || {
        let RowCtx { t, m, table, widths, visible, number_w, .. } = *ctx;
        let (g, gc) = mark(t, pending);
        let deleted = pending.is_some_and(|p| p.change.is_delete());
        let bg = if selected { t.selection } else if pending.is_some_and(|p| p.conflict) { t.warn_soft } else if cursor.is_some() { t.cursor_row } else { Color::TRANSPARENT };
        row().w_full().h(m.rows(1.0)).center_y().fill(bg)
            .child(text(g).font(mono(12.5, 800.0)).color(gc).w(m.cols(MARK)).align(Align::Center))
            .child(text(number.map(|n| n.to_string()).unwrap_or_default()).font(mono(11.5, 400.0)).color(if cursor.is_some() { t.text } else { t.faint }).w(m.cols(number_w)).pr(m.cols(1.0)).align(Align::End))
            .children(visible.iter().map(|&ci| {
                let changed = pending.and_then(|p| p.change.cell(ci));
                // The outer None is a new row's DEFAULT.
                let value: Option<Option<&str>> = match (changed, read) {
                    (Some(v), _) => Some(v),
                    (None, Some(r)) => Some(r.cells.get(ci).and_then(|v| v.as_deref())),
                    (None, None) => None,
                };
                let on = cursor == Some(ci);
                let invalid = pending.is_some_and(|p| p.invalid.contains_key(&ci));
                let color = if on { t.on_accent }
                    else if invalid { t.danger }
                    else if deleted || value.is_none() { t.faint }
                    else if changed.is_some() { t.warn }
                    else { value_color(t, table, ci, value.flatten()) };
                let numeric = table.columns[ci].kind == ValueKind::Number && matches!(value, Some(Some(_)));
                let cell_bg = if on { if invalid { t.danger } else { t.accent } } else if invalid { t.danger.alpha(0.14) } else if changed.is_some() { t.warn_soft } else { Color::TRANSPARENT };
                let shown = display(value);
                let len = shown.len();
                let mut label = text(shown).font(mono(12.5, if on { 650.0 } else { 400.0 })).color(color).min_w(0.0).truncate();
                if deleted {
                    label = label.strike(0, len, None);
                }
                if numeric {
                    label = label.w_full().align(Align::End);
                }
                row().w(m.cols(widths[ci])).h(m.rows(1.0)).px(m.cols(1.0)).center_y().fill(cell_bg).radius(3.0).child(label)
                    .on_background_press_tx(move |app: &mut App, tx| app.pointer(Pointer::Cell { row: r, col: ci, edit: false }, tx))
                    .on_double_press_tx(move |app: &mut App, tx| app.pointer(Pointer::Cell { row: r, col: ci, edit: true }, tx))
            }))
    })
}

fn placeholder(t: &Theme, m: M, ws: &Workspace) -> El {
    let b = &ws.buffer;
    let (message, color) = match (&b.error, &b.pending) {
        (Some(e), _) => (e.clone(), t.danger),
        (None, Some(_)) => ("Cargando…".to_owned(), t.faint),
        (None, None) if b.at_end => ("La tabla está vacía".to_owned(), t.faint),
        _ => (String::new(), t.faint),
    };
    row().w_full().px(m.cols(2.0)).pt(m.rows(0.5)).child(text(message).font(ui(t, 13.0, 400.0)).color(color).w_full().wrap())
}
