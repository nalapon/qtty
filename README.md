# qtty

qtty is a PostgreSQL client driven by Vim keys. The same interface runs in three places:

- in a terminal that speaks the Kitty graphics protocol (Kitty, Ghostty), drawn in pixels;
- in any other terminal (Terminal.app, tmux, SSH, Linux consoles), on its character grid;
- in a native window: `qtty --window`, or when started outside a terminal. On Windows it always opens a window.

`--cells` uses the character grid even where Kitty graphics work. `:theme grafito|tinta|papel` picks one of the three themes and remembers it.

## Why build this?

I needed a better pgAdmin client, so I built it myself.

## Connections

In `~/.config/qtty/connections.json`, on Windows `%APPDATA%\qtty\connections.json` (or in `$QTTY_CONFIG_DIR`):

```json
{
  "connections": [
    { "id": "pagila", "name": "Pagila", "env": "local", "host": "127.0.0.1", "port": 54329, "database": "pagila", "user": "postgres" }
  ]
}
```

- `env` is `local`, `staging` or `prod` and sets the header colour.
- `sslmode` (`disable`, `require`, `verify-full`) is optional: `disable` on localhost, `require` otherwise.
- The password never goes in the file. qtty looks for it in the system keychain, then in the pgpass file, where PostgreSQL looks for it: `~/.pgpass`, on Windows `%APPDATA%\postgresql\pgpass.conf` (or `$PGPASSFILE`). If it isn't there, qtty asks for it and saves it in the keychain. URLs never save anything.
- Every session opens with `default_transaction_read_only`: reads (and any `:where`) never write. Only saving asks for a `READ WRITE` transaction.
- A `prod` connection opens locked: editing is off and saving doesn't ask for `READ WRITE`, so PostgreSQL would reject any write. `:unlock` asks you to type the database name and unlocks until the session closes.

## Keys

`?` shows them all. The mouse helps too: a press on a cell or a table goes there, a double press edits the cell, the wheel scrolls, dragging a column header's right edge sets its width (a double press there gives it back), and a press outside a panel closes it.

| | |
|---|---|
| `h j k l`, `w b`, `0 $` | move between cells and columns |
| `gg G`, `^d ^u`, `^f ^b` | start and end of the table, half page, page |
| `Tab` | table list ↔ data (shows the list if hidden) |
| `␣ e` | hide or show the table list |
| `gt gT` | next or previous table |
| `␣ ␣` | find a table by name |
| `K` | row sheet (a modal with the whole row and its relations): `j k` attributes, `h l` rows, `esc` closes |
| `y` | copy the cell (to the system clipboard; in a terminal also through OSC 52, so it works over SSH) |
| `/text`, `n N` | search every column (on the server; case-sensitive only if you type capitals) |
| `:where <SQL condition>` | filter; bare `:where` removes it |
| `:sort <column> [desc]` | sort; bare `:sort` goes back to key order |
| `gd` | go to the row the foreign key points to |
| `gr` | rows in other tables that point to this one |
| `^o ^i` | back and forward through jumps (`gd`, `gr`, `␣ ␣`, searches, `gg G`) |
| `esc` | cancel the current read (PostgreSQL cancels the query) |
| `:e` | read the table again |
| `i` `⏎` / `c` | edit the cell / retype it; `esc` or `⏎` leaves it as a pending change |
| `o` | new row (pinned at the top of the grid) |
| `dd`, `V … d` | mark rows for deletion (`dd` again restores it) |
| `␣ n`, `␣ d` | NULL; DEFAULT in new rows |
| `u` | undo the last pending change |
| `:w` | review the changes and the SQL; `⏎` saves everything in one transaction |
| `:e!` | discard all changes |
| `:unlock` | edit on a prod connection |
| `:theme <name>` | `grafito`, `tinta` or `papel` |
| `:q`, `:q!`, `^c` | quit (`:q` and `^c` refuse with unsaved changes; `^\` in a terminal always quits) |

While editing, PostgreSQL checks each value when you leave the cell and marks it red if it doesn't fit the type; `:w` won't save until it's fixed. On save, each UPDATE and DELETE checks the row is still as it was read. If someone changed it, nothing is saved: the row reloads with its current values, your changes stay on top marked in amber, and the next `:w` saves them over that.

Tables without a primary key (or a unique NOT NULL key), views and foreign tables are read-only: without a key the row can't be found again.

## For agents

qtty is a PostgreSQL client driven by Vim-style keys. It browses, searches and edits tables, and saves pending changes in one transaction after a review panel. It is written in Rust on [Rune](https://github.com/nalapon/rune) (a fork of anomalyco/rune), which draws one view tree in a window, through the Kitty graphics protocol, or on a terminal's character grid.

### Stack

| | |
|---|---|
| Language | Rust, pinned in `rust-toolchain.toml` (Rune's toolchain) |
| UI | Rune, from the fork on GitHub pinned to a commit (`rev` in Cargo.toml) |
| PostgreSQL driver | `postgres` (sync, on threads of its own); `postgres-native-tls` for TLS |
| Passwords | `keyring` (macOS Keychain, Windows Credential Manager, Secret Service), then pgpass |
| Tests | `cargo test`: `tests/db.rs` (integration) and `tests/e2e.rs` (the real app in Rune's headless runtime); `cargo-mutants` for mutation testing |
| Dev database | PostgreSQL 18 in Docker (`scripts/db-up.sh`; no Compose required) |

### Where it draws

`src/main.rs` picks:

- In a terminal (stdin and stdout are TTYs, on Unix): Rune's `--term`, which asks the terminal for Kitty graphics and draws pixels there, or else its character grid.
- `--cells`: the character grid. `--window`, Windows, or no terminal: a native window.
- Rune's own flags pass through: `--snap out.png`, `--tree`, `--script`, `--term [zlib|base64|shm|cells]`, `--term-stats`.

Every size in the views is in cells (`ui::theme::M`): one cell of the grid, about 8×22 points in pixels. What a character grid can't draw (shadows, radius, hairlines) only exists in pixels, so the three look alike.

### Install

Requirements: Rust (rustup installs the pinned toolchain) and Docker for the dev database and tests. On Linux, `libxkbcommon-dev libwayland-dev libdbus-1-dev pkg-config`.

```bash
scripts/db-up.sh          # PostgreSQL on 127.0.0.1:54329, password "qtty", databases pagila and catalogo
cargo run --release -- postgres://postgres:qtty@127.0.0.1:54329/pagila
cargo run --release       # pick a saved connection
cargo install --path . --root ~/.local   # `qtty` in ~/.local/bin
```

Cargo fetches Rune at the commit in Cargo.toml. To bump it, push to the fork and change `rev` in all five places (Rune and the four crates it patches). To build against a local checkout at `../rune` while changing Rune, add `.cargo/config.toml` (ignored by git):

```toml
[patch."https://github.com/nalapon/rune"]
rune = { path = "../rune/crates/rune" }
wgpu-hal = { path = "../rune/vendor/wgpu-hal" }
winit = { path = "../rune/vendor/winit" }
parley_engine = { path = "../rune/vendor/parley_engine" }
accesskit_windows = { path = "../rune/vendor/accesskit_windows" }
```

`catalogo` is a synthetic database for testing at scale: 1,236 tables, 43,292 columns, tables up to 250 columns wide and three with a million rows.

### Commands

| Command | What it does |
|---|---|
| `cargo run --release -- [target] [--window\|--cells]` | run from source |
| `cargo test --test db` | integration: catalog, paging, filter, sort, search, save, conflicts, read-only, cancellation |
| `cargo test --test e2e` | the real app, headless: browse, follow keys, edit, save, quit |
| `cargo clippy --all-targets -- -D warnings` | lints, as CI runs them |
| `cargo mutants --file src/db/rows.rs --file src/db/catalog.rs --file src/db/edits.rs -- --test db` | mutation testing of reading and saving |
| `cargo build --release --features tooling` | a release build that takes Rune's headless flags (`--snap`, `--tree`, `--script`) |
| `scripts/db-up.sh` / `docker stop qtty-postgres-1` | start or stop the dev database |

Tests need `scripts/db-up.sh`. `qtty --version` prints the version and where the build can draw, e.g. `qtty 0.2.0 (window, kitty, cells)`.

### Testing without touching the user's setup

- Only connect to the Docker database. Never to real databases.
- Point config and passwords at temporary places: `QTTY_CONFIG_DIR=/tmp/… PGPASSFILE=/tmp/…`. Don't write to the user's keychain or `~/.config/qtty`.
- Don't commit `target/` or any binary.

### Layout

```
src/
  main.rs           arguments, where to draw, startup
  app.rs            screens, connecting, running commands; answers from other threads arrive through the Inbox
  config/           profiles (connections.json, postgres:// URLs), keychain and pgpass, settings.json
  db/               session (two connections on threads), catalog, paged reading, saving, SQL parameters
  domain/           pending changes (ChangeSet)
  state/            workspace state, rows in memory, table finder
  keys/             rune keys → names; vim.rs: names and mouse actions → state changes + commands
  ui/               the views: theme (three themes, cell metrics), grid, row sheet, overlays, workspace
tests/              db.rs (integration), e2e.rs (headless app)
scripts/            db-up.sh, entitlements.plist (macOS signing)
docker/initdb/      SQL that seeds pagila and catalogo
```

### Performance

- Pages are read by key (keyset), 200 rows at a time, at most 2,000 rows in memory; reads go out in one round trip (`query_typed`, no separate prepare).
- A newer read cancels the running one on the server; reads queued behind it are skipped.
- The catalog's three queries run on both connections at once.
- The grid builds only the rows and columns on screen, and each row is memoised on what it shows: moving the cursor rebuilds two rows.
- An idle app draws nothing; in a terminal only the changed rectangles (Kitty) or cells (grid) are sent.

### Safety model

- Every session opens with `default_transaction_read_only`. Only saving asks for a `READ WRITE` transaction.
- A connection with `env: "prod"` opens locked; `:unlock` asks for the database name. A `postgres://` URL counts as prod unless the host is localhost.
- Saving runs DELETE, UPDATE and INSERT in one transaction. Each UPDATE and DELETE checks the row still holds the values that were read; if not, everything rolls back and the row is marked as a conflict.
- Tables without a primary key (or a unique NOT NULL key), views and foreign tables are read-only.

### CI and releases

GitHub Actions, in `.github/workflows/`. Every job builds with `--locked`: Rune comes from the commit in Cargo.toml and Cargo.lock.

| Workflow | When | What |
|---|---|---|
| `ci` | push to `main`, pull requests | clippy, integration and e2e on Linux against Docker PostgreSQL; builds the executables |
| `release` | push of a `v*` tag | builds the executables (signed if secrets exist) and publishes a GitHub Release with `qtty-macos-arm64`, `qtty-linux-x64` and `qtty-windows-x64.exe` |
| `mutation` | Mondays and on demand | cargo-mutants; the report is an artifact |
| `build` | called by `ci` and `release` | builds on macOS, Linux and Windows and checks `--version` |

To release: bump `version` in `Cargo.toml`, commit, then `git tag v0.2.0 && git push --tags`. The tag must match `Cargo.toml`.

Signing turns on only when these repository secrets exist:

- macOS (Developer ID and notarization): `MACOS_CERTIFICATE` (base64 .p12), `MACOS_CERTIFICATE_PASSWORD`, `MACOS_SIGNING_IDENTITY`, `APPLE_API_KEY` (base64 .p8), `APPLE_API_KEY_ID`, `APPLE_API_ISSUER`. Hardened-runtime entitlements are in `scripts/entitlements.plist`.
- Windows: `WINDOWS_CERTIFICATE` (base64 .pfx) and `WINDOWS_CERTIFICATE_PASSWORD`.

Without them the binaries are unsigned: on macOS remove the warning with `xattr -d com.apple.quarantine qtty`; on Windows SmartScreen asks for confirmation.
