//! Cached Discover hints. Compile the web scope, expression, order and seek
//! position before limiting candidates. Share the live policy checks with
//! discovery search. Never fetch a peer or import a result here.
use super::{Hit, Item, Key, Plan, Point, Scope, sql};
use crate::{discovery, error::ApiError};
use sqlx::PgConnection;
use std::collections::HashMap;

const DOMAIN: &str =
    "lower(split_part(split_part(split_part(e.canonical_uri,'://',2),'/',1),':',1))";
const TITLE: &str = "lower(coalesce(e.title,''))";
const DOCUMENT: &str =
    "to_tsvector('simple',coalesce(e.title,'') || ' ' || coalesce(e.summary,''))";
const POLICY_WINDOW: i64 = 200;

#[derive(sqlx::FromRow)]
pub(super) struct Candidate {
    id: i64,
    kind: String,
    score: i64,
    sort_name: String,
}

fn supported(plan: &Plan<'_>) -> &'static [&'static str] {
    let q = plan.q;
    if plan.viewer.is_none()
        || !plan.preview("discover")
        || q.value(Key::Source) == Some("stored")
        || q.value(Key::Origin) == Some("local")
        || (q.text.is_empty() && q.value(Key::Source) != Some("discover"))
        || q.rules.iter().any(|r| {
            !matches!(
                r.key,
                Key::Source | Key::Origin | Key::Server | Key::Language | Key::Sensitive
            )
        })
        || !matches!(q.sort.as_str(), "relevance" | "name" | "newest" | "oldest")
    {
        return &[];
    }
    match q.scope {
        Scope::All if q.text.starts_with('!') => &["community"],
        Scope::All if q.address() || q.text.starts_with('@') => &["profile", "community"],
        Scope::People if q.text.starts_with('!') => &[],
        Scope::People => &["profile"],
        Scope::Groups => &["community"],
        Scope::Posts => &["post", "video"],
        Scope::Videos => &["video"],
        Scope::All => &["profile", "community", "post", "video"],
        _ => &[],
    }
}

pub(super) async fn candidates(
    plan: &Plan<'_>,
    db: &mut PgConnection,
) -> Result<Vec<Candidate>, sqlx::Error> {
    let kinds = supported(plan);
    if kinds.is_empty() {
        return Ok(vec![]);
    }
    let q = plan.q;
    let term = q.text.trim_matches('"').trim_start_matches(['@', '#', '!']);
    let mut query = plan.input(term);
    query
        .push(", criteria AS NOT MATERIALIZED (SELECT input.*, websearch_to_tsquery('simple',")
        .push_bind(q.terms().to_owned())
        .push(") words FROM input) SELECT * FROM (SELECT e.id,e.kind,(");
    match q.sort.as_str() {
        "oldest" => {
            query.push("-").push(sql::stamp("e.published_at"));
        }
        "newest" => {
            query.push(sql::stamp("e.published_at"));
        }
        "name" => {
            query.push("0");
        }
        _ if q.text.is_empty() => {
            query.push("0");
        }
        _ if q.address() => {
            query.push("CASE WHEN e.kind='profile' THEN 1105 ELSE 1095 END");
        }
        _ => {
            query.push(format!(
                "CASE WHEN {TITLE}=lower(i.term) THEN 900
            WHEN strpos({TITLE},lower(i.term))>0 THEN 720
            WHEN to_tsvector('simple',e.title) @@ i.words THEN 650 ELSE 350 END"
            ));
        }
    }
    query.push(")::bigint AS score,");
    if q.sort == "name" {
        query.push(format!("left({TITLE},200)"));
    } else {
        query.push("''::text");
    }
    query
        .push(
            " AS sort_name FROM discovery_entries e JOIN discovery_sources s ON s.id=e.source_id
        CROSS JOIN criteria i WHERE e.kind=ANY(",
        )
        .push_bind(kinds)
        .push(") AND e.state='active' AND e.valid_until>now() AND s.enabled AND e.id<=i.ceiling");
    if matches!(q.sort.as_str(), "oldest" | "newest") {
        query.push(" AND e.published_at IS NOT NULL");
    }
    if let Some(address) = q.acct() {
        query.push(" AND e.kind IN ('profile','community') AND EXISTS(SELECT 1 FROM discovery_actor_labels a
            WHERE a.uri=e.actor_uri AND lower(a.username)=lower(")
            .push_bind(address.username().to_owned()).push(") AND ")
            .push(DOMAIN).push("=").push_bind(address.domain().to_owned()).push(")");
    } else if !q.text.is_empty() {
        query.push(format!(" AND ({DOCUMENT} @@ i.words"));
        if !q.uses_expression() {
            query.push(" OR (e.kind IN ('profile','community') AND EXISTS(SELECT 1 FROM discovery_actor_labels a
                WHERE a.uri=e.actor_uri AND strpos(lower(a.username),lower(i.term))>0))
                OR EXISTS(SELECT 1 FROM discovery_topics t WHERE t.entry_id=e.id AND t.topic=lower(i.term))");
        }
        query.push(")");
    }
    sql::predicates(&mut query, q, |query, r| match r.key {
        Key::Server => {
            query
                .push(DOMAIN)
                .push("=")
                .push_bind(r.value.to_lowercase());
        }
        Key::Language => sql::language(query, "e.language", &r.value),
        Key::Sensitive => sql::sensitive(query, "e.sensitive", &r.value),
        Key::Origin => {
            query
                .push(DOMAIN)
                .push(" NOT IN (i.domain,i.account_domain)");
        }
        _ => {
            query.push("FALSE");
        }
    });
    // A stored result may have been on an earlier page. Its identity must
    // not reappear later as a lower ranked hint. Explicit Discover searches
    // keep all eligible entries, even after local resolution.
    if q.scope != Scope::All && q.value(Key::Source) != Some("discover") {
        if matches!(q.scope, Scope::People | Scope::Groups) {
            query.push(" AND NOT EXISTS (SELECT 1 FROM accounts a WHERE a.uri=e.canonical_uri OR a.url=e.canonical_uri)");
        } else {
            query.push(" AND NOT EXISTS (SELECT 1 FROM statuses s -- STUBFILTER\n WHERE (s.uri=e.canonical_uri OR s.url=e.canonical_uri)
                AND s.ingest_provenance<>'history' AND s.deleted_at IS NULL)");
        }
    }
    query.push(") result");
    plan.page.seek(&mut query, "discover", POLICY_WINDOW);
    query.build_query_as().persistent(false).fetch_all(db).await
}

pub(super) async fn eligible(
    plan: &Plan<'_>,
    viewer: i64,
    rows: Vec<Candidate>,
) -> Result<(Vec<Hit>, bool), ApiError> {
    let kinds = supported(plan);
    let limit = usize::try_from(if plan.q.scope == Scope::All {
        40
    } else {
        plan.limit()
    })
    .expect("small result count");
    let mut points = HashMap::with_capacity(rows.len());
    let ids: Vec<_> = rows
        .into_iter()
        .map(|row| {
            points.insert(
                row.id,
                Point::new(row.score, row.sort_name, row.id, "discover"),
            );
            (row.id, row.kind)
        })
        .collect();
    let entries = discovery::search::eligible(plan.state, viewer, &ids, kinds, limit, 0).await?;
    let limited = !entries.is_empty()
        && i64::try_from(ids.len()) == Ok(POLICY_WINDOW)
        && entries.len() < limit;
    let hits = entries
        .into_iter()
        .filter_map(|entry| {
            let scope = match entry.kind.as_str() {
                "community" => Scope::Groups,
                "video" => Scope::Videos,
                "post" => Scope::Posts,
                _ => Scope::People,
            };
            Some(Hit {
                scope,
                point: points.remove(&entry.id)?,
                identities: vec![entry.canonical_uri.clone()],
                item: Item::Discover(Box::new(entry)),
            })
        })
        .collect();
    Ok((hits, limited))
}
