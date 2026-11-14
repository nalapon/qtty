//! Reads a table one page at a time. Rows are ordered by the table's key and pages continue
//! from the last key seen (keyset), so going deep never scans skipped rows. Every value comes
//! back as PostgreSQL's own text output; NULL stays None.
//!
//! ```text
//! table with a key            ORDER BY key, WHERE (key) > (last seen)
//! table or matview without    the same with the physical row id (ctid)
//! view, foreign, partitioned  OFFSET, in whatever order the server returns
//! without a key
//! ```
//!
//! A view of the table narrows it with a condition (`:where`) and orders it by one column
//! first (`:sort`); the key still breaks ties, so keyset paging keeps working.

use std::sync::Arc;

use super::catalog::{Table, TableKind};
use super::sql::Query;

/// Where a row sits in the view's order: the sort value (when sorted), then the paging key.
pub type Key = Vec<Option<String>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sort {
    /// Column index.
    pub column: usize,
    pub desc: bool,
}

/// What the grid shows of a table: the rows matching `filter` (SQL as typed), in `sort` order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct View {
    pub filter: Option<String>,
    pub sort: Option<Sort>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Match {
    /// Some column's text contains `text`.
    Text { text: String, case_sensitive: bool },
    /// These columns hold these values: the row a foreign key points at.
    Equals { columns: Vec<usize>, values: Vec<String> },
}

impl Match {
    /// Text search as `/` does it: smartcase, like Vim's `smartcase`.
    pub fn text(text: &str) -> Match {
        Match::Text { text: text.to_owned(), case_sensitive: text != text.to_lowercase() }
    }

    /// Whether `value` contains this text match (false for `Equals`).
    pub fn found_in(&self, value: Option<&str>) -> bool {
        let (Match::Text { text, case_sensitive }, Some(value)) = (self, value) else { return false };
        if *case_sensitive { value.contains(text.as_str()) } else { value.to_lowercase().contains(&text.to_lowercase()) }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageRequest {
    First,
    Last,
    After(Key),
    Before(Key),
    /// OFFSET paging only. `limit` lets a backwards page stop right before the rows loaded.
    Offset { offset: usize, limit: usize },
    /// The first row matching after `from` (the last one before it, backwards; from the start
    /// or the end when None), followed by a page of the rows after it. No rows means no
    /// match. Keyset paging only.
    Seek { matching: Match, from: Option<Key>, backwards: bool },
}

#[derive(Debug, PartialEq, Eq)]
pub struct RowData {
    /// The row's place in the view's order; empty with OFFSET paging.
    pub key: Key,
    pub cells: Vec<Option<String>>,
}

/// Rows are shared between the buffer, jump history and changes, never copied.
pub type Row = Arc<RowData>;

#[derive(Debug)]
pub struct Page {
    /// In view order, whatever the direction of the request.
    pub rows: Vec<Row>,
    /// Fewer rows than asked for: there is nothing more in that direction.
    pub complete: bool,
}

pub const PAGE_SIZE: usize = 200;
/// Longer values are cut server-side; the UI shows them with an ellipsis.
pub const MAX_CELL: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paging {
    Keyset,
    Offset,
}

pub fn paging_of(table: &Table) -> Paging {
    if !table.key.is_empty() || matches!(table.kind, TableKind::Table | TableKind::MatView) { Paging::Keyset } else { Paging::Offset }
}

pub fn ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

pub fn literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

struct Term {
    expr: String,
    ty: String,
}

/// The paging key: the table's key, `ctid` for keyless tables, nothing with OFFSET paging.
fn key_of(table: &Table) -> Vec<Term> {
    if table.key.is_empty() {
        return if paging_of(table) == Paging::Keyset { vec![Term { expr: "ctid".into(), ty: "tid".into() }] } else { Vec::new() };
    }
    table.key.iter().filter_map(|&i| table.columns.get(i)).map(|c| Term { expr: ident(&c.name), ty: c.ty.clone() }).collect()
}

/// One read: which way, past which row, and which rows qualify.
struct Scan<'a> {
    /// In the view's order (backwards reads come back reversed).
    forward: bool,
    from: Option<&'a Key>,
    matching: Option<&'a Match>,
    offset: usize,
    limit: usize,
}

/// The SELECT for one scan of a view, with its parameters.
fn select(table: &Table, view: &View, scan: &Scan) -> Query {
    let mut q = Query::default();
    let key = key_of(table);
    let sort = view.sort.and_then(|s| table.columns.get(s.column)).map(|c| Term { expr: ident(&c.name), ty: c.ty.clone() });
    let mut terms: Vec<&Term> = sort.iter().collect();
    terms.extend(key.iter());
    let paging: &[&Term] = if key.is_empty() { &[] } else { &terms };
    // Ascending on the server: forward in the view unless the view is sorted descending.
    let ascending = scan.forward != view.sort.is_some_and(|s| s.desc);

    let mut conditions: Vec<String> = Vec::new();
    // On its own lines, so a `--` comment in it can't swallow the rest of the query.
    if let Some(filter) = &view.filter {
        conditions.push(format!("(\n{filter}\n)"));
    }
    if let Some(m) = scan.matching {
        conditions.push(matching(table, m, &mut q));
    }
    if let Some(from) = scan.from {
        conditions.push(beyond(sort.as_ref(), &key, from, ascending, &mut q));
    }

    let relation = format!("{}.{}", ident(&table.schema), ident(&table.name));
    let key_array = paging.iter().map(|t| format!("{}::text", t.expr)).collect::<Vec<_>>().join(", ");
    let cell_array = table.columns.iter().map(|c| format!("left({}::text, {})", ident(&c.name), MAX_CELL + 1)).collect::<Vec<_>>().join(", ");
    let filter = if conditions.is_empty() { String::new() } else { format!(" WHERE {}", conditions.join(" AND ")) };
    // PostgreSQL puts NULLs last going up and first going down, so a descending read is the
    // exact reverse of an ascending one; `beyond` relies on it.
    let dir = if ascending { "ASC" } else { "DESC" };
    let order = if terms.is_empty() { String::new() } else { format!(" ORDER BY {}", terms.iter().map(|t| format!("{} {dir}", t.expr)).collect::<Vec<_>>().join(", ")) };
    let offset = if scan.offset > 0 { format!(" OFFSET {}", scan.offset) } else { String::new() };
    q.text = format!(
        "SELECT ARRAY[{key_array}]::text[] AS key, ARRAY[{cell_array}]::text[] AS cells FROM {relation}{filter}{order}{offset} LIMIT {}",
        scan.limit
    );
    q
}

/// Rows past `from` going up (`greater`) or down the server order. The key itself is never
/// NULL; the sort value may be.
fn beyond(sort: Option<&Term>, key: &[Term], from: &Key, greater: bool, q: &mut Query) -> String {
    let op = if greater { ">" } else { "<" };
    let tuple = |terms: &[&Term], values: &[Option<String>], q: &mut Query| {
        let lhs = terms.iter().map(|t| t.expr.as_str()).collect::<Vec<_>>().join(", ");
        let rhs = terms.iter().enumerate().map(|(i, t)| q.param(values.get(i).cloned().flatten(), Some(&t.ty))).collect::<Vec<_>>().join(", ");
        format!("({lhs}) {op} ({rhs})")
    };
    let key_terms: Vec<&Term> = key.iter().collect();
    let Some(sort) = sort else { return tuple(&key_terms, from, q) };
    let (value, rest) = from.split_first().map_or((None, &[][..]), |(v, rest)| (v.as_ref(), rest));
    match value {
        None if greater => format!("({} IS NULL AND {})", sort.expr, tuple(&key_terms, rest, q)),
        None => format!("({} IS NOT NULL OR {})", sort.expr, tuple(&key_terms, rest, q)),
        Some(_) => {
            let mut all = vec![sort];
            all.extend(key_terms);
            let both = tuple(&all, from, q);
            if greater { format!("({both} OR {} IS NULL)", sort.expr) } else { both }
        }
    }
}

fn matching(table: &Table, m: &Match, q: &mut Query) -> String {
    match m {
        Match::Text { text, case_sensitive } => {
            if table.columns.is_empty() {
                return "false".into();
            }
            let fold = |expr: String| if *case_sensitive { expr } else { format!("lower({expr})") };
            let needle = fold(q.param(Some(text.clone()), Some("text")));
            let any = table.columns.iter().map(|c| format!("strpos({}, {needle}) > 0", fold(format!("{}::text", ident(&c.name))))).collect::<Vec<_>>();
            format!("({})", any.join(" OR "))
        }
        Match::Equals { columns, values } => {
            let cols: Vec<_> = columns.iter().filter_map(|&i| table.columns.get(i)).collect();
            let lhs = cols.iter().map(|c| ident(&c.name)).collect::<Vec<_>>().join(", ");
            let rhs = cols.iter().enumerate().map(|(i, c)| q.param(values.get(i).cloned(), Some(&c.ty))).collect::<Vec<_>>().join(", ");
            format!("({lhs}) = ({rhs})")
        }
    }
}

/// Reads one page.
pub fn fetch(client: &mut postgres::Client, table: &Table, view: &View, request: &PageRequest, limit: usize) -> Result<Page, postgres::Error> {
    let mut read = |scan: Scan| -> Result<Vec<Row>, postgres::Error> {
        let q = select(table, view, &scan);
        let rows = q.read(client)?;
        Ok(rows.into_iter().map(|r| Arc::new(RowData { key: r.get("key"), cells: r.get("cells") })).collect())
    };
    let forward = |rows: Vec<Row>, limit: usize| Page { complete: rows.len() < limit, rows };
    let backward = |mut rows: Vec<Row>, limit: usize| {
        let complete = rows.len() < limit;
        rows.reverse();
        Page { rows, complete }
    };
    fn scan(forward: bool, from: Option<&Key>, limit: usize) -> Scan<'_> {
        Scan { forward, from, matching: None, offset: 0, limit }
    }
    Ok(match request {
        PageRequest::First => forward(read(scan(true, None, limit))?, limit),
        PageRequest::Last => backward(read(scan(false, None, limit))?, limit),
        PageRequest::After(key) => forward(read(scan(true, Some(key), limit))?, limit),
        PageRequest::Before(key) => backward(read(scan(false, Some(key), limit))?, limit),
        PageRequest::Offset { offset, limit: max } => {
            let limit = limit.min(*max);
            forward(read(Scan { offset: *offset, ..scan(true, None, limit) })?, limit)
        }
        PageRequest::Seek { matching, from, backwards } => {
            let hit = read(Scan { matching: Some(matching), ..scan(!backwards, from.as_ref(), 1) })?;
            let Some(hit) = hit.into_iter().next() else { return Ok(Page { rows: Vec::new(), complete: true }) };
            let rest = limit.saturating_sub(1);
            let after = if rest == 0 { Vec::new() } else { read(scan(true, Some(&hit.key), rest))? };
            let complete = after.len() < rest;
            let mut rows = Vec::with_capacity(after.len() + 1);
            rows.push(hit);
            rows.extend(after);
            Page { rows, complete }
        }
    })
}

/// The row as the server has it now, cut like the grid; None when it is gone.
pub fn reread(client: &mut postgres::Client, table: &Table, row: &RowData) -> Result<Option<Row>, postgres::Error> {
    let values = table.key.iter().map(|&i| row.cells.get(i).cloned().flatten().unwrap_or_default()).collect();
    let request = PageRequest::Seek { matching: Match::Equals { columns: table.key.clone(), values }, from: None, backwards: false };
    Ok(fetch(client, table, &View::default(), &request, 1)?.rows.into_iter().next())
}
