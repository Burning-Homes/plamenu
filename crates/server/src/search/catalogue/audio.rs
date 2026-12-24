//! Search existing music metadata. Reuse the detail pages' artist/album,
//! asset and verified remote-resource gates, including live proof checks.
//! No external fetches or player requests. Podcast input is restricted to
//! the viewer's subscriptions, including when searching by episode title.
use super::{Catalogue, Document, HANDLE, Hit, Key, OWNER, PgConnection, Plan, Scope, sql};
use crate::{
    music_assets, music_entities,
    music_remote::{self, live_proof, live_resource},
};
use std::sync::LazyLock;

pub(super) const TRACK: &str = music_assets::asset_query!(" WHERE TRUE ", "");
const ARTIST: &str = music_entities::artist_batch_query!("", " WHERE TRUE ", "", " WHERE TRUE ");
const ALBUM: &str = music_entities::entity_batch!(
    music_entities::album_select!(""),
    music_assets::asset_query!(" WHERE TRUE ", ""),
    "SELECT album_id"
);
pub(super) const REMOTE: &str = music_remote::readable_query!(
    "(r.kind!='audio' OR r.media_of IS NULL OR NOT EXISTS(SELECT 1 FROM music_remote_resources t WHERE t.uri=r.media_of AND t.kind='track' AND t.unavailable_at IS NULL))",
    ""
);

/// The existing music selectors reserve parameter two for the viewer. Here
/// it comes from the bound input row shared by all branches of this query.
pub(super) fn readable(selector: &str) -> String {
    debug_assert!(!selector.contains("$1"));
    selector.replace("$2", "(SELECT viewer FROM input)")
}
fn owned(selector: &str, owner: &str) -> String {
    format!(
        "({}) p JOIN accounts a ON a.id=p.{owner}",
        readable(selector)
    )
}

static TRACKS: LazyLock<String> = LazyLock::new(|| owned(TRACK, "owner_id"));
static ARTISTS: LazyLock<String> = LazyLock::new(|| owned(ARTIST, "owner_id"));
static ALBUMS: LazyLock<String> = LazyLock::new(|| owned(ALBUM, "owner_id"));
static RESOURCES: LazyLock<String> = LazyLock::new(|| owned(REMOTE, "controller_id"));

const REMOTE_KIND: &str = "CASE WHEN p.catalogue_kind='stream' THEN 'radio' WHEN p.kind='audio' THEN 'track' ELSE p.kind END";
const COLLECTION:&str="EXISTS(SELECT 1 FROM music_collection_entries ce JOIN music_collections mc ON mc.id=ce.collection_id
    JOIN accounts curator ON curator.id=mc.owner_id WHERE curator.deleted_at IS NULL
    AND NOT account_hidden(i.viewer,curator.id) AND (mc.owner_id=i.viewer OR mc.visibility='public'
     OR (mc.visibility='local' AND EXISTS(SELECT 1 FROM accounts v WHERE v.id=i.viewer AND v.domain IS NULL))
     OR EXISTS(SELECT 1 FROM music_collection_grants g WHERE g.collection_id=mc.id AND g.account_id=i.viewer)) AND ";
const PODCASTS: &str = "EXISTS(SELECT 1 FROM music_podcast_subscriptions s WHERE s.podcast_id=p.id AND s.account_id=i.viewer)";
const RADIO:&str="(p.owner_id=i.viewer OR p.visibility='public'
     OR (p.visibility='local' AND EXISTS(SELECT 1 FROM accounts v WHERE v.id=i.viewer AND v.domain IS NULL))
     OR EXISTS(SELECT 1 FROM music_radio_grants g WHERE g.radio_id=p.id AND g.account_id=i.viewer))";
const HISTORY: &str = "EXISTS(SELECT 1 FROM music_listening_preferences lp WHERE lp.account_id=i.viewer AND lp.history_enabled)";

struct Sound<'a> {
    doc: Document<'a>,
    artist: &'a str,
    album: &'a str,
    genre: &'a str,
    year: &'a str,
    tags: &'a str,
    format: &'a str,
    track: &'a str,
    saved: &'a str,
    listening: &'a str,
}
impl Default for Sound<'_> {
    fn default() -> Self {
        Self {
            doc: Document::default(),
            artist: "NULL::text",
            album: "NULL::text",
            genre: "NULL::text",
            year: "NULL::int",
            tags: "NULL::text[]",
            format: "NULL::text",
            track: "NULL::int",
            saved: "",
            listening: "",
        }
    }
}

impl Sound<'_> {
    fn add(self, c: &mut Catalogue<'_>, tables: &str, policy: &str) {
        let q = c.plan.q;
        let source = self.doc.source;
        let podcast = matches!(source, "podcast" | "episode");
        let remote = source == "music-remote";
        if q.kind().is_some_and(|k| {
            if remote {
                matches!(k, "podcast" | "episode" | "audio-post")
            } else {
                k != source
            }
        }) || ((q.has(Key::Played) || q.has(Key::Collection)) && self.listening.is_empty())
            || ((q.has(Key::Duration) || q.has(Key::Format)) && self.doc.duration == "NULL")
            || (q.has(Key::Download) && source != "track")
            || (q.has(Key::Quality) && self.format == "NULL::text")
            || (podcast && (q.has(Key::Server) || q.has(Key::Owner) || q.has(Key::Origin)))
        {
            return;
        }
        let access = if podcast {
            policy.to_owned()
        } else {
            format!("({policy}) {OWNER}")
        };
        let plays = if self.listening.is_empty() {
            String::new()
        } else {
            format!(
                " FROM music_listen_sessions ls WHERE ls.account_id=i.viewer AND ls.{}=p.id AND {HISTORY}",
                self.listening
            )
        };
        let metric = match q.sort.as_str() {
            "year" => self.year.to_owned(),
            "played" if !plays.is_empty() => format!(
                "(SELECT extract(epoch from max(ls.counted_at))*1000000 {plays} AND ls.counted_at IS NOT NULL)"
            ),
            "plays" if !plays.is_empty() => {
                format!("(SELECT count(*) {plays} AND ls.counted_at IS NOT NULL)")
            }
            "track" => format!("coalesce(-({})::bigint,-9223372036854775807)", self.track),
            _ => "NULL".into(),
        };

        let alphabetical = match q.sort.as_str() {
            "artist" => self.artist,
            "album" => self.album,
            _ => "",
        };
        let doc = &Document {
            metric: &metric,
            alphabetical,
            ..self.doc
        };
        c.branch(doc,tables,&access,|s,r|{
            let value=r.value.as_str();
            match r.key{
                Key::Field if matches!(value,"title"|"body")=>{s.push("TRUE");}
                Key::Explicit if podcast=>{s.push(doc.sensitive).push("=").push_bind(value=="explicit");}
                Key::Known if doc.duration!="NULL"=>{s.push(doc.duration).push(if value=="known"{" IS NOT NULL"}else{" IS NULL"});}
                Key::Kind if remote=>{s.push(REMOTE_KIND).push("=").push_bind(r.value.clone());}
                Key::Kind=>{s.push("TRUE");}
                Key::Artist=>sql::includes(s,self.artist,value),
                Key::Album=>sql::includes(s,self.album,value),
                Key::Genre=>sql::includes(s,self.genre,value),
                Key::Year=>sql::bounds(s,self.year,r),
                Key::Duration=>sql::bounds(s,doc.duration,r),
                Key::Format=>sql::includes(s,self.format,value),
                Key::Quality=>sql::audio_encoding(s,self.format,value),
                // The original download endpoint is available on every
                // readable local track. Remote streams use a separate policy.
                Key::Download if source=="track"=>{s.push("TRUE");}
                Key::Tag=>{s.push("EXISTS(SELECT 1 FROM unnest(").push(self.tags).push(") t WHERE lower(t)=lower(")
                    .push_bind(value.trim_start_matches('#').to_owned()).push("))");}
                Key::Owner=>sql::actor(s,"a",value),
                Key::Server|Key::Origin=>sql::origin(s,"a",r),
                Key::In if value=="mine" && !podcast=>{s.push("a.id=i.viewer");}
                Key::In if value=="subscribed" && podcast=>{s.push("TRUE");}
                Key::In if value=="subscribed" && !podcast=>{
                    s.push("EXISTS(SELECT 1 FROM music_follows mf WHERE mf.follower_id=i.viewer AND NOT mf.pending AND ");
                    if remote{s.push("mf.target_uri=p.uri");}
                    else{s.push("mf.owner_id=a.id AND mf.target_kind=").push_bind(source.to_owned()).push(" AND right(mf.target_uri,length(p.id::text)+1)='/'||p.id");}
                    s.push(")");
                }
                Key::In if value=="saved" && remote=>{s.push("EXISTS(SELECT 1 FROM music_saved_remote ms WHERE ms.account_id=i.viewer AND ms.resource_id=p.id)");}
                Key::In if value=="saved" && !self.saved.is_empty()=>{s.push("EXISTS(SELECT 1 FROM music_saved_resources ms WHERE ms.account_id=i.viewer AND ms.").push(self.saved).push("=p.id)");}
                Key::In if value=="liked" && matches!(source,"track"|"music-remote")=>{
                    s.push("EXISTS(SELECT 1 FROM music_favourites f WHERE f.account_id=i.viewer AND f.").push(self.listening).push("=p.id)");
                }
                Key::Collection=>{
                    s.push(COLLECTION).push("ce.").push(self.listening).push("=p.id AND mc.id=").push_bind(sql::reference(value)).push(")");
                }
                Key::Played=>{
                    s.push(HISTORY).push(if value=="no"{" AND NOT "}else{" AND "});
                    s.push("EXISTS(SELECT 1").push(&plays).push(if value=="started"{" AND ls.played_seconds>0 AND ls.finished_at IS NULL)"}else{" AND ls.counted_at IS NOT NULL)"});
                }
                k if k.is_date()=>sql::period(s,doc.date,r),
                _=>{s.push("FALSE");}
            }
        });
    }
}

pub(super) async fn search(
    plan: &Plan<'_>,
    db: &mut PgConnection,
) -> Result<Vec<Hit>, sqlx::Error> {
    let mut c = Catalogue::new(plan);
    Sound{
        doc:Document{source:"track",kind:"'track'",title:"p.title",description:"p.description",
            href:"'/music/assets/'||p.id",detail:"concat_ws(' · ',p.artist,nullif(p.album,''),p.release_year::text)",
            terms:"concat_ws(' ',p.artist,p.album,p.genre,array_to_string(p.tags,' '),array_to_string(p.extra_artists,' '))",
            duration:"nullif(p.duration,0)",date:"p.created_at",updated:"p.updated_at",
            artwork:"'/music/artwork/'||p.artwork_id",
            identity:"(SELECT 'post:'||mp.status_id FROM music_publications mp WHERE mp.asset_id=p.id)",
            boost:"18*(p.owner_id=i.viewer)::int",..Document::default()},
        artist:"concat_ws(' ',p.artist,array_to_string(p.extra_artists,' '))",album:"p.album",genre:"p.genre",tags:"p.tags",year:"p.release_year",format:"p.original_format",track:"p.track_number",
        listening:"asset_id",saved:"asset_id",
    }.add(&mut c,&TRACKS,"TRUE");
    Sound {
        doc: Document {
            source: "artist",
            kind: "'artist'",
            href: "'/music/artists/'||p.id",
            description: "p.description",
            detail: HANDLE,
            terms: "array_to_string(p.tags,' ')",
            date: "p.created_at",
            updated: "p.updated_at",
            ..Document::default()
        },
        artist: "p.name",
        tags: "p.tags",
        saved: "artist_id",
        ..Sound::default()
    }
    .add(&mut c, &ARTISTS, "TRUE");
    Sound{
        doc:Document{source:"album",kind:"'album'",href:"'/music/albums/'||p.id",description:"p.description",
            detail:"concat_ws(' · ',p.artist,p.release_year::text)",terms:"concat_ws(' ',p.artist,array_to_string(p.tags,' '),array_to_string(p.genres,' '))",
            date:"p.created_at",updated:"p.updated_at",..Document::default()},
        artist:"p.artist",album:"p.name",genre:"array_to_string(p.genres,' ')",tags:"p.tags",year:"p.release_year",
        saved:"album_id",..Sound::default()
    }.add(&mut c,&ALBUMS,"TRUE");
    Sound {
        doc: Document {
            source: "radio",
            kind: "'radio'",
            href: "'/music/radios/'||p.id",
            description: "p.description",
            detail: HANDLE,
            date: "p.updated_at",
            updated: "p.updated_at",
            ..Document::default()
        },
        saved: "radio_id",
        ..Sound::default()
    }
    .add(
        &mut c,
        "music_radios p JOIN accounts a ON a.id=p.owner_id",
        RADIO,
    );
    Sound{
        doc:Document{source:"music-remote",kind:REMOTE_KIND,href:"'/music/remote/'||p.id",description:"p.summary",
            detail:"concat_ws(' · ',nullif((p.details).artist,''),nullif((p.details).album,''),a.domain)",
            terms:"concat_ws(' ',(p.details).artist,(p.details).album,(p.details).genre,array_to_string((p.details).tags,' '))",
            identity:"p.uri",date:"p.fetched_at",updated:"p.changed_at",duration:"nullif((p.details).duration,0)",..Document::default()},
        artist:"(p.details).artist",album:"(p.details).album",genre:"(p.details).genre",tags:"(p.details).tags",
        year:"(p.details).release_year",format:"(p.details).audio_type",track:"(p.details).track_number",
        listening:"remote_id",saved:"",
    }.add(&mut c,&RESOURCES,"TRUE");
    Sound {
        doc: Document {
            source: "podcast",
            kind: "'podcast'",
            title: "p.title",
            href: "'/music/podcasts/'||p.id",
            description: "p.description",
            detail: "p.author",
            terms: "concat_ws(' ',p.author,array_to_string(p.categories,' '))",
            date: "p.last_fetched_at",
            sensitive: "p.explicit",
            ..Document::default()
        },
        artist: "p.author",
        genre: "array_to_string(p.categories,' ')",
        tags: "p.categories",
        ..Sound::default()
    }
    .add(&mut c, "music_podcasts p", PODCASTS);
    Sound{
        doc:Document{source:"episode",kind:"'episode'",title:"p.title",href:"'/music/podcasts/episodes/'||p.id",description:"p.description",
            detail:"pod.title",terms:"concat_ws(' ',pod.title,pod.author,array_to_string(pod.categories,' '))",sensitive:"pod.explicit",
            date:"coalesce(p.published_at,p.created_at)",duration:"nullif(p.duration_seconds,0)",..Document::default()},
        artist:"pod.author",album:"pod.title",genre:"array_to_string(pod.categories,' ')",tags:"pod.categories",
        format:"p.audio_type",year:"extract(year FROM p.published_at)",listening:"episode_id",track:"p.episode_number",..Sound::default()
    }.add(&mut c,"music_podcast_episodes p JOIN music_podcasts pod ON pod.id=p.podcast_id",
       "EXISTS(SELECT 1 FROM music_podcast_subscriptions s WHERE s.podcast_id=pod.id AND s.account_id=i.viewer)");
    c.finish(db, Scope::Audio).await
}
