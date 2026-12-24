//! First-party catalogues. Each branch selects only display metadata,
//! checks its own access policy and compiles only applicable constraints.
//! UNION ALL keeps these reads to one round trip per enabled catalogue.
//! Ordering, seek and the per-source bound apply before returning to Rust.
mod apps;
mod audio;
pub(super) mod collections;
mod servers;

use super::{
    Hit, Key, Link, Plan, Point, Query, Rule, Scope,
    sql::{self, Sql},
};
use sqlx::PgConnection;
use time::OffsetDateTime;

#[derive(sqlx::FromRow)]
struct Row {
    id: i64,
    title: String,
    href: String,
    description: String,
    detail: String,
    kind: String,
    duration: Option<f64>,
    date: Option<OffsetDateTime>,
    sensitive: bool,
    artwork: Option<String>,
    identity: Option<String>,
    score: i64,
    sort_name: String,
    source: String,
}

impl Row {
    fn hit(self, scope: Scope) -> Hit {
        let mut hit = Hit::link(
            scope,
            Point::new(self.score, self.sort_name, self.id, &self.source),
            Link {
                title: self.title,
                url: self.href,
                description: self.description,
                detail: self.detail,
                kind: self.kind,
                duration: self.duration,
                date: self.date,
                sensitive: self.sensitive,
                image: self.artwork,
            },
        );
        hit.identities
            .extend(self.identity.filter(|s| !s.is_empty()));
        hit
    }
}

/// Every expression here is internal SQL. Values supplied by the reader
/// enter exclusively through query parameters in the filter compiler.
struct Document<'a> {
    source: &'a str,
    kind: &'a str,
    id: &'a str,
    title: &'a str,
    href: &'a str,
    description: &'a str,
    detail: &'a str,
    terms: &'a str,
    duration: &'a str,
    date: &'a str,
    updated: &'a str,
    sensitive: &'a str,
    artwork: &'a str,
    identity: &'a str,
    alphabetical: &'a str,
    metric: &'a str,
    boost: &'a str,
    tie: &'a str,
}

impl Default for Document<'_> {
    fn default() -> Self {
        Self {
            source: "",
            kind: "''",
            id: "p.id",
            title: "p.name",
            href: "''",
            description: "''",
            detail: "''",
            terms: "''",
            duration: "NULL",
            date: "NULL",
            updated: "NULL",
            sensitive: "false",
            artwork: "NULL",
            identity: "NULL",
            alphabetical: "",
            metric: "NULL",
            boost: "0",
            tie: "",
        }
    }
}

struct Catalogue<'a> {
    plan: &'a Plan<'a>,
    sql: Sql,
    branches: usize,
}

impl<'a> Catalogue<'a> {
    fn new(plan: &'a Plan<'a>) -> Self {
        let mut sql = plan.bindings("args", plan.q.text.trim_matches('"'));
        sql.push(", input AS NOT MATERIALIZED (SELECT args.*,websearch_to_tsquery('simple',")
            .push_bind(plan.q.terms().to_owned())
            .push(") AS query FROM args) ");
        Self {
            plan,
            sql,
            branches: 0,
        }
    }

    fn branch(
        &mut self,
        doc: &Document<'_>,
        tables: &str,
        eligibility: &str,
        filter: impl FnMut(&mut Sql, &Rule),
    ) {
        let plan = self.plan;
        let q = plan.q;
        let sql = &mut self.sql;
        if self.branches > 0 {
            sql.push(" UNION ALL ");
        }
        self.branches += 1;
        let source = doc.source;
        let name = if doc.alphabetical.is_empty() {
            doc.title
        } else {
            doc.alphabetical
        };
        let sort = match q.sort.as_str() {
            "oldest" => format!("-{}", sql::stamp(doc.date)),
            "newest" => sql::stamp(doc.date),
            "updated" => sql::stamp(doc.updated),
            "shortest" => format!(
                "coalesce(-(({})*1000)::bigint,-9223372036854775807)",
                doc.duration
            ),
            "longest" => format!("coalesce((({})*1000)::bigint,-1)", doc.duration),
            "size" | "members" | "year" | "plays" | "played" | "track" => {
                format!("coalesce(({})::bigint,-1)", doc.metric)
            }
            "relevance" if !q.text.is_empty() => {
                let boost = if q.personal { doc.boost } else { "0" };
                format!(
                    "CASE WHEN lower({0})=lower(i.term) THEN 910
                    WHEN strpos(lower({0}),lower(i.term))>0 THEN 760
                    WHEN to_tsvector('simple',coalesce({0},'')) @@ i.query THEN 660
                    ELSE 395 END + ({boost})",
                    doc.title
                )
            }
            _ => "0".into(),
        };
        let order = if matches!(q.sort.as_str(), "name" | "artist" | "album") {
            format!("lower(left(coalesce({name},''),200))")
        } else {
            "''::text".into()
        };
        let order = if doc.tie.is_empty() {
            order
        } else {
            format!("({order})||' '||{}", doc.tie)
        };
        sql.push(format!("(SELECT * FROM (SELECT {id}::bigint AS id, ({kind})::text AS kind, '{source}'::text AS source,
            coalesce({title},'') AS title, ({href})::text AS href,
            left(coalesce({desc},''),2000) AS description, left(coalesce({detail},''),500) AS detail,
            ({duration})::double precision AS duration, ({date})::timestamptz AS date,
            coalesce({sensitive},false) AS sensitive, ({art})::text AS artwork, ({identity})::text AS identity,
            ({sort})::bigint AS score,{order} AS sort_name
            FROM {tables} CROSS JOIN input i WHERE {id}<=i.ceiling AND ({eligibility}) ",
            id=doc.id,kind=doc.kind,title=doc.title,href=doc.href,
            desc=doc.description,detail=doc.detail,duration=doc.duration,date=doc.date,
            sensitive=doc.sensitive,art=doc.artwork,identity=doc.identity));
        if !q.text.is_empty() {
            let text = match q.value(Key::Field) {
                Some("title") => format!("coalesce({},'')", doc.title),
                Some("body") => format!("coalesce({},'')", doc.description),
                _ => format!(
                    "coalesce({},'') || ' ' || coalesce({},'') || ' ' || coalesce({},'')",
                    doc.title, doc.description, doc.terms
                ),
            };
            sql.push(format!(
                " AND (to_tsvector('simple',left(({text}),64000)) @@ i.query"
            ));
            if q.value(Key::Field) != Some("body")
                && !q.text.contains(char::is_whitespace)
                && !q.text.starts_with(['-', '"'])
            {
                sql.push(format!(
                    " OR starts_with(lower({}),lower(i.term))",
                    doc.title
                ));
            }
            sql.push(")");
        }
        sql::predicates(sql, q, filter);
        sql.push(") result");
        plan.page.seek(sql, source, plan.limit());
        sql.push(")");
    }

    async fn finish(
        mut self,
        db: &mut PgConnection,
        scope: Scope,
    ) -> Result<Vec<Hit>, sqlx::Error> {
        if self.branches == 0 {
            return Ok(Vec::new());
        }
        let rows = self.sql.build_query_as::<Row>().fetch_all(db).await?;
        Ok(rows.into_iter().map(|row| row.hit(scope)).collect())
    }
}

const HANDLE: &str = "'@'||a.username||coalesce('@'||a.domain,'')";
pub(super) const OWNER:&str=" AND a.suspended_at IS NULL AND a.deleted_at IS NULL AND NOT a.is_internal
    AND a.handle_state NOT IN ('invalidated','disputed')
    AND (a.portable OR instance_domain_allowed(a.domain))
    AND NOT account_hidden(i.viewer,a.id) AND (a.id=i.viewer OR NOT account_silenced(a.id))
    AND NOT EXISTS(SELECT 1 FROM users u WHERE u.account_id=a.id AND (NOT u.approved OR u.confirmed_at IS NULL))";

pub(super) async fn search(
    plan: &Plan<'_>,
    db: &mut PgConnection,
) -> Result<Vec<Hit>, sqlx::Error> {
    let q = plan.q;
    let mut hits = Vec::new();
    if plan.preview("collections")
        && matches!(
            q.scope,
            Scope::Collections | Scope::All | Scope::Audio | Scope::Videos
        )
    {
        hits.extend(collections::search(plan, db).await?);
    }
    if plan.preview("audio") && matches!(q.scope, Scope::All | Scope::Audio) {
        hits.extend(audio::search(plan, db).await?);
    }
    if plan.preview("apps")
        && matches!(q.scope, Scope::All | Scope::Apps)
        && (q.scope != Scope::All || !q.has(Key::Server) && !q.has(Key::Origin))
    {
        hits.extend(apps::search(plan, db).await?);
    }
    if plan.preview("servers") && matches!(q.scope, Scope::All | Scope::Servers) {
        hits.extend(servers::search(plan, db).await?);
    }
    Ok(hits)
}
