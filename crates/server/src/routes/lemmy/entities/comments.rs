use std::{collections::HashMap, fmt::Write as _};

use axum::http::StatusCode;
use plamenu_db::{
    account::{self, Account},
    group,
    lemmy_post::{self, CommentPath, PostDetails},
    status::{self, Engagement, Status},
};
use serde_json::{Value, json};

use super::{
    AppState, LemmyError, community_object, lemmy_markdown_text, person_object, post_fields,
    post_object, rfc3339, subscription,
};

fn missing(code: &'static str) -> LemmyError {
    LemmyError::new(StatusCode::NOT_FOUND, code)
}

fn root_of(path: &CommentPath) -> Result<i64, LemmyError> {
    if path.ids.len() > 40 {
        return Err(LemmyError::bad_request("max_comment_depth_reached"));
    }
    path.ids
        .first()
        .copied()
        .filter(|_| path.complete)
        .ok_or_else(|| missing("couldnt_find_post"))
}

/// A page can mix ordinary posts, community submissions and comments on the
/// same root. Fetch each root, account and interaction once. The caller decides
/// whether a missing community excludes a search hit or fails a detail view.
pub(in crate::routes::lemmy) struct DiscussionPage {
    paths: HashMap<i64, CommentPath>,
    communities: HashMap<i64, i64>,
    accounts: HashMap<i64, Account>,
    details: HashMap<i64, PostDetails>,
    counts: HashMap<i64, Engagement>,
    posts: HashMap<i64, Value>,
}

impl DiscussionPage {
    pub(in crate::routes::lemmy) async fn load(
        state: &AppState,
        items: &[Status],
        viewer: Option<i64>,
    ) -> Result<Self, LemmyError> {
        let mut leaves = Vec::new();
        let mut parents = Vec::new();
        for item in items {
            if let Some(parent) = item.in_reply_to_id {
                leaves.push(item.id);
                parents.push(parent);
            }
        }
        let paths = lemmy_post::comment_paths(&state.pool, &leaves, &parents).await?;
        let mut root_ids: Vec<_> = paths.values().filter_map(|p| root_of(p).ok()).collect();
        root_ids.sort_unstable();
        root_ids.dedup();
        let roots = status::find_by_ids(&state.pool, &root_ids).await?;
        root_ids.extend(
            items
                .iter()
                .filter(|s| s.in_reply_to_id.is_none())
                .map(|s| s.id),
        );
        let mut communities = HashMap::new();
        for (root, group) in group::community_attributions_of(&state.pool, &root_ids).await? {
            communities.entry(root).or_insert(group);
        }
        let mut keys = HashMap::new();
        let mut account_ids = Vec::new();
        for item in roots.iter().chain(items) {
            let root = paths
                .get(&item.id)
                .and_then(|p| root_of(p).ok())
                .unwrap_or(item.id);
            if let Some(&group) = communities.get(&root) {
                keys.insert(
                    item.id,
                    lemmy_post::PostKey {
                        status: item.id,
                        group,
                        creator: item.account_id,
                    },
                );
                account_ids.extend([item.account_id, group]);
            }
        }
        account_ids.sort_unstable();
        account_ids.dedup();
        let accounts: HashMap<_, _> = account::find_by_ids(&state.pool, &account_ids)
            .await?
            .into_iter()
            .map(|a| (a.id, a))
            .collect();
        let details =
            lemmy_post::details(&state.pool, &keys.into_values().collect::<Vec<_>>(), viewer)
                .await?;
        let ids: Vec<_> = items.iter().map(|i| i.id).collect();
        let counts = status::engagement_for(&state.pool, &ids).await?;
        let mut posts = HashMap::new();
        for root in roots {
            if let (Some(&group), Some(creator), Some(facts)) = (
                communities.get(&root.id),
                accounts.get(&root.account_id),
                details.get(&root.id),
            ) {
                posts.insert(root.id, post_fields(state, &root, group, creator, facts)?);
            }
        }
        Ok(Self {
            paths,
            communities,
            accounts,
            details,
            counts,
            posts,
        })
    }

    pub(in crate::routes::lemmy) fn post(
        &self,
        state: &AppState,
        status: &Status,
        community: Option<i64>,
    ) -> Result<Option<Value>, LemmyError> {
        let Some(group_id) = self
            .communities
            .get(&status.id)
            .filter(|id| community.is_none_or(|g| g == **id))
        else {
            return Ok(None);
        };
        let group = self
            .accounts
            .get(group_id)
            .ok_or_else(|| missing("couldnt_find_community"))?;
        let creator = self
            .accounts
            .get(&status.account_id)
            .ok_or_else(|| missing("person_not_found"))?;
        let details = self
            .details
            .get(&status.id)
            .ok_or_else(|| missing("couldnt_find_post"))?;
        Ok(Some(post_object(
            state,
            status,
            group,
            creator,
            details,
            self.counts.get(&status.id).copied().unwrap_or_default(),
        )?))
    }

    pub(in crate::routes::lemmy) fn comment(
        &self,
        state: &AppState,
        comment: &Status,
    ) -> Result<Value, LemmyError> {
        if comment.in_reply_to_id.is_none() || comment.reblog_of_id.is_some() {
            return Err(missing("couldnt_find_comment"));
        }
        let path = self
            .paths
            .get(&comment.id)
            .ok_or_else(|| missing("couldnt_find_post"))?;
        let root = root_of(path)?;
        let group = self
            .communities
            .get(&root)
            .and_then(|id| self.accounts.get(id))
            .ok_or_else(|| missing("couldnt_find_community"))?;
        let creator = self
            .accounts
            .get(&comment.account_id)
            .ok_or_else(|| missing("person_not_found"))?;
        let d = self
            .details
            .get(&comment.id)
            .ok_or_else(|| missing("couldnt_find_comment"))?;
        let post = self
            .posts
            .get(&root)
            .ok_or_else(|| missing("couldnt_find_post"))?;
        let affiliation = d
            .creator_affiliation
            .as_deref()
            .and_then(group::Affiliation::parse);
        let engagement = self.counts.get(&comment.id).copied().unwrap_or_default();
        let published = rfc3339(comment.created_at)?;
        let mut wire_path = String::from("0");
        if path.stored {
            for id in &path.ids {
                write!(wire_path, ".{id}").expect("write to String");
            }
        } else {
            // A successful hard delete returns the last known comment with
            // only its root and leaf left in the historical response path.
            write!(wire_path, ".{root}.{}", comment.id).expect("write to String");
        }
        let restricted = d
            .posting_policy
            .as_deref()
            .is_some_and(|p| group::PostingPolicy::parse(p).restricted_to_mods());
        Ok(json!({
            "comment": {
                "id": comment.id,
                "creator_id": creator.id,
                "post_id": root,
                "content": lemmy_markdown_text(d.text.as_deref(), &comment.content),
                "removed": false,
                "published": published,
                "updated": comment.edited_at.and_then(|at|rfc3339(at).ok()),
                "deleted": false,
                "ap_id": crate::entities::status_uri_for_account(&state.config.domain,comment,creator),
                "local": comment.uri.is_none(),
                "path": wire_path,
                "distinguished": false,
                "language_id": 1,
            },
            "creator": person_object(state,creator)?,
            "post": post,
            "community": community_object(state,group,d.sensitive_group,restricted)?,
            "counts": {
                "comment_id": comment.id,
                "score": engagement.favourites - engagement.dislikes,
                "upvotes": engagement.favourites,
                "downvotes": engagement.dislikes,
                "published": published,
                "child_count": engagement.replies,
            },
            "creator_banned_from_community": affiliation == Some(group::Affiliation::Outcast),
            "banned_from_community": d.viewer_banned,
            "creator_is_moderator": matches!(affiliation,Some(group::Affiliation::Owner|group::Affiliation::Moderator)),
            "creator_is_admin": creator.is_local() && d.permissions.unwrap_or(0) & plamenu_db::role::permission::ADMINISTRATOR != 0,
            "subscribed": subscription(d.follow_pending),
            "saved": d.saved,
            "creator_blocked": false,
            "my_vote": d.vote,
        }))
    }
}

pub async fn comment_view(
    state: &AppState,
    comment: &Status,
    viewer: Option<i64>,
) -> Result<Value, LemmyError> {
    DiscussionPage::load(state, std::slice::from_ref(comment), viewer)
        .await?
        .comment(state, comment)
}
