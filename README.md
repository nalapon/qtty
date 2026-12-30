# qtty

qtty is a PostgreSQL client written in [Blood](https://github.com/anomalyco/blood). Use the native window, run `qtty --tui` in a terminal or use `--headless` to control a session over JSON Lines. `:theme grafito|tinta|papel` picks one of the three themes and remembers it.

## Why build this?

I needed a better pgAdmin client, so I built it myself.

## Connections

**Use test databases only.** qtty uses [Blood pg](https://github.com/anomalyco/blood/blob/v0.0.28/pkg/pg/README.md) for the PostgreSQL protocol. Blood marks its TLS and cryptography, including SCRAM authentication, as unaudited and unsuitable for production.

The driver connects over IPv4 TCP. It supports SCRAM-SHA-256 and TLS 1.3. MD5 authentication, Unix sockets, IPv6-only hosts and client certificates are unsupported. Both `require` and `verify-full` check the server identity and certificate chain against system roots. `verify-full` also requires a DNS name. A server with an untrusted certificate will fail to connect.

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
- `options` is optional: server settings for the whole session (`"-c app.role=admin"`). Use it for settings a session needs from the first query, such as one a row-level security policy reads. In a URL: `?options=-c%20app.role%3Dadmin`.
- `aws` is optional, for RDS with IAM authentication: `{ "profile": "dev", "region": "eu-west-1" }` (`region` defaults to the profile's). On each connect qtty runs `aws rds generate-db-auth-token` with that AWS CLI profile and uses the token as the password, without writing it to disk. The active session retains connection settings in memory for cancellation. If the SSO session has expired, the error says to run `aws sso login --profile …`.
- The password never goes in the file. qtty looks for it in the system keychain, then checks `PGPASSWORD` and the pgpass file at `~/.pgpass`, on Windows `%APPDATA%\postgresql\pgpass.conf` (or `$PGPASSFILE`). Both interactive modes prompt for missing credentials and store a successful password for a saved profile. Set `QTTY_NO_KEYCHAIN=1` to disable keychain access. URLs never save passwords. On Unix, restrict the password file to its owner with `chmod 600`.
- Every session opens with `default_transaction_read_only`: reads (and any `:where`) never write. Only saving asks for a `READ WRITE` transaction.
- A `prod` connection opens locked: editing is off and saving doesn't ask for `READ WRITE`, so PostgreSQL would reject any write. `:unlock` asks you to type the database name and unlocks until the session closes.

## Terminal

`qtty --tui` opens the connection picker. Pass a profile or URL to connect directly, for example `qtty --tui pagila`. Press `Tab` to enter the grid, `?` for help and `:q` then Enter to quit. Use an interactive terminal at least 32 columns wide and 8 rows tall. Below 68 columns, Tab switches between the list and the grid to save space.

The window and terminal share the keys below, the connection settings, themes, edit history and SQL review. In the terminal you can also use Page Up and Page Down, Alt-Left and Alt-Right for history (some terminals send Tab for Ctrl-I), and `[` and `]` to pan long lines in panels. Mouse actions need a terminal with mouse reporting.

Paste with your terminal's paste shortcut. With bracketed paste, qtty inserts the text only in an active input field. Copy uses `pbcopy` locally on macOS, and OSC 52 elsewhere, including SSH. Remote clipboard access depends on terminal and multiplexer settings. Set `NO_COLOR=1` for monochrome.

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
| `y` | copy the cell to the system clipboard |
| `/text`, `n N` | search every column (on the server; case-sensitive only if you type capitals) |
| `:where <SQL condition>` | filter; bare `:where` removes it |
| `:sort <column> [desc]` | sort; bare `:sort` goes back to key order |
| `gd` | go to the row the foreign key points to |
| `gr` | rows in other tables that point to this one |
| `^o ^i` | back and forward through jumps (`gd`, `gr`, `␣ ␣`, searches, `gg G`) |
| `esc` | cancel the current read (PostgreSQL cancels the query) |
| `R` | read the table again, staying on the row |
| `:e` | read the table again from the first row |
| `i` `⏎` / `c` | edit the cell / retype it; `esc` or `⏎` leaves it as a pending change |
| `o` | new row (pinned at the top of the grid) |
| `dd`, `V … d` | mark rows for deletion (`dd` again restores it) |
| `␣ n`, `␣ d` | NULL; DEFAULT in new rows |
| `u` | undo the last pending change |
| `:w` | review the changes and the SQL; `⏎` saves everything in one transaction |
| `:e!` | discard all changes |
| `:unlock` | edit on a prod connection |
| `:connections` | close this session and pick another connection (refuses with unsaved changes) |
| `:theme <name>` | `grafito`, `tinta` or `papel` |
| `:q`, `:q!`, `^c` | quit (`:q`, `^c` and closing the window refuse with unsaved changes) |

While editing, PostgreSQL checks each value when you leave the cell and marks it red if it doesn't fit the type; `:w` won't save until it's fixed. On save, each UPDATE and DELETE checks the row key, table OID and PostgreSQL row version (`xmin`). If someone changed it, nothing is saved: the row reloads with its current values, your changes stay on top marked in amber, and the next `:w` saves them over that.

Tables without a primary key (or a unique NOT NULL key), views and foreign tables are read-only: without a key the row can't be found again.

## For agents

Run `target/qtty --headless` with a profile name or a PostgreSQL URL. Without a target, send `profiles` and then `connect`. No window opens. Keep stdin open to reuse the connection, selection and pending changes.

```bash
target/qtty --headless pagila <<'JSON'
{"op":"open","table":"public.actor"}
{"op":"where","text":"actor_id < 5","limit":2}
{"op":"edit","row":0,"column":"first_name","text":"Ada"}
{"op":"review"}
{"op":"discard"}
{"op":"quit"}
JSON
```

Each line returns `ok`, `pending`, `locked` and either `data` or `error`. Failures have a stable `code` such as `password_required`, `read_only`, `invalid_value`, `review_required` or `conflict`. The `sqlstate` field holds the PostgreSQL error code when available and an empty string otherwise. Read `target/qtty --help` for operations. Rows and relation indexes start at zero. Use `schema` for column names and links, `rows` for the current page and `value` for a complete editable cell. Values are PostgreSQL text or JSON null. The response limit controls how many rows are serialized from a page of up to 200 rows. New rows appear first and change the visible indexes.

Check each reply before sending another command. An invalid edit stays pending until you correct, undo or discard it. Review returns SQL and its parameters in execution order. Only send `save` after inspecting that plan. It applies the exact reviewed SQL and arguments once. A new edit or a failed save requires another review. After a conflict, the affected statement includes the current database row or null if it disappeared. End of input discards pending changes and exits with a failure status.

A nonlocal URL opens locked. For a production profile, send `unlock` with the database name in `text`. Filters are SQL expressions. Use a PostgreSQL role with the privileges the agent needs. The client lock and read-only transactions cannot replace server permissions.

## Build and run

Install the pinned toolchain with `blood toolchain install 0.0.28`. The PostgreSQL driver builds with Blood. On macOS install ImageMagick for the app icon. On Linux the build needs Clang, pkg-config, libsecret and Blood's native UI libraries. The Linux desktop uses wgpu-native. Windows builds use MSVC.

```bash
scripts/build.sh
target/qtty                          # pick a saved connection
target/qtty --tui                    # same picker in the terminal
scripts/db-up.sh                     # start the local PostgreSQL 18 instance
target/qtty postgres://postgres:qtty@127.0.0.1:54329/pagila
scripts/check.sh                     # VM and native tests, checks, lint, build and protocol tests
scripts/macos-app.sh "$PWD/target"    # build target/qtty.app on macOS
```

Without a destination, `scripts/macos-app.sh` installs in `/Applications`. For scripted desktop interaction, pass `--script events.json --tree screen.json`. The script is an array of key, text, tap, wheel or wait events. Replay is synchronous. To confirm a save, render the review with a `wait` event before sending Enter again. Consecutive Enter events in the same batch cannot confirm it. The tree describes the current Blood screen. `--snap screen.png` also needs a working graphics backend.

## Development

Run the following checks without a database. The VM replays a failing sequence with `blood test --replay TOKEN`. The allocation budget covers pending row lookups after indexing.

```bash
blood test --engine vm --tag core
blood test --engine vm --tag core --fuzz 10s
blood test --engine native --tag offline
blood bench -k pending --samples 9
blood profile qtty.main --alloc -- --headless </dev/null
```

With the Docker database running, use `scripts/check.sh` for the full suite. For AddressSanitizer, run `QTTY_NO_KEYCHAIN=1 PGPASSFILE=/dev/null blood test --engine native --asan --skip-tag core` with an isolated `QTTY_CONFIG_DIR`.

- Use the Docker databases only. Integration tests require Python 3 and Docker. The independent SQL checks run `psql` inside `qtty-postgres-1`. The check script isolates configuration, pgpass and keychain access. For manual checks set `QTTY_CONFIG_DIR` and `PGPASSFILE` to temporary paths and `QTTY_NO_KEYCHAIN=1`. Stop PostgreSQL with `docker stop qtty-postgres-1`.
- Pagila exercises browsing and editing. The synthetic `catalogo` database has 1,236 tables and 43,292 columns, including three tables with a million rows.
- All three modes share the session, catalog, paging and edit code under `blood/`. The initial catalog fetches relation names and loads metadata on demand. Paging uses keys, physical row IDs or offsets. Reads preview the first 1,001 characters per cell.
- The terminal and window share the input handler and worker. Blood's `terminal.Screen` encodes changed cells. A wake channel lets the terminal sleep between input, resize events and worker responses.
- The native window draws the visible grid. A worker handles PostgreSQL calls and batches input before publishing a screen. The worker owns the active Blood connection. Cancelling a read opens a second connection with the same credentials and checks the backend PID, start time and role before calling `pg_cancel_backend`. This requires a free connection slot. The C code in `native/credentials.c` accesses OS credential stores and checks password file permissions.
- The session tests use the `Database` and `Login` services to run offline. Integration tests supply the live driver. `tests/agent.py` drives the compiled binary through pipes and checks the scripted desktop.
- The former Rust client and its tests are preserved in `legacy/rune/` for comparison.
- Keep `--version` in `blood/main.blood` in sync with `package.blood`.
