//! Searchable originals. The Mastodon-compatible endpoint and the web client
//! share the public index, personal library and final read-access policy.
mod filters;

use super::{
    Hit, Item, Key, Plan, Point, Query, Rule, Scope,
    sql::{self, Sql},
};
use plamenu_db::status::{Status, search as policy};
use sqlx::PgConnection;

const MAX_RANKED: i64 = 2_000;

#[derive(sqlx::FromRow)]
struct Post {
    #[sqlx(flatten)]
    status: Status,
    score: i64,
    sort_name: String,
    extra: Option<String>,
    limited: bool,
}

impl Post {
    fn hit(self, scope: Scope) -> Hit {
        let kind = match (scope, self.status.object_type.as_deref()) {
            (Scope::Posts, _) => Scope::Posts,
            (_, Some("Video")) => Scope::Videos,
            (_, Some("Audio")) => Scope::Audio,
            (_, Some("Event")) => Scope::Events,
            _ => Scope::Posts,
        };
        let mut identities: Vec<_> = self
            .status
            .uri
            .iter()
            .chain(&self.status.url)
            .cloned()
            .collect();
        identities.push(format!("post:{}", self.status.id));
        Hit {
            scope: kind,
            point: Point::new(self.score, self.sort_name, self.status.id, "post"),
            item: Item::Post {
                status: Box::new(self.status),
                extra: self.extra,
            },
            identities,
        }
    }
}

/// Select one required positive expression from every OR branch. A quoted
/// phrase is indivisible. For a conjunction the anchor can occur in *any*
/// field, including the body. Prefer a longer expression to reduce fan-out.
/// The document check below still enforces the entire original expression.
fn anchor(raw: &str) -> Option<String> {
    let parts = super::query::tokens(raw);
    let mut compound = false;
    let mut selected = Vec::new();
    for branch in parts.split(|t| t.eq_ignore_ascii_case("or")) {
        let mut terms = branch
            .iter()
            .copied()
            .filter(|t| !t.starts_with('-') && t.chars().any(char::is_alphanumeric));
        let first = terms.next()?;
        let best = terms.fold(first, |best, word| {
            compound = true;
            if word.len() > best.len() { word } else { best }
        });
        selected.push(best);
    }
    compound.then(|| selected.join(" OR "))
}

// A match may occur in a plain transcript, an inline caption track or a
// separately stored language track. GIN checks for candidate words only
// when every alternative requires a word. The matching passage determines
// the result, including for phrases, exclusions and negative-only queries.
fn transcript(sql: &mut Sql, raw: &str) {
    let positive = super::query::tokens(raw)
        .split(|w| w.eq_ignore_ascii_case("or"))
        .all(|branch| {
            branch
                .iter()
                .any(|term| !term.starts_with('-') && term.chars().any(char::is_alphanumeric))
        });
    sql.push(
        "SELECT m.status_id AS id FROM media_attachments m,input i
        WHERE m.status_id IS NOT NULL AND (m.transcript IS NOT NULL OR m.caption_vtt IS NOT NULL)",
    );
    if positive {
        sql.push(
            " AND (search_media_words(m.transcript) || search_media_words(m.caption_vtt))
            && tsvector_to_array(to_tsvector('simple',i.raw))",
        );
    }
    sql.push(
        " AND (search_media_passage(m.transcript,i.query) IS NOT NULL
          OR search_media_passage(m.caption_vtt,i.query) IS NOT NULL)
        UNION SELECT m.status_id FROM video_captions vc JOIN media_attachments m ON m.id=vc.media_id
        CROSS JOIN input i WHERE m.status_id IS NOT NULL AND vc.vtt_body IS NOT NULL",
    );
    if positive {
        sql.push(" AND search_media_words(vc.vtt_body) && tsvector_to_array(to_tsvector('simple',i.raw))");
    }
    sql.push(" AND search_media_passage(vc.vtt_body,i.query) IS NOT NULL");
}

fn text_candidates(
    sql: &mut Sql,
    field: Option<&str>,
    seed: Option<&str>,
    narrow: bool,
    raw: &str,
) {
    sql.push(", input AS MATERIALIZED (SELECT args.*,websearch_to_tsquery('simple',args.raw) query,websearch_to_tsquery('simple',");
    if let Some(term) = seed {
        sql.push_bind(term.to_owned());
    } else {
        sql.push("args.raw");
    }
    sql.push(") seed FROM args)");
    if narrow {
        sql.push(
            ", recent_floor AS MATERIALIZED (SELECT id FROM statuses
            WHERE id <= (SELECT ceiling FROM input) -- STUBKEEP: ID boundary only, never a match
                ORDER BY id DESC OFFSET ",
        )
        .push_bind(RECENT_ROWS - 1)
        .push(" LIMIT 1)");
    }
    match field {
        None => {
            sql.push(", matches AS (SELECT DISTINCT ON (id) id FROM (");
            if seed.is_some() {
                sql.push(policy::BODY_MATCHES.replace("i.query", "i.seed"));
            } else {
                sql.push(policy::BODY_MATCHES);
            }
            if narrow {
                // Intersect the full-text bitmap with the primary-key range
                // before fetching the heap and sorting matching IDs.
                sql.push(" AND s.id>=(SELECT id FROM recent_floor)");
            }
            sql.push(policy::AUXILIARY_MATCHES);
        }
        Some("transcript") => {
            sql.push(", matches AS (");
            transcript(sql, raw);
            sql.push(")");
        }
        Some(name) => {
            sql.push(", matches AS (");
            sql.push(match name {
                "title"=>"SELECT s.id FROM statuses s, input i -- STUBFILTER\n WHERE s.title IS NOT NULL AND s.reblog_of_id IS NULL AND s.deleted_at IS NULL AND s.ingest_provenance<>'history' AND to_tsvector('simple',coalesce(s.title,'') || ' ' || s.spoiler_text) @@ i.query AND to_tsvector('simple',s.title) @@ i.query",
                "warning"=>"SELECT s.id FROM statuses s,input i -- STUBFILTER\n WHERE s.spoiler_text<>'' AND s.reblog_of_id IS NULL AND s.deleted_at IS NULL AND s.ingest_provenance<>'history' AND to_tsvector('simple',coalesce(s.title,'') || ' ' || s.spoiler_text) @@ i.query AND to_tsvector('simple',s.spoiler_text) @@ i.query",
                "alt"=>"SELECT DISTINCT m.status_id AS id FROM media_attachments m,input i WHERE m.status_id IS NOT NULL AND m.description IS NOT NULL AND to_tsvector('simple',m.description) @@ i.query",
                "poll"=>"SELECT p.status_id AS id FROM polls p,input i WHERE to_tsvector('simple',poll_search_text(p.options)) @@ i.query",
                "preview"=>"SELECT DISTINCT pcs.status_id AS id FROM preview_cards_statuses pcs JOIN preview_cards pc ON pc.id=pcs.preview_card_id CROSS JOIN input i WHERE to_tsvector('simple',left(pc.title,64000)) @@ i.query",
                "links"=>"SELECT pcs.status_id AS id FROM preview_cards_statuses pcs, input i WHERE strpos(lower(pcs.url),lower(i.term))>0 UNION SELECT s.id FROM statuses s,input i -- STUBFILTER\n WHERE s.deleted_at IS NULL AND s.external_url IS NOT NULL AND strpos(lower(s.external_url),lower(i.term))>0",
                _=>"SELECT s.id FROM statuses s,input i -- STUBFILTER\n WHERE s.reblog_of_id IS NULL AND s.deleted_at IS NULL AND s.ingest_provenance<>'history' AND to_tsvector('simple',s.content) @@ i.query",
            });
            sql.push(")");
        }
    }
}

fn eligibility(sql: &mut Sql, q: &Query) {
    sql.push(" AND (");
    match q.value(Key::In) {
        Some("public") => {
            sql.push(policy::PUBLIC);
        }
        Some("library") => {
            sql.push(policy::LIBRARY);
        }
        _ => {
            sql.push(policy::PUBLIC).push(" OR ").push(policy::LIBRARY);
        }
    }
    sql.push(")");
}

fn visible(sql: &mut Sql, q: &Query) {
    sql.push(" ").push(policy::VISIBLE);
    match q.value(Key::In) {
        Some("public") => {
            sql.push(" AND NOT account_silenced(c.account_id)");
        }
        Some("library") => {}
        _ => {
            sql.push(" AND (NOT account_silenced(c.account_id) OR ")
                .push(policy::LIBRARY)
                .push(")");
        }
    }
    if !q.text.is_empty() && !q.has(Key::Field) {
        sql.push(policy::DOCUMENT);
    }
}

// Cheap set membership for the ranking window. The canonical read checks
// still run on each result below. A burst of non-indexable or blocked posts
// must not displace eligible results. Use an uncorrelated input lookup so
// PostgreSQL builds each viewer exclusion set once.
fn eligible_for_ranking(sql: &mut Sql, q: &Query) {
    sql.push(" AND a.suspended_at IS NULL AND a.deleted_at IS NULL
        AND (a.portable OR a.domain IS NULL OR (
          a.domain NOT IN (SELECT domain FROM domain_blocks WHERE severity='suspend')
          AND (NOT EXISTS (SELECT 1 FROM domain_allows) OR a.domain IN (SELECT domain FROM domain_allows))
          AND a.domain NOT IN (SELECT domain FROM account_domain_blocks WHERE account_id=(SELECT viewer FROM input))))
        AND (a.id=i.viewer OR a.id NOT IN (
          SELECT target_account_id FROM blocks WHERE account_id=(SELECT viewer FROM input)
          UNION ALL SELECT account_id FROM blocks WHERE target_account_id=(SELECT viewer FROM input)
          UNION ALL SELECT target_account_id FROM mutes WHERE account_id=(SELECT viewer FROM input)
            AND (expires_at IS NULL OR expires_at>now())
          UNION ALL SELECT b.account_id FROM account_domain_blocks b JOIN accounts v
            ON v.domain=b.domain AND NOT v.portable WHERE v.id=(SELECT viewer FROM input)))");
    let source = q.value(Key::In);
    sql.push(" AND (");
    if source != Some("library") {
        sql.push(
            "(a.silenced_at IS NULL AND (a.portable OR a.domain IS NULL OR a.domain NOT IN
                    (SELECT domain FROM domain_blocks WHERE severity='silence')) AND ",
        )
        .push(policy::PUBLIC)
        .push(")");
        if source != Some("public") {
            sql.push(" OR ");
        }
    }
    if source != Some("public") {
        sql.push(policy::LIBRARY);
    }
    sql.push(")");
}

// Stream descending, distinct index matches through the cheap exclusions.
// The head of this stream and old exact titles are separate reads. They do
// not require scoring or sorting the entire body index by title relevance.
fn recent_and_titles(sql: &mut Sql, q: &Query, narrow: bool) {
    sql.push(
        ", recent AS MATERIALIZED (
        SELECT hit.id FROM matches hit
        JOIN LATERAL (SELECT id,account_id,visibility FROM statuses -- STUBFILTER
            WHERE id=hit.id AND deleted_at IS NULL AND reblog_of_id IS NULL
                AND ingest_provenance<>'history' OFFSET 0) c ON TRUE
        JOIN LATERAL (SELECT id,domain,portable,indexable,suspended_at,deleted_at,silenced_at
            FROM accounts WHERE id=c.account_id OFFSET 0) a ON TRUE
        CROSS JOIN input i WHERE hit.id<=i.ceiling",
    );
    // The auxiliary sources use the same lower bound. An older title or
    // attachment match cannot falsely indicate that the window was full.
    if narrow {
        sql.push(" AND hit.id>=(SELECT id FROM recent_floor)");
    }
    eligible_for_ranking(sql, q);
    sql.push(" ORDER BY hit.id DESC LIMIT ")
        .push_bind(MAX_RANKED + 1)
        .push(
            "), candidates AS MATERIALIZED (SELECT id FROM recent UNION (
            SELECT c.id FROM input i
            JOIN LATERAL (SELECT id,account_id,visibility FROM statuses -- STUBFILTER
                WHERE title IS NOT NULL AND left(lower(title),96)=left(lower(i.term),96)
                    AND lower(title)=lower(i.term)
                    AND deleted_at IS NULL AND reblog_of_id IS NULL AND ingest_provenance<>'history'
                OFFSET 0) c ON TRUE
            JOIN accounts a ON a.id=c.account_id
            WHERE (SELECT count(*) FROM recent)>",
        )
        .push_bind(MAX_RANKED)
        .push(" AND c.id<=i.ceiling");
    eligible_for_ranking(sql, q);
    sql.push(" ORDER BY c.id DESC LIMIT ")
        .push_bind(MAX_RANKED)
        .push("))");
}

// Negative attachment and post properties usually match most rows. Walk
// the primary key and check them alongside visibility to avoid sorting the
// whole anti-join. Other exclusions (e.g. the most prolific author) still
// belong before this walk so they can cheaply discard bursts of posts.
fn deferred(q: &Query) -> bool {
    q.scope == Scope::Posts
        && q.text.is_empty()
        && matches!(q.sort.as_str(), "received" | "relevance")
        && q.rules
            .iter()
            .all(|r| r.key == Key::Source || (r.exclude && matches!(r.key, Key::Has | Key::Is)))
}

fn base(sql: &mut Sql, plan: &Plan<'_>, ranked: bool) {
    let q = plan.q;
    sql.push(" FROM statuses c CROSS JOIN input i ");
    if !q.text.is_empty() {
        sql.push(" JOIN matches m_hit ON m_hit.id=c.id ");
    }
    if q.scope == Scope::Events {
        sql.push(" JOIN status_events e ON e.status_id=c.id ");
    }
    // Only join the author at this stage for constraints that require it.
    // A broad match otherwise causes a scan of the entire account directory.
    if ranked
        || (!deferred(q)
            && q.rules.iter().any(|r| {
                matches!(
                    r.key,
                    Key::From
                        | Key::Owner
                        | Key::Origin
                        | Key::Server
                        | Key::Feed
                        | Key::Relationship
                        | Key::Access
                        | Key::In
                )
            }))
    {
        sql.push(" JOIN accounts a ON a.id=c.account_id ");
    }
    sql.push(" WHERE c.reblog_of_id IS NULL AND c.deleted_at IS NULL AND c.ingest_provenance <> 'history'
        AND c.id<=i.ceiling");
    // Discard unrelated unlisted/private material before costly joins. In
    // particular a run of backfilled unlisted posts must not prevent browsing
    // public searchable content. Read permission is still checked at the end.
    if ranked {
        eligible_for_ranking(sql, q);
    } else if q.value(Key::In) == Some("public") {
        sql.push(" AND c.visibility='public' AND a.indexable");
    } else if q.value(Key::In) == Some("library") {
        sql.push(" AND ").push(policy::LIBRARY);
    } else if q.text.is_empty() {
        sql.push(" AND (c.visibility='public' OR ")
            .push(policy::LIBRARY)
            .push(")");
    }
    if q.scope == Scope::Videos {
        filters::video(sql);
    }
    if q.scope == Scope::Audio {
        sql.push(" AND c.object_type='Audio'");
    }
    if !deferred(q) {
        filters::apply(sql, plan);
    }
}

fn extra(field: Option<&str>) -> &'static str {
    match field {
        Some("transcript") => {
            "(SELECT coalesce(search_media_passage(m.transcript,i.query),
                    search_media_passage(m.caption_vtt,i.query),search_media_passage(vc.vtt_body,i.query))
                FROM media_attachments m LEFT JOIN video_captions vc ON vc.media_id=m.id
                WHERE m.status_id=c.id
                ORDER BY 1 NULLS LAST LIMIT 1)"
        }
        Some("preview") => {
            "(SELECT pc.title FROM preview_cards_statuses pcs JOIN preview_cards pc ON pc.id=pcs.preview_card_id WHERE pcs.status_id=c.id AND to_tsvector('simple',left(pc.title,64000)) @@ i.query LIMIT 1)"
        }
        Some("links") => {
            "(SELECT pcs.url FROM preview_cards_statuses pcs WHERE pcs.status_id=c.id AND strpos(lower(pcs.url),lower(i.term))>0 LIMIT 1)"
        }
        _ => "NULL::text",
    }
}

// Use the existing index statistics as a hint, never as search evidence.
// Missing or stale statistics can only change the amount of work. Neither
// the histogram nor its contents leave PostgreSQL.
const RECENT_ROWS: i64 = MAX_RANKED * 32;

async fn try_recent(q: &Query, db: &mut PgConnection) -> Result<bool, sqlx::Error> {
    let term = q.text.trim_start_matches('#');
    if !matches!(q.scope, Scope::All | Scope::Posts)
        || q.sort != "relevance"
        || !q.rules.iter().all(|r| r.key == Key::Source)
        || term.is_empty()
        || term.len() > 128
        || !term.chars().all(char::is_alphanumeric)
    {
        return Ok(false);
    }
    sqlx::query_scalar(
        "SELECT EXISTS(
           SELECT FROM pg_catalog.pg_stats st
           CROSS JOIN LATERAL json_array_elements_text(array_to_json(st.most_common_elems))
              WITH ORDINALITY AS e(word,idx)
           WHERE st.schemaname=current_schema() AND st.tablename='idx_statuses_search'
             AND st.attname='to_tsvector' AND e.word=lower($1)
             AND st.most_common_elem_freqs[e.idx] >= 0.10
             AND (SELECT reltuples FROM pg_catalog.pg_class WHERE oid='statuses'::regclass) >= $2
        )",
    )
    .bind(term.to_owned())
    .bind(RECENT_ROWS)
    .fetch_one(db)
    .await
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Window {
    Full,
    CommonWord,
    Following,
}

/// Only ID order allows the top N to be found by merging per-author index
/// ranges. An author outside the N most recent heads cannot contribute to
/// the N newest originals. Neither can a post below its own author's Nth
/// original. Exclude boosts in both probes so even a long run of them does
/// not use up slots. Access is checked before the final page limit. Retry
/// without the window if too few accessible posts survive.
fn followed_ids(sql: &mut Sql, plan: &Plan<'_>) {
    const COUNT: i64 = 64;
    let end = plan.page.after.as_ref().map_or(plan.page.ceiling, |last| {
        plan.page.ceiling.min(last.id.0.saturating_sub(1))
    });
    sql.push(
        ", heads AS MATERIALIZED (
          SELECT f.target_account_id AS author, head.id
          FROM input i JOIN follows f ON f.account_id=i.viewer AND NOT f.pending
          CROSS JOIN LATERAL (SELECT id FROM statuses -- STUBFILTER
              WHERE account_id=f.target_account_id AND deleted_at IS NULL
                AND reblog_of_id IS NULL AND ingest_provenance<>'history' AND id<=",
    )
    .push_bind(end)
    .push(
        " ORDER BY id DESC LIMIT 1) head
          ORDER BY head.id DESC LIMIT ",
    )
    .push_bind(COUNT)
    .push(
        "), followed AS MATERIALIZED (
          SELECT latest.id FROM heads h
          CROSS JOIN LATERAL (SELECT id FROM statuses -- STUBFILTER
              WHERE account_id=h.author AND deleted_at IS NULL AND reblog_of_id IS NULL
                AND ingest_provenance<>'history' AND id<=h.id ORDER BY id DESC LIMIT ",
    )
    .push_bind(COUNT)
    .push(") latest ORDER BY latest.id DESC LIMIT ")
    .push_bind(COUNT)
    .push(")");
}

pub(super) async fn search(
    plan: &Plan<'_>,
    db: &mut PgConnection,
) -> Result<(Vec<Hit>, bool), sqlx::Error> {
    let q = plan.q;
    if q.scope == Scope::Posts
        && q.text.is_empty()
        && q.rules.len() == 1
        && q.value(Key::In) == Some("following")
        && matches!(q.sort.as_str(), "received" | "relevance")
    {
        let (rows, _) = fetch(plan, db, Window::Following).await?;
        if i64::try_from(rows.len()) == Ok(plan.limit()) {
            return Ok((rows, false));
        }
    } else if try_recent(q, db).await? {
        let (rows, limited) = fetch(plan, db, Window::CommonWord).await?;
        // Only a full window proves that every omitted ID is older than
        // the normal cutoff. Old exact titles are still selected globally.
        if limited {
            return Ok((rows, true));
        }
    }
    fetch(plan, db, Window::Full).await
}

async fn fetch(
    plan: &Plan<'_>,
    db: &mut PgConnection,
    window: Window,
) -> Result<(Vec<Hit>, bool), sqlx::Error> {
    let narrow = window == Window::CommonWord;
    let following = window == Window::Following;
    let q = plan.q;
    let words = !q.text.is_empty();
    let field = q.value(Key::Field);
    let raw = q.terms().trim_start_matches('#');
    let mut sql = plan.bindings("args_base", raw.trim_matches('"'));
    sql.push(", args AS NOT MATERIALIZED (SELECT args_base.*,")
        .push_bind(raw.to_owned())
        .push("::text raw FROM args_base)");
    let ranked = words && q.sort == "relevance";
    let seed = if field.is_none() { anchor(raw) } else { None };
    let fast = ranked
        && seed.is_none()
        && matches!(q.scope, Scope::Posts | Scope::All)
        && q.rules.iter().all(|r| r.key == Key::Source);
    if words {
        text_candidates(&mut sql, field, seed.as_deref(), narrow, raw);
    } else {
        sql.push(", input AS NOT MATERIALIZED (SELECT * FROM args)");
        if following {
            followed_ids(&mut sql, plan);
        }
    }
    let score = filters::score(plan);
    let order = filters::order_text(q);
    if fast {
        recent_and_titles(&mut sql, q, narrow);
    } else if ranked {
        // Pick exact titles before truncating. The rest of this inexpensive
        // pass orders by local id. Bound full-document checks and social
        // scoring to this window, and expose the limit to the reader.
        sql.push(", candidates AS MATERIALIZED (SELECT c.id");
        base(&mut sql, plan, ranked);
        if seed.is_some() {
            // A match on one common word is not enough to consume a slot.
            sql.push(policy::DOCUMENT);
        }
        sql.push(" ORDER BY (lower(c.title)=lower(i.term)) DESC NULLS LAST,c.id DESC LIMIT ")
            .push_bind(MAX_RANKED + 1)
            .push(")");
    }
    sql.push(", ranked AS (SELECT c.id,(")
        .push(score)
        .push(")::bigint AS score,")
        .push(order)
        .push(" AS sort_name");
    let diversify = ranked && q.scope == Scope::All;
    if diversify {
        sql.push(", CASE WHEN c.object_type IN ('Audio','Video','Event') THEN c.object_type ELSE 'Post' END AS bucket");
    }
    if ranked {
        sql.push(" FROM candidates h JOIN statuses c ON c.id=h.id CROSS JOIN input i WHERE c.deleted_at IS NULL ");
    } else if following {
        sql.push(" FROM followed c");
    } else {
        base(&mut sql, plan, ranked);
    }
    // Access and document checks stay inside the statement and before
    // LIMIT. A lateral lookup with OFFSET 0 lets Postgres stop at the first
    // eligible page, rather than re-checking every author and every media
    // description to sort ten results. No unchecked row leaves the database.
    if diversify {
        // Posts, videos, events and audio share one text index. Give each a
        // chance to reach the final merge without an extra full-text scan.
        sql.push(
            "), ordered AS (SELECT ranked.*,row_number() OVER (
            PARTITION BY bucket ORDER BY score DESC,id DESC)>4 AS overflow
            FROM ranked ORDER BY overflow,score DESC,id DESC",
        );
    } else {
        sql.push("), ordered AS (SELECT * FROM ranked result");
        plan.page.order(&mut sql, "post");
    }
    sql.push(" OFFSET 0), page AS MATERIALIZED (SELECT hit.* FROM ordered hit
              JOIN LATERAL (SELECT c.id FROM statuses c JOIN accounts a ON a.id=c.account_id CROSS JOIN input i -- STUBFILTER
                 WHERE c.id=hit.id AND c.deleted_at IS NULL AND a.deleted_at IS NULL AND a.suspended_at IS NULL
                 AND (a.portable OR instance_domain_allowed(a.domain))");
    // The following-only window already checked accepted follows and
    // original posts in this same statement. No second follower join.
    if deferred(q) {
        filters::apply(&mut sql, plan);
    }
    eligibility(&mut sql, q);
    visible(&mut sql, q);
    sql.push(" OFFSET 0) checked ON TRUE ORDER BY ");
    if diversify {
        sql.push("hit.overflow,");
    }
    if matches!(q.sort.as_str(), "name" | "artist" | "album") {
        sql.push("hit.sort_name COLLATE \"C\",");
    } else if q.sort != "relevance" || words {
        sql.push("hit.score DESC,");
    }
    sql.push("hit.id DESC LIMIT ")
        .push_bind(if diversify { 16 } else { plan.limit() });
    sql.push(") SELECT c.id,c.uri,c.account_id,c.content,c.created_at,c.updated_at,c.visibility,
        c.in_reply_to_id,c.reblog_of_id,c.edited_at,c.spoiler_text,c.sensitive,c.language,c.url,
        c.quote_approval_policy,c.application_id,c.title,c.object_type,c.external_url,page.score,page.sort_name,")
        .push(extra(field)).push(" AS extra,")
        .push(if ranked{format!("(SELECT count(*)>{MAX_RANKED} FROM candidates)")}else{String::from("false")})
        .push(" AS limited FROM page JOIN LATERAL (SELECT * FROM statuses WHERE id=page.id OFFSET 0) c ON TRUE CROSS JOIN input i
            WHERE c.deleted_at IS NULL -- STUBFILTER
            ORDER BY page.score DESC,page.sort_name COLLATE \"C\",page.id DESC");
    let rows = sql.build_query_as::<Post>().fetch_all(db).await?;
    let limited = rows.first().is_some_and(|r| r.limited);
    Ok((rows.into_iter().map(|r| r.hit(q.scope)).collect(), limited))
}

#[cfg(test)]
mod tests {
    use super::anchor;
    #[test]
    fn candidate_terms_preserve_phrases_and_alternatives() {
        assert_eq!(anchor(r#""bench benchsearch corpus note""#), None);
        assert_eq!(
            anchor("bench benchsearch corpus note").as_deref(),
            Some("benchsearch")
        );
        assert_eq!(
            anchor(r#""blue sky" day OR red -sunset"#).as_deref(),
            Some(r#""blue sky" OR red"#)
        );
        assert_eq!(anchor("red OR blue"), None);
        assert_eq!(anchor("rust -crab"), None);
    }
}
