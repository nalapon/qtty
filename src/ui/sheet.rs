//! Row sheet (K): every column of the current row, values whole and wrapped, grouped (key,
//! relations, attributes, timestamps), with the tables it points to and that point to it.
//! A modal over the grid; j k walk the attributes, h l the rows, esc closes it.

use rune::{Color, El, col, el, row, text};

use super::present::{SheetEntry, compact, display, lock_label, num, sheet_entries, short_type, title_of, value_color};
use super::theme::{M, Theme, backdrop, hairline, hint_bar, modal_card, mono, section, ui};
use crate::app::App;
use crate::db::catalog::{Catalog, Table};
use crate::keys::vim::Pointer;
use crate::state::workspace::Workspace;

/// `height`: the window's, in points.
pub fn view(t: &Theme, m: M, catalog: &Catalog, ws: &Workspace, height: f32) -> El {
    let (Some(table), Some(read)) = (ws.table(catalog), ws.row_at(ws.row)) else { return el() };
    let pending = ws.changes.get(&crate::domain::change_set::row_id(table, read));
    let entries = sheet_entries(table);
    // Room for the attributes, a row each: the window less the header and status line, the
    // card's title, toast and footer, and the margins around it.
    let fits = ((height / m.rh) as usize).saturating_sub(m.pick(10.0, 8.0) as usize).max(4);
    let cursor = entries.iter().position(|e| matches!(e, SheetEntry::Attr(c) if *c == ws.col)).unwrap_or(0);
    let start = cursor.saturating_sub(fits / 2).min(entries.len().saturating_sub(fits));

    let field = |ci: usize| {
        let column = &table.columns[ci];
        let on = ci == ws.col;
        let changed = pending.and_then(|p| p.change.cell(ci));
        let value = changed.unwrap_or_else(|| read.cells.get(ci).and_then(|v| v.as_deref()));
        let color = if changed.is_some() { t.warn } else { value_color(t, table, ci, value) };
        let mark = if table.key.contains(&ci) { "⚷" } else if column.references.is_some() { "↗" } else { "" };
        row().w_full().min_h(m.rows(1.0)).px(m.cols(1.0)).gap(m.cols(1.0)).items_start()
            .fill(if on { t.cursor_row } else { Color::TRANSPARENT })
            .on_background_press_tx(move |app: &mut App, tx| app.pointer(Pointer::Field(ci), tx))
            .child(text(if on { "▌" } else { " " }).font(mono(12.0, 700.0)).color(t.accent).w(m.cols(1.0)).h(m.rows(1.0)))
            .child(row().w(m.cols(18.0)).h(m.rows(1.0)).center_y().child(text(&column.name).font(ui(t, 12.0, if on { 650.0 } else { 500.0 })).color(if on { t.accent } else { t.muted }).truncate()))
            .child(col().grow(1.0).min_w(0.0).py(m.pick(m.rows(0.18), 0.0))
                .child(text(if value.is_none() { "∅ null".to_owned() } else { display(Some(value)) }).w_full().wrap()
                    .font(mono(12.5, if on { 650.0 } else { 400.0 }).lh(m.pick(15.0, 0.0))).color(color)))
            .child(row().w(m.cols(16.0)).h(m.rows(1.0)).center_y().justify_end().gap(m.cols(1.0))
                .child(text(mark).font(mono(11.0, 700.0)).color(if mark == "⚷" { t.warn } else { t.fk }))
                .child(text(short_type(&column.ty)).font(mono(10.5, 400.0)).color(t.faint).truncate()))
    };
    let attrs = col().grow(1.0).min_w(0.0).pb(m.pick(m.rows(0.4), 0.0))
        .children(entries.iter().skip(start).take(fits).map(|e| match e {
            SheetEntry::Section(label) => section(t, m, &label.to_uppercase()),
            SheetEntry::Attr(ci) => field(*ci),
        }));

    let at = ws.position();
    let title = row().w_full().h(m.rows(1.0)).px(m.cols(1.0)).gap(m.cols(2.0)).center_y()
        .child(text(title_of(table, &read.cells)).font(ui(t, 13.0, 700.0)).color(t.text).min_w(0.0).truncate())
        .child(text(table.qualified()).font(mono(11.5, 400.0)).color(t.faint))
        .children(at.map(|n| text(format!("#{}", num(n))).font(mono(11.5, 400.0)).color(t.faint)))
        .child(el().grow(1.0))
        .children(table.estimate.map(|e| text(format!("≈{} filas", compact(e))).font(ui(t, 11.5, 400.0)).color(t.faint)))
        .children(lock_label(table).map(|l| text(l).font(ui(t, 11.5, 600.0)).color(t.warn)))
        .children(pending.map(|_| text("~ con cambios").font(ui(t, 12.0, 600.0)).color(t.warn)));
    let card = modal_card(t, m, 118.0)
        .child(title)
        .child(hairline(t, m))
        .child(row().w_full().items_stretch().child(attrs).child(relations(t, m, catalog, table, &read.cells, ws.col)))
        .children((!ws.toast.is_empty()).then(|| row().w_full().h(m.rows(1.0)).px(m.cols(1.0)).center_y().child(text(&ws.toast).font(ui(t, 12.0, 600.0)).color(t.warn).truncate())))
        .child(hint_bar(t, m, &[("j k", "campo"), ("h l", "fila"), ("i", "editar"), ("gd", "ir"), ("y", "copiar")], Some(("esc", "cerrar"))));
    backdrop(m, card, false)
}

/// The tables this row points to (with its values) and the ones that point at its table.
fn relations(t: &Theme, m: M, catalog: &Catalog, table: &Table, cells: &[Option<String>], col_at: usize) -> El {
    let incoming = catalog.incoming(table.oid);
    let item = |dir: &str, name: String, detail: String, on: bool| col().px(m.cols(1.0)).mb(m.pick(m.rows(0.3), 0.0)).fill(if on { t.cursor_row } else { Color::TRANSPARENT })
        .child(row().h(m.rows(1.0)).gap(m.cols(1.0)).center_y()
            .child(text(dir).font(mono(12.0, 700.0)).color(t.fk))
            .child(text(name).font(ui(t, 12.5, 600.0)).color(t.text).min_w(0.0).truncate()))
        .child(row().h(m.rows(1.0)).pl(m.cols(2.0)).center_y().child(text(detail).font(mono(11.5, 400.0)).color(t.muted).truncate()));
    let shown = 6;
    col().w(m.cols(34.0)).fill(t.panel)
        .child(section(t, m, "APUNTA A"))
        .children(table.foreign_keys.is_empty().then(|| row().h(m.rows(1.0)).px(m.cols(1.0)).child(text("ninguna tabla").font(ui(t, 11.5, 400.0)).color(t.faint))))
        .children(table.foreign_keys.iter().map(|fk| {
            let target = catalog.table(fk.table).map_or_else(|| "?".to_owned(), Table::qualified);
            let values = fk.columns.iter().map(|&c| format!("{} = {}", table.columns[c].name, cells.get(c).and_then(|v| v.as_deref()).unwrap_or("null"))).collect::<Vec<_>>().join(", ");
            item("↗", target, format!("{values} · gd"), fk.columns.contains(&col_at))
        }))
        .child(section(t, m, &format!("LA REFERENCIAN · {}", incoming.len())))
        .children(incoming.iter().take(shown).map(|inc| {
            let source = catalog.table(inc.table);
            let name = source.map_or_else(|| "?".to_owned(), |s| s.name.clone());
            let cols = inc.foreign_key.columns.iter().map(|&c| source.and_then(|s| s.columns.get(c)).map_or("?", |c| c.name.as_str())).collect::<Vec<_>>().join(", ");
            item("↙", name, format!("{cols} · gr"), false)
        }))
        .children((incoming.len() > shown).then(|| row().h(m.rows(1.0)).px(m.cols(1.0)).child(text(format!("y {} más", incoming.len() - shown)).font(ui(t, 11.5, 400.0)).color(t.faint))))
}
