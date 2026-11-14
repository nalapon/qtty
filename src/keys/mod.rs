//! Keys: rune's key events named as the reducer names them, and the Vim-style reducer.

pub mod vim;

use rune::{Key, KeyEvent};

/// A key event as the reducer names keys: "j", "G", "ctrl-d", "space", "escape", "enter",
/// "tab", "down". Ctrl with a letter arrives as text with Ctrl held (a terminal, a macOS
/// window) or as a command key (a Windows or Linux window); both read "ctrl-x".
pub fn name(event: &KeyEvent) -> Option<String> {
    let ctrl = event.mods.ctrl;
    let named = |s: &str| Some(s.to_owned());
    match &event.key {
        Key::Text(t) if ctrl => {
            let c = t.chars().next()?;
            // A control character (^D is 0x04) stands for its letter.
            let c = if (c as u32) < 0x20 { char::from(b'a' + (c as u8) - 1) } else { c.to_ascii_lowercase() };
            Some(format!("ctrl-{c}"))
        }
        Key::Command(c) if ctrl => Some(format!("ctrl-{}", c.to_ascii_lowercase())),
        Key::Command(c) => Some(format!("cmd-{c}")),
        Key::Text(t) if t == " " => named("space"),
        Key::Text(t) => Some(t.clone()),
        Key::Enter => named("enter"),
        Key::Escape => named("escape"),
        Key::Tab => named("tab"),
        Key::Backspace => named("backspace"),
        Key::Up => named("up"),
        Key::Down => named("down"),
        Key::Left => named("left"),
        Key::Right => named("right"),
        Key::PageDown => named("ctrl-f"),
        Key::PageUp => named("ctrl-b"),
        Key::Home => named("0"),
        Key::End => named("$"),
        _ => None,
    }
}
