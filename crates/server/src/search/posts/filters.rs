//! Compile post, video, event and audio-post constraints before ranking.
use super::{Key, Plan, Rule, Scope, Sql, policy, sql};

const REPLIES: &str = "(SELECT count(*) FROM statuses r WHERE r.in_reply_to_id=c.id AND r.deleted_at IS NULL AND r.visibility='public' AND r.ingest_provenance<>'history' AND NOT account_hidden(i.viewer,r.account_id))";
const LIKES: &str = "(SELECT count(*) FROM favourites f WHERE f.status_id=c.id)";
const BOOSTS: &str = "(SELECT count(*) FROM statuses b WHERE b.reblog_of_id=c.id AND b.deleted_at IS NULL AND b.visibility='public')";
const RECENT: &str = "greatest(c.created_at,(SELECT max(r.created_at) FROM statuses r WHERE r.in_reply_to_id=c.id AND r.deleted_at IS NULL AND r.visibility='public' AND r.ingest_provenance<>'history' AND NOT account_hidden(i.viewer,r.account_id)))";
const SAVED: &str = "greatest((SELECT b.created_at FROM bookmarks b WHERE b.account_id=i.viewer AND b.status_id=c.id),(SELECT f.created_at FROM favourites f WHERE f.account_id=i.viewer AND f.status_id=c.id))";
const WATCHED: &str = "(SELECT max(w.updated_at) FROM video_watch_history w JOIN media_attachments m ON m.id=w.media_id JOIN video_viewer_preferences p ON p.account_id=w.account_id AND p.history_enabled WHERE w.account_id=i.viewer AND m.status_id=c.id AND w.content_revision=m.video_content_revision)";
const CHANNEL: &str = "coalesce((SELECT channel_id FROM video_publications v WHERE v.status_id=c.id),(SELECT channel_id FROM remote_video_channels v WHERE v.status_id=c.id),c.account_id)";
const DURATION: &str = "(SELECT max(nullif(m.duration,0)) FROM media_attachments m WHERE m.status_id=c.id AND m.kind IN ('audio','video','gifv'))";
const START: &str = "coalesce((SELECT b.scheduled_at FROM native_live_broadcasts b WHERE b.status_id=c.id),(SELECT rs.starts_at[1] FROM remote_live_schedules rs JOIN media_attachments ma ON ma.id=rs.media_id WHERE ma.status_id=c.id LIMIT 1))";
const PLAYED: &str = "(SELECT max(ls.counted_at) FROM music_listen_sessions ls JOIN music_listening_preferences p ON p.account_id=ls.account_id AND p.history_enabled WHERE ls.account_id=i.viewer AND ls.status_id=c.id AND ls.counted_at IS NOT NULL)";

pub(super) fn score(plan: &Plan<'_>) -> String {
    match plan.q.sort.as_str() {
        "newest"=>sql::stamp("c.created_at"),
        "oldest"=>format!("-{}",sql::stamp("c.created_at")),
        "received"=>"c.id".into(),
        "updated"=>sql::stamp("c.updated_at"),
        "active"=>sql::stamp(RECENT),
        "likes"=>LIKES.into(),
        "replies"=>REPLIES.into(),
        "boosts"=>BOOSTS.into(),
        "saved"=>sql::stamp(if plan.q.value(Key::In)==Some("favourites"){
            "(SELECT f.created_at FROM favourites f WHERE f.account_id=i.viewer AND f.status_id=c.id)"
        }else if plan.q.value(Key::In)==Some("bookmarks"){
            "(SELECT b.created_at FROM bookmarks b WHERE b.account_id=i.viewer AND b.status_id=c.id)"
        }else{SAVED}),
        "longest"=>format!("coalesce(({DURATION}*1000)::bigint,-1)"),
        "shortest"=>format!("coalesce(-({DURATION}*1000)::bigint,-9223372036854775807)"),
        "upcoming"=>{
            let start=if plan.q.scope==Scope::Events{"e.start_time"}else{START};
            format!("CASE WHEN {start}>=i.as_of THEN -{} ELSE -9223372036854775807 END",sql::stamp(start))
        }
        "views"=>"coalesce((SELECT plays FROM remote_video_presentation p WHERE p.status_id=c.id),(SELECT max(v.plays) FROM video_audience v JOIN media_attachments m ON m.id=v.media_id WHERE m.status_id=c.id),-1)".into(),
        "watched"=>sql::stamp(WATCHED),
        "year"=>"coalesce((SELECT sm.release_year FROM status_music sm WHERE sm.status_id=c.id),-1)".into(),
        "track"=>"coalesce((SELECT -sm.track_number::bigint FROM status_music sm WHERE sm.status_id=c.id),-9223372036854775807)".into(),
        "played"=>sql::stamp(PLAYED),
        "plays"=>"(SELECT count(*) FROM music_listen_sessions ls JOIN music_listening_preferences p ON p.account_id=ls.account_id AND p.history_enabled WHERE ls.account_id=i.viewer AND ls.status_id=c.id AND ls.counted_at IS NOT NULL)".into(),
        "name"|"artist"|"album"=>"0".into(),
        _ if plan.q.text.is_empty()=>"0".into(),
        _=>{
            let boost=if plan.q.personal{
                "+ 22*(EXISTS(SELECT 1 FROM follows f WHERE f.account_id=i.viewer AND f.target_account_id=c.account_id AND NOT f.pending))::int + 30*(c.account_id=i.viewer OR EXISTS (SELECT 1 FROM bookmarks b WHERE b.status_id=c.id AND b.account_id=i.viewer))::int".into()
            }else{String::new()};
            format!("CASE WHEN lower(c.title)=lower(i.term) THEN 940
                WHEN strpos(lower(c.title),lower(i.term))>0 THEN 810
                WHEN strpos(lower(c.content),lower(i.term))>0 THEN 700
                WHEN to_tsvector('simple',c.content) @@ i.query THEN 620
                ELSE 440 END {boost}")
        }
    }
}

pub(super) fn order_text(q: &super::Query) -> &'static str {
    match q.sort.as_str() {
        "name" => "lower(left(coalesce(c.title,''),180))",
        "artist" => {
            "coalesce((SELECT lower(left(sm.artist,180)) FROM status_music sm WHERE sm.status_id=c.id),'')"
        }
        "album" => {
            "coalesce((SELECT lower(left(sm.album,180)) FROM status_music sm WHERE sm.status_id=c.id),'')"
        }
        _ => "''::text",
    }
}

fn group(sql: &mut Sql, value: &str) {
    // Same two attributions as group::community_attributions_of. Channels
    // are deliberately excluded even though they are ActivityPub Groups.
    sql.push("EXISTS(SELECT 1 FROM accounts ga WHERE ");
    sql::actor(sql, "ga", value);
    sql.push(" AND ga.actor_type='Group' AND NOT account_hidden(i.viewer,ga.id)
         AND (ga.portable OR instance_domain_allowed(ga.domain))
         AND NOT EXISTS(SELECT 1 FROM video_channels vc WHERE vc.account_id=ga.id)
         AND NOT EXISTS(SELECT 1 FROM remote_video_channels rc WHERE rc.channel_id=ga.id AND rc.status_id=c.id)
         AND (EXISTS(SELECT 1 FROM status_mentions sm JOIN groups g ON g.account_id=sm.account_id
                     WHERE sm.status_id=c.id AND sm.account_id=ga.id)
          OR EXISTS(SELECT 1 FROM statuses b WHERE b.account_id=ga.id AND b.reblog_of_id=c.id AND b.deleted_at IS NULL)))");
}

fn library(sql: &mut Sql, scope: Scope, v: &str) {
    match v {
        "public" | "library" => {
            sql.push("TRUE");
        } // Enforced together with index consent.
        "mine" => {
            sql.push("c.account_id=i.viewer");
        }
        "following" if scope == Scope::Videos => {
            sql.push("EXISTS(SELECT 1 FROM follows f WHERE f.account_id=i.viewer AND NOT f.pending AND f.target_account_id=").push(CHANNEL).push(")");
        }
        "following" => {
            sql.push(sql::FOLLOWING);
        }
        "mentions" => {
            sql.push("EXISTS(SELECT 1 FROM status_mentions m WHERE m.account_id=i.viewer AND m.status_id=c.id)");
        }
        "favourites" => {
            sql.push("EXISTS(SELECT 1 FROM favourites f WHERE f.account_id=i.viewer AND f.status_id=c.id)");
        }
        "bookmarks" => {
            sql.push("EXISTS(SELECT 1 FROM bookmarks b WHERE b.account_id=i.viewer AND b.status_id=c.id)");
        }
        "boosts" => {
            sql.push("EXISTS(SELECT 1 FROM statuses b WHERE b.account_id=i.viewer AND b.reblog_of_id=c.id AND b.deleted_at IS NULL)");
        }
        "participated" => {
            sql.push("EXISTS(SELECT 1 FROM status_conversations them JOIN status_conversations mine ON mine.conversation_id=them.conversation_id JOIN statuses own ON own.id=mine.status_id WHERE them.status_id=c.id AND own.account_id=i.viewer AND own.deleted_at IS NULL AND own.reblog_of_id IS NULL)");
        }
        "voted" => {
            sql.push("EXISTS(SELECT 1 FROM polls p JOIN poll_votes v ON v.poll_id=p.id WHERE p.status_id=c.id AND v.account_id=i.viewer)");
        }
        "liked" => {
            sql.push("EXISTS(SELECT 1 FROM music_favourites f WHERE f.status_id=c.id AND f.account_id=i.viewer)");
        }
        "saved" => {
            sql.push("EXISTS(SELECT 1 FROM music_saved_resources f WHERE f.status_id=c.id AND f.account_id=i.viewer)");
        }
        "subscribed" => {
            sql.push("EXISTS(SELECT 1 FROM music_follows f WHERE f.follower_id=i.viewer AND f.target_uri=c.uri AND NOT f.pending)");
        }
        _ => {
            sql.push("FALSE");
        }
    }
}

fn kind(sql: &mut Sql, v: &str) {
    sql.push(match v {
        "note"=>"coalesce(c.object_type,'Note')='Note'",
        "thread"=>"c.in_reply_to_id IS NULL AND c.in_reply_to_uri IS NULL",
        "article"=>"c.object_type IN ('Article','Page')",
        "event"=>"EXISTS (SELECT 1 FROM status_events e WHERE e.status_id=c.id)",
        "recording"=>"NOT EXISTS(SELECT 1 FROM media_attachments m WHERE m.status_id=c.id AND m.live_state IS NOT NULL)",
        "live"=>"EXISTS(SELECT 1 FROM media_attachments m WHERE m.status_id=c.id AND m.live_state='live')",
        "upcoming"=>"EXISTS(SELECT 1 FROM media_attachments m WHERE m.status_id=c.id AND m.live_state='waiting')",
        "replay"=>"EXISTS(SELECT 1 FROM native_live_sessions ls JOIN media_attachments m ON m.id=ls.replay_media_id WHERE m.status_id=c.id)",
        "clip"=>"EXISTS(SELECT 1 FROM live_clips l JOIN media_attachments m ON m.id=l.media_id WHERE m.status_id=c.id AND l.ready)",
        "video"=>"c.object_type='Video'",
        "audio"|"audio-post"=>"c.object_type='Audio'",
        _=>policy::property(v),
    });
}

fn event(sql: &mut Sql, r: &Rule) {
    let v = r.value.as_str();
    match r.key {
        Key::Capacity => sql::bounds(sql, "e.max_attendees", r),
        Key::Category => sql::includes(sql, "e.category", v),
        Key::When => {
            if v != "cancelled" {
                sql.push("coalesce(upper(e.event_status),'')<>'CANCELLED' AND ");
            }
            sql.push(match v {
                "upcoming" => "e.start_time>=i.as_of",
                "ongoing" => "e.start_time<=i.as_of AND e.end_time>i.as_of",
                "past" => "coalesce(e.end_time,e.start_time)<i.as_of",
                _ => "upper(e.event_status)='CANCELLED'",
            });
        }
        Key::Where => {
            sql.push(if v == "online" {
                "e.is_online IS TRUE"
            } else {
                "e.is_online IS FALSE"
            });
        }
        Key::Place => sql::includes(
            sql,
            "concat_ws(' ',e.location_name,e.location_locality,e.location_region,e.location_country)",
            v,
        ),
        Key::Access => {
            sql.push("coalesce(e.join_mode,CASE WHEN a.domain IS NULL THEN 'free' END)=")
                .push_bind(v.to_owned());
        }
        Key::Attendance if v == "available" => {
            sql.push("coalesce(e.remaining_attendees,e.max_attendees-coalesce(e.participant_count,0),1)>0");
        }
        Key::Attendance => {
            let state = match v {
                "attending" => "accepted",
                "pending" => "pending",
                _ => "invited",
            };
            sql.push("EXISTS(SELECT 1 FROM status_participations ep WHERE ep.status_id=c.id AND ep.account_id=i.viewer AND ep.state=").push_bind(state).push(")");
        }
        _ => {
            sql.push("FALSE");
        }
    }
}

fn media(sql: &mut Sql, r: &Rule, scope: Scope) {
    let v = r.value.as_str();
    match r.key {
        Key::Known => {
            sql.push(DURATION).push(if v == "known" {
                " IS NOT NULL"
            } else {
                " IS NULL"
            });
        }
        Key::Channel => {
            sql.push("EXISTS(SELECT 1 FROM accounts ch WHERE ch.id=")
                .push(CHANNEL)
                .push(" AND ");
            sql::actor(sql, "ch", v);
            sql.push(")");
        }
        Key::Watch => {
            sql.push("EXISTS(SELECT 1 FROM video_viewer_preferences p WHERE p.account_id=i.viewer AND p.history_enabled) AND ");
            if v == "unwatched" {
                sql.push("NOT ");
            }
            sql.push("EXISTS(SELECT 1 FROM video_watch_history w JOIN media_attachments m ON m.id=w.media_id WHERE w.account_id=i.viewer AND m.status_id=c.id AND w.content_revision=m.video_content_revision");
            if v != "unwatched" {
                sql.push(" AND w.completed=").push_bind(v == "completed");
            }
            sql.push(")");
        }
        Key::Played => {
            sql.push("EXISTS(SELECT 1 FROM music_listening_preferences p WHERE p.account_id=i.viewer AND p.history_enabled) AND ");
            if v == "started" {
                sql.push("EXISTS(SELECT 1 FROM music_listen_sessions ls WHERE ls.account_id=i.viewer AND ls.status_id=c.id AND ls.played_seconds>0 AND ls.finished_at IS NULL)");
            } else {
                sql.push(PLAYED).push(if v == "yes" {
                    " IS NOT NULL"
                } else {
                    " IS NULL"
                });
            }
        }
        Key::Artist | Key::Genre | Key::Album | Key::Year => {
            sql.push("EXISTS(SELECT 1 FROM status_music sm WHERE sm.status_id=c.id AND ");
            match r.key {
                Key::Year => sql::bounds(sql, "sm.release_year", r),
                Key::Artist => sql::includes(sql, "sm.artist", v),
                Key::Album => sql::includes(sql, "sm.album", v),
                _ => sql::includes(sql, "sm.genre", v),
            }
            sql.push(")");
        }
        Key::Duration
        | Key::Height
        | Key::Captions
        | Key::Category
        | Key::Licence
        | Key::Quality
        | Key::Format => {
            sql.push("EXISTS(SELECT 1 FROM media_attachments m WHERE m.status_id=c.id AND ");
            sql.push(if scope == Scope::Audio {
                "m.kind='audio' AND "
            } else {
                "m.kind IN ('video','gifv') AND "
            });
            match r.key {
                Key::Duration => sql::bounds(sql, "nullif(m.duration,0)", r),
                Key::Height => sql::bounds(sql, "m.height", r),
                Key::Captions => {
                    if v == "any" {
                        sql.push("(m.caption_vtt IS NOT NULL OR EXISTS(SELECT 1 FROM video_captions vc WHERE vc.media_id=m.id))");
                    } else {
                        sql.push(
                            "EXISTS(SELECT 1 FROM video_captions vc WHERE vc.media_id=m.id AND ",
                        );
                        sql::language(sql, "vc.language", v);
                        sql.push(")");
                    }
                }
                Key::Format => sql::includes(sql, "m.content_type", v),
                Key::Quality => sql::audio_encoding(sql, "m.content_type", v),
                _ => {
                    sql.push("EXISTS(SELECT 1 FROM video_metadata vm WHERE vm.media_id=m.id AND ")
                        .push(if r.key == Key::Category {
                            "vm.category"
                        } else {
                            "vm.licence"
                        })
                        .push("=")
                        .push_bind(v.parse::<i32>().ok())
                        .push(")");
                }
            }
            sql.push(")");
        }
        _ => {
            sql.push("FALSE");
        }
    }
}

fn collection(sql: &mut Sql, v: &str) {
    use crate::search::catalogue::collections::{
        ACCOUNT_COLLECTION, MUSIC_COLLECTION, POST_COLLECTION, POST_MEMBER, VIDEO_COLLECTION,
    };
    let kind = v.split_once(':').map_or("post", |p| p.0);
    // All subqueries use the same p (container) and a (owner) aliases as
    // catalogue reads. Never infer membership from a stale entry alone.
    match kind {
        "account" => {
            sql.push("EXISTS(SELECT 1 FROM collection_items pe JOIN collections p ON p.id=pe.collection_id JOIN accounts a ON a.id=p.account_id
                WHERE pe.account_id=c.account_id AND pe.state='accepted' AND ").push(ACCOUNT_COLLECTION);
        }
        "video" => {
            sql.push("EXISTS(SELECT 1 FROM video_playlist_entries pe JOIN video_playlists p ON p.id=pe.playlist_id JOIN accounts a ON a.id=p.channel_id
                LEFT JOIN video_channels ch ON ch.account_id=p.channel_id WHERE pe.status_id=c.id AND ").push(VIDEO_COLLECTION);
        }
        "music" => {
            sql.push("EXISTS(SELECT 1 FROM music_collection_entries pe JOIN music_collections p ON p.id=pe.collection_id JOIN accounts a ON a.id=p.owner_id
                WHERE pe.status_id=c.id AND ").push(MUSIC_COLLECTION);
        }
        _ => {
            sql.push("EXISTS(SELECT 1 FROM post_collection_items pe JOIN post_collections p ON p.id=pe.collection_id JOIN accounts a ON a.id=p.owner_id
                JOIN statuses s ON s.id=pe.status_id JOIN accounts author ON author.id=s.account_id
                LEFT JOIN post_collection_sources src ON src.account_id=author.id WHERE s.id=c.id AND ")
                .push(POST_COLLECTION).push(" AND ").push(POST_MEMBER);
        }
    }
    sql.push(crate::search::catalogue::OWNER)
        .push(" AND p.id=")
        .push_bind(sql::reference(v))
        .push(")");
}

fn linked(sql: &mut Sql, r: &Rule) {
    sql.push(
        "EXISTS (SELECT 1 FROM (SELECT c.external_url AS target UNION ALL
        SELECT pcs.url FROM preview_cards_statuses pcs WHERE pcs.status_id=c.id UNION ALL
        SELECT (regexp_matches(c.content, 'href=\"(https?://[^\"]+)\"','gi'))[1]) links WHERE ",
    );
    if r.key == Key::Domain {
        sql.push("lower(split_part(split_part(links.target,'://',2),'/',1))=lower(")
            .push_bind(r.value.clone())
            .push(")");
    } else {
        sql.push("replace(links.target,'&amp;','&')=")
            .push_bind(r.value.clone());
    }
    sql.push(")");
}

pub(super) fn apply(sql: &mut Sql, plan: &Plan<'_>) {
    let scope = plan.q.scope;
    sql::predicates(sql, plan.q, |sql, r| {
        let v = r.value.as_str();
        match r.key {
            Key::Kind => kind(sql, v),
            Key::From | Key::Owner => sql::actor(sql, "a", v),
            Key::Group => group(sql, v),
            Key::Relationship => sql::relationship(sql, v),
            Key::In => library(sql, scope, v),
            Key::Is | Key::Has => {
                sql.push(match v{
                "captions"=>"EXISTS(SELECT 1 FROM media_attachments m WHERE m.status_id=c.id AND (m.caption_vtt IS NOT NULL OR EXISTS(SELECT 1 FROM video_captions vc WHERE vc.media_id=m.id)))",
                "audio-description"=>"EXISTS(SELECT 1 FROM media_attachments m WHERE m.status_id=c.id AND m.audio_described IS TRUE)",
                "spoken-visuals"=>"EXISTS(SELECT 1 FROM media_attachments m WHERE m.status_id=c.id AND m.visuals_conveyed_in_audio IS TRUE)",
                "transcript"=>"EXISTS(SELECT 1 FROM media_attachments m WHERE m.status_id=c.id AND nullif(m.transcript,'') IS NOT NULL)",
                "edited"=>"c.edited_at IS NOT NULL",
                "alt-text"=>"EXISTS(SELECT 1 FROM media_attachments m WHERE m.status_id=c.id AND coalesce(trim(m.description),'')<>'')",
                "missing-alt"=>"EXISTS(SELECT 1 FROM media_attachments m WHERE m.status_id=c.id AND m.kind='image' AND NOT m.decorative AND coalesce(trim(m.description),'')='')",
                _=>policy::property(v),
            });
            }
            Key::Feed => sql::feed(sql, v),
            Key::Folder => {
                sql.push("EXISTS(SELECT 1 FROM bookmark_folder_memberships bm WHERE bm.status_id=c.id AND bm.account_id=i.viewer AND bm.folder_id=").push_bind(sql::reference(v)).push(")");
            }
            Key::Collection => collection(sql, v),
            Key::Mentions => {
                sql.push("EXISTS(SELECT 1 FROM status_mentions mm JOIN accounts ma ON ma.id=mm.account_id WHERE mm.status_id=c.id AND NOT mm.silent AND NOT account_hidden(i.viewer,ma.id) AND ");
                sql::actor(sql, "ma", v);
                sql.push(")");
            }
            Key::Tag | Key::AnyTag => {
                sql.push("EXISTS(SELECT 1 FROM status_tags st JOIN tags t ON t.id=st.tag_id WHERE st.status_id=c.id AND lower(t.name)=lower(").push_bind(v.trim_start_matches('#').to_owned()).push("))");
            }
            Key::Origin | Key::Server => sql::origin(sql, "a", r),
            Key::Language => sql::language(sql, "c.language", v),
            Key::Title => sql::includes(sql, "c.title", v),
            Key::Url | Key::Domain => linked(sql, r),
            Key::Field => {
                sql.push("TRUE");
            } // The matching CTE selects this field.
            Key::Visibility => {
                sql.push("c.visibility=").push_bind(r.value.clone());
            }
            Key::Sensitive => sql::sensitive(sql, "c.sensitive", v),
            Key::Replies => sql::bounds(sql, REPLIES, r),
            Key::Likes => sql::bounds(sql, LIKES, r),
            Key::Boosts => sql::bounds(sql, BOOSTS, r),
            Key::Words => sql::bounds(
                sql,
                "coalesce(array_length(regexp_split_to_array(nullif(btrim(regexp_replace(c.content,'<[^>]+>',' ','g')),''),'[[:space:]]+'),1),0)",
                r,
            ),
            Key::Length => sql::bounds(
                sql,
                "char_length(regexp_replace(c.content,'<[^>]+>','','g'))",
                r,
            ),
            k if k.is_date() => sql::period(
                sql,
                if scope == Scope::Events {
                    "e.start_time"
                } else {
                    "c.created_at"
                },
                r,
            ),
            _ if scope == Scope::Events => event(sql, r),
            _ => media(sql, r, scope),
        }
    });
}

pub(super) fn video(sql: &mut Sql) {
    sql.push(" AND c.object_type='Video' AND EXISTS(SELECT 1 FROM media_attachments m WHERE m.status_id=c.id AND
        (m.kind IN ('video','gifv') OR m.content_type LIKE 'video/%') AND (m.processing='complete' OR m.download_on_demand))
        AND EXISTS(SELECT 1 FROM accounts ch LEFT JOIN video_channels vc ON ch.id=vc.account_id WHERE ch.id=")
        .push(CHANNEL).push(" AND ch.deleted_at IS NULL AND NOT account_hidden(i.viewer,ch.id) AND (ch.portable OR instance_domain_allowed(ch.domain))
          AND (vc.owner_account_id IS NULL OR NOT account_hidden(i.viewer,vc.owner_account_id)))");
}
