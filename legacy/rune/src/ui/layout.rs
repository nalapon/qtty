//! The grid's measures, in cells: column widths, the header and gutter, and how many rows and
//! columns fit. The views draw with them and the keys get the same numbers (`viewport`).

use std::collections::HashMap;

use super::theme::M;
use crate::db::catalog::{Catalog, Column, Oid, Table, ValueKind};
use crate::state::workspace::{Viewport, Workspace};

/// The header's height in points. It is the window's titlebar too: the macOS traffic lights
/// sit inside it, centred.
pub const TITLEBAR: f32 = 32.0;
/// The table list's width, in cells.
pub const SIDEBAR: f32 = 28.0;
/// The change mark left of each row: `+ ~ - !`. The row's number comes after it.
pub const MARK: f32 = 2.0;
/// Column name, then its short type.
pub const HEAD_ROWS: f32 = 2.0;

fn column_width(column: &Column) -> f32 {
    let mut width: f32 = match column.kind {
        ValueKind::Number => 12.0,
        ValueKind::Bool => 8.0,
        ValueKind::Time => 26.0,
        ValueKind::Json => 32.0,
        ValueKind::Uuid => 38.0,
        ValueKind::Text => 24.0,
        ValueKind::Other => 18.0,
    };
    // Room for the whole value PostgreSQL prints: `2024-09-30 17:32:40.627633+00`.
    if column.ty.starts_with("timestamp") {
        width = 31.0;
    } else if column.ty == "date" {
        width = 12.0;
    } else if column.ty.starts_with("time") {
        width = 17.0;
    }
    let sized = column.ty.strip_prefix("character varying(").or_else(|| column.ty.strip_prefix("character("));
    if let Some(n) = sized.and_then(|s| s.trim_end_matches(')').parse::<f32>().ok()) {
        width = (n + 3.0).clamp(7.0, 32.0);
    }
    // Room for the header: the name, its key or FK mark and padding.
    let header = column.name.chars().count() as f32 + 5.0;
    width.max(header).min(40.0)
}

/// Every column's width, in cells: a width dragged by hand, or one from its type and name.
pub fn column_widths(table: &Table, dragged: &HashMap<(Oid, usize), f32>) -> Vec<f32> {
    table.columns.iter().enumerate().map(|(i, c)| dragged.get(&(table.oid, i)).copied().unwrap_or_else(|| column_width(c))).collect()
}

/// Width of the row numbers, in cells: the digits of the last row loaded and a space.
pub fn number_width(ws: &Workspace) -> f32 {
    let last = ws.buffer.base.unwrap_or(0) + ws.buffer.rows.len();
    last.to_string().len().max(3) as f32 + 1.0
}

/// How much of the grid fits in `size` (points), under the header and the pinned new rows.
pub fn viewport(catalog: &Catalog, ws: &Workspace, size: [f32; 2], m: M) -> Viewport {
    let widths = ws.table(catalog).map(|t| column_widths(t, &ws.widths)).unwrap_or_default();
    let pinned = ws.new_rows().len();
    let body = size[1] - m.rows(HEAD_ROWS) - m.hair;
    let rows = ((body / m.rh).floor() as isize - pinned as isize).max(1) as usize;
    let avail = size[0] / m.cw - MARK - number_width(ws) - widths.first().copied().unwrap_or(0.0);
    Viewport { rows, avail, widths }
}
