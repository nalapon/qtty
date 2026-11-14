//! The database's shape, read once from pg_catalog on connect: schemas, tables, views,
//! columns, the key used to identify rows, and foreign keys both ways.

use std::collections::HashMap;

pub type Oid = u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableKind {
    Table,
    Partitioned,
    View,
    MatView,
    Foreign,
}

/// How a column's values read, for colour, alignment and width.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueKind {
    Number,
    Bool,
    Time,
    Json,
    Uuid,
    Text,
    Other,
}

impl ValueKind {
    pub fn of(ty: &str) -> ValueKind {
        let starts = |prefixes: &[&str]| prefixes.iter().any(|p| ty == *p || ty.starts_with(&format!("{p}(")) || ty.starts_with(&format!("{p} ")) || ty.starts_with(&format!("{p}[")));
        if starts(&["smallint", "integer", "bigint", "numeric", "real", "double precision", "money"]) {
            ValueKind::Number
        } else if ty == "boolean" {
            ValueKind::Bool
        } else if starts(&["timestamp", "date", "time", "interval"]) {
            ValueKind::Time
        } else if ty == "json" || ty == "jsonb" {
            ValueKind::Json
        } else if ty == "uuid" {
            ValueKind::Uuid
        } else if starts(&["text", "character", "citext", "name"]) {
            ValueKind::Text
        } else {
            ValueKind::Other
        }
    }
}

#[derive(Clone, Debug)]
pub struct Column {
    pub name: String,
    /// As PostgreSQL prints it, e.g. `character varying(80)`.
    pub ty: String,
    pub kind: ValueKind,
    pub nullable: bool,
    pub default_expr: Option<String>,
    pub identity: bool,
    pub generated: bool,
    /// Set when the column alone is a foreign key: the table it points at and its column.
    pub references: Option<(Oid, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ForeignKey {
    pub columns: Vec<usize>,
    pub table: Oid,
    pub target_columns: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Table {
    pub oid: Oid,
    pub schema: String,
    pub name: String,
    pub kind: TableKind,
    /// `pg_class.reltuples`; None until the table has been analyzed.
    pub estimate: Option<f64>,
    pub columns: Vec<Column>,
    /// Column indexes of the primary key, or of a unique key whose columns are all NOT NULL.
    /// Empty when there is none.
    pub key: Vec<usize>,
    pub foreign_keys: Vec<ForeignKey>,
}

impl Table {
    pub fn qualified(&self) -> String {
        format!("{}.{}", self.schema, self.name)
    }

    /// Why the table can't take changes, or None when it can. A row is found again by its
    /// key, so it needs one.
    pub fn why_read_only(&self) -> Option<&'static str> {
        match self.kind {
            TableKind::View => Some("es una vista"),
            TableKind::MatView => Some("es una vista materializada"),
            TableKind::Foreign => Some("es una tabla externa"),
            _ if self.key.is_empty() => Some("no tiene clave primaria ni única con NOT NULL"),
            _ => None,
        }
    }

    pub fn column_index(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|c| c.name == name)
    }
}

#[derive(Clone, Debug)]
pub struct Incoming {
    pub table: Oid,
    pub foreign_key: ForeignKey,
}

#[derive(Debug, Default)]
pub struct Catalog {
    /// Sorted by schema, then name.
    pub tables: Vec<Table>,
    by_oid: HashMap<Oid, usize>,
    /// Foreign keys in other tables that point at this one.
    pub incoming: HashMap<Oid, Vec<Incoming>>,
    pub column_count: usize,
}

impl Catalog {
    pub fn table(&self, oid: Oid) -> Option<&Table> {
        self.by_oid.get(&oid).map(|&i| &self.tables[i])
    }

    pub fn position(&self, oid: Oid) -> Option<usize> {
        self.by_oid.get(&oid).copied()
    }

    pub fn incoming(&self, oid: Oid) -> &[Incoming] {
        self.incoming.get(&oid).map_or(&[], Vec::as_slice)
    }
}

// Partitions are hidden: their parent shows the rows.
const VISIBLE: &str = r"c.relkind IN ('r','p','v','m','f') AND NOT c.relispartition
  AND n.nspname <> 'information_schema' AND n.nspname NOT LIKE 'pg\_%'";

pub fn relations_sql() -> String {
    format!(
        "SELECT c.oid, n.nspname::text AS schema, c.relname::text AS name, c.relkind::text AS kind, c.reltuples::float8 AS estimate
FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
WHERE {VISIBLE}
ORDER BY n.nspname, c.relname"
    )
}

pub fn columns_sql() -> String {
    format!(
        "SELECT a.attrelid AS oid, a.attname::text AS name, format_type(a.atttypid, a.atttypmod) AS type,
       NOT a.attnotnull AS nullable, pg_get_expr(d.adbin, d.adrelid) AS default_expr,
       a.attidentity <> '' AS identity, a.attgenerated <> '' AS generated
FROM pg_attribute a
JOIN pg_class c ON c.oid = a.attrelid JOIN pg_namespace n ON n.oid = c.relnamespace
LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
WHERE a.attnum > 0 AND NOT a.attisdropped AND {VISIBLE}
ORDER BY a.attrelid, a.attnum"
    )
}

fn attnames(rel: &str, keys: &str) -> String {
    format!(
        "ARRAY(SELECT a.attname::text FROM unnest({keys}) WITH ORDINALITY k(num, i)
     JOIN pg_attribute a ON a.attrelid = {rel} AND a.attnum = k.num ORDER BY k.i)"
    )
}

pub fn constraints_sql() -> String {
    format!(
        "SELECT con.conrelid AS oid, con.contype::text AS kind, {} AS columns,
       con.confrelid AS target, {} AS target_columns
FROM pg_constraint con JOIN pg_class c ON c.oid = con.conrelid JOIN pg_namespace n ON n.oid = c.relnamespace
WHERE con.contype IN ('p','u','f') AND {VISIBLE}
ORDER BY con.conrelid, con.contype, con.conname",
        attnames("con.conrelid", "con.conkey"),
        attnames("con.confrelid", "con.confkey"),
    )
}

pub struct RelationRow {
    pub oid: Oid,
    pub schema: String,
    pub name: String,
    pub kind: String,
    pub estimate: f64,
}

pub struct ColumnRow {
    pub oid: Oid,
    pub name: String,
    pub ty: String,
    pub nullable: bool,
    pub default_expr: Option<String>,
    pub identity: bool,
    pub generated: bool,
}

pub struct ConstraintRow {
    pub oid: Oid,
    pub kind: String,
    pub columns: Vec<String>,
    pub target: Oid,
    pub target_columns: Vec<String>,
}

/// Builds the catalog from the three queries' rows (each ordered by relation).
pub fn build(relations: Vec<RelationRow>, column_rows: Vec<ColumnRow>, constraints: Vec<ConstraintRow>) -> Catalog {
    let column_count = column_rows.len();
    let mut columns_of: HashMap<Oid, Vec<ColumnRow>> = HashMap::new();
    for row in column_rows {
        columns_of.entry(row.oid).or_default().push(row);
    }
    let mut constraints_of: HashMap<Oid, Vec<ConstraintRow>> = HashMap::new();
    for row in constraints {
        constraints_of.entry(row.oid).or_default().push(row);
    }

    let tables: Vec<Table> = relations
        .into_iter()
        .map(|rel| {
            let cols = columns_of.remove(&rel.oid).unwrap_or_default();
            let index: HashMap<&str, usize> = cols.iter().enumerate().map(|(i, c)| (c.name.as_str(), i)).collect();
            let indexes = |names: &[String]| names.iter().filter_map(|n| index.get(n.as_str()).copied()).collect::<Vec<_>>();
            let own = constraints_of.remove(&rel.oid).unwrap_or_default();
            let primary = own.iter().find(|c| c.kind == "p");
            let unique = own.iter().find(|c| c.kind == "u" && c.columns.iter().all(|n| index.get(n.as_str()).is_some_and(|&i| !cols[i].nullable)));
            let foreign_keys: Vec<ForeignKey> = own
                .iter()
                .filter(|c| c.kind == "f")
                .map(|c| ForeignKey { columns: indexes(&c.columns), table: c.target, target_columns: c.target_columns.clone() })
                .collect();
            let key = primary.or(unique).map(|c| indexes(&c.columns)).unwrap_or_default();
            let columns = cols
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    let single = foreign_keys.iter().find(|fk| fk.columns.len() == 1 && fk.columns[0] == i);
                    Column {
                        name: c.name.clone(),
                        kind: ValueKind::of(&c.ty),
                        ty: c.ty.clone(),
                        nullable: c.nullable,
                        default_expr: c.default_expr.clone(),
                        identity: c.identity,
                        generated: c.generated,
                        references: single.map(|fk| (fk.table, fk.target_columns.first().cloned().unwrap_or_default())),
                    }
                })
                .collect();
            Table {
                oid: rel.oid,
                schema: rel.schema,
                name: rel.name,
                kind: match rel.kind.as_str() {
                    "p" => TableKind::Partitioned,
                    "v" => TableKind::View,
                    "m" => TableKind::MatView,
                    "f" => TableKind::Foreign,
                    _ => TableKind::Table,
                },
                estimate: (rel.estimate >= 0.0).then_some(rel.estimate),
                columns,
                key,
                foreign_keys,
            }
        })
        .collect();

    let by_oid = tables.iter().enumerate().map(|(i, t)| (t.oid, i)).collect();
    let mut incoming: HashMap<Oid, Vec<Incoming>> = HashMap::new();
    for table in &tables {
        for fk in &table.foreign_keys {
            incoming.entry(fk.table).or_default().push(Incoming { table: table.oid, foreign_key: fk.clone() });
        }
    }
    Catalog { tables, by_oid, incoming, column_count }
}
