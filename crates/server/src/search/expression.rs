//! PostgreSQL websearch supports phrases, unary minus and OR. Reduce a small
//! parenthesized text expression to that vocabulary. Keep the original text in
//! forms, URLs and saved searches. Filters always apply to the entire query.

use super::{Problem, Query, query::tokens};

const MAX_BRANCHES: usize = 12;
const MAX_DEPTH: usize = 3;
const MAX_WORDS: usize = 64;
const MAX_BYTES: usize = 4096;

type Alternatives = Vec<String>;

fn product(left: &[String], right: &[String]) -> Result<Alternatives, Problem> {
    if left.len() * right.len() > MAX_BRANCHES {
        return Err(Problem::TooLong);
    }
    let mut joined = Vec::new();
    for a in left {
        for b in right {
            joined.push(if a.is_empty() {
                b.clone()
            } else {
                format!("{a} {b}")
            });
        }
    }
    if joined.iter().map(String::len).sum::<usize>() > MAX_BYTES {
        return Err(Problem::TooLong);
    }
    Ok(joined)
}

/// Juxtaposition binds tighter than OR. Consume ')' only inside a group.
fn level<'a>(
    parts: &mut impl Iterator<Item = &'a str>,
    depth: usize,
) -> Result<Alternatives, Problem> {
    if depth > MAX_DEPTH {
        return Err(Problem::TooLong);
    }
    let mut alternatives = Vec::new();
    let mut branch = vec![String::new()];
    let mut has_term = false;
    loop {
        let token = parts.next();
        match token {
            Some("(") => {
                let nested = level(parts, depth + 1)?;
                branch = product(&branch, &nested)?;
                has_term = true;
            }
            Some(word) if word != ")" && !word.eq_ignore_ascii_case("or") => {
                branch = product(&branch, &[word.to_owned()])?;
                has_term = true;
            }
            end => {
                if !has_term || end == Some(")") && depth == 0 || end.is_none() && depth != 0 {
                    return Err(Problem::Grouping);
                }
                alternatives.append(&mut branch);
                if alternatives.len() > MAX_BRANCHES {
                    return Err(Problem::TooLong);
                }
                if end.is_none() || end == Some(")") {
                    return Ok(alternatives);
                }
                branch.push(String::new());
                has_term = false;
            }
        }
    }
}

/// Keep punctuation in URLs and quoted phrases literal. Parentheses only
/// introduce a group at a word boundary and in a query containing OR.
pub(super) fn expand(raw: &str) -> Result<Option<String>, Problem> {
    if !raw.contains('(') {
        return Ok(None);
    }
    let words = tokens(raw);
    if !words.iter().any(|t| t.eq_ignore_ascii_case("or"))
        || !words
            .iter()
            .any(|t| t.starts_with('(') || t.starts_with("-("))
    {
        return Ok(None);
    }
    let mut parts = Vec::new();
    for word in words {
        if word.starts_with("-(") {
            return Err(Problem::Grouping);
        }
        let head = word.trim_start_matches('(');
        let opening = word.len() - head.len();
        let trailing = head.len() - head.trim_end_matches(')').len();
        let closing = if head.starts_with('"') {
            trailing
        } else {
            trailing.min(
                head.matches(')')
                    .count()
                    .saturating_sub(head.matches('(').count()),
            )
        };
        let term = &head[..head.len() - closing];
        if opening > MAX_DEPTH
            || closing > MAX_DEPTH
            || parts.len() + opening + closing + 1 > MAX_WORDS
        {
            return Err(Problem::TooLong);
        }
        parts.extend(std::iter::repeat_n("(", opening));
        if !term.is_empty() {
            if is_filter(term) {
                return Err(Problem::Grouping);
            }
            parts.push(term);
        }
        parts.extend(std::iter::repeat_n(")", closing));
    }
    let expanded = level(&mut parts.into_iter(), 0)?.join(" OR ");
    if expanded.len() > MAX_BYTES {
        return Err(Problem::TooLong);
    }
    Ok(Some(expanded))
}

pub(super) fn is_filter(token: &str) -> bool {
    token
        .trim_start_matches('-')
        .split_once(':')
        .is_some_and(|(k, v)| {
            !k.is_empty()
                && k.chars().all(|c| c.is_ascii_alphabetic())
                && !v.starts_with("//")
                && !matches!(k, "mailto" | "acct" | "urn")
        })
}

impl Query {
    pub fn terms(&self) -> &str {
        self.expanded.as_deref().unwrap_or(&self.text)
    }
    pub fn uses_expression(&self) -> bool {
        self.expanded.is_some()
            || self.text.contains('"')
            || self
                .text
                .split_whitespace()
                .any(|v| v.starts_with('-') || v.eq_ignore_ascii_case("or"))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn and_before_or_and_quoted_punctuation() {
        assert_eq!(
            expand(r#"(red OR "blue (sky)") lake (dawn OR dusk)"#)
                .unwrap()
                .as_deref(),
            Some(
                r#"red lake dawn OR red lake dusk OR "blue (sky)" lake dawn OR "blue (sky)" lake dusk"#
            )
        );
        assert_eq!(
            expand("one OR (two OR three) four").unwrap().as_deref(),
            Some("one OR two four OR three four")
        );
        assert_eq!(
            expand("https://site.example/wiki/Sea_(music)").unwrap(),
            None
        );
        assert_eq!(expand("plain (words)").unwrap(), None);
    }
    #[test]
    fn rejects_malformed_groups_and_limits_expansion() {
        for invalid in [
            "(red OR )",
            "(one OR two",
            "(one OR from:me)",
            "-(one OR two)",
        ] {
            assert_eq!(expand(invalid), Err(Problem::Grouping));
        }
        assert_eq!(
            expand("(a OR b OR c OR d) (e OR f OR g OR h)"),
            Err(Problem::TooLong)
        );
        assert_eq!(expand("((((a OR b))))"), Err(Problem::TooLong));
    }
}
