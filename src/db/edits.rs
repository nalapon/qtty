//! Writing: a change set becomes DELETE, UPDATE and INSERT statements, saved in one
//! transaction. UPDATE and DELETE only touch the row if it still holds what was read (the
//! touched columns for an UPDATE, the whole row for a DELETE); otherwise nothing is saved and
//! the rows are reported as conflicts.
//!
//! Values bind untyped, so PostgreSQL reads them as the column's type with the same rules as
//! any INSERT or UPDATE (a value too long for varchar(n) fails, not cut).

use super::catalog::{Catalog, Table};
use super::rows::{MAX_CELL, RowData, ident, literal};
use super::sql::{Query, describe};
use crate::domain::change_set::{ChangeSet, RowChange};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Delete,
    Update,
    Insert,
}

#[derive(Debug)]
pub struct Statement {
    /// Row id of the change it saves.
    pub id: String,
    pub kind: Kind,
    pub query: Query,
    /// The statement with its values written in, for the review.
    pub display: String,
}

/// Why a save wrote nothing.
#[derive(Debug, PartialEq)]
pub enum SaveError {
    /// Rows that changed on the server since they were read.
    Conflict(Vec<String>),
    /// The server refused a statement (`id`) or the transaction (`id` None).
    Refused { id: Option<String>, message: String },
}

/// SQL text with its values kept apart until it is rendered.
enum Part {
    Sql(String),
    /// A value; `ty` casts it, None leaves it for the server to type.
    Value { value: Option<String>, ty: Option<String> },
}

fn sql(s: impl Into<String>) -> Part {
    Part::Sql(s.into())
}

fn render(id: &str, kind: Kind, parts: Vec<Part>) -> Statement {
    let mut query = Query::default();
    let mut display = String::new();
    for part in parts {
        match part {
            Part::Sql(s) => {
                query.text.push_str(&s);
                display.push_str(&s);
            }
            Part::Value { value, ty } => {
                display.push_str(&value.as_deref().map_or_else(|| "NULL".to_owned(), literal));
                let placeholder = query.param(value, ty.as_deref());
                query.text.push_str(&placeholder);
            }
        }
    }
    Statement { id: id.to_owned(), kind, query, display }
}

fn relation(table: &Table) -> String {
    format!("{}.{}", ident(&table.schema), ident(&table.name))
}

fn column(table: &Table, col: usize) -> String {
    ident(table.columns.get(col).map_or("", |c| c.name.as_str()))
}

/// `WHERE (key) = (values read)` plus, for each of `cols`, "still holds what was read".
fn same_row(table: &Table, original: &RowData, cols: impl IntoIterator<Item = usize>) -> Vec<Part> {
    let cell = |i: usize| original.cells.get(i).cloned().flatten();
    let mut parts = vec![sql(format!(" WHERE ({}) = (", table.key.iter().map(|&i| column(table, i)).collect::<Vec<_>>().join(", ")))];
    for (n, &i) in table.key.iter().enumerate() {
        if n > 0 {
            parts.push(sql(", "));
        }
        parts.push(Part::Value { value: cell(i), ty: Some(table.columns.get(i).map_or("text", |c| c.ty.as_str()).to_owned()) });
    }
    parts.push(sql(")"));
    // Compared as the grid read them: text, cut where the grid cuts.
    for c in cols {
        parts.push(sql(format!(" AND left({}::text, {}) IS NOT DISTINCT FROM ", column(table, c), MAX_CELL + 1)));
        parts.push(Part::Value { value: cell(c), ty: Some("text".into()) });
    }
    parts
}

/// A value to write: untyped, or a plain NULL.
fn value(v: &Option<String>) -> Part {
    match v {
        None => sql("NULL"),
        Some(v) => Part::Value { value: Some(v.clone()), ty: None },
    }
}

fn statement_of(table: &Table, id: &str, change: &RowChange) -> Statement {
    let from = relation(table);
    match change {
        RowChange::Delete { original } => {
            let mut parts = vec![sql(format!("DELETE FROM {from}"))];
            parts.extend(same_row(table, original, 0..table.columns.len()));
            parts.push(sql(" RETURNING 1"));
            render(id, Kind::Delete, parts)
        }
        RowChange::Update { original, cells } => {
            let mut parts = vec![sql(format!("UPDATE {from} SET "))];
            for (n, (&col, v)) in cells.iter().enumerate() {
                parts.push(sql(format!("{}{} = ", if n > 0 { ", " } else { "" }, column(table, col))));
                parts.push(value(v));
            }
            parts.extend(same_row(table, original, cells.keys().copied()));
            parts.push(sql(" RETURNING 1"));
            render(id, Kind::Update, parts)
        }
        RowChange::Insert { cells } if cells.is_empty() => render(id, Kind::Insert, vec![sql(format!("INSERT INTO {from} DEFAULT VALUES"))]),
        RowChange::Insert { cells } => {
            let names = cells.keys().map(|&c| column(table, c)).collect::<Vec<_>>().join(", ");
            let mut parts = vec![sql(format!("INSERT INTO {from} ({names}) VALUES ("))];
            for (n, v) in cells.values().enumerate() {
                if n > 0 {
                    parts.push(sql(", "));
                }
                parts.push(value(v));
            }
            parts.push(sql(")"));
            render(id, Kind::Insert, parts)
        }
    }
}

/// What a save runs, in order: deletes, updates, inserts.
pub fn statements(catalog: &Catalog, changes: &ChangeSet) -> Vec<Statement> {
    let mut out: Vec<Statement> = changes.iter().filter_map(|(id, p)| catalog.table(p.table).map(|t| statement_of(t, id, &p.change))).collect();
    out.sort_by_key(|s| s.kind);
    out
}

/// Runs the statements in one transaction. Sessions start every transaction read-only, so only
/// `writable` asks for READ WRITE: a locked session's save is refused by the server.
pub fn save(client: &mut postgres::Client, statements: &[Statement], writable: bool) -> Result<(), SaveError> {
    let mut tx = client.transaction().map_err(refused(None))?;
    if writable {
        tx.batch_execute("SET TRANSACTION READ WRITE").map_err(refused(None))?;
    }
    let mut conflicts = Vec::new();
    for s in statements {
        let rows = s.query.run(&mut tx).map_err(refused(Some(&s.id)))?;
        if s.kind != Kind::Insert && rows.len() != 1 {
            conflicts.push(s.id.clone());
        }
    }
    if !conflicts.is_empty() {
        // Dropping the transaction rolls it back.
        return Err(SaveError::Conflict(conflicts));
    }
    tx.commit().map_err(refused(None))
}

fn refused(id: Option<&str>) -> impl Fn(postgres::Error) -> SaveError + '_ {
    move |e| SaveError::Refused { id: id.map(str::to_owned), message: describe(&e) }
}

/// Whether PostgreSQL reads `text` as `ty`: None if it does, its complaint if not.
pub fn check(client: &mut postgres::Client, ty: &str, text: &str) -> Option<String> {
    let mut q = Query::default();
    q.text = format!("SELECT {}", q.param(Some(text.to_owned()), Some(ty)));
    q.read(client).err().map(|e| describe(&e))
}

/// A whole value, for editing one the grid shows cut. None when the row is gone.
pub fn full_value(client: &mut postgres::Client, table: &Table, original: &RowData, col: usize) -> Result<Option<Option<String>>, postgres::Error> {
    let mut parts = vec![sql(format!("SELECT {}::text AS value FROM {}", column(table, col), relation(table)))];
    parts.extend(same_row(table, original, []));
    let statement = render("", Kind::Update, parts);
    let rows = statement.query.read(client)?;
    Ok(rows.first().map(|r| r.get::<_, Option<String>>("value")))
}
