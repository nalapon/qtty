//! ␣␣: the tables whose name matches what is typed, best first. The letters must appear in
//! order; consecutive letters and letters that start a word score higher, and a match in the
//! table name beats one that needs the schema.

use crate::db::catalog::{Catalog, Table};

/// At most this many matches are listed.
pub const LIMIT: usize = 50;

fn word_break(c: char) -> bool {
    matches!(c, '.' | '_' | '-') || c.is_whitespace()
}

/// How well `query` (lowercase, no spaces) runs through `text`; None when it doesn't.
fn score(query: &[char], text: &str) -> Option<f64> {
    let lower: Vec<char> = text.to_lowercase().chars().collect();
    let (mut total, mut at, mut run) = (0.0, 0usize, 0.0);
    for &ch in query {
        let i = at + lower[at..].iter().position(|&c| c == ch)?;
        run = if i == at && at > 0 { run + 1.0 } else { 0.0 };
        let word_start = i == 0 || word_break(lower[i - 1]);
        total += 1.0 + run * 2.0 + if word_start { 3.0 } else { 0.0 };
        at = i + 1;
    }
    // Between equal matches, the shorter name is the likelier one.
    Some(total - lower.len() as f64 * 0.01)
}

/// The tables matching `query`, best first; equal scores keep catalog order.
pub fn find<'a>(catalog: &'a Catalog, query: &str) -> Vec<&'a Table> {
    let q: Vec<char> = query.to_lowercase().chars().filter(|c| !c.is_whitespace()).collect();
    if q.is_empty() {
        return catalog.tables.iter().take(LIMIT).collect();
    }
    let mut scored: Vec<(&Table, f64)> = catalog
        .tables
        .iter()
        .filter_map(|table| {
            let by_name = score(&q, &table.name).map(|s| s + 2.0);
            let qualified = score(&q, &format!("{}.{}", table.schema, table.name));
            match (by_name, qualified) {
                (None, None) => None,
                (a, b) => Some((table, a.unwrap_or(f64::MIN).max(b.unwrap_or(f64::MIN)))),
            }
        })
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    scored.into_iter().take(LIMIT).map(|(t, _)| t).collect()
}

/// Which characters of `name` the query's letters land on, in order (for highlighting).
pub fn hits(query: &str, name: &str) -> Vec<bool> {
    let lower = query.to_lowercase();
    let mut q = lower.chars().filter(|c| !c.is_whitespace()).peekable();
    name.chars()
        .map(|c| {
            let hit = q.peek().is_some_and(|&want| c.to_lowercase().eq(std::iter::once(want)));
            if hit {
                q.next();
            }
            hit
        })
        .collect()
}
