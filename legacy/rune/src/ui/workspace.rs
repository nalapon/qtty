//! The workspace: header, table list | grid, and the status line (which turns into the `:` and
//! `/` lines). The row sheet, the finder, the review and the help open over it.

use rune::{Color, Curve, Cx, Easing, El, col, el, row, text};

use super::layout::{SIDEBAR, TITLEBAR, viewport};
use super::present::{change_counts, changes_text, compact, env_label, hints, lock_label, mode_label, num, position_text, view_text, which_key};
use super::theme::{M, Theme, chip, key_hint, mono, rule_v, ui};
use super::{grid, line_field, overlays, sheet};
use crate::app::{App, Open};
use crate::db::catalog::Catalog;
use crate::keys::vim::Pointer;
use crate::state::workspace::{Focus, Mode, Prefix, Workspace};

pub fn view(t: &Theme, m: M, app: &App, open: &Open, cx: &mut Cx<App>) -> El {
    let catalog = &open.session.catalog;
    let ws = &open.ws;
    // The keys need what fits: the grid's size, as laid out.
    let size = cx.layout_size("grid").unwrap_or([m.cols(120.0), m.rows(30.0)]);
    app.grid.set(size);
    let vp = viewport(catalog, ws, size, m);

    let body = row().grow(1.0).min_h(0.0).w_full()
        .children(ws.sidebar.then(|| sidebar(t, m, catalog, ws, size[1])))
        .children(ws.sidebar.then(|| rule_v(t, m)))
        .child(grid::view(t, m, app.style, catalog, ws, &vp));
    let bottom = match ws.mode {
        Mode::Command => command_line(t, m, app, ws, ":"),
        Mode::Search => command_line(t, m, app, ws, "/"),
        Mode::Unlock => command_line(t, m, app, ws, &format!("Escribe «{}» para editar en prod: ", open.session.target.profile.database)),
        _ => status(t, m, catalog, ws),
    };
    let layer = match &ws.mode {
        Mode::Edit(edit) => Some(overlays::cell_editor(t, m, app, catalog, ws, edit, &vp)),
        Mode::Review { scroll } => Some(overlays::review(t, m, catalog, ws, *scroll)),
        Mode::Help { scroll } => Some(overlays::help(t, m, *scroll)),
        Mode::Finder { selected, .. } => Some(overlays::finder(t, m, app, catalog, ws, *selected)),
        Mode::References { selected } => Some(overlays::references(t, m, catalog, ws, *selected)),
        _ if ws.sheet => Some(sheet::view(t, m, catalog, ws, cx.layout_size("root").map_or(size[1], |s| s[1]))),
        _ => None,
    };
    // Moving through data lands at once: an animated grid lags behind the keys. Only the
    // panels and modals in `layer` fade.
    let base = col().w_full().grow(1.0).min_h(0.0).instant_changes()
        .child(header(t, m, open, cx.chrome_insets().leading))
        .child(body)
        .child(bottom);
    col().key("root").w_full().h_full().fill(t.bg)
        .on_wheel(|app: &mut App, e, tx| app.wheel(e, tx))
        .child(base)
        // Modals fade in 0.12 s and out 0.08 s, not rune's default 0.3 s: they open on a key.
        .children(layer.map(|l| l.transition_motion(Curve::tween(0.12, Easing::EASE_OUT), Curve::tween(0.08, Easing::EASE_IN))))
        .children((ws.prefix != Prefix::None).then(|| which_key_popup(t, m, ws.prefix)))
}

/// The header, which is also the window's titlebar: it drags the window, and starts after the
/// traffic lights (`leading`).
fn header(t: &Theme, m: M, open: &Open, leading: f32) -> El {
    let (catalog, ws, profile) = (&open.session.catalog, &open.ws, &open.session.target.profile);
    let (label, color) = env_label(profile.env, t);
    let lock = if ws.locked { ("solo lectura · :unlock para editar", t.warn) } else { ("editable", t.faint) };
    row().w_full().h(TITLEBAR).pl(leading + m.cols(1.0)).pr(m.cols(1.0)).gap(m.cols(2.0)).center_y().fill(t.panel).window_drag()
        .child(text("qtty").font(ui(t, 13.0, 800.0)).color(t.text))
        .child(chip(m, label, t.bg, color))
        .child(text(profile.address()).font(mono(12.0, 400.0)).color(t.muted).min_w(0.0).truncate())
        .child(text(lock.0).font(ui(t, 12.0, 500.0)).color(lock.1))
        .children((!ws.changes.is_empty()).then(|| text(format!("{} sin guardar · :w", changes_text(ws.changes.len()))).font(ui(t, 12.0, 600.0)).color(t.warn)))
        .child(el().grow(1.0))
        .child(text(format!("{} tablas · {} columnas", num(catalog.tables.len()), num(catalog.column_count))).font(ui(t, 12.0, 400.0)).color(t.faint))
}

/// The table list: a window around the open table, with a heading wherever the schema changes.
fn sidebar(t: &Theme, m: M, catalog: &Catalog, ws: &Workspace, height: f32) -> El {
    let focused = ws.focus == Focus::Tables;
    let tables = &catalog.tables;
    let at = ws.table.and_then(|oid| catalog.position(oid)).unwrap_or(0);
    let count = ((height / m.rh).floor() as usize).saturating_sub(1).max(1);
    let start = at.saturating_sub(count / 2).min(tables.len().saturating_sub(count));
    let mut items: Vec<El> = Vec::with_capacity(count);
    let mut last_schema = start.checked_sub(1).map(|i| tables[i].schema.as_str()).unwrap_or("");
    for table in tables.iter().skip(start) {
        if items.len() >= count {
            break;
        }
        if table.schema != last_schema {
            last_schema = &table.schema;
            items.push(row().h(m.rows(1.0)).px(m.cols(1.0)).center_y().child(text(table.schema.to_uppercase()).font(ui(t, 10.5, 700.0)).color(t.faint).truncate()));
            if items.len() >= count {
                break;
            }
        }
        let current = Some(table.oid) == ws.table;
        let name_color = if current { t.text } else { t.muted };
        items.push(
            row().h(m.rows(1.0)).px(m.cols(1.0)).gap(m.cols(1.0)).center_y()
                .fill(if current { t.raised } else { Color::TRANSPARENT })
                .on_background_press_tx({
                    let oid = table.oid;
                    move |app: &mut App, tx| app.pointer(Pointer::Table(oid), tx)
                })
                .child(text(if current { "▌" } else { " " }).font(mono(12.0, 700.0)).color(if focused { t.accent } else { t.faint }).w(m.cols(1.0)))
                .child(text(&table.name).font(ui(t, 12.5, if current { 650.0 } else { 450.0 })).color(name_color).grow(1.0).min_w(0.0).truncate())
                .children(lock_label(table).map(|l| text(l).font(ui(t, 10.5, 400.0)).color(t.faint)))
                .children(table.estimate.map(|e| text(compact(e)).font(mono(11.0, 400.0)).color(t.faint))),
        );
    }
    col().w(m.cols(SIDEBAR)).h_full().fill(t.panel).clip_rounded(0.0)
        .child(row().h(m.rows(1.0)).px(m.cols(1.0)).center_y()
            .child(text("TABLAS").font(ui(t, 11.0, 700.0)).color(if focused { t.accent } else { t.faint }).grow(1.0))
            .child(text(format!("{} / {}", num(at + 1), num(tables.len()))).font(mono(11.0, 400.0)).color(t.faint)))
        .children(items)
}

/// The vim-style status line: the mode, where you are, what is pending, and keys for it.
fn status(t: &Theme, m: M, catalog: &Catalog, ws: &Workspace) -> El {
    let table = ws.table(catalog);
    let column = table.and_then(|t| t.columns.get(ws.col));
    let (filter, sort) = view_text(catalog, ws);
    let position = position_text(catalog, ws);
    let counts = change_counts(&ws.changes);
    let info = |s: String, c: Color| text(s).font(mono(11.5, 400.0)).color(c).min_w(0.0).truncate();
    row().w_full().h(m.rows(1.0)).gap(m.cols(2.0)).pr(m.cols(1.0)).center_y().fill(t.panel).clip_rounded(0.0)
        .child(chip(m, mode_label(ws), t.on_accent, t.accent))
        .children(table.map(|tb| info(tb.qualified(), t.text)))
        .children(filter.map(|f| info(f, t.warn)))
        .children(sort.map(|s| info(s, t.warn)))
        // A message takes the room of where you are, which the grid shows anyway.
        .children((!position.is_empty() && ws.toast.is_empty()).then(|| info(position, t.muted)))
        .children(column.filter(|_| ws.toast.is_empty()).map(|c| info(format!("{}: {}", c.name, c.ty), t.muted)))
        .children((!counts.is_empty()).then(|| text(format!("{counts}  :w")).font(mono(11.5, 650.0)).color(t.warn)))
        .children(ws.buffer.pending.is_some().then(|| text("cargando…").font(ui(t, 11.5, 400.0)).color(t.faint)))
        .children(ws.buffer.error.as_ref().filter(|_| !ws.buffer.rows.is_empty()).map(|e| info(e.clone(), t.danger)))
        .children((!ws.toast.is_empty()).then(|| text(&ws.toast).font(ui(t, 11.5, 600.0)).color(t.warn).min_w(0.0).truncate()))
        .child(el().grow(1.0))
        .children(hints(catalog, ws).into_iter().take(if ws.toast.is_empty() { 5 } else { 2 }).map(|(k, w)| key_hint(t, m, k, w)))
}

/// The `:` and `/` lines and the `:unlock` prompt, in the status line's place.
fn command_line(t: &Theme, m: M, app: &App, ws: &Workspace, prompt: &str) -> El {
    row().w_full().h(m.rows(1.0)).pr(m.cols(1.0)).gap(m.cols(1.0)).center_y().fill(t.panel)
        .child(chip(m, mode_label(ws), t.on_accent, t.accent))
        .child(text(prompt).font(mono(13.0, 700.0)).color(t.accent))
        .child(line_field(t, app))
}

/// After a prefix key (g, ␣, d): the keys that can follow.
fn which_key_popup(t: &Theme, m: M, prefix: Prefix) -> El {
    let (label, keys) = which_key(prefix);
    let card = col().w(m.cols(40.0)).fill(t.raised).border(1.0, if t.lines { t.accent } else { t.line }).radius(8.0)
        .shadow(10.0, 30.0, Color::BLACK.alpha(0.6))
        .padding(m.cols(1.0))
        .child(row().h(m.rows(1.0)).px(m.cols(1.0)).center_y().child(text(format!("{label} …")).font(mono(11.5, 700.0)).color(t.accent)))
        .children(keys.iter().map(|&(k, w)| row().h(m.rows(1.0)).px(m.cols(1.0)).gap(m.cols(1.0)).center_y()
            .child(text(k).font(mono(12.0, 700.0)).color(t.text).w(m.cols(4.0)))
            .child(text(w).font(ui(t, 12.0, 400.0)).color(t.muted).truncate())));
    col().absolute(0.0, 0.0).w_full().h_full().justify_end().pl(m.cols(2.0)).pb(m.rows(2.0)).child(card)
}
