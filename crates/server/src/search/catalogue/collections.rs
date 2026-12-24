//! Collections are searchable by metadata. Membership and size are
//! deliberately separate: counting unfiltered entry rows leaks withdrawals.
use super::{
    Catalogue, Document, HANDLE, Hit, Key, OWNER, PgConnection, Plan, Rule, Scope, Sql, sql,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Family {
    Accounts,
    Posts,
    Video,
    Music,
}

pub(in crate::search) const ACCOUNT_COLLECTION: &str = "(p.account_id=i.viewer OR p.discoverable)";
pub(in crate::search) const POST_COLLECTION: &str = "(p.owner_id=i.viewer OR (p.published AND NOT a.locked)) AND a.actor_type IS DISTINCT FROM 'Group'";
pub(in crate::search) const MUSIC_COLLECTION:&str="(p.owner_id=i.viewer OR p.visibility='public' OR
    (p.visibility='local' AND EXISTS(SELECT 1 FROM accounts v WHERE v.id=i.viewer AND v.domain IS NULL))
    OR EXISTS(SELECT 1 FROM music_collection_grants g WHERE g.collection_id=p.id AND g.account_id=i.viewer))";
pub(in crate::search) const VIDEO_COLLECTION:&str="p.deleted_at IS NULL
    AND (p.visibility='public' OR (p.remote_uri IS NULL AND (ch.owner_account_id=i.viewer OR
        EXISTS(SELECT 1 FROM video_channel_grants g WHERE g.channel_id=p.channel_id AND g.account_id=i.viewer AND g.accepted
        AND (g.role='editor' OR (g.role='publisher' AND p.creator_id=i.viewer))))))
    AND EXISTS(SELECT 1 FROM accounts manager WHERE manager.id=coalesce(ch.owner_account_id,p.creator_id)
        AND manager.deleted_at IS NULL AND manager.suspended_at IS NULL AND (manager.portable OR instance_domain_allowed(manager.domain))
        AND NOT account_hidden(i.viewer,manager.id))";

// Corresponds to post_collections::visible_ids, additionally excluding
// imported history, deleted authors and material outside search consent.
pub(in crate::search) const POST_MEMBER:&str="s.visibility='public' AND s.deleted_at IS NULL AND s.reblog_of_id IS NULL
    AND s.ingest_provenance<>'history' AND author.suspended_at IS NULL AND author.deleted_at IS NULL
    AND (author.portable OR instance_domain_allowed(author.domain)) AND (author.indexable OR author.id=i.viewer)
    AND NOT EXISTS(SELECT 1 FROM users u WHERE u.account_id=author.id AND (NOT u.approved OR u.confirmed_at IS NULL))
    AND (author.id=p.owner_id OR src.collect_policy IS NULL OR src.collect_policy='public' OR
        (src.collect_policy='followers' AND EXISTS(SELECT 1 FROM follows f WHERE f.account_id=p.owner_id AND f.target_account_id=author.id AND NOT f.pending)))
    AND NOT EXISTS(SELECT 1 FROM post_collection_withdrawals w WHERE w.collection_id=p.id AND w.status_id=s.id)
    AND NOT account_hidden(i.viewer,author.id) AND NOT account_hidden(p.owner_id,author.id)";

const ACCOUNTS:&str="collection_items pe JOIN accounts member ON member.id=pe.account_id
    WHERE pe.collection_id=p.id AND pe.state='accepted' AND member.deleted_at IS NULL AND member.suspended_at IS NULL
    AND NOT account_hidden(i.viewer,member.id) AND (member.portable OR instance_domain_allowed(member.domain))
    AND NOT EXISTS(SELECT 1 FROM users u WHERE u.account_id=member.id AND (NOT u.approved OR u.confirmed_at IS NULL))";
const POSTS:&str="post_collection_items pe JOIN statuses s ON s.id=pe.status_id
    JOIN accounts author ON author.id=s.account_id LEFT JOIN post_collection_sources src ON src.account_id=author.id
    WHERE pe.collection_id=p.id AND ";
const VIDEO:&str="video_playlist_entries pe JOIN statuses s ON s.id=pe.status_id
    JOIN accounts author ON author.id=s.account_id WHERE pe.playlist_id=p.id AND s.object_type='Video'
    AND s.deleted_at IS NULL AND s.reblog_of_id IS NULL AND s.ingest_provenance<>'history'
    AND (s.account_id=i.viewer OR (s.visibility='public' AND author.indexable)) AND author.deleted_at IS NULL
    AND NOT account_hidden(i.viewer,author.id) AND (author.portable OR instance_domain_allowed(author.domain))";
// Reuse the authorization selectors from the library, including explicit
// grants, inherited sharing and proof revocation. A public container alone
// never makes a title searchable. Ignore a superseded status representation
// when the live remote resource is required to authorize that publication.
static MUSIC: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    use super::audio::{REMOTE, TRACK, readable};
    format!("music_collection_entries pe
        LEFT JOIN ({tracks}) t ON t.id=pe.asset_id
        LEFT JOIN ({remotes}) remote_song ON remote_song.id=pe.remote_id AND remote_song.kind IN ('audio','track')
        LEFT JOIN music_podcast_episodes ep ON ep.id=pe.episode_id
        LEFT JOIN statuses s ON s.id=pe.status_id
        LEFT JOIN accounts author ON author.id=coalesce(t.owner_id,s.account_id,remote_song.controller_id)
        WHERE pe.collection_id=p.id AND (
        (ep.id IS NOT NULL AND EXISTS(SELECT 1 FROM music_podcast_subscriptions ps WHERE ps.account_id=i.viewer AND ps.podcast_id=ep.podcast_id))
        OR (author.deleted_at IS NULL AND author.suspended_at IS NULL AND NOT author.is_internal
         AND NOT account_hidden(i.viewer,author.id) AND (author.portable OR instance_domain_allowed(author.domain))
         AND NOT EXISTS(SELECT 1 FROM users u WHERE u.account_id=author.id AND (NOT u.approved OR u.confirmed_at IS NULL))
         AND (t.id IS NOT NULL OR remote_song.id IS NOT NULL OR (s.id IS NOT NULL AND s.deleted_at IS NULL
           AND s.reblog_of_id IS NULL AND s.ingest_provenance<>'history' AND s.object_type='Audio'
           AND (s.account_id=i.viewer OR (s.visibility='public' AND author.indexable))
           AND EXISTS(SELECT 1 FROM media_attachments att WHERE att.status_id=s.id AND att.kind='audio')
           AND NOT EXISTS(SELECT 1 FROM music_remote_resources alias WHERE alias.controller_id=author.id AND alias.uri=s.uri AND alias.kind='audio')))))",
       tracks=readable(TRACK),remotes=readable(REMOTE))
});

impl Family {
    fn members(self) -> String {
        match self {
            Self::Accounts => ACCOUNTS.into(),
            Self::Posts => format!("{POSTS}{POST_MEMBER}"),
            Self::Video => VIDEO.into(),
            Self::Music => MUSIC.clone(),
        }
    }
    fn count(self) -> String {
        format!("(SELECT count(*) FROM {})", self.members())
    }

    fn contains(self, sql: &mut Sql, v: &str) {
        sql.push("EXISTS(SELECT 1 FROM ")
            .push(self.members())
            .push(" AND (");
        if self == Self::Accounts {
            sql::actor(sql, "member", v);
        } else {
            let id = sql::reference(v);
            if self == Self::Music {
                let url = url::Url::parse(v).ok();
                sql.push_bind(id)
                    .push(" IN (t.id,ep.id,remote_song.id) OR lower(")
                    .push_bind(v.to_owned())
                    .push(") IN (lower(t.title),lower(ep.title),lower(remote_song.name)) OR ")
                    .push_bind(v.to_owned()).push(" IN (remote_song.uri,ep.link) OR (")
                    .push_bind(url.as_ref().and_then(|u| u.host_str().map(str::to_owned)))
                    .push(" IN (i.domain,i.account_domain) AND ")
                    .push_bind(url.as_ref().map(|u| u.path().to_owned()))
                    .push(" IN ('/music/assets/'||t.id,'/music/remote/'||remote_song.id,'/music/podcasts/episodes/'||ep.id)) OR ");
            }
            sql.push("s.id=")
                .push_bind(id)
                .push(" OR ")
                .push_bind(v.to_owned())
                .push(" IN(s.uri,s.url) OR lower(s.title)=lower(")
                .push_bind(v.to_owned())
                .push(")");
        }
        sql.push("))");
    }
    fn filter(self, sql: &mut Sql, r: &Rule) {
        let value = &r.value;
        match r.key {
            Key::In if value == "mine" => {
                sql.push(if self == Self::Video {
                    "ch.owner_account_id=i.viewer"
                } else {
                    "a.id=i.viewer"
                });
            }
            Key::In if value == "public" => {
                sql.push(match self {
                    Self::Accounts => "p.discoverable",
                    Self::Posts => "p.published",
                    _ => "p.visibility='public'",
                });
            }
            Key::In if value == "saved" && self == Self::Music => {
                sql.push("EXISTS(SELECT 1 FROM music_saved_resources sv WHERE sv.account_id=i.viewer AND sv.collection_id=p.id)");
            }
            Key::In if value == "following" && self == Self::Video => sql::relationship(sql, value),
            Key::Visibility => {
                sql.push(match self {
                    Self::Accounts => "CASE WHEN p.discoverable THEN 'public' ELSE 'private' END",
                    Self::Posts => "CASE WHEN p.published THEN 'public' ELSE 'private' END",
                    _ => "p.visibility",
                })
                .push("=")
                .push_bind(r.value.clone());
            }
            Key::Kind => {
                if self == Self::Music {
                    sql.push("p.kind=").push_bind(value.clone());
                } else {
                    sql.push("TRUE");
                }
            }
            Key::Tag if self == Self::Accounts => {
                sql.push(
                    "EXISTS(SELECT 1 FROM tags t WHERE t.id=p.tag_id AND lower(t.name)=lower(",
                )
                .push_bind(value.trim_start_matches('#').to_owned())
                .push("))");
            }
            Key::Tag if self == Self::Music => {
                sql.push("EXISTS(SELECT 1 FROM unnest(p.tags) t WHERE lower(t)=lower(")
                    .push_bind(value.trim_start_matches('#').to_owned())
                    .push("))");
            }
            Key::Server | Key::Origin => sql::origin(sql, "a", r),
            Key::Owner | Key::Channel => sql::actor(sql, "a", value),
            Key::Contains => self.contains(sql, value),
            Key::Size => sql::bounds(sql, &self.count(), r),
            key if key.is_date() => sql::period(sql, "p.created_at", r),
            _ => {
                sql.push("FALSE");
            }
        }
    }
    fn definition(self, metric: &str) -> (Document<'_>, &'static str, &'static str) {
        let doc = Document {
            description: "p.description",
            detail: HANDLE,
            date: "p.created_at",
            updated: "p.updated_at",
            metric,
            ..Document::default()
        };
        match self {
            Self::Accounts => (
                Document {
                    kind: "'account-collection'",
                    source: "account-collection",
                    href: "'/'||CASE WHEN a.actor_type='Group' AND a.domain IS NOT NULL THEN '!' ELSE '@' END||a.username||coalesce('@'||a.domain,'')||'/collections/'||p.id",
                    terms: "(SELECT name FROM tags WHERE id=p.tag_id)",
                    sensitive: "p.sensitive",
                    identity: "p.uri",
                    ..doc
                },
                "collections p JOIN accounts a ON a.id=p.account_id",
                ACCOUNT_COLLECTION,
            ),
            Self::Posts => (
                Document {
                    kind: "'post-collection'",
                    source: "post-collection",
                    title: "p.title",
                    href: "'/post-collections/'||p.id",
                    sensitive: "p.sensitive",
                    identity: "p.uri",
                    ..doc
                },
                "post_collections p JOIN accounts a ON a.id=p.owner_id",
                POST_COLLECTION,
            ),
            Self::Video => (
                Document {
                    kind: "'video-playlist'",
                    source: "video-playlist",
                    href: "'/videos/playlists/'||p.id",
                    identity: "p.remote_uri",
                    ..doc
                },
                "video_playlists p JOIN accounts a ON a.id=p.channel_id LEFT JOIN video_channels ch ON ch.account_id=p.channel_id",
                VIDEO_COLLECTION,
            ),
            Self::Music => (
                Document {
                    kind: "p.kind",
                    source: "music-collection",
                    href: "'/music/collections/'||p.id",
                    terms: "array_to_string(p.tags,' ')",
                    ..doc
                },
                "music_collections p JOIN accounts a ON a.id=p.owner_id",
                MUSIC_COLLECTION,
            ),
        }
    }

    fn add(self, c: &mut Catalogue<'_>) {
        let q = c.plan.q;
        let metric = if q.sort == "size" {
            self.count()
        } else {
            "NULL".into()
        };
        let (doc, tables, access) = self.definition(&metric);
        c.branch(&doc, tables, &format!("{access} {OWNER}"), |s, r| {
            self.filter(s, r);
        });
    }
}

/// Resolve a contextual or saved selection outside the reader's own menu.
/// Use exactly the same visibility predicate as a collection search. In
/// particular, knowing an ID does not authorize learning the title.
pub(crate) async fn collection_label(
    pool: &sqlx::PgPool,
    viewer: i64,
    scope: Scope,
    key: &str,
) -> Result<Option<String>, sqlx::Error> {
    let Some((kind, raw)) = key.split_once(':') else {
        return Ok(None);
    };
    let Some(id) = raw.parse::<i64>().ok().filter(|&n| n > 0) else {
        return Ok(None);
    };
    if !scope.accepts_collection(kind) {
        return Ok(None);
    }
    let family = match kind {
        "account" => Family::Accounts,
        "post" => Family::Posts,
        "video" => Family::Video,
        "music" => Family::Music,
        _ => return Ok(None),
    };
    let (doc, tables, access) = family.definition("NULL");
    let title = doc.title;
    let mut sql = Sql::new("WITH i AS (SELECT ");
    sql.push_bind(viewer)
        .push(format!(
            "::bigint AS viewer)
        SELECT {title} || CASE WHEN a.id=i.viewer THEN '' ELSE ' · '||{HANDLE} END
        FROM {tables} CROSS JOIN i WHERE p.id="
        ))
        .push_bind(id)
        .push(format!(" AND ({access}) {OWNER}"))
        .build_query_scalar()
        .fetch_optional(pool)
        .await
}

pub(super) async fn search(
    plan: &Plan<'_>,
    db: &mut PgConnection,
) -> Result<Vec<Hit>, sqlx::Error> {
    let q = plan.q;
    let mut c = Catalogue::new(plan);
    if matches!(q.scope, Scope::Collections | Scope::All) {
        if q.kind().is_none_or(|k| k == "account-collection") {
            Family::Accounts.add(&mut c);
        }
        if q.kind().is_none_or(|k| k == "post-collection") {
            Family::Posts.add(&mut c);
        }
    }
    if q.scope != Scope::Audio
        && q.kind().is_none_or(|k| k == "video-playlist")
        && (q.scope != Scope::Videos
            || q.rules.iter().all(|r| {
                matches!(
                    r.key,
                    Key::Kind
                        | Key::Origin
                        | Key::Server
                        | Key::Since
                        | Key::Until
                        | Key::Within
                        | Key::Channel
                        | Key::In
                        | Key::Source
                )
            }))
    {
        Family::Video.add(&mut c);
    }
    if q.scope != Scope::Videos
        && q.kind().is_none_or(|k| matches!(k, "playlist" | "library"))
        && (q.scope != Scope::Audio
            || q.rules.iter().all(|r| {
                matches!(
                    r.key,
                    Key::Kind
                        | Key::Origin
                        | Key::Server
                        | Key::Owner
                        | Key::Tag
                        | Key::Since
                        | Key::Until
                        | Key::Within
                        | Key::In
                )
            }))
    {
        Family::Music.add(&mut c);
    }
    let scope = if q.scope == Scope::All {
        Scope::Collections
    } else {
        q.scope
    };
    c.finish(db, scope).await
}
