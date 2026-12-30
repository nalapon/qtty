//! qtty: a PostgreSQL client driven by Vim keys, in a native window.
//!
//! ```text
//! qtty                    pick a saved connection
//! qtty <profile>          open a saved connection by id or name
//! qtty postgres://…       open a URL without saving anything
//! qtty --version          the version
//! ```
//!
//! Rune's own flags (`--snap`, `--tree`, `--script`, `--scene`…) pass through.

use qtty::app::{self, App, Start};
use qtty::{config, ui};
use qtty::ui::layout::TITLEBAR;
use rune::{AppSpec, CloseResponse, QuitResponse, Titlebar};

fn main() {
    let mut args = std::env::args();
    let program = args.next().unwrap_or_else(|| "qtty".into());
    let args: Vec<String> = args.collect();
    if args.iter().any(|a| a == "--version") {
        println!("qtty {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    // The target is the first argument that is neither a flag nor a flag's value.
    let mut start = None;
    let mut passed = vec![program];
    for (i, arg) in args.iter().enumerate() {
        let after_flag = i > 0 && args[i - 1].starts_with("--");
        if start.is_none() && (arg.starts_with("postgres://") || arg.starts_with("postgresql://") || (!arg.starts_with('-') && !after_flag)) {
            start = Some(arg.clone());
        } else {
            passed.push(arg.clone());
        }
    }

    let start = match start {
        None => Start::List,
        Some(arg) => match config::profiles::from_url(&arg) {
            Some(target) => Start::Url(Box::new(target)),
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
    let result = rune::App::new(spec)
        .titlebar(Titlebar::new(TITLEBAR))
        .on_close_request(|app, tx| if app.may_close(tx) { CloseResponse::Close } else { CloseResponse::Defer })
        .on_quit_request(|app, tx| if app.may_close(tx) { QuitResponse::Quit } else { QuitResponse::Defer })
        .init(move || App::new(start))
        .args(passed)
        .try_run();
    if let Err(e) = result {
        eprintln!("qtty: {e}");
        std::process::exit(1);
    }
}
