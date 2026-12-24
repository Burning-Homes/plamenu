//! Shared bind-only SQL fragments. The filter compiler never accepts raw
//! column, order or predicate names from a request.
use super::{Bounds, Key, Page, Query, Rule, Scope, date, instant};
use crate::AppState;
use sqlx::{Postgres, QueryBuilder};

pub(super) type Sql = QueryBuilder<Postgres>;

pub(crate) struct Plan<'a> {
    pub state: &'a AppState,
    pub viewer: Option<i64>,
    pub can_catalog: bool,
    pub zone: &'a str,
    pub q: &'a Query,
    pub page: &'a Page,
}

impl Plan<'_> {
    pub fn preview(&self, source: &str) -> bool {
        self.q.scope != Scope::All || self.state.config.web_search.preview(source)
    }
    pub fn limit(&self) -> i64 {
        if self.q.scope == Scope::All { 10 } else { 21 }
    }

    pub fn input(&self, term: &str) -> Sql {
        self.bindings("input", term)
    }
    pub fn bindings(&self, table: &'static str, term: &str) -> Sql {
        let mut sql = Sql::new(format!("WITH {table} AS NOT MATERIALIZED (SELECT "));
        sql.push_bind(self.viewer)
            .push("::bigint viewer, ")
            .push_bind(term.to_owned())
            .push("::text term, ")
            .push_bind(self.state.config.domain.clone())
            .push("::text domain, ")
            .push_bind(self.state.config.account_domain.clone())
            .push("::text account_domain, ")
            .push_bind(self.page.ceiling)
            .push("::bigint ceiling, ")
            .push_bind(self.zone.to_owned())
            .push("::text zone, ")
            .push_bind(plamenu_db::id::time_of(self.page.ceiling))
            .push("::timestamptz as_of) ");
        sql
    }
}

pub(super) const ACTIVE: &str = " AND a.suspended_at IS NULL AND a.deleted_at IS NULL
    AND NOT a.is_internal AND a.handle_state NOT IN ('invalidated','disputed')
    AND (a.portable OR instance_domain_allowed(a.domain))
    AND NOT account_relationship_hidden(i.viewer,a.id)
    AND NOT EXISTS (SELECT 1 FROM users u WHERE u.account_id=a.id
        AND (NOT u.approved OR u.confirmed_at IS NULL)) ";

/// An actor can have the same username as a community. Explicit group
/// predicates also check the group attribution, not just handle spelling.
pub(super) fn actor(sql: &mut Sql, alias: &str, name: &str) {
    if name == "me" {
        sql.push(format!("{alias}.id=i.viewer"));
        return;
    }
    let raw = name.trim_start_matches(['@', '!']);
    if let Some(id) = raw.strip_prefix("id:").and_then(|s| s.parse::<i64>().ok()) {
        sql.push(format!("{alias}.id=")).push_bind(id);
        return;
    }
    let (username, domain) = raw.split_once('@').unwrap_or((raw, ""));
    sql.push(format!("(lower({alias}.username)=lower("))
        .push_bind(username.to_owned())
        .push(") AND ");
    if domain.is_empty() {
        sql.push(format!("({alias}.domain IS NULL OR {alias}.portable)"));
    } else {
        sql.push(format!("(lower({alias}.domain)=lower("))
            .push_bind(domain.to_owned())
            .push(format!(
                ") OR (({alias}.domain IS NULL OR {alias}.portable) AND lower("
            ))
            .push_bind(domain.to_owned())
            .push(") IN (i.domain,i.account_domain)))");
    }
    if name.starts_with('!') {
        sql.push(format!(" AND {alias}.actor_type='Group'"));
    }
    sql.push(")");
}

pub(super) fn origin(sql: &mut Sql, alias: &str, r: &Rule) {
    match r.key {
        Key::Origin => {
            if r.value == "remote" {
                sql.push("NOT ");
            }
            sql.push(format!("({alias}.domain IS NULL OR {alias}.portable)"));
        }
        Key::Server => {
            sql.push(format!("(lower({alias}.domain)=lower("))
                .push_bind(r.value.clone())
                .push(format!(
                    ") OR (({alias}.domain IS NULL OR {alias}.portable) AND lower("
                ))
                .push_bind(r.value.clone())
                .push(") IN (i.domain,i.account_domain)))");
        }
        _ => {
            sql.push("FALSE");
        }
    }
}

/// Combinations are AND across dimensions, OR for repeated positive actor,
/// language and origin choices. Exclusions always narrow the result.
pub(super) fn predicates(sql: &mut Sql, q: &Query, compile: impl FnMut(&mut Sql, &Rule)) {
    predicates_except(sql, q, &[], compile);
}

pub(super) fn predicates_except(
    sql: &mut Sql,
    q: &Query,
    except: &[Key],
    mut compile: impl FnMut(&mut Sql, &Rule),
) {
    let mut keys = std::collections::BTreeMap::new();
    for rule in &q.rules {
        if rule.key != Key::Source && !except.contains(&rule.key) {
            keys.entry((rule.key, rule.exclude))
                .or_insert_with(Vec::new)
                .push(rule);
        }
    }
    for ((k, exclude), rules) in keys {
        let and = matches!(k, Key::Has | Key::Is | Key::Tag);
        sql.push(if exclude { " AND NOT (" } else { " AND (" });
        for (n, rule) in rules.into_iter().enumerate() {
            if n > 0 {
                sql.push(if and && !exclude { " AND " } else { " OR " });
            }
            sql.push("(");
            compile(sql, rule);
            sql.push(")");
        }
        sql.push(")");
    }
}

pub(super) fn period(sql: &mut Sql, col: &str, r: &Rule) {
    if matches!(r.key, Key::Within | Key::Active) {
        let days = match r.value.as_str() {
            "day" => 1,
            "week" => 7,
            "month" => 30,
            _ => 365,
        };
        sql.push(format!("{col} >= i.as_of - make_interval(days=>"))
            .push_bind(days)
            .push(")");
        return;
    }
    let op = match r.key {
        Key::Before => "<",
        Key::After => ">",
        Key::Since => ">=",
        Key::Until => "<=",
        _ => "=",
    };
    if let Some(day) = date(&r.value) {
        // Use the viewer's wall clock. The day after a time change may
        // start 23 or 25 hours after the previous local midnight.
        let start = day.midnight();
        let end = day.next_day().unwrap_or(day).midnight();
        match r.key {
            Key::Before | Key::Since => {
                sql.push(format!("{col} {op} ("))
                    .push_bind(start)
                    .push(" AT TIME ZONE i.zone)");
            }
            Key::After | Key::Until => {
                sql.push(col)
                    .push(if r.key == Key::After { " >= (" } else { " < (" })
                    .push_bind(end)
                    .push(" AT TIME ZONE i.zone)");
            }
            _ => {
                sql.push(format!("{col} >= ("))
                    .push_bind(start)
                    .push(format!(" AT TIME ZONE i.zone) AND {col} < ("))
                    .push_bind(end)
                    .push(" AT TIME ZONE i.zone)");
            }
        }
    } else if let Some(at) = instant(&r.value) {
        sql.push(format!("{col} {op} ")).push_bind(at);
    } else {
        sql.push("FALSE");
    }
}

pub(super) fn bounds(sql: &mut Sql, col: &str, r: &Rule) {
    let Some(b) = Bounds::parse(&r.value, r.key == Key::Duration) else {
        sql.push("FALSE");
        return;
    };
    if let Some(low) = b.min {
        sql.push(col)
            .push(if b.strict { " > " } else { " >= " })
            .push_bind(low);
    }
    if let Some(high) = b.max {
        if b.min.is_some() {
            sql.push(" AND ");
        }
        sql.push(col)
            .push(if b.strict { " < " } else { " <= " })
            .push_bind(high);
    }
}

/// Only formats that identify the encoding. Containers such as m4a,
/// wav and ogg do not tell us which codec or bitrate the uploader used.
pub(super) fn audio_encoding(sql: &mut Sql, col: &str, value: &str) {
    sql.push("lower(trim(split_part(")
        .push(col)
        .push(", ';', 1))) IN ")
        .push(match value {
            "lossless" => "('flac','audio/flac','audio/x-flac','audio/alac')",
            "lossy" => {
                "('mp3','aac','audio/mp3','audio/mpeg','audio/aac','audio/opus','audio/vorbis')"
            }
            _ => "(NULL)",
        });
}

pub(super) fn includes(sql: &mut Sql, col: &str, needle: &str) {
    sql.push(format!("strpos(lower(coalesce({col},'')),lower("))
        .push_bind(needle.to_owned())
        .push("))>0");
}

pub(super) fn language(sql: &mut Sql, col: &str, value: &str) {
    sql.push(format!("lower(split_part(coalesce({col},''),'-',1))="))
        .push_bind(
            value
                .split(['-', '_'])
                .next()
                .unwrap_or_default()
                .to_lowercase(),
        );
}

pub(super) const FOLLOWING: &str = "EXISTS(SELECT 1 FROM follows f WHERE f.account_id=i.viewer AND f.target_account_id=a.id AND NOT f.pending)";
pub(super) const FOLLOWER: &str = "EXISTS(SELECT 1 FROM follows f WHERE f.target_account_id=i.viewer AND f.account_id=a.id AND NOT f.pending)";

pub(super) fn relationship(sql: &mut Sql, v: &str) {
    match v {
        "following" => {
            sql.push(FOLLOWING);
        }
        "followers" => {
            sql.push(FOLLOWER);
        }
        "mutuals" => {
            sql.push(FOLLOWING).push(" AND ").push(FOLLOWER);
        }
        "neither" => {
            sql.push("NOT ")
                .push(FOLLOWING)
                .push(" AND NOT ")
                .push(FOLLOWER);
        }
        "unfollowed" => {
            sql.push("NOT ").push(FOLLOWING);
        }
        "managed" => {
            sql.push("EXISTS(SELECT 1 FROM group_affiliations ga WHERE ga.account_id=i.viewer AND ga.group_account_id=a.id AND ga.affiliation IN ('owner','moderator') AND (ga.expires_at IS NULL OR ga.expires_at>now()))");
        }
        _ => {
            sql.push("FALSE");
        }
    }
}

pub(super) fn feed(sql: &mut Sql, v: &str) {
    sql.push("EXISTS(SELECT 1 FROM lists l JOIN list_accounts la ON l.id=la.list_id WHERE la.account_id=a.id AND l.account_id=i.viewer AND l.id=")
        .push_bind(reference(v)).push(")");
}

/// These ids were selected by the user. The final query always rechecks
/// ownership/visibility even for links constructed by a different viewer.
pub(super) fn reference(value: &str) -> Option<i64> {
    value
        .rsplit(':')
        .next()?
        .parse::<i64>()
        .ok()
        .filter(|id| *id > 0)
}

pub(super) fn sensitive(sql: &mut Sql, col: &str, v: &str) {
    sql.push(col).push(if v == "only" {
        " IS TRUE"
    } else {
        " IS NOT TRUE"
    });
}

pub(super) fn stamp(col: &str) -> String {
    format!("coalesce((extract(epoch from {col})*1000000)::bigint, -9223372036854775807)")
}

pub(super) fn pattern(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}
