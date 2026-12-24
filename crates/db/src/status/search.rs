//! Searchability and read access are independent. A bookmark is evidence of
//! library membership, never permission to read an otherwise hidden post.
use super::{DbError, SEARCH_CANDIDATES, Status, StatusSearch};
use sqlx::{PgPool, Postgres, QueryBuilder};

#[derive(Default)]
struct Query<'a> {
    terms: Vec<&'a str>,
    filters: Vec<(bool, String, &'a str)>,
    scope: Option<&'a str>,
}

fn parse(raw: &str) -> Query<'_> {
    let mut result = Query::default();
    // Preserve quoted phrases verbatim for PostgreSQL's websearch parser.
    let mut quoted = false;
    for token in raw
        .split(|ch: char| {
            if ch == '"' {
                quoted = !quoted;
            }
            !quoted && ch.is_whitespace()
        })
        .filter(|t| !t.is_empty())
    {
        let negated = token.starts_with('-');
        let Some((prefix, value)) = token.trim_start_matches('-').split_once(':') else {
            result.terms.push(token);
            continue;
        };
        let prefix = prefix.to_ascii_lowercase();
        match prefix.as_str() {
            "in" if matches!(value, "public" | "library") => {
                result.scope = Some(match (negated, value) {
                    (true, "public") | (false, "library") => "library",
                    _ => "public",
                });
            }
            "has" | "is" | "from" | "before" | "after" | "during" | "language"
                if !value.is_empty() =>
            {
                result.filters.push((negated, prefix, value));
            }
            _ => result.terms.push(token),
        }
    }
    result
}

#[must_use]
pub fn property(value: &str) -> &'static str {
    match value {
        "image" => {
            "EXISTS(SELECT 1 FROM media_attachments m WHERE m.status_id=c.id AND m.kind='image')"
        }
        "video" => {
            "EXISTS(SELECT 1 FROM media_attachments m WHERE m.status_id=c.id AND m.kind IN ('video','gifv'))"
        }
        "audio" => {
            "EXISTS(SELECT 1 FROM media_attachments m WHERE m.status_id=c.id AND m.kind='audio')"
        }
        "media" => "EXISTS(SELECT 1 FROM media_attachments m WHERE m.status_id=c.id)",
        "poll" => "EXISTS(SELECT 1 FROM polls p WHERE p.status_id=c.id)",
        "link" => {
            "(c.external_url IS NOT NULL OR EXISTS(SELECT 1 FROM preview_cards_statuses p WHERE p.status_id=c.id))"
        }
        "embed" => {
            "EXISTS(SELECT 1 FROM preview_cards_statuses p JOIN preview_cards card ON card.id=p.preview_card_id WHERE p.status_id=c.id AND card.kind='video')"
        }
        "sensitive" => "c.sensitive",
        "reply" => "(c.in_reply_to_id IS NOT NULL OR c.in_reply_to_uri IS NOT NULL)",
        "quote" => "EXISTS(SELECT 1 FROM quotes q WHERE q.status_id=c.id)",
        _ => "FALSE",
    }
}

fn filter(sql: &mut QueryBuilder<Postgres>, key: &str, value: &str, domains: &[&str]) {
    match key {
        "is" | "has" => {
            sql.push(property(&value.to_ascii_lowercase()));
        }
        "language" => {
            let code = value
                .split(['-', '_'])
                .next()
                .unwrap_or_default()
                .to_lowercase();
            sql.push("lower(split_part(coalesce(c.language,''),'-',1))=")
                .push_bind(code);
        }
        "from" if value == "me" => {
            sql.push("c.account_id=i.viewer");
        }
        "from" => {
            let name = value.trim_start_matches('@');
            let (username, domain) = name.split_once('@').unwrap_or((name, ""));
            sql.push(
                "a.handle_state NOT IN ('invalidated','disputed') AND lower(a.username)=lower(",
            )
            .push_bind(username.to_owned())
            .push(")");
            if domain.is_empty() || domains.iter().any(|d| d.eq_ignore_ascii_case(domain)) {
                sql.push(" AND (a.domain IS NULL OR a.portable)");
            } else {
                sql.push(" AND lower(coalesce(a.domain,''))=lower(")
                    .push_bind(domain.to_owned())
                    .push(")");
            }
        }
        _ => {
            // Mastodon also accepts absolute epoch milliseconds and ISO
            // timestamps. A date alone uses the reader's calendar day.
            let instant = if let Ok(epoch) = value.parse::<i64>() {
                time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(epoch) * 1_000_000).ok()
            } else {
                time::OffsetDateTime::parse(value, &time::format_description::well_known::Rfc3339)
                    .ok()
            };
            if let Some(instant) = instant {
                sql.push("c.created_at")
                    .push(match key {
                        "before" => " < ",
                        "after" => " > ",
                        _ => " = ",
                    })
                    .push_bind(instant);
                return;
            }
            let Ok(date) = time::Date::parse(
                value,
                time::macros::format_description!("[year]-[month]-[day]"),
            ) else {
                sql.push("FALSE");
                return;
            };
            sql.push("(c.created_at AT TIME ZONE coalesce((SELECT nullif(time_zone,'') FROM users WHERE account_id=i.viewer),'UTC'))::date")
                .push(match key {"before"=>" < ","after"=>" > ",_=>" = "}).push_bind(date);
        }
    }
}

/// Shared by both the compatibility API and the first-party search. The
/// aliases c (post), a (author) and i (request) have the same meaning in both.
pub const VISIBLE: &str = r"AND NOT account_hidden(i.viewer,c.account_id)
        AND (c.visibility IN ('public','unlisted') OR c.account_id=i.viewer
            OR (c.visibility='local' AND (a.domain IS NULL OR a.portable))
            OR (c.visibility='private' AND EXISTS (SELECT 1 FROM follows f WHERE f.account_id=i.viewer
                AND f.target_account_id=c.account_id AND NOT f.pending))
            OR EXISTS (SELECT 1 FROM status_mentions m WHERE m.status_id=c.id AND m.account_id=i.viewer))";

pub const LIBRARY: &str = r"(
    c.account_id=i.viewer
    OR EXISTS(SELECT 1 FROM status_mentions m WHERE m.account_id=i.viewer AND m.status_id=c.id)
    OR EXISTS(SELECT 1 FROM favourites f WHERE f.account_id=i.viewer AND f.status_id=c.id)
    OR EXISTS(SELECT 1 FROM bookmarks b WHERE b.account_id=i.viewer AND b.status_id=c.id)
    OR EXISTS(SELECT 1 FROM statuses b WHERE b.account_id=i.viewer AND b.reblog_of_id=c.id
              AND b.deleted_at IS NULL -- STUBFILTER
    )
    OR EXISTS(SELECT 1 FROM polls p JOIN poll_votes v ON v.poll_id=p.id
              WHERE p.status_id=c.id AND v.account_id=i.viewer)
)";
pub const PUBLIC: &str = "(c.visibility='public' AND a.indexable)";

// The auxiliary index scans only seed candidates. Recheck the complete
// document so words can be in different fields and exclusions apply to all.
pub const BODY_MATCHES: &str = r"
    SELECT s.id FROM statuses s, input i
    WHERE s.reblog_of_id IS NULL AND s.deleted_at IS NULL -- STUBFILTER
      AND s.ingest_provenance <> 'history'
      AND to_tsvector('simple',s.content) @@ i.query
";
pub const AUXILIARY_MATCHES: &str = r"
    UNION ALL
    SELECT s.id FROM statuses s,input i
    WHERE s.reblog_of_id IS NULL AND s.deleted_at IS NULL -- STUBFILTER
      AND s.ingest_provenance <> 'history' AND (s.title IS NOT NULL OR s.spoiler_text <> '')
      AND to_tsvector('simple',coalesce(s.title,'') || ' ' || s.spoiler_text) @@ i.seed
    UNION ALL
    SELECT m.status_id FROM media_attachments m,input i
    WHERE m.status_id IS NOT NULL AND m.description IS NOT NULL
      AND to_tsvector('simple',m.description) @@ i.seed
    UNION ALL
    SELECT p.status_id FROM polls p,input i
    WHERE to_tsvector('simple',poll_search_text(p.options)) @@ i.seed
) indexed_documents ORDER BY id DESC)";
pub const DOCUMENT: &str = r" AND i.query @@ to_tsvector('simple',concat_ws(' ',c.spoiler_text,c.title,c.content,
        (SELECT poll_search_text(p.options) FROM polls p WHERE p.status_id=c.id),
        (SELECT string_agg(m.description,' ' ORDER BY m.id) FROM media_attachments m WHERE m.status_id=c.id)))";

pub(super) async fn run(
    pool: &PgPool,
    raw: &str,
    p: &StatusSearch,
    domains: &[&str],
) -> Result<Vec<Status>, DbError> {
    let parsed = parse(raw);
    if parsed.filters.len() > 32 || raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    let text = parsed.terms.join(" ");
    let words = !text.is_empty();
    let mut sql = QueryBuilder::<Postgres>::new("WITH input AS MATERIALIZED (SELECT ");
    sql.push_bind(p.viewer).push("::bigint viewer, websearch_to_tsquery('simple',")
        .push_bind(text.clone()).push(") query, (SELECT string_agg(quote_literal(word),' | ')::tsquery FROM unnest(tsvector_to_array(to_tsvector('simple',")
        .push_bind(text).push("))) AS words(word)) seed)");
    // DISTINCT ON streams keys from the one descending sort. Hashing the
    // full union and then sorting it again spills on common search terms.
    // The lateral lookups keep that order through both eligibility checks,
    // so a page can stop early without moving the existing candidate bound.
    if words {
        sql.push(", matches AS (SELECT DISTINCT ON (id) id FROM (")
            .push(BODY_MATCHES)
            .push(AUXILIARY_MATCHES);
    }
    let stream = words
        && p.account_id.is_none()
        && parsed.filters.is_empty()
        && parsed.scope != Some("library");
    sql.push(", candidates AS NOT MATERIALIZED (");
    if stream {
        sql.push(
            "SELECT hits.id FROM matches hits
            JOIN LATERAL (SELECT id,deleted_at,reblog_of_id,ingest_provenance,visibility,account_id
                FROM statuses WHERE id=hits.id OFFSET 0) c ON true
            JOIN LATERAL (SELECT id,portable,domain,indexable,deleted_at,suspended_at
                FROM accounts WHERE id=c.account_id OFFSET 0) a ON true",
        );
    } else {
        sql.push("SELECT c.id FROM statuses c JOIN accounts a ON a.id=c.account_id ");
        if words {
            sql.push(" JOIN matches hits ON hits.id=c.id ");
        }
    }
    sql.push(
        " CROSS JOIN input i WHERE c.reblog_of_id IS NULL AND c.deleted_at IS NULL -- STUBFILTER
        AND c.ingest_provenance <> 'history' AND a.suspended_at IS NULL AND a.deleted_at IS NULL
        AND (a.portable OR instance_domain_allowed(a.domain))",
    );
    if let Some(id) = p.account_id {
        sql.push(" AND c.account_id=").push_bind(id);
    }
    if let Some(id) = p.max_id {
        sql.push(" AND c.id<").push_bind(id);
    }
    if let Some(id) = p.min_id {
        sql.push(" AND c.id>").push_bind(id);
    }
    for (negated, key, value) in parsed.filters {
        sql.push(if negated { " AND NOT (" } else { " AND (" });
        filter(&mut sql, &key, value, domains);
        sql.push(")");
    }
    sql.push(" AND (");
    if parsed.scope != Some("library") {
        sql.push(PUBLIC);
    }
    if parsed.scope.is_none() {
        sql.push(" OR ");
    }
    if parsed.scope != Some("public") {
        sql.push(LIBRARY);
    }
    sql.push(if stream { ") ORDER BY hits.id DESC LIMIT " } else { ") ORDER BY c.id DESC LIMIT " })
        .push_bind(SEARCH_CANDIDATES).push(")
        SELECT result.* FROM candidates hit JOIN LATERAL (SELECT c.id,c.uri,c.account_id,c.content,c.created_at,c.updated_at,c.visibility,
               c.in_reply_to_id,c.reblog_of_id,c.edited_at,c.spoiler_text,c.sensitive,
               c.language,c.url,c.quote_approval_policy,c.application_id,c.title,c.object_type,c.external_url
        FROM statuses c JOIN accounts a ON a.id=c.account_id CROSS JOIN input i
        WHERE c.id=hit.id AND c.deleted_at IS NULL -- STUBFILTER
        ").push(VISIBLE);
    // Evaluate domain silences only on the bounded window. Suppressed
    // authors can still be found through an explicit library relationship.
    match parsed.scope {
        Some("public") => {
            sql.push(" AND NOT account_silenced(c.account_id)");
        }
        None => {
            sql.push(" AND (NOT account_silenced(c.account_id) OR ")
                .push(LIBRARY)
                .push(")");
        }
        _ => {}
    }
    if words {
        sql.push(DOCUMENT);
    }
    sql.push(" LIMIT 1) result ON true ORDER BY hit.id DESC LIMIT ")
        .push_bind(p.limit)
        .push(" OFFSET ")
        .push_bind(p.offset);
    Ok(sql.build_query_as::<Status>().fetch_all(pool).await?)
}
