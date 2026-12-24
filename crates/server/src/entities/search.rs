//! A search excerpt only needs the fields consumed by the compact view.
//! Keep this projection internal. It never supplies the Mastodon API or a
//! full card. Use the same media URLs, moderation, custom emoji and compiled
//! filter helpers as the page renderer, without loading counts, applications,
//! quote trees, votes, reactions, rendition ladders or playback sessions.
use super::{
    ApiError, HashMap, HashSet, PgPool, RenderedPage, Status, Value, account_acct,
    allow_direct_media, assemble_filtered, display_avatar_url, filter_searchables, media_json,
    profile_emoji_map, rfc3339, sensitive_for,
};
use plamenu_db::{account, group, media, poll, status_event, video};
use serde_json::json;

struct Profiles {
    rows: HashMap<i64, Value>,
    sensitized: HashSet<i64>,
}

async fn profiles(
    pool: &PgPool,
    domain: &str,
    ids: &[i64],
    allow_direct: bool,
) -> Result<Profiles, ApiError> {
    let mut accounts = account::find_by_ids(pool, ids).await?;
    accounts.retain(|a| !a.suspended());
    let mut emoji = profile_emoji_map(pool, domain, accounts.iter(), allow_direct).await?;
    let mut sensitized = HashSet::new();
    let mut rows = HashMap::new();
    for a in accounts {
        if a.sensitized() {
            sensitized.insert(a.id);
        }
        rows.insert(
            a.id,
            json!({
                "id": a.id.to_string(), "username": a.client_username(),
                "display_name":a.display_name, "acct":account_acct(domain,&a),
                "avatar":display_avatar_url(domain,&a,allow_direct),
                "emojis":emoji.remove(&a.id).unwrap_or_default(), "group":a.is_group(),
            }),
        );
    }
    Ok(Profiles { rows, sensitized })
}

#[derive(Default)]
struct Attribution {
    groups: Vec<(i64, i64)>,
    channels: Vec<(i64, i64)>,
}

impl Attribution {
    async fn load(pool: &PgPool, viewer: i64, ids: &[i64]) -> Result<Self, ApiError> {
        if ids.is_empty() {
            return Ok(Self::default());
        }
        let mut groups = group::group_attributions_of(pool, ids).await?;
        let mut channels: Vec<_> = video::publication_contexts_of(pool, ids, &[Some(viewer)])
            .await?
            .into_iter()
            .map(|(_, id, channel)| (id, channel))
            .collect();
        let context: Vec<_> = groups.iter().chain(&channels).map(|(_, a)| *a).collect();
        if !context.is_empty() {
            let eligible: Vec<i64> = sqlx::query_scalar(
                "SELECT id FROM accounts
                WHERE id=ANY($1) AND deleted_at IS NULL AND NOT account_hidden($2,id)
                AND (portable OR instance_domain_allowed(domain))",
            )
            .bind(context)
            .bind(viewer)
            .fetch_all(pool)
            .await?;
            groups.retain(|(_, a)| eligible.contains(a));
            channels.retain(|(_, a)| eligible.contains(a));
        }
        Ok(Self { groups, channels })
    }
}

fn attribution(rows: &[(i64, i64)], people: &Profiles, id: i64) -> Vec<Value> {
    rows.iter()
        .filter(|(status, _)| *status == id)
        .filter_map(|(_, actor)| people.rows.get(actor))
        .cloned()
        .collect()
}

/// Only explicitly selected original statuses enter this path. Read-only
/// attachment metadata avoids queueing a re-download for every search hit.
pub(crate) async fn previews(
    pool: &PgPool,
    domain: &str,
    items: &[Status],
    viewer: Option<i64>,
    actors: &[i64],
) -> Result<RenderedPage, ApiError> {
    let ids: Vec<_> = items.iter().map(|s| s.id).collect();
    let direct = allow_direct_media(pool, viewer).await;
    let context = match viewer {
        Some(id) => Attribution::load(pool, id, &ids).await?,
        None => Attribution::default(),
    };
    let mut author_ids = actors.to_vec();
    author_ids.extend(items.iter().map(|s| s.account_id));
    author_ids.extend(
        context
            .groups
            .iter()
            .chain(&context.channels)
            .map(|(_, id)| *id),
    );
    let people = profiles(pool, domain, &author_ids, direct).await?;
    let mut statuses = Vec::with_capacity(items.len());
    if items.is_empty() {
        return Ok(RenderedPage {
            accounts: people.rows,
            statuses,
        });
    }
    let viewer = viewer.ok_or(ApiError::NotFound)?;
    let polls = poll::for_statuses(pool, &ids).await?;
    let media = media::for_statuses_read_only(pool, &ids).await?;
    let events = if items
        .iter()
        .any(|item| item.object_type.as_deref() == Some("Event"))
    {
        status_event::for_statuses(pool, &ids).await?
    } else {
        HashMap::new()
    };
    let filters = crate::filters::compiled_filters(pool, viewer).await?;
    let mut filtered = if filters.is_empty() {
        HashMap::new()
    } else {
        let descriptions = media
            .iter()
            .map(|(id, rows)| {
                (
                    *id,
                    rows.iter().filter_map(|m| m.description.clone()).collect(),
                )
            })
            .collect();
        let text = filter_searchables(items, &HashMap::new(), &polls, &descriptions);
        assemble_filtered(&filters, &text)?
    };
    for s in items {
        let Some(author) = people.rows.get(&s.account_id) else {
            continue;
        };
        let attachments: Vec<_> = media
            .get(&s.id)
            .into_iter()
            .flatten()
            .map(|m| {
                let mut metadata = media_json(domain, m, direct);
                if m.remote_url.is_some() && m.small_file_name.is_none() {
                    metadata["preview_url"] = Value::Null;
                }
                metadata
            })
            .collect();
        let poll_preview = polls.get(&s.id).map(
            |p| json!({"options":p.options.iter().map(|t|json!({"title":t})).collect::<Vec<_>>()}),
        );
        let event = if let Some(e) = events.get(&s.id) {
            json!({"start_time":e.start_time.map(rfc3339).transpose()?, "location_name":e.location_name, "event_status":e.event_status})
        } else {
            Value::Null
        };
        statuses.push(json!({
            "id":s.id.to_string(), "account":author, "content":s.content,
            "spoiler_text":s.spoiler_text, "language":s.language, "created_at":rfc3339(s.created_at)?,
            "visibility":s.visibility,
            "sensitive":sensitive_for(s,Some(viewer),people.sensitized.contains(&s.account_id)),
            "filtered":filtered.remove(&s.id).unwrap_or_default(),
            "media_attachments":attachments, "poll":poll_preview, "event":event,
            "groups":attribution(&context.groups,&people,s.id),
            "video_channels":attribution(&context.channels,&people,s.id)
        }));
    }
    Ok(RenderedPage {
        statuses,
        accounts: people.rows,
    })
}
