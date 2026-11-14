//! The screens, one view tree for a window, Kitty graphics and the terminal's character grid.

pub mod connections;
pub mod grid;
pub mod layout;
pub mod overlays;
pub mod present;
pub mod sheet;
pub mod theme;
pub mod workspace;

use rune::{Cx, El, TextStyle, text_input};

use crate::app::{App, Screen};
use theme::{M, Theme, mono, theme};

pub fn view(app: &App, cx: &mut Cx<App>) -> El {
    let t = theme(app.style);
    let m = M::now();
    match &app.screen {
        Screen::Connections { profiles, selected, error } => connections::list(t, m, profiles, *selected, error.as_deref(), &app.profiles_file),
        Screen::Password { target, error } => connections::password(t, m, app, target, error.as_deref()),
        Screen::Connecting { target } => connections::connecting(t, m, target),
        Screen::Workspace(open) => workspace::view(t, m, app, open, cx),
    }
}

/// The open text field, bound to `App::field`: Return submits it.
pub fn field(t: &Theme, app: &App, style: TextStyle) -> El {
    text_input(&app.field, style)
        .color(t.text)
        .caret(t.accent, t.selection)
        .on_edit(|s: &mut App| &mut s.field)
        .on_submit(|s: &mut App, tx| s.submit(tx))
        .on_input_key(|s: &mut App, ev, tx| s.field_key(ev, tx))
}

/// A one-line field in the data font.
pub fn line_field(t: &Theme, app: &App) -> El {
    field(t, app, mono(13.0, 450.0)).single_line().grow(1.0).min_w(0.0)
}
