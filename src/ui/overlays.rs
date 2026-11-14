//! What opens over the workspace: the cell editor, the table finder (␣␣), the gr picker, the
//! review of pending changes (:w, a panel on the right so the grid stays in sight) and the help.

use rune::{Color, El, col, el, row, text};

use super::layout::{GUTTER, HEAD_ROWS, SIDEBAR};
use super::present::{ChangeKind, HELP, Hint, ReviewLine, changes_text, compact, review_lines, short_type};
use super::theme::{M, Theme, backdrop, dismiss, hairline, hint_bar, modal_card, mono, scrim, section, ui};
use super::{field, line_field};
use crate::app::App;
use crate::db::catalog::Catalog;
use crate::keys::vim::Pointer;
use crate::state::table_finder;
use crate::state::workspace::{Edit, Viewport, Workspace};

/// Under the cursor cell (above it near the bottom): the column, its type and the value typed.
pub fn cell_editor(t: &Theme, m: M, app: &App, catalog: &Catalog, ws: &Workspace, edit: &Edit, vp: &Viewport) -> El {
    let Some(table) = catalog.table(edit.target.table) else { return el() };
    let column = &table.columns[edit.col];
    let widths = &vp.widths;
    let left = ws.left.max(1);
    let rule = if t.lines { 1.0 } else { m.hair };
    let grid_x = if ws.sidebar { m.cols(SIDEBAR) + rule } else { 0.0 };
    let cols_before: f32 = if edit.col == 0 { 0.0 } else { widths[0] + widths[left.min(edit.col)..edit.col].iter().sum::<f32>() };
    let x = grid_x + m.cols(GUTTER + cols_before);
    let pinned = ws.new_rows().len() as isize;
    let line = if ws.row < 0 { pinned + ws.row } else { pinned + ws.row - ws.top as isize };
    let y = m.rows(1.0 + HEAD_ROWS) + m.hair + m.rows(line as f32);
    let rows = if edit.multiline { 12.0 } else { 5.0 };
    let w = (widths[edit.col] + 6.0).clamp(52.0, 90.0);
    let size = app.grid.get();
    let x = x.min(grid_x + size[0] - m.cols(w)).max(0.0);
    let below = (line as f32) + 1.0 + rows < vp.rows as f32 + pinned as f32;
    let y = if below { y + m.rows(1.0) } else { (y - m.rows(rows)).max(0.0) };

    let mut about = short_type(&column.ty);
    if !column.nullable {
        about.push_str(" · not null");
    }
    if let Some(default) = &column.default_expr {
        about.push_str(&format!(" · default {default}"));
    }
    let placeholder = if edit.initial.is_none() { "vacío: se queda como está" } else { "vacío: cadena vacía" };
    let input = if edit.multiline {
        field(t, app, mono(13.0, 450.0)).w_full().h(m.rows(8.0)).wrap()
    } else {
        line_field(t, app)
    };
    let input = input.placeholder(placeholder, t.faint);
    let card = col().w(m.cols(w)).fill(t.raised).border(1.0, t.accent).radius(m.pick(8.0, 0.0))
        .shadow(12.0, 36.0, Color::BLACK.alpha(0.55))
        .padding(m.pick(m.cols(1.0), 1.0))
        .child(row().h(m.rows(1.0)).px(m.cols(1.0)).gap(m.cols(2.0)).center_y()
            .child(text(&column.name).font(mono(12.0, 700.0)).color(t.accent))
            .child(text(about).font(mono(11.0, 400.0)).color(t.faint).min_w(0.0).truncate()))
        .child(row().w_full().min_h(m.rows(1.0)).px(m.cols(1.0)).py(m.pick(m.rows(0.2), 0.0)).fill(t.bg).radius(m.pick(5.0, 0.0)).child(input))
        .child(row().h(m.rows(1.0)).px(m.cols(1.0)).gap(m.cols(2.0)).center_y()
            .child(text(if edit.multiline { "⏎ listo  ⇧⏎ nueva línea  esc listo" } else { "⏎ esc listo" }).font(mono(11.0, 600.0)).color(t.muted))
            .child(text("u lo deshace").font(ui(t, 11.0, 400.0)).color(t.faint)));
    el().absolute(x, y).child(card)
}

/// Rows of the finder's list.
const FINDER_ROWS: usize = 12;

/// ␣␣: the tables matching what is typed, best first; the typed letters light up in each name.
pub fn finder(t: &Theme, m: M, app: &App, catalog: &Catalog, ws: &Workspace, selected: usize) -> El {
    let query = app.field.text.as_str();
    let found = table_finder::find(catalog, query);
    // The selection counts for the query it was made in; a new query starts at the top.
    let selected = if matches!(&ws.mode, crate::state::workspace::Mode::Finder { query: q, .. } if q == query) { selected } else { 0 };
    let start = selected.saturating_sub(FINDER_ROWS / 2).min(found.len().saturating_sub(FINDER_ROWS));
    let item = |i: usize, table: &crate::db::catalog::Table| {
        let on = i == selected;
        let current = ws.table == Some(table.oid);
        let hits = table_finder::hits(query, &table.name);
        row().w_full().h(m.rows(1.0)).px(m.cols(1.0)).gap(m.cols(1.0)).center_y()
            .fill(if on { t.raised } else { Color::TRANSPARENT })
            .on_background_press_tx(move |app: &mut App, tx| app.pointer(Pointer::Pick(i), tx))
            .child(text(if on { "▌" } else { " " }).font(mono(12.0, 700.0)).color(t.accent).w(m.cols(1.0)))
            .child(row().grow(1.0).min_w(0.0).clip_rounded(0.0).children(table.name.chars().zip(hits).map(|(c, hit)| {
                text(c.to_string()).font(ui(t, 12.5, if hit { 700.0 } else { 450.0 })).color(if hit { t.accent } else if on { t.text } else { t.muted })
            })))
            .children(current.then(|| text("abierta").font(ui(t, 11.0, 500.0)).color(t.faint)))
            .children(super::present::lock_label(table).map(|l| text(l).font(ui(t, 11.0, 500.0)).color(t.warn)))
            .child(text(&table.schema).font(mono(11.5, 400.0)).color(t.faint).w(m.cols(12.0)).truncate())
            .child(text(table.estimate.map(compact).unwrap_or_else(|| "—".into())).font(mono(11.5, 400.0)).color(t.faint).w(m.cols(6.0)).align(rune::Align::End))
    };
    let count = if found.len() == table_finder::LIMIT { format!("{}+", table_finder::LIMIT) } else { found.len().to_string() };
    let card = modal_card(t, m, 76.0)
        .child(row().w_full().h(m.rows(1.0)).px(m.cols(1.0)).gap(m.cols(1.0)).center_y()
            .child(text("TABLA").font(ui(t, 11.0, 700.0)).color(t.accent))
            .child(line_field(t, app))
            .child(text(count).font(mono(11.5, 400.0)).color(t.faint)))
        .child(hairline(t, m))
        .child(col().w_full().py(m.pick(m.rows(0.25), 0.0)).children(found.iter().enumerate().skip(start).take(FINDER_ROWS).map(|(i, table)| item(i, table))))
        .children(found.is_empty().then(|| row().h(m.rows(1.0)).px(m.cols(2.0)).child(text("Ninguna tabla coincide").font(ui(t, 12.0, 400.0)).color(t.faint))))
        .child(hint_bar(t, m, &[("⏎", "abrir"), ("↑ ↓  ^n ^p", "moverse")], Some(("esc", "cerrar"))));
    backdrop(m, card, true)
}

/// gr with several foreign keys pointing here: which one to follow.
pub fn references(t: &Theme, m: M, catalog: &Catalog, ws: &Workspace, selected: usize) -> El {
    let incoming = ws.table.map_or(&[][..], |oid| catalog.incoming(oid));
    let card = modal_card(t, m, 68.0)
        .child(row().h(m.rows(1.0)).px(m.cols(1.0)).center_y().child(text("FILAS QUE APUNTAN A ESTA").font(ui(t, 11.0, 700.0)).color(t.accent)))
        .child(hairline(t, m))
        .children(incoming.iter().enumerate().map(|(i, inc)| {
            let source = catalog.table(inc.table);
            let cols = inc.foreign_key.columns.iter().map(|&c| source.and_then(|s| s.columns.get(c)).map_or("?", |c| c.name.as_str())).collect::<Vec<_>>().join(", ");
            let on = i == selected;
            row().w_full().h(m.rows(1.0)).px(m.cols(1.0)).gap(m.cols(2.0)).center_y().fill(if on { t.raised } else { Color::TRANSPARENT })
                .on_background_press_tx(move |app: &mut App, tx| app.pointer(Pointer::Pick(i), tx))
                .child(text(if on { "▌" } else { " " }).font(mono(12.0, 700.0)).color(t.accent).w(m.cols(1.0)))
                .child(text(source.map_or_else(|| "?".into(), |s| s.qualified())).font(mono(12.5, if on { 650.0 } else { 400.0 })).color(t.text).min_w(0.0).truncate())
                .child(text(cols).font(mono(11.5, 400.0)).color(t.fk))
        }))
        .child(hint_bar(t, m, &[("j k", "elegir"), ("⏎", "abrir")], Some(("esc", "cerrar"))));
    backdrop(m, card, false)
}

/// :w: every pending change, then the SQL the save runs in one transaction. A panel on the
/// right, under the header and over the status line; ⏎ saves, unless a change has a problem.
pub fn review(t: &Theme, m: M, catalog: &Catalog, ws: &Workspace, scroll: usize) -> El {
    let lines = review_lines(catalog, &ws.changes);
    let blocked = ws.changes.has_invalid();
    let tables = { let mut v: Vec<u32> = ws.changes.iter().map(|(_, p)| p.table).collect(); v.sort_unstable(); v.dedup(); v.len() };
    let start = scroll.min(lines.len().saturating_sub(1));
    let wrap_text = |s: String, c: Color, weight: f32| text(s).w_full().wrap().font(mono(12.0, weight).lh(m.pick(15.0, 0.0))).color(c);
    let line = |l: &ReviewLine| -> El {
        match l {
            ReviewLine::Table(s) => section(t, m, &s.to_uppercase()),
            ReviewLine::Change { mark, kind, label, detail } => {
                let color = match (mark, kind) {
                    (&"!", _) => t.danger,
                    (_, ChangeKind::Insert) => t.add,
                    (_, ChangeKind::Delete) => t.danger,
                    (_, ChangeKind::Update) => t.warn,
                };
                row().w_full().min_h(m.rows(1.0)).px(m.cols(1.0)).gap(m.cols(1.0)).items_start()
                    .child(text(*mark).font(mono(12.5, 800.0)).color(color).w(m.cols(1.0)).h(m.rows(1.0)))
                    .child(row().w(m.cols(14.0)).h(m.rows(1.0)).center_y().child(text(label).font(mono(12.0, 600.0)).color(t.text).truncate()))
                    .child(col().grow(1.0).min_w(0.0).py(m.pick(m.rows(0.18), 0.0)).child(wrap_text(detail.clone(), t.muted, 400.0)))
            }
            ReviewLine::Note { danger, text: s } => row().w_full().min_h(m.rows(1.0)).pl(m.cols(18.0)).pr(m.cols(1.0)).center_y()
                .child(text(s).w_full().wrap().font(ui(t, 11.5, 500.0)).color(if *danger { t.danger } else { t.warn })),
            ReviewLine::SqlTitle(s) => section(t, m, &s.to_uppercase()),
            ReviewLine::Sql(s) => row().w_full().px(m.cols(1.0)).pb(m.pick(m.rows(0.2), 0.0)).child(wrap_text(s.clone(), t.muted, 400.0)),
        }
    };
    let title = row().w_full().h(m.rows(1.0)).px(m.cols(1.0)).gap(m.cols(2.0)).center_y()
        .child(text("Revisar cambios").font(ui(t, 13.0, 700.0)).color(t.text))
        .child(el().grow(1.0))
        .child(text(format!("{} · {} {}", changes_text(ws.changes.len()), tables, if tables == 1 { "tabla" } else { "tablas" })).font(mono(11.5, 400.0)).color(t.faint));
    let banner = if blocked {
        Some(row().w_full().h(m.rows(1.0)).px(m.cols(1.0)).gap(m.cols(1.0)).center_y().fill(t.danger.alpha(0.14))
            .child(text("!").font(mono(12.0, 800.0)).color(t.danger))
            .child(text("Hay valores que PostgreSQL no acepta: no se guarda hasta corregirlos").font(ui(t, 12.0, 600.0)).color(t.danger).min_w(0.0).truncate()))
    } else if ws.saving || !ws.toast.is_empty() {
        Some(row().w_full().h(m.rows(1.0)).px(m.cols(1.0)).center_y().child(text(if ws.saving { "Guardando…" } else { ws.toast.as_str() }).font(ui(t, 12.0, 600.0)).color(t.warn).min_w(0.0).truncate()))
    } else {
        None
    };
    let save: (&str, &str) = if blocked { ("⏎", "guardar (bloqueado)") } else { ("⏎", "guardar en una transacción") };
    let panel = col().w(m.cols(84.0)).h_full().fill(t.bg)
        .border_sides([0.0, 0.0, 0.0, 1.0], if t.lines { t.accent } else { t.line })
        .shadow(0.0, 40.0, Color::BLACK.alpha(0.45))
        .pl(m.pick(0.0, 1.0))
        .child(title)
        .child(hairline(t, m))
        .children(banner)
        .child(col().w_full().grow(1.0).min_h(0.0).clip_rounded(0.0).children(lines.iter().skip(start).map(line)))
        .child(hint_bar(t, m, &[save, ("j k", "desplazar")], Some(("esc", "volver"))));
    el().absolute(0.0, 0.0).w_full().h_full()
        .child(scrim(0.35))
        .child(col().absolute(0.0, 0.0).w_full().h_full()
            .child(el().w_full().h(m.rows(1.0)))
            .child(row().w_full().grow(1.0).min_h(0.0).child(el().grow(1.0).h_full().on_background_press_tx(dismiss)).child(panel.on_background_press(|_: &mut App| {})))
            .child(el().w_full().h(m.rows(1.0))))
}

/// ?: every key, by what it is for, in three columns; j k scroll a group at a time.
pub fn help(t: &Theme, m: M, scroll: usize) -> El {
    let groups = &HELP[scroll.min(HELP.len() - 1)..];
    let group = |(title, keys): &(&str, &[Hint])| col().w_full().mb(m.rows(1.0))
        .child(row().h(m.rows(1.0)).px(m.cols(1.0)).center_y().child(text(*title).font(ui(t, 12.0, 700.0)).color(t.accent)))
        .children(keys.iter().map(|&(k, what)| row().h(m.rows(1.0)).px(m.cols(1.0)).gap(m.cols(1.0)).center_y()
            .child(text(k).font(mono(11.5, 700.0)).color(t.text).w(m.cols(10.0)))
            .child(text(what).font(ui(t, 11.5, 400.0)).color(t.muted).min_w(0.0).truncate())));
    // Three columns of about the same height, groups kept whole.
    let total: usize = groups.iter().map(|(_, k)| k.len() + 2).sum();
    let mut columns: Vec<Vec<&(&str, &[Hint])>> = vec![Vec::new()];
    let mut height = 0;
    for g in groups {
        if height >= total.div_ceil(3) && columns.len() < 3 {
            columns.push(Vec::new());
            height = 0;
        }
        height += g.1.len() + 2;
        columns.last_mut().expect("a column").push(g);
    }
    let card = modal_card(t, m, 126.0)
        .child(row().w_full().h(m.rows(1.0)).px(m.cols(1.0)).center_y()
            .child(text("Atajos").font(ui(t, 13.0, 700.0)).color(t.text))
            .child(el().grow(1.0))
            .child(text(concat!("qtty ", env!("CARGO_PKG_VERSION"))).font(mono(11.5, 400.0)).color(t.faint)))
        .child(hairline(t, m))
        .child(row().w_full().pt(m.pick(m.rows(0.4), 0.0)).children(columns.into_iter().map(|c| col().w(m.cols(41.0)).children(c.into_iter().map(group)))))
        .child(hint_bar(t, m, &[("j k", "desplazar")], Some(("esc", "cerrar"))));
    backdrop(m, card, false)
}
