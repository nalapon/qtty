//! Screens before the workspace: pick a connection, type a password, wait.

use std::path::Path;

use rune::{Color, El, col, el, row, text};

use super::layout::TITLEBAR;
use super::present::env_label;
use super::theme::{M, Theme, hairline, hint_bar, modal_card, mono, ui};
use crate::app::App;
use crate::config::{Env, Profile, Target};

/// A card centred on the screen, under an empty titlebar band that drags the window.
fn screen(t: &Theme, card: El) -> El {
    col().w_full().h_full().fill(t.bg)
        .child(el().w_full().h(TITLEBAR).window_drag())
        .child(col().w_full().grow(1.0).center().child(card))
}

fn title(t: &Theme, m: M, main: &str, aside: &str) -> El {
    row().w_full().h(m.rows(2.0)).px(m.cols(1.0)).gap(m.cols(2.0)).center_y()
        .child(text("qtty").font(ui(t, 18.0, 800.0)).color(t.text))
        .child(text(main).font(ui(t, 13.0, 500.0)).color(t.muted).min_w(0.0).truncate())
        .child(el().grow(1.0))
        .child(text(aside).font(mono(11.5, 400.0)).color(t.faint).truncate())
}

fn error_line(t: &Theme, m: M, error: Option<&str>) -> Option<El> {
    error.map(|e| row().w_full().px(m.cols(1.0)).py(m.rows(0.25)).child(text(e).font(ui(t, 12.5, 500.0)).color(t.danger).w_full().wrap()))
}

pub fn list(t: &Theme, m: M, profiles: &[Profile], selected: usize, error: Option<&str>, file: &Path) -> El {
    let file = file.display().to_string();
    let item = |i: usize, p: &Profile| {
        let on = i == selected;
        let (label, color) = env_label(p.env, t);
        row().w_full().h(m.rows(1.5)).px(m.cols(1.0)).gap(m.cols(2.0)).center_y()
            .fill(if on { t.raised } else { Color::TRANSPARENT })
            .radius(6.0)
            .on_background_press(move |app: &mut App| app.pick_connection(i, false))
            .on_double_press(move |app: &mut App| app.pick_connection(i, true))
            .child(text(if on { "▌" } else { " " }).font(mono(12.0, 700.0)).color(t.accent).w(m.cols(1.0)))
            .child(text(&p.name).font(ui(t, 13.0, if on { 700.0 } else { 500.0 })).color(t.text).w(m.cols(18.0)).truncate())
            .child(row().w(m.cols(9.0)).child(text(label).font(mono(11.0, 700.0)).color(color)))
            .child(text(p.address()).font(mono(12.0, 400.0)).color(t.muted).grow(1.0).min_w(0.0).truncate())
            .child(text(if p.env == Env::Prod { "bloqueada" } else { "" }).font(ui(t, 11.5, 500.0)).color(t.faint))
    };
    let body = if profiles.is_empty() {
        col().w_full().px(m.cols(1.0)).py(m.rows(0.5)).gap(m.rows(0.25))
            .child(text("No hay conexiones guardadas. Puedes abrir una URL:").font(ui(t, 13.0, 400.0)).color(t.muted))
            .child(text("qtty postgres://usuario@host:5432/base").font(mono(12.5, 500.0)).color(t.text))
            .child(text(format!("o añadir perfiles en {file}")).font(ui(t, 13.0, 400.0)).color(t.muted).w_full().wrap())
    } else {
        col().w_full().py(m.rows(0.4)).px(m.cols(0.5)).children(profiles.iter().enumerate().map(|(i, p)| item(i, p)))
    };
    let keys: &[(&str, &str)] = if profiles.is_empty() { &[] } else { &[("j k", "elegir"), ("⏎", "conectar")] };
    let card = modal_card(t, m, 92.0)
        .child(title(t, m, "Conexiones", &file))
        .child(hairline(t, m))
        .children(error_line(t, m, error))
        .child(body)
        .children((!profiles.is_empty()).then(|| {
            row().w_full().h(m.rows(1.0)).px(m.cols(1.0)).center_y()
                .child(text("o abre una URL:  qtty postgres://usuario@host:5432/base").font(mono(11.5, 400.0)).color(t.faint))
        }))
        .child(hint_bar(t, m, keys, Some(("q", "salir"))));
    screen(t, card).on_wheel(|app: &mut App, e, tx| app.wheel(e, tx))
}

pub fn password(t: &Theme, m: M, app: &App, target: &Target, error: Option<&str>) -> El {
    let input = row().h(m.rows(1.5)).mx(m.cols(1.0)).px(m.cols(1.0)).center_y()
        .fill(t.panel).radius(6.0).border(1.0, t.accent)
        .child(super::line_field(t, app).secure());
    let card = modal_card(t, m, 72.0)
        .child(title(t, m, &format!("Contraseña para {}", target.profile.name), ""))
        .child(row().w_full().px(m.cols(1.0)).h(m.rows(1.0)).center_y().child(text(target.profile.address()).font(mono(12.0, 400.0)).color(t.muted).truncate()))
        .children(error_line(t, m, error))
        .child(el().h(m.rows(0.3)))
        .child(input)
        .child(el().h(m.rows(0.3)))
        .child(hint_bar(t, m, &[("⏎", "conectar")], Some(("esc", "volver"))));
    screen(t, card)
}

pub fn connecting(t: &Theme, m: M, target: &Target) -> El {
    let card = modal_card(t, m, 72.0)
        .child(title(t, m, &format!("Conectando a {}…", target.profile.name), ""))
        .child(row().w_full().px(m.cols(1.0)).h(m.rows(1.0)).center_y().child(text(target.profile.address()).font(mono(12.0, 400.0)).color(t.muted).truncate()))
        .child(hint_bar(t, m, &[], Some(("esc", "cancelar"))));
    screen(t, card)
}
