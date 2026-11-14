//! qtty: a PostgreSQL client driven by Vim keys.
//!
//! ```text
//! qtty                    pick a saved connection
//! qtty <profile>          open a saved connection by id or name
//! qtty postgres://…       open a URL without saving anything
//! qtty … --window         a native window instead of the terminal
//! qtty … --cells          the terminal's character grid, even where Kitty graphics work
//! qtty --version          the version and where this build can draw
//! ```
//!
//! In a terminal qtty draws there: with the Kitty graphics protocol where the terminal speaks
//! it (Kitty, Ghostty), else on its character grid. Started outside a terminal (or with
//! `--window`, or on Windows) it opens a window. Rune's own flags (`--snap`, `--tree`,
//! `--script`, `--scene`…) pass through.

use std::io::IsTerminal;

use qtty::app::{self, App, Start};
use qtty::{config, ui};
use rune::AppSpec;

/// Where this build can draw.
const TARGETS: &str = if cfg!(unix) { "window, kitty, cells" } else { "window" };

fn main() {
    let mut args = std::env::args();
    let program = args.next().unwrap_or_else(|| "qtty".into());
    let args: Vec<String> = args.collect();
    if args.iter().any(|a| a == "--version") {
        println!("qtty {} ({TARGETS})", env!("CARGO_PKG_VERSION"));
        return;
    }
    let window = args.iter().any(|a| a == "--window");
    let cells = args.iter().any(|a| a == "--cells");
    // The target is the first argument that is neither a flag nor a flag's value.
    let mut start = None;
    let mut passed = vec![program];
    for (i, arg) in args.iter().enumerate() {
        let after_flag = i > 0 && args[i - 1].starts_with("--") && !matches!(args[i - 1].as_str(), "--window" | "--cells" | "--term-stats");
        if start.is_none() && (arg.starts_with("postgres://") || arg.starts_with("postgresql://") || (!arg.starts_with('-') && !after_flag)) {
            start = Some(arg.clone());
        } else if arg != "--window" && arg != "--cells" {
            passed.push(arg.clone());
        }
    }
    let tooling = passed.iter().any(|a| matches!(a.as_str(), "--snap" | "--tree" | "--script" | "--trace" | "--list-scenes"));
    let explicit = passed.iter().any(|a| a == "--term");
    let in_terminal = std::io::stdout().is_terminal() && std::io::stdin().is_terminal();
    if cfg!(unix) && !window && !tooling && !explicit && (cells || in_terminal) {
        passed.push("--term".into());
        if cells {
            passed.push("cells".into());
        }
    }

    let start = match start {
        None => Start::List,
        Some(arg) => match config::profiles::from_url(&arg) {
            Some(target) => Start::Url(target),
            None => Start::Profile(arg),
        },
    };
    let spec = AppSpec {
        min_size: Some((640.0, 400.0)),
        setup: Some(|app: &mut App, waker| app.inbox.connect(waker)),
        poll: Some(|app: &mut App, _, tx| {
            app.begin();
            app.drain(tx)
        }),
        on_key: Some(app::on_key),
        ..AppSpec::new("qtty", (1440.0, 900.0), || App::new(Start::List), ui::view)
    };
    let result = rune::App::new(spec).init(move || App::new(start)).args(passed).try_run();
    if let Err(e) = result {
        eprintln!("qtty: {e}");
        std::process::exit(1);
    }
}
