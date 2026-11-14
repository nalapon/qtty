//! The three themes, cell metrics and the small pieces every screen shares.
//!
//! Sizes are in cells (`M`): one cell of the terminal's grid in `--term cells`, about 8×22
//! points in a window or in Kitty. The same layout serves the three, and what a character grid
//! can't draw (shadows, radius, hairlines) only exists in pixels.

use std::sync::OnceLock;

use rune::color::hex;
use rune::tok::Family;
use rune::{Color, El, TextStyle, Tx, cells_mode, col, el, row, text};

use crate::app::App;
use crate::keys::vim::Pointer;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Style {
    /// Graphite, teal for "where you are"; panels separate by fill.
    #[default]
    Grafito,
    /// Ink blue, violet accent, mono everywhere and box lines: the same in every mode.
    Tinta,
    /// Light paper, near-black ink, cobalt accent.
    Papel,
}

impl Style {
    pub const ALL: [Style; 3] = [Style::Grafito, Style::Tinta, Style::Papel];

    pub fn name(self) -> &'static str {
        match self {
            Style::Grafito => "grafito",
            Style::Tinta => "tinta",
            Style::Papel => "papel",
        }
    }

    pub fn parse(name: &str) -> Option<Style> {
        Style::ALL.into_iter().find(|s| s.name() == name.trim().to_lowercase())
    }
}

/// One theme: colours, the UI font, and whether panels separate with lines or with fills.
pub struct Theme {
    pub bg: Color,
    pub panel: Color,
    pub raised: Color,
    pub line: Color,
    pub text: Color,
    pub muted: Color,
    pub faint: Color,
    pub accent: Color,
    pub on_accent: Color,
    pub cursor_row: Color,
    pub selection: Color,
    pub warn: Color,
    pub warn_soft: Color,
    pub add: Color,
    pub danger: Color,
    pub fk: Color,
    pub number: Color,
    pub boolean: Color,
    pub time: Color,
    pub json: Color,
    pub local: Color,
    pub ui: Family,
    pub lines: bool,
}

fn c(s: &str) -> Color {
    hex(s).expect("a valid colour")
}

fn build(style: Style) -> Theme {
    match style {
        Style::Grafito => Theme {
            bg: c("#0D0F12"), panel: c("#13161B"), raised: c("#1A1E24"), line: c("#232830"),
            text: c("#DCE1E8"), muted: c("#8C96A4"), faint: c("#596270"),
            accent: c("#3DD6C4"), on_accent: c("#05201D"), cursor_row: c("#3DD6C414"), selection: c("#3DD6C433"),
            warn: c("#E3B341"), warn_soft: c("#E3B34124"), add: c("#56C26A"), danger: c("#F2555A"), fk: c("#8AB4F8"),
            number: c("#CBD3DC"), boolean: c("#B79BF5"), time: c("#9AA5B1"), json: c("#E3A27A"),
            local: c("#56C26A"), ui: Family::Sans, lines: false,
        },
        Style::Tinta => Theme {
            bg: c("#0E1120"), panel: c("#0E1120"), raised: c("#171B30"), line: c("#262B47"),
            text: c("#D6D9F0"), muted: c("#8A90B4"), faint: c("#565C80"),
            accent: c("#B69CFF"), on_accent: c("#1B1240"), cursor_row: c("#B69CFF14"), selection: c("#B69CFF33"),
            warn: c("#F2C46D"), warn_soft: c("#F2C46D22"), add: c("#7FD69B"), danger: c("#FF6B81"), fk: c("#7CC7FF"),
            number: c("#E0E3F7"), boolean: c("#F0A6E8"), time: c("#A9B0D6"), json: c("#F7B68A"),
            local: c("#7FD69B"), ui: Family::SystemMono, lines: true,
        },
        Style::Papel => Theme {
            bg: c("#FBF9F4"), panel: c("#F2EFE7"), raised: c("#E9E5DA"), line: c("#DDD8CB"),
            text: c("#1F1E1B"), muted: c("#6B675E"), faint: c("#A39E92"),
            accent: c("#2F5BEA"), on_accent: c("#FFFFFF"), cursor_row: c("#2F5BEA12"), selection: c("#2F5BEA29"),
            warn: c("#B7791F"), warn_soft: c("#B7791F1F"), add: c("#2F8A4A"), danger: c("#C8323C"), fk: c("#2F5BEA"),
            number: c("#1F1E1B"), boolean: c("#7A3FC2"), time: c("#5D6470"), json: c("#A65A24"),
            local: c("#2F8A4A"), ui: Family::Sans, lines: false,
        },
    }
}

/// The theme for a style, built once.
pub fn theme(style: Style) -> &'static Theme {
    static THEMES: OnceLock<[Theme; 3]> = OnceLock::new();
    let themes = THEMES.get_or_init(|| Style::ALL.map(build));
    &themes[style as usize]
}

/// Cell metrics: one cell in the terminal's grid, about 8×22 points in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct M {
    pub cw: f32,
    pub rh: f32,
    /// A hairline's thickness: a point in pixels, nothing on a character grid.
    pub hair: f32,
}

impl M {
    pub fn now() -> M {
        if cells_mode() { M { cw: 1.0, rh: 1.0, hair: 0.0 } } else { M { cw: 8.0, rh: 22.0, hair: 1.0 } }
    }

    pub fn cols(self, n: f32) -> f32 {
        n * self.cw
    }

    pub fn rows(self, n: f32) -> f32 {
        n * self.rh
    }

    /// `pixels` in pixel modes, `cells` on a character grid.
    pub fn pick(self, pixels: f32, cells: f32) -> f32 {
        if self.hair == 0.0 { cells } else { pixels }
    }
}

pub fn ui(t: &Theme, size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight).family(t.ui)
}

pub fn mono(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight).family(Family::SystemMono)
}

/// A small filled label: the mode, the environment.
pub fn chip(m: M, label: &str, fg: Color, bg: Color) -> El {
    row().h(m.rows(1.0)).px(m.cols(1.0)).center_y().fill(bg).radius(m.pick(4.0, 0.0))
        .child(text(label).font(mono(11.0, 700.0)).color(fg))
}

/// A key and what it does, as the status line and footers show them.
pub fn key_hint(t: &Theme, m: M, k: &str, what: &str) -> El {
    row().gap(m.cols(1.0))
        .child(text(k).font(mono(11.5, 700.0)).color(t.text))
        .child(text(what).font(ui(t, 11.5, 400.0)).color(t.muted))
}

/// A line of key hints, with `last` pushed to the right end.
pub fn hint_bar(t: &Theme, m: M, keys: &[(&str, &str)], last: Option<(&str, &str)>) -> El {
    row().w_full().h(m.rows(1.0)).px(m.cols(1.0)).gap(m.cols(2.0)).center_y().fill(t.panel)
        .children(keys.iter().map(|&(k, w)| key_hint(t, m, k, w)))
        .child(el().grow(1.0))
        .children(last.map(|(k, w)| key_hint(t, m, k, w)))
}

/// A small heading inside a panel: CLAVE, RELACIONES, SQL.
pub fn section(t: &Theme, m: M, label: &str) -> El {
    row().h(m.rows(1.0)).px(m.cols(1.0)).center_y().mt(m.pick(m.rows(0.25), 0.0))
        .child(text(label).font(ui(t, 11.0, 700.0)).color(t.faint))
}

/// A horizontal rule: a hairline in pixels, nothing on a character grid.
pub fn hairline(t: &Theme, m: M) -> El {
    el().w_full().h(m.hair).fill(t.line)
}

/// A vertical separator between panels: a line in themes with lines, a hairline of background
/// otherwise (and nothing on a character grid).
pub fn rule_v(t: &Theme, m: M) -> El {
    if t.lines { el().w(m.pick(1.0, 1.0)).h_full().fill(t.line) } else { el().w(m.hair).h_full().fill(t.bg) }
}

/// The box of a modal: bordered (an accent border in themes with lines), rounded and shadowed
/// in pixels. On a character grid the border takes the outer cells, so content starts a cell in.
pub fn modal_card(t: &Theme, m: M, cols: f32) -> El {
    let card = col().w(m.cols(cols)).fill(t.bg)
        .border(1.0, if t.lines { t.accent } else { t.line })
        .radius(m.pick(10.0, 0.0))
        .shadow(18.0, 48.0, Color::BLACK.alpha(0.5))
        .clip_rounded(m.pick(10.0, 0.0));
    if m.hair == 0.0 { card.padding(1.0) } else { card }
}

/// Dims what is under a modal and holds it: centred, or near the top for pickers. The dim is an
/// element of its own under the card's layer.
/// A press on the dim closes the modal, as esc does; one on the card stays in it.
pub fn backdrop(m: M, card: El, top: bool) -> El {
    let card = card.on_background_press(|_: &mut App| {});
    let layer = col().absolute(0.0, 0.0).w_full().h_full().items_center().on_background_press_tx(dismiss);
    let layer = if top { layer.pt(m.rows(4.0)).child(card) } else { layer.justify_center().child(card) };
    el().absolute(0.0, 0.0).w_full().h_full().child(scrim(0.55)).child(layer)
}

/// A press outside a modal or panel: esc.
pub fn dismiss(app: &mut App, tx: &mut Tx) {
    app.pointer(Pointer::Dismiss, tx);
}

/// A dim over everything under it.
pub fn scrim(alpha: f32) -> El {
    el().absolute(0.0, 0.0).w_full().h_full().fill(Color::BLACK.alpha(alpha))
}

