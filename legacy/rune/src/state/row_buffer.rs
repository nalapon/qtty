//! The slice of a table held in memory: a contiguous run of rows that grows a page at a time in
//! either direction and drops rows from the far end past `MAX_ROWS`. The workspace decides when
//! to ask for pages and applies the answers.

use crate::db::rows::{PAGE_SIZE, Page, PageRequest, Row};

/// A read in flight: its request, and the id its answer comes back with.
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    pub id: u64,
    pub request: PageRequest,
    /// R: the rows on screen stay until the answer replaces them; the position of its first row.
    pub reload: Option<Option<usize>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RowBuffer {
    pub rows: Vec<Row>,
    /// Position of `rows[0]` in the table, when known (0 = first row).
    pub base: Option<usize>,
    pub at_start: bool,
    pub at_end: bool,
    /// The read in flight. Answers to any other read are stale and ignored.
    pub pending: Option<Pending>,
    pub error: Option<String>,
}

pub const MAX_ROWS: usize = 2000;

impl Default for RowBuffer {
    fn default() -> Self {
        RowBuffer { rows: Vec::new(), base: Some(0), at_start: true, at_end: false, pending: None, error: None }
    }
}

impl RowBuffer {
    /// Exact row count, once both ends have been seen with nothing dropped.
    pub fn exact_count(&self) -> Option<usize> {
        (self.at_start && self.at_end && self.base == Some(0)).then_some(self.rows.len())
    }

    /// Start over at one end of the table.
    pub fn reset(pending: Pending) -> RowBuffer {
        RowBuffer { at_start: false, base: None, pending: Some(pending), ..RowBuffer::default() }
    }

    /// The next page after the last row, or None when there is none or one is coming.
    pub fn next_request(&self, offset_paging: bool) -> Option<PageRequest> {
        if self.pending.is_some() || self.error.is_some() || self.at_end {
            return None;
        }
        if offset_paging {
            return self.base.map(|base| PageRequest::Offset { offset: base + self.rows.len(), limit: PAGE_SIZE });
        }
        Some(self.rows.last().map_or(PageRequest::First, |last| PageRequest::After(last.key.clone())))
    }

    /// The page before the first row, or None when there is none or one is coming.
    pub fn previous_request(&self, offset_paging: bool) -> Option<PageRequest> {
        if self.pending.is_some() || self.error.is_some() || self.at_start {
            return None;
        }
        if offset_paging {
            let base = self.base?;
            let offset = base.saturating_sub(PAGE_SIZE);
            return Some(PageRequest::Offset { offset, limit: base - offset });
        }
        Some(self.rows.first().map_or(PageRequest::Last, |first| PageRequest::Before(first.key.clone())))
    }

    pub fn failed(&mut self, message: impl Into<String>) {
        self.pending = None;
        self.error = Some(message.into());
    }

    /// Adds a page; returns how far existing indexes moved (rows added in front move forward,
    /// rows dropped from the front move back).
    pub fn apply(&mut self, request: &PageRequest, page: Page) -> isize {
        self.pending = None;
        self.error = None;
        match request {
            PageRequest::First => {
                (self.rows, self.base, self.at_start, self.at_end) = (page.rows, Some(0), true, page.complete);
                0
            }
            PageRequest::Last => {
                let complete = page.complete;
                (self.rows, self.base, self.at_start, self.at_end) = (page.rows, complete.then_some(0), complete, true);
                0
            }
            PageRequest::After(_) => self.append(page),
            PageRequest::Before(_) => {
                let base = if page.complete { Some(0) } else { self.base.map(|b| b.saturating_sub(page.rows.len())) };
                self.prepend(page, base)
            }
            PageRequest::Offset { offset, .. } => match self.base {
                Some(base) if *offset < base => {
                    let complete = *offset == 0;
                    self.prepend(Page { complete, ..page }, Some(*offset))
                }
                _ => self.append(page),
            },
            // Starts over at the match, somewhere in the middle of the table.
            PageRequest::Seek { .. } => {
                (self.rows, self.base, self.at_start, self.at_end) = (page.rows, None, false, page.complete);
                0
            }
        }
    }

    fn append(&mut self, page: Page) -> isize {
        self.rows.extend(page.rows);
        let drop = self.rows.len().saturating_sub(MAX_ROWS);
        self.rows.drain(..drop);
        self.base = self.base.map(|b| b + drop);
        self.at_start &= drop == 0;
        self.at_end = page.complete;
        -(drop as isize)
    }

    fn prepend(&mut self, page: Page, base: Option<usize>) -> isize {
        let added = page.rows.len();
        let mut rows = page.rows;
        rows.append(&mut self.rows);
        let kept = rows.len().min(MAX_ROWS);
        let dropped = rows.len() > kept;
        rows.truncate(kept);
        self.rows = rows;
        self.base = base;
        self.at_start = page.complete;
        self.at_end &= !dropped;
        added as isize
    }
}
