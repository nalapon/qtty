//! End to end: the real app (its views, keys, background reads and saves) in Rune's headless
//! runtime, against the development PostgreSQL in Docker (`scripts/db-up.sh`). What the tests
//! check is the text on screen, as a person would read it.

use std::time::{Duration, Instant};

use postgres::NoTls;
use qtty::app::{self, App, Start};
use qtty::config::profiles::from_url;
use qtty::db::rows::ident;
use qtty::db::session::config;
use rune::{Env, Key, KeyEvent, Mods, Runtime, WheelEvent};

fn server() -> String {
    std::env::var("QTTY_TEST_URL").unwrap_or_else(|_| "postgres://postgres:qtty@127.0.0.1:54329".into())
}

/// A writable connection, to set up and to check what was saved.
fn admin() -> postgres::Client {
    let target = from_url(&format!("{}/pagila", server())).unwrap();
    let mut c = config(&target, target.password.as_ref());
    c.options("").application_name("qtty-tests");
    c.connect(NoTls).expect("the dev database is up (scripts/db-up.sh)")
}

struct Screen {
    rt: Runtime<App>,
}

impl Screen {
    fn open(url: &str) -> Screen {
        // Settings (the theme) go to a folder of the test's own, not the user's.
        let dir = std::env::temp_dir().join(format!("qtty-e2e-{}", std::process::id()));
        // SAFETY: set before any thread reads the environment.
        unsafe { std::env::set_var("QTTY_CONFIG_DIR", &dir) };
        let start = Start::Url(Box::new(from_url(url).unwrap()));
        let mut rt = Runtime::new(App::new(start), qtty::ui::view, (1440.0, 900.0), Env { system_dark: true, scale: 1.0 });
        rt.poll = Some(|app, _, tx| {
            app.begin();
            app.drain(tx)
        });
        rt.on_key = Some(app::on_key);
        Screen { rt }
    }

    fn text(&self) -> String {
        self.rt.elements().into_iter().filter(|e| !e.exiting).filter_map(|e| e.text).collect::<Vec<_>>().join("\n")
    }

    /// Frames until the screen shows `text`: reads come from the real database, on threads.
    fn sees(&mut self, text: &str) {
        let start = Instant::now();
        loop {
            self.rt.frame(1.0 / 60.0);
            if self.text().contains(text) {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "the screen never showed «{text}»:\n{}", self.text());
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn lacks(&mut self, text: &str) {
        self.rt.frame(1.0 / 60.0);
        assert!(!self.text().contains(text), "the screen still shows «{text}»");
    }

    fn press(&mut self, key: Key, mods: Mods) {
        self.rt.key(KeyEvent { key, mods });
        self.rt.frame(1.0 / 60.0);
    }

    /// Keys by name: one character each, or "esc", "enter", "tab".
    fn keys(&mut self, names: &[&str]) {
        for name in names {
            let key = match *name {
                "esc" => Key::Escape,
                "enter" => Key::Enter,
                "tab" => Key::Tab,
                text => Key::Text(text.into()),
            };
            self.press(key, Mods::default());
        }
    }

    fn ctrl(&mut self, letter: &str) {
        self.press(Key::Text(letter.into()), Mods { ctrl: true, ..Mods::default() });
    }

    fn type_text(&mut self, text: &str) {
        for ch in text.chars() {
            self.keys(&[&ch.to_string()]);
        }
    }

    /// ␣␣, the name, Enter: the table opens at its first row.
    fn open_table(&mut self, name: &str) {
        self.keys(&[" ", " "]);
        self.sees("TABLA");
        self.type_text(name);
        self.keys(&["enter"]);
        self.sees(&format!("public.{name}"));
        self.sees("fila 1 ");
    }

    /// A press on the centre of the element showing `text`, or at a point.
    fn click(&mut self, text: &str) {
        let [x, y, w, h] = self.rect(text);
        self.click_at(x + w / 2.0, y + h / 2.0);
    }

    /// Two presses on the same point.
    fn double_click(&mut self, text: &str) {
        let [x, y, w, h] = self.rect(text);
        self.click_at(x + w / 2.0, y + h / 2.0);
        self.click_at(x + w / 2.0, y + h / 2.0);
    }

    fn rect(&self, text: &str) -> [f32; 4] {
        self.rt.elements().into_iter().filter(|e| !e.exiting).find(|e| e.text.as_deref() == Some(text)).unwrap_or_else(|| panic!("nothing shows «{text}»")).rect
    }

    fn click_at(&mut self, x: f32, y: f32) {
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.rt.frame(1.0 / 60.0);
    }

    /// Wheel notches over the grid, down when positive, as a mouse sends them (22 points each).
    fn wheel(&mut self, notches: i32) {
        for _ in 0..notches.abs() {
            self.rt.wheel_event(WheelEvent::new(0.0, -22.0 * notches.signum() as f32).at(720.0, 450.0));
            self.rt.frame(1.0 / 60.0);
        }
    }

    fn command(&mut self, text: &str) {
        self.keys(&[":"]);
        self.sees("COMANDO");
        self.type_text(text);
        self.keys(&["enter"]);
    }
}

#[test]
fn browses_follows_keys_edits_and_saves_against_pagila() {
    let table = format!("qtty e2e {}", std::process::id());
    let mut db = admin();
    // Runs that failed before cleaning up leave their table behind.
    let stale: Vec<String> = db.query("SELECT relname::text FROM pg_class WHERE relnamespace = 'public'::regnamespace AND relkind = 'r' AND relname LIKE 'qtty e2e %'", &[]).unwrap().iter().map(|r| r.get(0)).collect();
    for name in stale {
        let pid = name.rsplit(' ').next().unwrap_or_default();
        let alive = std::process::Command::new("kill").args(["-0", pid]).stderr(std::process::Stdio::null()).status().is_ok_and(|s| s.success());
        if !alive {
            db.batch_execute(&format!("DROP TABLE public.{}", ident(&name))).unwrap();
        }
    }
    db.batch_execute(&format!(
        "DROP TABLE IF EXISTS public.{t}; CREATE TABLE public.{t} (id integer PRIMARY KEY, name text NOT NULL);
         INSERT INTO public.{t} SELECT g, 'fila ' || g FROM generate_series(1, 5) g",
        t = ident(&table)
    ))
    .unwrap();

    let mut s = Screen::open(&format!("{}/pagila", server()));
    s.sees("PENELOPE");

    // The mouse helps: a press on a table in the list opens it.
    s.click("address");
    s.sees("public.address");
    s.click("actor");
    s.sees("PENELOPE");

    // Tab to the data; G reads the end of the table; K opens the row sheet, esc closes it.
    s.keys(&["tab", "G"]);
    s.sees("última fila");
    s.keys(&["K"]);
    s.sees("CLAVE");
    s.keys(&["esc"]);
    s.lacks("CLAVE");
    // A press outside the sheet closes it too.
    s.keys(&["K"]);
    s.sees("CLAVE");
    s.click_at(4.0, 450.0);
    s.lacks("CLAVE");

    // ␣ e hides the table list; Tab brings it back.
    s.keys(&[" ", "e"]);
    s.lacks("TABLAS");
    s.keys(&["tab"]);
    s.sees("TABLAS");
    s.keys(&["tab"]);

    // ␣␣ opens a table by name; gd follows a foreign key and ^o comes back.
    s.open_table("rental");
    // The wheel scrolls and the cursor goes along: five notches of a row each.
    s.wheel(5);
    s.sees("fila 6 ");
    s.wheel(-5);
    s.sees("fila 1 ");
    s.keys(&["l", "l", "l", "g", "d"]);
    s.sees("CHARLOTTE");
    s.ctrl("o");
    s.sees("public.rental");

    // :where filters the open table.
    s.command("where customer_id = 130");
    s.sees("where customer_id = 130");

    // Edit a cell, add a row, delete another, then save them from the review.
    s.open_table(&table);
    // A double press on a cell edits it; esc leaves it as it was.
    s.double_click("fila 2");
    s.sees("EDITAR");
    s.keys(&["esc"]);
    s.lacks("EDITAR");
    s.keys(&["g", "g", "0"]);
    s.keys(&["l", "c"]);
    s.sees("EDITAR");
    s.type_text("editada");
    s.keys(&["enter"]);
    s.keys(&["o"]);
    s.type_text("50");
    s.keys(&["enter", "l", "c"]);
    s.type_text("nueva");
    s.keys(&["enter", "j", "j", "j", "d", "d"]);
    s.command("w");
    s.sees("Revisar cambios");
    s.keys(&["enter"]);
    s.sees("Guardado: 3 cambios");
    let rows: Vec<String> = db.query(&format!("SELECT id || ' ' || name FROM public.{} ORDER BY id", ident(&table)), &[]).unwrap().iter().map(|r| r.get(0)).collect();
    assert_eq!(rows, ["1 editada", "2 fila 2", "4 fila 4", "5 fila 5", "50 nueva"]);

    // ^c keeps unsaved changes; without any it leaves.
    s.keys(&["d", "d"]);
    s.ctrl("c");
    s.sees("sin guardar: :w guarda");
    s.command("e!");
    s.sees("Cambios descartados");
    assert!(s.rt.shell_request.is_none());
    s.ctrl("c");
    assert!(s.rt.shell_request.is_some(), "^c without changes quits");

    db.batch_execute(&format!("DROP TABLE public.{}", ident(&table))).unwrap();
}
