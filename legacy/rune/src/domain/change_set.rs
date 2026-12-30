//! Changes made but not saved yet, across every table. Rows are identified by their key as it
//! was read, so a change survives scrolling, reloads and sorting; new rows get an id of their
//! own. `db::edits` turns a change set into SQL.
//!
//! Values are text for PostgreSQL to read as the column's type; None is NULL. A new row leaves
//! out the columns that take their DEFAULT.

use std::collections::BTreeMap;

use indexmap::IndexMap;

use crate::db::catalog::{Oid, Table};
use crate::db::rows::Row;

/// Column → value, in the order they were set.
pub type Cells = IndexMap<usize, Option<String>>;

#[derive(Clone, Debug, PartialEq)]
pub enum RowChange {
    /// Cells changed in a row as it was read (`original`, for the conflict check).
    Update { original: Row, cells: Cells },
    Delete { original: Row },
    Insert { cells: Cells },
}

impl RowChange {
    /// The value this change sets in a column; None when it leaves the column alone.
    pub fn cell(&self, col: usize) -> Option<Option<&str>> {
        match self {
            RowChange::Delete { .. } => None,
            RowChange::Update { cells, .. } | RowChange::Insert { cells } => cells.get(&col).map(Option::as_deref),
        }
    }

    pub fn is_insert(&self) -> bool {
        matches!(self, RowChange::Insert { .. })
    }

    pub fn is_delete(&self) -> bool {
        matches!(self, RowChange::Delete { .. })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    pub table: Oid,
    pub change: RowChange,
    /// Values the server won't read as their column's type, by column.
    pub invalid: BTreeMap<usize, String>,
    /// Changed on the server since it was read; reloaded, so the next save writes over what
    /// is on screen.
    pub conflict: bool,
    /// Why the server refused this change at the last save.
    pub refused: Option<String>,
}

impl Pending {
    fn new(table: Oid, change: RowChange) -> Pending {
        Pending { table, change, invalid: BTreeMap::new(), conflict: false, refused: None }
    }
}

/// By row id, in the order the changes were made.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChangeSet(IndexMap<String, Pending>);

/// `oid:[key values]` for a row read from the table.
pub fn row_id(table: &Table, row: &Row) -> String {
    let key: Vec<Option<&str>> = table.key.iter().map(|&i| row.cells.get(i).and_then(Option::as_deref)).collect();
    format!("{}:{}", table.oid, serde_json::to_string(&key).unwrap_or_default())
}

/// `oid:+n` for the n-th new row.
pub fn new_row_id(table: &Table, n: usize) -> String {
    format!("{}:+{n}", table.oid)
}

impl ChangeSet {
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn get(&self, id: &str) -> Option<&Pending> {
        self.0.get(id)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &Pending)> {
        self.0.iter()
    }

    fn put(&mut self, id: &str, pending: Option<Pending>) {
        match pending {
            Some(p) => {
                self.0.insert(id.to_owned(), p);
            }
            None => {
                self.0.shift_remove(id);
            }
        }
    }

    /// Sets one cell of a read row (`original`) or of a new row (`original` None). Setting a
    /// cell back to what was read drops it.
    pub fn set_cell(&mut self, table: &Table, id: &str, original: Option<&Row>, col: usize, value: Option<String>) {
        let current = self.0.get(id);
        if current.is_some_and(|p| p.change.is_delete()) {
            return;
        }
        let mut next = current.cloned().unwrap_or_else(|| Pending::new(table.oid, RowChange::Insert { cells: Cells::new() }));
        next.table = table.oid;
        next.invalid.remove(&col);
        next.refused = None;
        let Some(original) = original else {
            let mut cells = match &current.map(|p| &p.change) {
                Some(RowChange::Insert { cells }) => cells.clone(),
                _ => Cells::new(),
            };
            cells.insert(col, value);
            next.change = RowChange::Insert { cells };
            return self.put(id, Some(next));
        };
        let mut cells = match current.map(|p| &p.change) {
            Some(RowChange::Update { cells, .. }) => cells.clone(),
            _ => Cells::new(),
        };
        if original.cells.get(col).cloned().flatten() == value {
            cells.shift_remove(&col);
        } else {
            cells.insert(col, value);
        }
        if cells.is_empty() {
            return self.put(id, None);
        }
        next.change = RowChange::Update { original: original.clone(), cells };
        self.put(id, Some(next));
    }

    /// ␣d on a new row: the column goes back to its DEFAULT.
    pub fn set_default(&mut self, id: &str, col: usize) {
        if let Some(Pending { change: RowChange::Insert { cells }, invalid, .. }) = self.0.get_mut(id) {
            cells.shift_remove(&col);
            invalid.remove(&col);
        }
    }

    pub fn insert(&mut self, table: &Table, id: &str) {
        self.put(id, Some(Pending::new(table.oid, RowChange::Insert { cells: Cells::new() })));
    }

    /// dd: marks a read row for deletion, or unmarks it; a new row just goes away.
    pub fn toggle_delete(&mut self, table: &Table, id: &str, original: Option<&Row>) {
        let current = self.0.get(id).map(|p| &p.change);
        match (original, current) {
            (None, _) | (_, Some(RowChange::Insert { .. } | RowChange::Delete { .. })) => self.put(id, None),
            (Some(original), _) => self.put(id, Some(Pending::new(table.oid, RowChange::Delete { original: original.clone() }))),
        }
    }

    /// The server's verdict on a value: None when it reads as the column's type. Ignored if
    /// the cell changed since.
    pub fn checked(&mut self, id: &str, col: usize, value: Option<&str>, problem: Option<String>) {
        let Some(p) = self.0.get_mut(id) else { return };
        if p.change.cell(col) != Some(value) {
            return;
        }
        match problem {
            Some(problem) => {
                p.invalid.insert(col, problem);
            }
            None => {
                p.invalid.remove(&col);
            }
        }
    }

    /// After a conflict: what the server has now becomes the row to write over; a row that is
    /// gone drops its change.
    pub fn rebase(&mut self, id: &str, now: Option<&Row>) {
        let Some(p) = self.0.get_mut(id) else { return };
        if p.change.is_insert() {
            return;
        }
        let Some(now) = now else { return self.put(id, None) };
        p.change = match std::mem::replace(&mut p.change, RowChange::Insert { cells: Cells::new() }) {
            RowChange::Update { cells, .. } => RowChange::Update { original: now.clone(), cells },
            _ => RowChange::Delete { original: now.clone() },
        };
        p.conflict = true;
    }

    pub fn refuse(&mut self, id: &str, message: &str) {
        if let Some(p) = self.0.get_mut(id) {
            p.refused = Some(message.to_owned());
        }
    }

    /// New rows of a table, in the order they were added.
    pub fn inserts_of(&self, table: Oid) -> impl Iterator<Item = (&String, &Pending)> {
        self.0.iter().filter(move |(_, p)| p.table == table && p.change.is_insert())
    }

    pub fn has_invalid(&self) -> bool {
        self.0.values().any(|p| !p.invalid.is_empty())
    }
}
