//! How the workspace reads: how values print, the status line, the key hints, the help, the
//! row sheet's order and the review of pending changes. The views only lay these out.

use rune::Color;

use super::theme::Theme;
use crate::config::Env;
use crate::db::catalog::{Catalog, Table, TableKind, ValueKind};
use crate::db::edits;
use crate::db::rows::MAX_CELL;
use crate::domain::change_set::{ChangeSet, Pending, RowChange};
use crate::state::workspace::{Focus, Mode, Prefix, SHEET_SECTIONS, Workspace, sheet_order, sheet_section};

/// 1.234.567, as Spanish writes it.
pub fn num(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(ch);
    }
    out
}

/// 1.2k, 3.4M: row counts in tight spaces.
pub fn compact(n: f64) -> String {
    if n < 1000.0 {
        format!("{}", n.round())
    } else if n < 1_000_000.0 {
        if n < 10_000.0 { format!("{:.1}k", n / 1000.0) } else { format!("{:.0}k", n / 1000.0) }
    } else if n < 10_000_000.0 {
        format!("{:.1}M", n / 1_000_000.0)
    } else {
        format!("{:.0}M", n / 1_000_000.0)
    }
}

pub fn env_label(env: Env, t: &Theme) -> (&'static str, Color) {
    match env {
        Env::Local => ("LOCAL", t.local),
        Env::Staging => ("STAGING", t.warn),
        Env::Prod => ("PROD", t.danger),
    }
}

/// What a cell shows: the outer None is a new row's DEFAULT, the inner one NULL. One line,
/// cut where the server cut it.
pub fn display(value: Option<Option<&str>>) -> String {
    match value {
        None => "default".into(),
        Some(None) => "∅".into(),
        Some(Some(v)) => {
            let mut line: String = if v.chars().count() > MAX_CELL { v.chars().take(MAX_CELL).chain(std::iter::once('…')).collect() } else { v.to_owned() };
            if line.contains('\n') {
                line = line.replace("\r\n", " ↵ ").replace('\n', " ↵ ");
            }
            line
        }
    }
}

/// Why a table could never be edited, shown next to it.
pub fn lock_label(table: &Table) -> Option<&'static str> {
    match table.kind {
        TableKind::View => Some("vista"),
        TableKind::MatView => Some("vista mat."),
        _ if table.key.is_empty() => Some("sin clave"),
        _ => None,
    }
}

pub fn value_color(t: &Theme, table: &Table, col: usize, value: Option<&str>) -> Color {
    let Some(column) = table.columns.get(col).filter(|_| value.is_some()) else { return t.faint };
    if column.references.is_some() {
        return t.fk;
    }
    match column.kind {
        ValueKind::Number => t.number,
        ValueKind::Bool => t.boolean,
        ValueKind::Time => t.time,
        ValueKind::Json => t.json,
        _ => t.text,
    }
}

/// A short type for a column header: `int4`, `varchar(80)`, `tstz`.
pub fn short_type(ty: &str) -> String {
    let short = [
        ("character varying", "varchar"),
        ("timestamp with time zone", "tstz"),
        ("timestamp without time zone", "timestamp"),
        ("time without time zone", "time"),
        ("double precision", "float8"),
        ("integer", "int4"),
        ("bigint", "int8"),
        ("smallint", "int2"),
        ("boolean", "bool"),
        ("character", "char"),
    ];
    for (long, s) in short {
        if let Some(rest) = ty.strip_prefix(long) {
            return format!("{s}{rest}");
        }
    }
    ty.to_owned()
}

// ── Status line and hints ───────────────────────────────────────────────────

pub fn mode_label(ws: &Workspace) -> &'static str {
    match ws.mode {
        Mode::Command | Mode::Unlock => "COMANDO",
        Mode::Search => "BUSCAR",
        Mode::Edit(_) => "EDITAR",
        Mode::Visual { .. } => "VISUAL",
        Mode::Review { .. } => "REVISAR",
        _ if ws.sheet => "FICHA",
        _ => "NORMAL",
    }
}

/// "fila 12 de ≈1.2k", "última fila", "fila nueva", or empty when the position is unknown.
pub fn position_text(catalog: &Catalog, ws: &Workspace) -> String {
    if ws.row < 0 {
        return "fila nueva".into();
    }
    if ws.buffer.rows.is_empty() {
        return String::new();
    }
    let exact = ws.buffer.exact_count();
    // The estimate is for the whole table; a filtered view only has a count once it is all in memory.
    let estimate = if ws.view.filter.is_none() { ws.table(catalog).and_then(|t| t.estimate) } else { None };
    let from_end = ws.buffer.rows.len() as isize - ws.row;
    let place = match ws.position() {
        Some(at) => format!("fila {}", num(at)),
        None if !ws.buffer.at_end => return String::new(),
        None if from_end == 1 => "última fila".into(),
        None => format!("fila {} desde el final", num(from_end as usize)),
    };
    match (exact, estimate) {
        (Some(total), _) => format!("{place} de {}", num(total)),
        (None, Some(total)) => format!("{place} de ≈{}", compact(total)),
        _ => place,
    }
}

/// The open view's filter and order, as the status line shows them.
pub fn view_text(catalog: &Catalog, ws: &Workspace) -> (Option<String>, Option<String>) {
    let filter = ws.view.filter.as_ref().map(|w| format!("where {}", w.split_whitespace().collect::<Vec<_>>().join(" ")));
    let sort = ws.view.sort.and_then(|s| {
        let column = ws.table(catalog)?.columns.get(s.column)?;
        Some(format!("orden {} {}", column.name, if s.desc { "↓" } else { "↑" }))
    });
    (filter, sort)
}

pub type Hint = (&'static str, &'static str);

/// The keys for what is on screen, most useful first.
pub fn hints(catalog: &Catalog, ws: &Workspace) -> Vec<Hint> {
    if ws.focus == Focus::Tables && ws.sidebar {
        return vec![("j k", "tabla"), ("⏎", "ver datos"), ("Tab", "ir a datos"), ("␣ e", "ocultar tablas"), ("?", "ayuda")];
    }
    if ws.buffer.pending.is_some() {
        return vec![("esc", "cancelar la lectura"), ("?", "ayuda")];
    }
    if matches!(ws.mode, Mode::Visual { .. }) {
        return vec![("j k", "ampliar"), ("d", "borrar las filas"), ("esc", "salir")];
    }
    if ws.sheet {
        return vec![("j k", "campo"), ("h l", "fila"), ("gd", "ir"), ("y", "copiar"), ("esc", "cerrar")];
    }
    let table = ws.table(catalog);
    let mut items = Vec::new();
    if !ws.changes.is_empty() {
        items.push((":w", "guardar"));
    }
    if table.is_some_and(|t| t.foreign_keys.iter().any(|fk| fk.columns.contains(&ws.col))) {
        items.push(("gd", "ir"));
    }
    if table.is_some_and(|t| !catalog.incoming(t.oid).is_empty()) {
        items.push(("gr", "refs"));
    }
    if ws.search.is_some() {
        items.push(("n N", "siguiente"));
    }
    if !ws.back.is_empty() {
        items.push(("^o", "volver"));
    }
    items.extend([("K", "ficha"), ("␣␣", "tabla"), ("?", "ayuda")]);
    items
}

pub fn changes_text(n: usize) -> String {
    format!("{n} {}", if n == 1 { "cambio" } else { "cambios" })
}

/// The pending changes by kind, as the status line counts them: ~ edited, + new, - deleted,
/// ! with a problem.
pub fn change_counts(changes: &ChangeSet) -> String {
    let (mut edited, mut added, mut deleted, mut bad) = (0, 0, 0, 0);
    for (_, p) in changes.iter() {
        if !p.invalid.is_empty() || p.refused.is_some() || p.conflict {
            bad += 1;
        }
        match p.change {
            RowChange::Update { .. } => edited += 1,
            RowChange::Insert { .. } => added += 1,
            RowChange::Delete { .. } => deleted += 1,
        }
    }
    [("~", edited), ("+", added), ("-", deleted), ("!", bad)].iter().filter(|(_, n)| *n > 0).map(|(m, n)| format!("{m}{n}")).collect::<Vec<_>>().join(" ")
}

// ── Pop-up content ──────────────────────────────────────────────────────────

pub fn which_key(prefix: Prefix) -> (&'static str, &'static [Hint]) {
    match prefix {
        Prefix::G => ("g", &[("g", "primera fila"), ("d", "seguir la clave foránea"), ("r", "filas que apuntan aquí"), ("t", "tabla siguiente"), ("T", "tabla anterior")]),
        Prefix::Space => ("␣", &[("␣", "buscar tabla"), ("n", "poner NULL"), ("d", "poner DEFAULT (fila nueva)"), ("e", "mostrar / ocultar tablas"), ("?", "todos los atajos")]),
        Prefix::D => ("d", &[("d", "borrar la fila (otra vez: recuperarla)")]),
        Prefix::None => ("", &[]),
    }
}

pub const HELP: [(&str, &[Hint]); 7] = [
    ("Moverse", &[("h j k l", "celda"), ("w b", "5 columnas →/←"), ("0 $", "primera / última columna"), ("gg G", "primera / última fila"), ("^d ^u", "media página"), ("^f ^b", "página entera")]),
    ("Tablas", &[("␣ ␣", "buscar una tabla"), ("Tab", "lista ↔ datos"), ("j k", "tabla (en la lista)"), ("gt gT", "tabla siguiente / anterior"), ("␣ e", "mostrar / ocultar la lista")]),
    ("Relaciones", &[("gd", "ir a la fila a la que apunta"), ("gr", "filas que apuntan a esta"), ("^o ^i", "atrás / adelante")]),
    ("Buscar y filtrar", &[("/texto", "buscar en todas las columnas"), ("n N", "siguiente / anterior"), (":where", "condición SQL (vacío la quita)"), (":sort", "columna [desc] (vacío la quita)"), ("R", "actualizar sin moverte"), (":e", "leer desde el principio"), ("esc", "cancelar la lectura")]),
    ("Fila", &[("K", "ficha de la fila"), ("h l", "fila anterior / siguiente"), ("y", "copiar la celda")]),
    ("Editar", &[("i ⏎  c", "editar / reescribir la celda"), ("o", "fila nueva"), ("dd", "borrar la fila"), ("V … d", "borrar varias filas"), ("␣ n  ␣ d", "NULL / DEFAULT"), ("u", "deshacer"), (":w", "revisar y guardar"), (":e!", "descartar todo"), (":unlock", "editar en prod")]),
    ("General", &[(":connections", "cambiar de conexión"), (":q", "salir (:q! sin guardar)"), ("^c", "salir"), (":theme", "grafito, tinta o papel"), ("?", "esta ayuda"), ("esc", "cerrar")]),
];

/// A human name for the row: the first name-like text column, else its key.
pub fn title_of(table: &Table, cells: &[Option<String>]) -> String {
    let name_like = |n: &str| ["name", "title", "email", "code", "slug"].iter().any(|s| n == *s || n.ends_with(&format!("_{s}")));
    let named = table.columns.iter().position(|c| name_like(&c.name) && c.kind == ValueKind::Text);
    let any_text = || table.columns.iter().enumerate().position(|(i, c)| c.kind == ValueKind::Text && !table.key.contains(&i));
    if let Some(v) = named.or_else(any_text).and_then(|i| cells.get(i)).and_then(|v| v.as_deref()).filter(|v| !v.is_empty()) {
        return display(Some(Some(v)));
    }
    let key = table.key.iter().map(|&i| format!("{} {}", table.columns[i].name, cells.get(i).and_then(|v| v.as_deref()).unwrap_or(""))).collect::<Vec<_>>().join(" · ");
    if key.is_empty() { "Fila".into() } else { key }
}

pub enum SheetEntry {
    Section(&'static str),
    Attr(usize),
}

/// The row sheet's lines: section headings and attributes in sheet order.
pub fn sheet_entries(table: &Table) -> Vec<SheetEntry> {
    let mut out = Vec::new();
    let mut last = usize::MAX;
    for col in sheet_order(table) {
        let section = sheet_section(table, col);
        if section != last {
            out.push(SheetEntry::Section(SHEET_SECTIONS[section]));
            last = section;
        }
        out.push(SheetEntry::Attr(col));
    }
    out
}

/// One line of the :w review.
pub enum ReviewLine {
    Table(String),
    Change { mark: &'static str, kind: ChangeKind, label: String, detail: String },
    Note { danger: bool, text: String },
    SqlTitle(String),
    Sql(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Insert,
    Update,
    Delete,
}

/// Every change grouped by table, then the SQL the save runs.
pub fn review_lines(catalog: &Catalog, changes: &ChangeSet) -> Vec<ReviewLine> {
    let mut lines = Vec::new();
    let mut tables: Vec<u32> = Vec::new();
    for (_, p) in changes.iter() {
        if !tables.contains(&p.table) {
            tables.push(p.table);
        }
    }
    for oid in tables {
        let Some(table) = catalog.table(oid) else { continue };
        let entries: Vec<_> = changes.iter().filter(|(_, p)| p.table == oid).collect();
        lines.push(ReviewLine::Table(format!("{} · {}", table.qualified(), changes_text(entries.len()))));
        for (_, pending) in entries {
            change_lines(table, pending, &mut lines);
        }
    }
    let statements = edits::statements(catalog, changes);
    let n = statements.len();
    lines.push(ReviewLine::SqlTitle(format!("SQL · {n} {} en una transacción", if n == 1 { "sentencia" } else { "sentencias" })));
    lines.extend(statements.into_iter().map(|s| ReviewLine::Sql(s.display)));
    lines
}

fn change_lines(table: &Table, pending: &Pending, lines: &mut Vec<ReviewLine>) {
    let name = |c: usize| table.columns.get(c).map_or("?", |c| c.name.as_str());
    let shown = |v: Option<&str>| display(Some(v));
    let (mark, kind, label, detail) = match &pending.change {
        RowChange::Insert { cells } => {
            let detail = cells.iter().map(|(&c, v)| format!("{} = {}", name(c), shown(v.as_deref()))).collect::<Vec<_>>().join("   ");
            ("+", ChangeKind::Insert, "fila nueva".to_owned(), if detail.is_empty() { "todo por defecto".into() } else { detail })
        }
        RowChange::Update { original, cells } => {
            let key = table.key.iter().map(|&i| format!("{} {}", name(i), shown(original.cells.get(i).and_then(|v| v.as_deref())))).collect::<Vec<_>>().join(", ");
            let detail = cells.iter().map(|(&c, v)| format!("{}: {} → {}", name(c), shown(original.cells.get(c).and_then(|v| v.as_deref())), shown(v.as_deref()))).collect::<Vec<_>>().join("   ");
            ("~", ChangeKind::Update, key, detail)
        }
        RowChange::Delete { original } => {
            let key = table.key.iter().map(|&i| format!("{} {}", name(i), shown(original.cells.get(i).and_then(|v| v.as_deref())))).collect::<Vec<_>>().join(", ");
            ("-", ChangeKind::Delete, key, "se borra".to_owned())
        }
    };
    let bad = !pending.invalid.is_empty() || pending.refused.is_some();
    lines.push(ReviewLine::Change { mark: if bad { "!" } else { mark }, kind, label, detail });
    for (&c, message) in &pending.invalid {
        lines.push(ReviewLine::Note { danger: true, text: format!("{}: {message}", name(c)) });
    }
    if let Some(refused) = &pending.refused {
        lines.push(ReviewLine::Note { danger: true, text: refused.clone() });
    }
    if pending.conflict {
        lines.push(ReviewLine::Note { danger: false, text: "cambió en el servidor: se guarda encima de lo que ves ahora".into() });
    }
}
