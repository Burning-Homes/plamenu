//! Local and previously encountered actors. Never use the network here.
//! Full address resolution, when explicitly requested, precedes this read.
use super::{
    Hit, Item, Key, Link, Plan, Point, Scope,
    sql::{self, Sql},
};
use plamenu_db::account;
use sqlx::PgConnection;

const VECTOR: &str = "(setweight(to_tsvector('simple',a.display_name),'A') ||
    setweight(to_tsvector('simple',a.username),'B') ||
    setweight(to_tsvector('simple',coalesce(a.domain,'')),'C'))";
const CHANNEL: &str = "(EXISTS(SELECT 1 FROM video_channels ch WHERE ch.account_id=a.id) OR EXISTS(SELECT 1 FROM remote_video_channels rv WHERE rv.channel_id=a.id))";
const MEMBERS: &str =
    "(SELECT count(*) FROM follows f WHERE f.target_account_id=a.id AND NOT f.pending)";
const ACTIVE_AT: &str = "(SELECT max(s.created_at) FROM statuses s WHERE s.account_id=a.id AND s.deleted_at IS NULL AND s.visibility='public' AND s.ingest_provenance<>'history')";

// Match the SQL projection, including the two independent directions of a follow.
#[allow(clippy::struct_excessive_bools)]
#[derive(sqlx::FromRow)]
struct Row {
    id: i64,
    uri: Option<String>,
    url: Option<String>,
    score: i64,
    sort_name: String,
    following: bool,
    follower: bool,
    is_group: bool,
    channel: bool,
    excerpt: Option<String>,
    handle: String,
    display_name: String,
}

impl Row {
    fn hit(self) -> Hit {
        let scope = if self.channel {
            Scope::Videos
        } else if self.is_group {
            Scope::Groups
        } else {
            Scope::People
        };
        Hit {
            scope,
            point: Point::new(self.score, self.sort_name, self.id, "actor"),
            item: Item::Account {
                id: self.id,
                following: self.following,
                follower: self.follower,
                excerpt: self.excerpt,
                handle: self.handle,
                name: self.display_name,
            },
            identities: self.uri.into_iter().chain(self.url).collect(),
        }
    }
}

// A group has no canonical language. Test its attributed public posts
// instead, requiring the same post to satisfy the selected language and tags.
fn group_posts(sql: &mut Sql, q: &super::Query) {
    if q.scope != Scope::Groups || !q.has(Key::Language) && !q.has(Key::Tag) {
        return;
    }
    sql.push(" AND EXISTS(SELECT 1 FROM (
        SELECT sm.status_id FROM status_mentions sm WHERE g.account_id=sm.account_id
        UNION ALL SELECT b.reblog_of_id FROM statuses b WHERE b.account_id=a.id
           AND b.reblog_of_id IS NOT NULL AND b.deleted_at IS NULL AND b.visibility='public'
        ) refs JOIN statuses s ON s.id=refs.status_id JOIN accounts writer ON writer.id=s.account_id
        WHERE s.deleted_at IS NULL AND s.visibility='public' AND s.reblog_of_id IS NULL
           AND s.ingest_provenance<>'history' AND writer.indexable AND writer.deleted_at IS NULL
           AND writer.suspended_at IS NULL AND NOT account_hidden(i.viewer,writer.id)
           AND NOT account_silenced(writer.id) AND (writer.portable OR instance_domain_allowed(writer.domain))");
    let mut conditions = q.clone();
    conditions
        .rules
        .retain(|r| matches!(r.key, Key::Language | Key::Tag));
    sql::predicates(sql, &conditions, |s, r| {
        if r.key == Key::Language {
            sql::language(s, "s.language", &r.value);
        } else {
            s.push("EXISTS(SELECT 1 FROM status_tags st JOIN tags t ON st.tag_id=t.id WHERE st.status_id=s.id AND lower(t.name)=lower(")
                .push_bind(r.value.trim_start_matches('#').to_owned()).push("))");
        }
    });
    sql.push(")");
}

fn filters(sql: &mut Sql, plan: &Plan<'_>) {
    let q = plan.q;
    group_posts(sql, q);
    sql::predicates_except(sql, q, &[Key::Tag, Key::Language], |sql, rule| {
        let value = rule.value.as_str();
        match rule.key {
            Key::Kind => {
                sql.push(match value {
                    "individual" => "coalesce(a.actor_type,'Person')='Person' AND NOT a.is_bot",
                    "organization" => "a.actor_type='Organization'",
                    "service" => "a.actor_type IN ('Service','Application')",
                    "bot" => "a.is_bot",
                    "channel" => CHANNEL,
                    _ => "FALSE",
                });
            }
            Key::Origin | Key::Server => sql::origin(sql, "a", rule),
            Key::Relationship => sql::relationship(sql, value),
            Key::Feed => sql::feed(sql, value),
            Key::Collection => {
                sql.push("EXISTS (SELECT 1 FROM collection_items ci JOIN collections c ON c.id=ci.collection_id
                    JOIN accounts owner ON owner.id=c.account_id WHERE ci.state='accepted' AND ci.account_id=a.id
                    AND (c.discoverable OR c.account_id=i.viewer) AND owner.deleted_at IS NULL
                    AND NOT account_hidden(i.viewer,c.account_id) AND (owner.portable OR instance_domain_allowed(owner.domain))
                    AND c.id=").push_bind(sql::reference(value)).push(")");
            }
            Key::Profile => {
                sql.push(match value{
                "locked"=>"a.locked","open"=>"NOT a.locked","moved"=>"a.moved_to_uri IS NOT NULL",
                "avatar"=>"a.avatar_file_name IS NOT NULL OR a.avatar_remote_url IS NOT NULL",
                "verified"=>"EXISTS(SELECT 1 FROM account_fields f WHERE f.account_id=a.id AND f.verified_at IS NOT NULL)",
                _=>"a.discoverable AND a.note<>''",
            });
            }
            Key::Bio => {
                sql.push("a.discoverable IS TRUE AND to_tsvector('simple',left(a.note,64000)) @@ websearch_to_tsquery('simple',")
                    .push_bind(rule.value.clone()).push(")");
            }
            Key::Active => sql::period(sql, ACTIVE_AT, rule),
            Key::Featured => {
                sql.push("EXISTS(SELECT 1 FROM featured_tags ft JOIN tags t ON t.id=ft.tag_id WHERE ft.account_id=a.id AND lower(t.name)=lower(")
                    .push_bind(value.trim_start_matches('#').to_owned()).push("))");
            }
            Key::Notes => {
                sql.push("EXISTS(SELECT 1 FROM account_notes n WHERE n.target_account_id=a.id AND n.account_id=i.viewer AND ");
                sql::includes(sql, "n.comment", value);
                sql.push(")");
            }
            Key::Members => sql::bounds(sql, MEMBERS, rule),
            Key::Sensitive => sql::sensitive(sql, "coalesce(g.sensitive,rg.sensitive)", value),
            Key::Access => {
                sql.push(if value == "open" {
                    "coalesce(g.membership_policy='open',NOT a.locked)"
                } else {
                    "coalesce(g.membership_policy<>'open',a.locked)"
                });
            }
            Key::In if value == "following" => sql::relationship(sql, "following"),
            Key::In => {
                sql.push("EXISTS(SELECT 1 FROM video_channels vc WHERE vc.account_id=a.id AND vc.owner_account_id=i.viewer)");
            }
            k if k.is_date() => sql::period(sql, "a.created_at", rule),
            _ => {
                sql.push("FALSE");
            }
        }
    });
}

fn rank(sql: &mut Sql, plan: &Plan<'_>, address: bool) {
    let q = plan.q;
    let sort = q.sort.as_str();
    match sort {
        "active" => {
            sql.push(sql::stamp(ACTIVE_AT));
        }
        "newest" => {
            sql.push(sql::stamp("a.created_at"));
        }
        "oldest" => {
            sql.push("-").push(sql::stamp("a.created_at"));
        }
        "name" => {
            sql.push("0");
        }
        "followed" => {
            sql.push("coalesce((SELECT f.id FROM follows f WHERE f.account_id=i.viewer AND f.target_account_id=a.id AND NOT f.pending),0)");
        }
        "members" | "followers" => {
            sql.push(MEMBERS);
        }
        _ => {
            if address {
                sql.push("CASE WHEN a.actor_type='Group' THEN 1100 ELSE 1110 END");
            } else {
                sql.push(
                    "CASE WHEN i.term='' THEN 0 WHEN lower(a.username)=lower(i.term) THEN 940
                    WHEN lower(a.display_name)=lower(i.term) THEN 900
                    WHEN strpos(lower(a.display_name),lower(i.term))>0 THEN 750
                    WHEN starts_with(lower(a.username),lower(i.term)) THEN 685
                    WHEN ",
                )
                .push(VECTOR)
                .push(" @@ i.prefix THEN 610 ELSE 330 END");
                if q.text.starts_with('@') {
                    sql.push(
                        " + CASE WHEN a.actor_type IS DISTINCT FROM 'Group' THEN 180 ELSE 0 END",
                    );
                }
                if q.text.starts_with('!') {
                    sql.push(" + 180");
                }
            }
            if !address && q.personal && plan.viewer.is_some() {
                sql.push(" + 22*(")
                    .push(sql::FOLLOWING)
                    .push(")::int + 10*(")
                    .push(sql::FOLLOWER)
                    .push(")::int");
            }
        }
    }
}

fn candidates(sql: &mut Sql, plan: &Plan<'_>, prefix: String, words: bool, profile: bool) {
    let q = plan.q;
    sql.push(", criteria AS NOT MATERIALIZED (SELECT input.*,");
    if q.uses_expression() {
        sql.push("websearch_to_tsquery('simple',")
            .push_bind(q.terms().to_owned())
            .push(")");
    } else {
        sql.push("to_tsquery('simple',").push_bind(prefix).push(")");
    }
    sql.push(" AS prefix,websearch_to_tsquery('simple',")
        .push_bind(q.terms().to_owned())
        .push(") AS profile FROM input)");
    // Separate index scans avoid a sequential scan when the third arm is
    // an EXISTS on profile fields. Never call visibility functions on every
    // account on a large server just to retrieve the first twenty people.
    if words {
        sql.push(
            ", matched AS MATERIALIZED (SELECT a.id FROM accounts a CROSS JOIN criteria i WHERE ",
        )
        .push(VECTOR)
        .push(" @@ i.prefix");
        if profile {
            // A bio-only hit can occupy a few preview slots at most. Sample
            // this secondary arm for an unrestricted overview, independently
            // of identifier/name matches. Scoped People remains exhaustive.
            let preview = q.scope == Scope::All && q.rules.is_empty();
            sql.push(" UNION (SELECT a.id FROM accounts a CROSS JOIN criteria i WHERE a.discoverable IS TRUE AND to_tsvector('simple',left(a.note,64000)) @@ i.profile");
            if preview {
                sql.push(" ORDER BY a.id DESC LIMIT 120");
            }
            sql.push(") UNION (SELECT f.account_id FROM account_fields f JOIN accounts a ON a.id=f.account_id CROSS JOIN criteria i
                WHERE a.discoverable IS TRUE AND to_tsvector('simple',left(f.name || ' ' || f.value,64000)) @@ i.profile");
            if preview {
                sql.push(" ORDER BY f.account_id DESC LIMIT 120");
            }
            sql.push(")");
        }
        sql.push(")");
    }
}

fn restrict(sql: &mut Sql, q: &super::Query, exact: Option<&[i64]>, address: bool, words: bool) {
    sql.push(" WHERE a.suspended_at IS NULL AND a.deleted_at IS NULL AND NOT a.is_internal");
    // A first-page lookup can import the exact actor after creation of
    // the paging snapshot. Only that bounded, explicitly resolved set can
    // bypass the ceiling. Ordinary pages keep the stable snapshot.
    if exact.is_none() {
        sql.push(" AND a.id<=i.ceiling");
    }
    if let Some(ids) = exact {
        sql.push(" AND a.id=ANY(").push_bind(ids.to_vec()).push(")");
    } else if address {
        sql.push(" AND ");
        sql::actor(sql, "a", &q.text);
    } else if !words
        && !q.has(Key::Relationship)
        && !q.has(Key::Feed)
        && !q.has(Key::Collection)
        && !q.has(Key::In)
        && !q.has(Key::Notes)
    {
        sql.push(" AND a.discoverable IS TRUE");
    }
    if q.scope == Scope::People {
        sql.push(" AND a.actor_type IS DISTINCT FROM 'Group'");
    }
    if q.scope == Scope::Groups || q.text.starts_with('!') {
        sql.push(" AND a.actor_type='Group' AND NOT ").push(CHANNEL);
    }
    if q.scope == Scope::Videos {
        sql.push(" AND a.id IN(SELECT account_id FROM video_channels UNION ALL SELECT channel_id FROM remote_video_channels)");
    }
}

fn card_fields(sql: &mut Sql, suggest: bool, profile: bool) {
    sql.push(
        "a.uri,a.url, a.username||coalesce('@'||a.domain,'') AS handle,a.display_name,
         coalesce(a.actor_type='Group',false) AS is_group,",
    )
    .push(CHANNEL)
    .push(" AS channel, ")
    .push(sql::FOLLOWING)
    .push(" AS following, ")
    .push(sql::FOLLOWER)
    .push(" AS follower,");
    if suggest {
        sql.push(" NULL::text AS excerpt ");
    } else if profile {
        sql.push(" CASE WHEN a.discoverable IS TRUE THEN coalesce(
            (SELECT left(f.name || ' · ' || f.value,2000) FROM account_fields f WHERE f.account_id=a.id AND
               to_tsvector('simple',left(f.name || ' ' || f.value,64000)) @@ i.profile ORDER BY position LIMIT 1),
            left(a.note,2000)) END AS excerpt ");
    } else {
        sql.push(" CASE WHEN a.discoverable IS TRUE AND a.note<>'' THEN left(a.note,2000) END AS excerpt ");
    }
}

fn visible(sql: &mut Sql, address: bool) {
    sql.push(sql::ACTIVE);
    if !address {
        sql.push(" AND (NOT account_silenced(a.id) OR ")
            .push(sql::FOLLOWING)
            .push(")");
    }
}

// The unfiltered People directory is already in descending account ID
// order. Put the page limit on that scan, in the same query as the viewer
// checks. Sorting the entire directory before an outer lateral join made
// the first page depend heavily on the planner's scan cost estimates.
fn directory(plan: &Plan<'_>) -> Sql {
    let mut sql = plan.input("");
    sql.push("SELECT a.id,0::bigint AS score,''::text AS sort_name,");
    card_fields(&mut sql, false, false);
    sql.push(" FROM accounts a CROSS JOIN input i");
    restrict(&mut sql, plan.q, None, false, false);
    visible(&mut sql, false);
    if let Some(last) = &plan.page.after {
        sql.push(" AND a.id<").push_bind(last.id.0);
    }
    sql.push(" ORDER BY a.id DESC LIMIT ")
        .push_bind(plan.limit());
    sql
}

pub(super) async fn accounts(
    plan: &Plan<'_>,
    db: &mut PgConnection,
    exact: Option<&[i64]>,
    suggest: bool,
) -> Result<Vec<Hit>, sqlx::Error> {
    let q = plan.q;
    let term = q.text.trim_start_matches(['@', '!']).trim_matches('"');
    let address = term.contains('@') && !term.contains(char::is_whitespace);
    if (q.text.starts_with('#') || (term.is_empty() && !q.text.is_empty()))
        || (plan.viewer.is_none() && !address && term.chars().count() < 3)
    {
        return Ok(vec![]);
    }
    if q.scope == Scope::People && q.is_empty() && q.sort == "relevance" && !suggest {
        let rows = directory(plan)
            .build_query_as::<Row>()
            .fetch_all(db)
            .await?;
        return Ok(rows.into_iter().map(Row::hit).collect());
    }
    let Some(prefix) = account::search_tsquery(term).or_else(|| term.is_empty().then(String::new))
    else {
        return Ok(vec![]);
    };
    let mut sql = plan.input(term);
    let words = !term.is_empty() && !address && exact.is_none();
    let profile = words
        && !suggest
        && plan.viewer.is_some()
        && term.chars().count() >= 3
        && !q.text.starts_with(['@', '!']);
    candidates(&mut sql, plan, prefix, words, profile);
    sql.push(", ranked AS (SELECT a.id,(");
    if term.is_empty() && q.sort == "relevance" {
        sql.push("0");
    } else {
        rank(&mut sql, plan, address);
    }
    sql.push(")::bigint AS score,");
    if q.sort == "name" || words && q.sort == "relevance" {
        sql.push("lower(left(coalesce(nullif(a.display_name,''),a.username),200))");
    } else {
        sql.push("''::text");
    }
    sql.push(" AS sort_name FROM accounts a CROSS JOIN criteria i ");
    if words {
        sql.push(" JOIN matched mh ON a.id=mh.id ");
    }
    if q.scope == Scope::Groups {
        sql.push(" LEFT JOIN groups g ON g.account_id=a.id LEFT JOIN remote_groups rg ON rg.account_id=a.id ");
    }
    restrict(&mut sql, q, exact, address, words);
    filters(&mut sql, plan);
    sql.push("), ordered AS (SELECT * FROM ranked result");
    plan.page.order(&mut sql, "actor");
    sql.push(
        " OFFSET 0) SELECT result.id,result.score,result.sort_name,actor.* FROM ordered result
        JOIN LATERAL (SELECT ",
    );
    card_fields(&mut sql, suggest, profile);
    sql.push(" FROM accounts a CROSS JOIN criteria i WHERE a.id=result.id ");
    visible(&mut sql, address);
    // Avoid an outer sort on literal scores. PostgreSQL would otherwise
    // evaluate the lateral access check for the entire directory before LIMIT.
    sql.push(" OFFSET 0) actor ON TRUE ORDER BY ");
    if q.sort != "name" && (!term.is_empty() || q.sort != "relevance") {
        sql.push("result.score DESC,");
    }
    if q.sort == "name" || words && q.sort == "relevance" {
        sql.push("result.sort_name COLLATE \"C\",");
    }
    sql.push("result.id DESC LIMIT ")
        .push_bind(if suggest { 5 } else { plan.limit() });
    let rows = sql.build_query_as::<Row>().fetch_all(db).await?;
    Ok(rows.into_iter().map(Row::hit).collect())
}

pub(super) async fn tags(
    plan: &Plan<'_>,
    db: &mut PgConnection,
    suggest: bool,
) -> Result<Vec<Hit>, sqlx::Error> {
    let q = plan.q;
    let term = q.text.trim_start_matches('#');
    if term.contains(char::is_whitespace)
        || term.starts_with(['@', '!'])
        || (suggest && term.is_empty())
    {
        return Ok(vec![]);
    }
    let mut sql = plan.input(term);
    if let Some(topic) = q.value(Key::Related) {
        // Derive co-occurrences from a bounded, visible public sample.
        // Avoid exposing unlisted posts or suppressed hashtag names.
        sql.push(", related AS MATERIALIZED (SELECT extra.tag_id, count(*) AS uses FROM (
            SELECT st.status_id, st.tag_id FROM tags seed JOIN status_tags st ON st.tag_id=seed.id
            JOIN statuses s ON s.id=st.status_id JOIN accounts author ON author.id=s.account_id CROSS JOIN input v
            WHERE seed.listable IS NOT FALSE AND lower(seed.name)=lower(")
            .push_bind(topic.trim_start_matches('#').to_owned()).push(")
            AND s.id<=v.ceiling AND s.deleted_at IS NULL AND s.visibility='public' AND s.reblog_of_id IS NULL
            AND s.ingest_provenance<>'history' AND author.indexable AND author.deleted_at IS NULL
            AND author.suspended_at IS NULL AND NOT account_hidden(v.viewer,author.id)
            AND NOT account_silenced(author.id) AND (author.portable OR instance_domain_allowed(author.domain))
            ORDER BY st.status_id DESC LIMIT 200) sample JOIN status_tags extra
            ON extra.status_id=sample.status_id AND extra.tag_id<>sample.tag_id GROUP BY extra.tag_id)");
    }
    sql.push("SELECT * FROM (SELECT t.id,t.name,");
    match q.sort.as_str(){
        "popular"=>sql.push("coalesce((SELECT sum(uses) FROM tag_usages u WHERE u.tag_id=t.id AND u.day>=current_date-7),0)"),
        "name"=>sql.push("0"),
        _ if q.has(Key::Related)=> sql.push("(SELECT uses FROM related r WHERE r.tag_id=t.id)"),
        _ if term.is_empty()=>sql.push("0"),
        _=>sql.push(if q.text.starts_with('#'){"CASE WHEN lower(name)=lower(i.term) THEN 1250 ELSE 720-least(length(name),100) END"}
            else{"CASE WHEN lower(name)=lower(i.term) THEN 910 ELSE 600-least(length(name),100) END"}),
    };
    sql.push("::bigint AS score, lower(left(t.name,200)) AS sort_name FROM tags t CROSS JOIN input i WHERE
        t.listable IS NOT FALSE AND t.id<=i.ceiling AND lower(t.name) LIKE lower(")
        .push_bind(format!("{}%",sql::pattern(term))).push(")");
    if q.has(Key::Related) {
        sql.push(" AND t.id IN (SELECT tag_id FROM related)");
    }
    if q.value(Key::In) == Some("following") {
        sql.push(" AND EXISTS (SELECT 1 FROM tag_follows tf WHERE tf.account_id=i.viewer AND tf.tag_id=t.id)");
    }
    sql.push(") result");
    plan.page
        .seek(&mut sql, "tag", if suggest { 3 } else { plan.limit() });
    let rows = sql
        .build_query_as::<(i64, String, i64, String)>()
        .fetch_all(db)
        .await?;
    Ok(rows
        .into_iter()
        .map(|(id, name, score, order)| {
            Hit::link(
                Scope::Tags,
                Point::new(score, order, id, "tag"),
                Link {
                    url: format!("/tags/{name}"),
                    title: format!("#{name}"),
                    ..Link::default()
                },
            )
        })
        .collect())
}
