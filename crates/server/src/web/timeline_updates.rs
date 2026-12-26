//! Conditional HTML reads for the built-in live timelines. Always start with
//! the same authorized, ordered rows as a normal navigation. The browser's
//! hint can save rendering work but cannot select any additional post.
use std::hash::{DefaultHasher, Hash, Hasher};

use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use maud::{Html, html};
use plamenu_db::status::Status;

pub(super) struct Head {
    pub revision: String,
    pub prepend: bool,
}

impl Head {
    /// Only ungrouped arrivals can be spliced safely. Re-render the page for
    /// replies, boosts, changed ordering, edits, gaps or a missing anchor.
    pub fn read(
        rows: &mut Vec<Status>,
        headers: &HeaderMap,
        viewer: Option<i64>,
        cursor: Option<i64>,
    ) -> Option<Self> {
        let mut head = Self {
            revision: String::new(),
            prepend: false,
        };
        if viewer.is_none() || cursor.is_some() {
            return Some(head);
        }
        let keys = rows
            .iter()
            .map(|row| {
                let mut hash = DefaultHasher::new();
                (row.id, row.updated_at, row.edited_at).hash(&mut hash);
                format!("{:016x}", hash.finish())
            })
            .collect::<Vec<_>>();
        head.revision = keys.join(",");
        if keys.is_empty() {
            head.revision.push('-');
        }
        let Some(previous) = headers.get("x-plamenu-head").and_then(|v| v.to_str().ok()) else {
            return Some(head);
        };
        if previous == head.revision {
            return None;
        }
        if let Some(count) = prefix(&keys, previous, super::pages::LIMIT)
            && rows[..count]
                .iter()
                .all(|row| row.reblog_of_id.is_none() && row.in_reply_to_id.is_none())
        {
            rows.truncate(count);
            head.prepend = true;
        }
        Some(head)
    }

    pub fn unchanged() -> Response {
        (
            StatusCode::NO_CONTENT,
            [("cache-control", "private, no-store")],
        )
            .into_response()
    }

    /// A transient fragment has no navigation chrome or independent pager.
    pub fn fragment(&self, viewer: &str, feed: &Html) -> Response {
        let body = html! {
            body data-viewer=(viewer) {
                main.app-main {
                    section.column data-live-head=(self.revision) data-prepend {
                        (feed)
                    }
                }
            }
        };
        ([("cache-control", "private, no-store")], body).into_response()
    }
}

fn prefix(keys: &[String], previous: &str, limit: i64) -> Option<usize> {
    // If the page isn't full, the old tail must still be present. Otherwise
    // a deletion and an arrival in the same burst could leave a stale card.
    if i64::try_from(keys.len()).ok() != Some(limit) && !keys.join(",").ends_with(previous) {
        return None;
    }
    let first = previous.split(',').next()?;
    let count = keys.iter().position(|k| k == first)?;
    let suffix = &keys[count..];
    (count > 0
        && suffix
            .iter()
            .map(String::as_str)
            .eq(previous.split(',').take(suffix.len())))
    .then_some(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_splice_a_contiguous_prefix() {
        let keys = ["a", "b", "c"].map(str::to_owned);
        assert_eq!(prefix(&keys, "b,c", 20), Some(1));
        assert_eq!(prefix(&keys, "c,d,e", 3), Some(2));
        for previous in ["-", "d,e,f", "a,c", "b,d", "b", "b,c,d"] {
            assert_eq!(prefix(&keys, previous, 20), None);
        }
    }
}
