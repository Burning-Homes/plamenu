//! The first-party, server-rendered web UI.
//!
//! HTML-first and framework-free: pages are rendered with `maud` (typed,
//! compile-time-checked markup), styled by one embedded stylesheet, and made
//! to work with JavaScript disabled — links navigate, forms POST. JS is
//! layered on later purely as enhancement. Presentation reuses the same
//! `entities` layer the JSON API renders from, so the UI cannot drift from the
//! API.

pub(crate) mod actions;
mod actor_profiles;
mod admin;
mod announcements;
mod annual_reports;
mod applications;
mod assets;
mod bookmark_folders;
mod caption_transcripts;
mod channel_requests;
pub(crate) mod chat;
mod cleanup;
pub(crate) mod clock;
mod collapse;
mod collections;
mod compose_media;
mod confirmation;
mod discovery;
mod explore;
mod export;
mod featured_tags;
mod feed;
mod filters;
mod groups;
pub(crate) mod i18n;
mod identity;
mod import;
mod interact;
mod invites;
mod landing;
pub(crate) mod layout;
mod lists;
mod live;
mod live_calendar;
mod live_clips;
mod mentions;
mod meta;
mod migration;
pub(crate) mod mirlo;
mod music;
mod music_activity;
mod music_album_access;
mod music_artworks;
mod music_assets;
mod music_browse;
mod music_clients;
mod music_collections;
mod music_discovery;
mod music_downloads;
pub(crate) mod music_embeds;
mod music_entities;
mod music_favourites;
mod music_history;
#[cfg(unix)]
mod music_local;
mod music_outputs;
mod music_player;
mod music_podcasts;
mod music_radios;
mod music_remote;
mod music_renditions;
mod music_saved;
mod music_shares;
mod music_stats;
mod music_terms;
mod music_track_details;
pub(crate) mod notification_delivery;
mod notification_inbox;
mod notification_requests;
pub(crate) mod pages;
pub(crate) mod password;
mod people;
mod personal_emojis;
mod post_collections;
mod profile_media;
mod reactions;
pub(crate) mod register;
mod relationships;
mod scheduled;
mod search;
pub mod session;
mod sessions;
mod settings;
mod strikes;
mod thread;
mod timeline_updates;
pub(crate) mod two_factor;
mod upload_storage;
mod user_agent;
mod video_analytics;
mod video_captions;
mod video_channels;
mod video_chapters;
mod video_distribution;
mod video_drafts;
mod video_edit;
mod video_explore;
pub(crate) mod video_history;
mod video_import;
mod video_metadata;
mod video_playlists;
mod video_sources;
mod video_upload;
mod video_workspace;
mod videos;
mod view;
pub(crate) mod webauthn;
mod webmentions;
pub(crate) mod webxdc;

use axum::Router;
use axum::routing::{get, post};

use crate::AppState;

/// A role badge colour, accepted only as a CSS hex literal.
///
/// The value is operator-supplied and lands inside a `style` attribute on a
/// **public** profile (`--role-color: {colour}`) as well as the admin roles
/// list. `maud` escapes the attribute, so it cannot be broken out of — but an
/// unconstrained value is still a whole CSS declaration list: a `manage_roles`
/// holder could set `red;background-image:url(https://…)` and have every
/// anonymous visitor of a badged profile fetch a third-party URL, or use
/// attribute selectors to exfiltrate other admins' CSRF tokens. A hex literal
/// is the entire legitimate vocabulary here, so anything else is dropped.
///
/// Both writers validate with this, and both renderers filter with it, so a
/// row written before the check existed cannot inject either.
#[must_use]
pub(crate) fn badge_color(color: &str) -> Option<&str> {
    let color = color.trim();
    let hex = color.strip_prefix('#')?;
    (matches!(hex.len(), 3 | 4 | 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .then_some(color)
}

// A personalized timeline may be resumed from the native back/forward cache.
// Shared caches cannot store it, and HTTP cache reuse requires revalidation.
async fn timeline_cache(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::http::{HeaderValue, header};

    let signed_in = session::raw_session_token(request.headers()).is_some();
    let mut response = next.run(request).await;
    if response.status().is_success()
        && response
            .headers()
            .get(header::CONTENT_TYPE)
            .is_some_and(|value| value.as_bytes().starts_with(b"text/html"))
    {
        let headers = response.headers_mut();
        headers.append(header::VARY, HeaderValue::from_static("Cookie"));
        headers.append(header::VARY, HeaderValue::from_static("X-Plamenu-Head"));
        if signed_in {
            headers
                .entry(header::CACHE_CONTROL)
                .or_insert(HeaderValue::from_static("private, no-cache"));
        }
    }
    response
}

fn timelines() -> Router<AppState> {
    Router::new()
        .route("/", get(pages::home))
        .route("/public", get(pages::public))
        .route("/explore", get(explore::posts))
        .route("/favourites", get(pages::favourites))
        .route("/lists/{id}", get(lists::timeline))
        .route("/tags/{tag}", get(pages::tag))
        .route("/{handle}", get(pages::profile))
        .route_layer(axum::middleware::from_fn(timeline_cache))
}

/// The web UI routes, mounted at the site root alongside the API and AP
/// surfaces.
///
/// The Mastodon-style `/@handle` and `/@handle/{id}` routes are single-segment
/// captures (`/{handle}`, `/{handle}/{id}`); axum prefers the static routes
/// (`/login`, `/public`, `/web/…`) registered beside them, so they only catch
/// genuine profile/thread URLs. State-changing endpoints live under `/web/` so
/// they can never collide with a handle.
// A flat route table: one `.route(...)` per endpoint reads better in one place
// than split across sub-routers, so the length is by design.
#[allow(clippy::too_many_lines)]
pub fn router() -> Router<AppState> {
    Router::new()
        .merge(timelines())
        .merge(chat::router())
        .route("/settings/storage", get(upload_storage::personal))
        .route("/uploads/library", get(compose_media::results))
        .route("/uploads/file", get(compose_media::file))
        .route("/web/uploads/favorite", post(compose_media::favorite))
        .route(
            "/videos/{media_id}/transcript/{language}",
            get(caption_transcripts::show),
        )
        .route("/web/mirlo/{id}", get(mirlo::frame))
        .route("/music", get(music::index))
        .route("/music/tools", get(music::tools))
        .route("/music/open", get(music_discovery::open))
        .route("/music/discover", get(music_discovery::browse))
        .route("/web/music/remote/{id}/play", post(music_remote::play))
        .route("/music/embed/{kind}/{id}", get(music_embeds::frame))
        .route("/music/embed-code/{kind}/{id}", get(music_embeds::code))
        .route("/music/embed.js", get(music_embeds::script))
        .route("/music/embed-frame.js", get(music_embeds::frame_script))
        .route(
            "/music/embed/assets/{id}/audio",
            get(music_embeds::audio).options(music_embeds::media_preflight),
        )
        .route(
            "/music/embed/artwork/{id}",
            get(music_embeds::artwork).options(music_embeds::media_preflight),
        )
        .route("/music/tags/{name}", get(music_terms::tags))
        .route("/music/genres/{name}", get(music_terms::genres))
        .route("/music/player", get(music_player::index))
        .route("/music/history", get(music_history::index))
        .route("/music/stats", get(music_stats::index))
        .route("/music/favourites", get(music_favourites::index))
        .route("/music/mine", get(music_saved::index))
        .route("/music/saved", get(music_saved::manager))
        .route("/music/remote/{id}", get(music_remote::show))
        .route("/music/{kind}/{id}/activities", get(music_activity::show))
        .route("/web/music/remote/import", post(music_remote::import))
        .route(
            "/web/music/remote/{id}/collect",
            post(music_remote::collect),
        )
        .route("/webmentions/archive", get(webmentions::archive))
        .route(
            "/web/webmentions/{id}/interact",
            post(webmentions::interact),
        )
        .route("/webmentions/posts/{id}", get(webmentions::source))
        .route("/music/downloads", get(music_downloads::index))
        .route("/music/downloads/{id}", get(music_downloads::show))
        .route("/web/music/downloads/create", post(music_downloads::create))
        .route(
            "/web/music/downloads/{id}/cancel",
            post(music_downloads::cancel),
        )
        .route(
            "/web/music/downloads/{id}/delete",
            post(music_downloads::delete),
        )
        .merge(music_local_router())
        .route("/music/clients", get(music_clients::index))
        .route("/web/music/clients/create", post(music_clients::create))
        .route(
            "/web/music/clients/{id}/revoke",
            post(music_clients::revoke),
        )
        .route("/music/streams", get(music_outputs::index))
        .route("/music/streams/{id}", get(music_outputs::show))
        .route("/web/music/streams/create", post(music_outputs::create))
        .route(
            "/web/music/streams/{id}/update",
            post(music_outputs::update),
        )
        .route(
            "/web/music/streams/{id}/command",
            post(music_outputs::command),
        )
        .route("/web/music/streams/{id}/token", post(music_outputs::rotate))
        .route(
            "/web/music/streams/{id}/delete",
            post(music_outputs::delete),
        )
        .route("/music/podcasts", get(music_podcasts::index))
        .route("/music/podcasts/opml", get(music_podcasts::opml))
        .route("/music/podcasts/{id}", get(music_podcasts::show))
        .route(
            "/music/podcasts/episodes/{id}",
            get(music_podcasts::episode),
        )
        .route(
            "/web/music/podcasts/subscribe",
            post(music_podcasts::subscribe),
        )
        .route("/web/music/podcasts/import", post(music_podcasts::import))
        .route(
            "/web/music/podcasts/import-file",
            post(music_podcasts::import_file),
        )
        .route(
            "/web/music/podcasts/{id}/unsubscribe",
            post(music_podcasts::unsubscribe),
        )
        .route(
            "/web/music/podcasts/{id}/refresh",
            post(music_podcasts::refresh),
        )
        .route(
            "/web/music/podcasts/{id}/played",
            post(music_podcasts::played_page),
        )
        .route(
            "/web/music/podcasts/episodes/{id}/played",
            post(music_podcasts::played),
        )
        .route(
            "/web/music/podcasts/episodes/{id}/collect",
            post(music_podcasts::collect),
        )
        .route(
            "/web/music/podcasts/{id}/collect",
            post(music_podcasts::collect_page),
        )
        .route("/music/shares", get(music_shares::manager))
        .route("/music/shares/new", get(music_shares::new_link))
        .route("/music/share", get(music_shares::preview))
        .route("/web/music/share-links", post(music_shares::create))
        .route("/web/music/shares/revoke", post(music_shares::revoke))
        .route("/web/music/saved", post(music_saved::change))
        .route("/web/music/saved/remove", post(music_saved::remove))
        .route("/web/music/favourites", post(music_favourites::change))
        .route(
            "/web/music/history/preferences",
            post(music_history::preferences),
        )
        .route("/web/music/history/erase", post(music_history::erase))
        .route("/web/music/listening/start", post(music_history::start))
        .route(
            "/web/music/listening/{token}",
            post(music_history::progress),
        )
        .route("/web/music/player", post(music_player::command))
        .route("/web/music/play", post(music_player::play))
        .route("/web/music/enqueue", post(music_player::enqueue))
        .merge(music_artworks::router())
        .route("/music/artists", get(music_entities::artists))
        .route("/music/artists/new", get(music_entities::new_artist))
        .route("/music/albums/new", get(music_entities::new_album))
        .route(
            "/web/music/artists/create",
            post(music_entities::create_artist),
        )
        .route(
            "/web/music/albums/create",
            post(music_entities::create_album),
        )
        .route("/music/artists/{id}", get(music_entities::artist))
        .route("/music/albums", get(music_entities::albums))
        .route("/music/albums/{id}", get(music_entities::album))
        .route("/music/albums/{id}/access", get(music_album_access::show))
        .route(
            "/web/music/albums/{id}/access",
            post(music_album_access::update),
        )
        .route(
            "/web/music/albums/{id}/grant",
            post(music_album_access::grant),
        )
        .route(
            "/web/music/artists/{id}/edit",
            post(music_entities::edit_artist),
        )
        .route(
            "/web/music/albums/{id}/edit",
            post(music_entities::edit_album),
        )
        .route(
            "/web/music/artists/{id}/delete",
            post(music_entities::delete_artist),
        )
        .route(
            "/web/music/albums/{id}/delete",
            post(music_entities::delete_album),
        )
        .route("/music/assets/{id}/album", get(music_track_details::albums))
        .route(
            "/web/music/assets/{id}/album",
            post(music_track_details::set_album),
        )
        .route(
            "/web/music/assets/{id}/details",
            post(music_track_details::update),
        )
        .route("/music/assets", get(music_assets::index))
        .route("/music/collections", get(music_collections::index))
        .route(
            "/music/collections/add",
            get(music_collections::choose_playlist),
        )
        .route("/music/radios", get(music_radios::index))
        .route("/music/radios/{id}", get(music_radios::show))
        .route("/web/music/radios/create", post(music_radios::create))
        .route("/web/music/radios/{id}/edit", post(music_radios::edit))
        .route("/web/music/radios/{id}/delete", post(music_radios::delete))
        .route("/web/music/radios/{id}/grant", post(music_radios::grant))
        .route("/music/collections/{id}", get(music_collections::show))
        .route(
            "/web/music/collections/{id}/contents-sharing",
            post(music_collections::contents_sharing),
        )
        .route(
            "/web/music/collections/{id}/grant",
            post(music_collections::grant),
        )
        .route(
            "/web/music/collections/{id}/tags",
            post(music_collections::tags),
        )
        .route(
            "/web/music/collections/create",
            post(music_collections::create),
        )
        .route(
            "/web/music/collections/{id}/edit",
            post(music_collections::edit),
        )
        .route(
            "/web/music/collections/{id}/delete",
            post(music_collections::delete),
        )
        .route(
            "/web/music/collections/{id}/add",
            post(music_collections::add),
        )
        .route(
            "/web/music/collections/{id}/entry",
            post(music_collections::entry),
        )
        .route("/music/assets/{id}", get(music_assets::show))
        .route("/music/assets/{id}/renditions", get(music_renditions::page))
        .route(
            "/music/assets/{id}/renditions/play",
            get(music_renditions::play),
        )
        .route(
            "/web/music/assets/{id}/renditions",
            post(music_renditions::prepare),
        )
        .route(
            "/web/music/assets/{id}/renditions/{job}/remove",
            post(music_renditions::remove),
        )
        .route(
            "/web/music/assets/{id}/publish",
            post(music_assets::publish),
        )
        .route(
            "/web/music/assets/{id}/withdraw",
            post(music_assets::withdraw),
        )
        .merge(music_asset_upload_route())
        .route("/web/music/assets/{id}/edit", post(music_assets::edit))
        .route("/web/music/assets/{id}/delete", post(music_assets::delete))
        .route("/web/music/assets/{id}/grant", post(music_assets::grant))
        .route("/web/music/follows", post(music::follow_action))
        .route("/videos/settings", get(video_history::settings))
        .route("/videos/{id}/sharing", get(video_distribution::page))
        .route("/web/videos/{id}/sharing", post(video_distribution::save))
        .route("/videos/import", get(video_import::page))
        .route("/videos/sources", get(video_sources::page))
        .route("/videos/sources/state", get(video_sources::state))
        .route("/web/videos/sources", post(video_sources::create))
        .route(
            "/web/videos/sources/{id}/{operation}",
            post(video_sources::action),
        )
        .route(
            "/web/videos/import",
            post(video_import::submit).layer(axum::extract::DefaultBodyLimit::max(512 * 1024)),
        )
        .route("/videos/history", get(video_history::page))
        .route("/web/videos/settings", post(video_history::settings_action))
        .route("/web/videos/p2p", post(video_history::p2p_action))
        .route("/web/videos/history/forget", post(video_history::forget))
        .route("/web/videos/{media_id}/position", post(video_history::save))
        .route("/videos/playlists", get(video_playlists::index))
        .route("/videos/playlists/{id}", get(video_playlists::show))
        .route("/web/video-playlists", post(video_playlists::create))
        .route("/web/video-playlists/import", post(video_playlists::import))
        .route("/web/video-playlists/{id}", post(video_playlists::change))
        .route(
            "/web/discover/servers/{id}/icon",
            get(discovery::server_icon),
        )
        .route("/web/discover/seen", post(discovery::seen))
        .route("/web/discover/page/{token}", get(discovery::page_seen))
        .route(
            "/web/discover/history/reset",
            post(discovery::reset_history),
        )
        .route("/discover", get(discovery::index))
        .route("/discover/topics", get(discovery::topic_index))
        .route("/discover/trail/{id}", get(discovery::trail))
        .route(
            "/discover/collections/{id}",
            get(discovery::collection_trail),
        )
        .route("/web/discover/topics", post(discovery::save_topic))
        .route("/web/discover/search", post(discovery::wider_search))
        .route("/discover/posts", get(discovery::post_index))
        .route("/discover/videos", get(discovery::video_index))
        .route("/web/discover/{id}/channel", post(discovery::open_channel))
        .route("/discover/communities", get(discovery::community_index))
        .route("/web/discover/{id}/open", post(discovery::open))
        .route("/web/discover/{id}/dismiss", post(discovery::dismiss))
        .route("/explore/hashtags", get(explore::hashtags))
        .route("/explore/links", get(explore::links))
        .route("/explore/link", get(explore::link_posts))
        .route("/people", get(people::people))
        .route("/explore/people", get(people::legacy_redirect))
        .route(
            "/web/suggestions/{id}/dismiss",
            post(actions::dismiss_suggestion),
        )
        .route("/terms-of-service", get(pages::terms_of_service))
        .route("/rules", get(landing::rules_page))
        .route("/staff", get(landing::staff_page))
        .route("/announcements", get(announcements::page))
        .route("/web/confirm", post(confirmation::review))
        .route(
            "/web/announcements/{id}/reactions",
            get(announcements::reactions_fragment),
        )
        .route(
            "/web/announcements/{id}/reaction",
            get(announcements::reaction_picker_page),
        )
        .route(
            "/web/announcements/{id}/react",
            post(announcements::react_selected_action),
        )
        .route(
            "/web/announcements/{id}/react/{name}",
            post(announcements::react_action),
        )
        .route(
            "/web/announcements/{id}/unreact/{name}",
            post(announcements::unreact_action),
        )
        .route(
            "/web/announcements/{id}/dismiss",
            post(announcements::dismiss_action),
        )
        .route("/annual-reports", get(annual_reports::page))
        .route(
            "/web/annual-reports/{year}/generate",
            post(annual_reports::generate),
        )
        .route(
            "/{handle}/wrapstodon/{year}/{key}",
            get(annual_reports::shared),
        )
        .route("/notifications", get(notification_inbox::page))
        .route("/notifications/inbox", get(notification_inbox::page))
        .route("/web/inbox/state", get(notification_inbox::unread_state))
        .route(
            "/settings/notification-delivery",
            get(notification_delivery::page),
        )
        .route(
            "/web/settings/notification-delivery",
            post(notification_delivery::action),
        )
        .route("/mentions", get(mentions::page))
        .route("/web/notifications/inbox", post(notification_inbox::action))
        .route("/notifications/requests", get(notification_requests::page))
        .route(
            "/web/notifications/requests/{id}/accept",
            post(notification_requests::accept_action),
        )
        .route(
            "/web/notifications/requests/{id}/dismiss",
            post(notification_requests::dismiss_action),
        )
        .route("/conversations", get(pages::conversations))
        .route(
            "/web/conversations/{id}/read",
            post(actions::conversation_read),
        )
        .route(
            "/web/conversations/{id}/unread",
            post(actions::conversation_unread),
        )
        .route(
            "/web/conversations/{id}/remove",
            post(actions::conversation_remove),
        )
        .merge(bookmark_folders::router())
        .route(
            "/web/post-collections/policy",
            post(post_collections::policy),
        )
        .route("/account-collections", get(collections::index))
        .route("/account-collections/new", get(collections::new_page))
        .route("/web/account-collections", post(collections::create_action))
        .route("/account-collections/{id}", get(collections::manage_page))
        .route(
            "/web/account-collections/{id}",
            post(collections::update_action),
        )
        .route(
            "/web/account-collections/{id}/delete",
            post(collections::delete_action),
        )
        .route(
            "/web/account-collections/{id}/members/add",
            post(collections::add_member_action),
        )
        .route(
            "/web/account-collections/{id}/members/remove",
            post(collections::remove_member_action),
        )
        // Bookmarks and forms opened before account collections moved out of Settings.
        .route("/settings/collections", get(collections::legacy_redirect))
        .route(
            "/settings/collections/{id}",
            get(collections::legacy_redirect),
        )
        .route(
            "/web/settings/collections",
            post(collections::create_action),
        )
        .route(
            "/web/settings/collections/{id}",
            post(collections::update_action),
        )
        .route(
            "/web/settings/collections/{id}/delete",
            post(collections::delete_action),
        )
        .route(
            "/web/settings/collections/{id}/members/add",
            post(collections::add_member_action),
        )
        .route(
            "/web/settings/collections/{id}/members/remove",
            post(collections::remove_member_action),
        )
        .route("/post-collections", get(post_collections::index))
        .route("/post-collections/new", get(post_collections::new))
        .route("/post-collections/{id}", get(post_collections::show))
        .route("/post-collections/{id}/edit", get(post_collections::edit))
        .route("/post-collections/add/{id}", get(post_collections::picker))
        .route("/post-collections/by/{id}", get(post_collections::by))
        .route("/web/post-collections", post(post_collections::create))
        .route("/web/post-collections/{id}", post(post_collections::mutate))
        .route("/webxdc", get(webxdc::index))
        .route("/webxdc/library", get(webxdc::library))
        .route(
            "/webxdc/library/catalog/{id}",
            get(webxdc::external_catalog),
        )
        .route(
            "/webxdc/library/version/{id}/icon",
            get(webxdc::library_icon),
        )
        .route("/webxdc/session/{id}/icon", get(webxdc::session_icon))
        .route("/webxdc/library/catalog-icon", get(webxdc::catalog_icon))
        .route("/webxdc/new", get(webxdc::new_page))
        .route("/webxdc/open", get(webxdc::open_page))
        .route("/webxdc/session/{id}", get(webxdc::remote_landing))
        .route("/webxdc/session/{id}/play", get(webxdc::play))
        .route("/webxdc/{id}/updates", get(webxdc::updates))
        .route("/webxdc/{id}/realtime", get(webxdc::realtime))
        .route("/web/webxdc", post(webxdc::create))
        .route("/web/webxdc/library", post(webxdc::save_library_app))
        .route(
            "/web/webxdc/library/catalog/{id}/import",
            post(webxdc::import_external_catalog_app),
        )
        .route(
            "/web/webxdc/library/{id}/version",
            post(webxdc::add_library_version),
        )
        .route(
            "/web/webxdc/library/{id}/delete",
            post(webxdc::delete_library_app),
        )
        .route("/web/webxdc/open", post(webxdc::open))
        .route("/web/webxdc/{id}/join", post(webxdc::join))
        .route("/web/webxdc/{id}/leave", post(webxdc::leave))
        .route("/web/webxdc/{id}/guest", post(webxdc::guest_join))
        .route("/web/webxdc/{id}/guest/leave", post(webxdc::guest_leave))
        .route(
            "/web/webxdc/{id}/guest/{guest}/approve",
            post(webxdc::approve_guest),
        )
        .route(
            "/web/webxdc/{id}/guest/{guest}/remove",
            post(webxdc::remove_guest),
        )
        .route(
            "/web/webxdc/{id}/approve/{participant}",
            post(webxdc::approve),
        )
        .route(
            "/web/webxdc/{id}/remove/{participant}",
            post(webxdc::remove),
        )
        .route("/web/webxdc/{id}/close", post(webxdc::close))
        .route("/web/webxdc/{id}/delete", post(webxdc::delete))
        .route("/web/webxdc/{id}/updates", post(webxdc::send_update))
        .route("/search", get(search::page).post(search::submit))
        .route("/web/search/suggestions", post(search::suggestions))
        .route("/web/search/saved", post(search::manage))
        .route("/web/go", get(pages::go))
        .route("/compose", get(pages::compose_page))
        .route("/compose/type", get(pages::compose_type))
        .route("/web/compose/suggestions", get(pages::compose_suggestions))
        .route("/settings", get(settings::index))
        .route("/settings/profile", get(settings::profile_form))
        .route("/settings/preferences", get(settings::preferences))
        .route("/settings/push", get(settings::push_notifications))
        .route("/settings/languages", get(settings::languages_page))
        .route("/settings/privacy", get(settings::privacy))
        .route("/settings/custom-emojis", get(personal_emojis::index))
        .route("/web/custom-emojis", get(personal_emojis::catalog))
        .route(
            "/settings/custom-emojis/borrow/account/{id}",
            get(personal_emojis::borrow_account),
        )
        .route(
            "/settings/custom-emojis/borrow/status/{id}",
            get(personal_emojis::borrow_status),
        )
        .route(
            "/web/settings/custom-emojis",
            post(personal_emojis::create).layer(axum::extract::DefaultBodyLimit::max(
                crate::media_processing::HARD_MAX_EMOJI_BYTES + 64 * 1024,
            )),
        )
        .route(
            "/web/settings/custom-emojis/{id}/update",
            post(personal_emojis::update),
        )
        .route(
            "/web/settings/custom-emojis/{id}/delete",
            post(personal_emojis::delete),
        )
        .route(
            "/web/settings/custom-emojis/{id}/borrow",
            post(personal_emojis::borrow),
        )
        .route("/settings/filters", get(filters::index))
        .route("/settings/filters/new", get(filters::new_page))
        .route("/settings/filters/{id}", get(filters::edit_form))
        .route("/settings/scheduled", get(scheduled::page))
        .route(
            "/web/settings/scheduled/{id}/reschedule",
            post(scheduled::reschedule_action),
        )
        .route(
            "/web/settings/scheduled/{id}/cancel",
            post(scheduled::cancel_action),
        )
        .route("/settings/account", get(settings::account))
        .route("/settings/statuses-cleanup", get(cleanup::page))
        .route("/web/settings/statuses-cleanup", post(cleanup::save_action))
        .route("/settings/identity-proofs", get(identity::page))
        .route(
            "/web/settings/identity-proofs",
            post(identity::publish).layer(axum::extract::DefaultBodyLimit::max(64 * 1024)),
        )
        .route(
            "/web/settings/identity-proofs/delete",
            post(identity::remove).layer(axum::extract::DefaultBodyLimit::max(2048)),
        )
        .route("/settings/aliases", get(migration::aliases_page))
        .route("/settings/migration", get(migration::migration_page))
        .route("/web/settings/aliases", post(migration::add_alias_action))
        .route(
            "/web/settings/aliases/delete",
            post(migration::remove_alias_action),
        )
        .route("/web/settings/migration", post(migration::move_action))
        .route("/settings/export", get(import::page))
        .route("/settings/export/{file}", get(export::download))
        .route("/web/settings/archive", post(export::request_archive))
        .route(
            "/settings/archive/{id}/download",
            get(export::download_archive),
        )
        .route("/settings/import/{id}", get(import::show))
        .route("/settings/import/{id}/failures.csv", get(import::failures))
        .route(
            "/web/settings/import/{id}/confirm",
            post(import::confirm_action),
        )
        .route(
            "/web/settings/import/{id}/delete",
            post(import::delete_action),
        )
        .route("/settings/security", get(two_factor::page))
        // The pre-M33 address of the Security page, kept for old bookmarks.
        .route(
            "/settings/two_factor",
            get(|| async { axum::response::Redirect::permanent("/settings/security") }),
        )
        .route(
            "/web/settings/security/password",
            post(two_factor::password_action),
        )
        .route(
            "/web/settings/two_factor/setup",
            post(two_factor::setup_action),
        )
        .route(
            "/web/settings/two_factor/confirm",
            post(two_factor::confirm_action),
        )
        .route(
            "/web/settings/two_factor/recovery_codes",
            post(two_factor::recovery_codes_action),
        )
        .route(
            "/web/settings/two_factor/disable",
            post(two_factor::disable_action),
        )
        .route(
            "/web/settings/security/sessions/{id}/revoke",
            post(sessions::revoke_session_action),
        )
        .route(
            "/web/settings/security/apps/{id}/revoke",
            post(sessions::revoke_app_action),
        )
        .route(
            "/web/settings/security/sign-in-alert",
            post(two_factor::sign_in_alert_action),
        )
        .route(
            "/web/settings/webauthn/options",
            post(webauthn::register_options),
        )
        .route("/web/settings/webauthn", post(webauthn::register_finish))
        .route(
            "/web/settings/webauthn/{id}/delete",
            post(webauthn::delete_credential),
        )
        .route(
            "/login/security-key/options",
            post(webauthn::passwordless_options),
        )
        .route("/login/security-key", post(webauthn::passwordless_finish))
        .route("/login/webauthn/options", post(webauthn::login_options))
        .route("/login/webauthn", post(webauthn::login_finish))
        .route("/settings/applications", get(applications::index))
        .route("/settings/applications/new", get(applications::new_page))
        .route(
            "/settings/applications/{id}",
            get(applications::manage_page),
        )
        .route(
            "/web/settings/applications",
            post(applications::create_action),
        )
        .route(
            "/web/settings/applications/{id}",
            post(applications::update_action),
        )
        .route(
            "/web/settings/applications/{id}/regenerate",
            post(applications::regenerate_action),
        )
        .route(
            "/web/settings/applications/{id}/delete",
            post(applications::delete_action),
        )
        .route("/settings/relationships", get(relationships::page))
        .route(
            "/web/settings/relationships",
            post(relationships::bulk_action),
        )
        .route("/settings/featured-tags", get(featured_tags::page))
        .route(
            "/web/settings/featured-tags",
            post(featured_tags::add_action),
        )
        .route(
            "/web/settings/featured-tags/{id}/remove",
            post(featured_tags::remove_action),
        )
        .route("/lists", get(lists::index))
        .route("/lists/new", get(lists::new_page))
        .route("/web/lists", post(lists::create_action))
        .route("/groups", get(groups::index))
        .route("/groups/new", get(groups::new_page))
        .route("/videos", get(video_workspace::library))
        .route("/videos/upload", get(videos::index))
        .route("/videos/channels/new", get(videos::new_channel))
        .route("/videos/{id}/manage", get(video_workspace::manage))
        .route("/videos/explore", get(video_explore::page))
        .route("/videos/{id}/captions", get(video_captions::manage))
        .route("/videos/{id}/chapters", get(video_chapters::manage))
        .route("/videos/{id}/metadata", get(video_metadata::manage))
        .route("/videos/{id}/edit", get(video_edit::page))
        .route("/web/videos/{id}/edit", post(video_edit::apply))
        .route("/web/videos/{id}/prepare-edit", post(video_edit::prepare))
        .route(
            "/web/videos/drafts/{id}/alternatives",
            post(video_drafts::alternatives),
        )
        .route("/web/videos/{id}/metadata", post(video_metadata::save))
        .route(
            "/web/videos/{id}/poster",
            post(video_metadata::poster)
                .layer(axum::extract::DefaultBodyLimit::max(9 * 1024 * 1024)),
        )
        .route(
            "/web/videos/{id}/chapters",
            post(video_chapters::published_update),
        )
        .route(
            "/web/videos/{id}/captions",
            post(video_captions::add).layer(axum::extract::DefaultBodyLimit::max(512 * 1024)),
        )
        .route(
            "/web/videos/{id}/captions/{language}/remove",
            post(video_captions::remove),
        )
        .route("/videos/live/new", get(live::new_page))
        .route("/web/videos/live", post(live::create))
        .route("/web/videos/live/{id}/clips", post(live_clips::create))
        .route(
            "/web/videos/live/{id}/clips/{clip}/delete",
            post(live_clips::delete),
        )
        .route("/watch/{uuid}", get(live::watch))
        .route(
            "/web/videos/{id}/playback",
            get(live::playback_state).post(live::playback_ping),
        )
        .route("/web/videos/live/{id}/details", post(live::update_details))
        .route("/videos/live/{id}/health", get(live::health))
        .route("/web/videos/live/{id}/chat", post(live::toggle_chat))
        .route("/videos/live/{id}", get(live::manage))
        .route("/videos/live/{id}/rewind", get(live::rewind_page))
        .route(
            "/videos/live/{id}/calendar.ics",
            get(live_calendar::broadcast),
        )
        .route(
            "/videos/channels/{id}/calendar.ics",
            get(live_calendar::channel),
        )
        .route("/web/videos/live/{id}/rotate-key", post(live::rotate_key))
        .route(
            "/web/videos/live/{id}/playback",
            post(live::update_playback),
        )
        .route(
            "/web/videos/live/{id}/schedule",
            post(live::update_schedule),
        )
        .route("/web/videos/live/{id}/publish", get(live::browser_publish))
        .route("/videos/drafts/{id}", get(video_drafts::show))
        .route("/videos/drafts/{id}/status", get(video_drafts::status))
        .route("/videos/drafts/{id}/review", get(video_drafts::review))
        .route(
            "/web/videos/drafts/{id}/chapters",
            post(video_chapters::draft_update),
        )
        .route("/web/videos/drafts/{id}", post(video_drafts::action))
        .route(
            "/web/videos/drafts/{id}/captions",
            post(video_drafts::add_caption).layer(axum::extract::DefaultBodyLimit::max(512 * 1024)),
        )
        .route(
            "/web/videos/drafts/{id}/captions/{language}/remove",
            post(video_drafts::remove_caption),
        )
        .route(
            "/web/videos/drafts/{id}/poster",
            post(video_drafts::replace_poster)
                .layer(axum::extract::DefaultBodyLimit::max(9 * 1024 * 1024)),
        )
        .route(
            "/web/videos/resumable",
            post(video_upload::initiate).layer(axum::extract::DefaultBodyLimit::max(512 * 1024)),
        )
        .route(
            "/web/videos/drafts/{id}/source",
            get(video_upload::status)
                .patch(video_upload::chunk)
                .layer(axum::extract::DefaultBodyLimit::max(8 * 1024 * 1024)),
        )
        .route(
            "/web/videos/drafts/{id}/source/finish",
            post(video_upload::finish),
        )
        .route("/videos/drafts/{id}/preview/{kind}", get(videos::preview))
        .route(
            "/videos/drafts/{id}/captions/{name}",
            get(videos::draft_caption),
        )
        .route("/web/video-channels", post(videos::create_channel))
        .route("/videos/channels", get(video_channels::index))
        .route("/videos/channels/{id}", get(video_channels::manage))
        .route(
            "/videos/channels/{id}/requests",
            get(channel_requests::index),
        )
        .route(
            "/web/video-channels/{id}/requests",
            post(channel_requests::action),
        )
        .route(
            "/videos/channels/{id}/analytics",
            get(video_analytics::page),
        )
        .route(
            "/web/video-channels/{id}/analytics",
            post(video_analytics::save),
        )
        .route("/web/video-channels/{id}", post(video_channels::change))
        .route(
            "/web/video-channels/{id}/profile",
            post(video_channels::profile).layer(axum::extract::DefaultBodyLimit::max(
                2 * crate::media_processing::MAX_UPLOAD_BYTES + 64 * 1024,
            )),
        )
        .route(
            "/web/videos",
            post(videos::submit).layer(axum::extract::DefaultBodyLimit::max(
                8192 * 1024 * 1024_usize + 1024 * 1024,
            )),
        )
        .route("/web/groups", post(groups::create_action))
        .route("/groups/{id}/private", get(groups::private_page))
        .route("/web/groups/{id}/private", post(groups::private_post))
        .route("/groups/{id}/manage", get(groups::manage))
        .route("/groups/{id}/members", get(groups::members_page))
        .route("/groups/{id}/requests", get(groups::requests_page))
        .route("/groups/{id}/moderators", get(groups::moderators_page))
        .route("/groups/{id}/reports", get(groups::reports_page))
        .route("/web/groups/{id}/settings", post(groups::settings_action))
        .route("/web/groups/{id}/ban", post(groups::ban_action))
        .route("/web/groups/{id}/unban", post(groups::unban_action))
        .route(
            "/web/groups/{id}/requests/approve",
            post(groups::request_approve_action),
        )
        .route(
            "/web/groups/{id}/requests/reject",
            post(groups::request_reject_action),
        )
        .route(
            "/web/groups/{id}/moderators/add",
            post(groups::moderator_add_action),
        )
        .route(
            "/web/groups/{id}/moderators/remove",
            post(groups::moderator_remove_action),
        )
        .route(
            "/web/groups/{id}/moderators/transfer",
            post(groups::moderator_transfer_action),
        )
        .route(
            "/web/groups/{id}/reports/{report_id}/resolve",
            post(groups::report_resolve_action),
        )
        .route(
            "/web/groups/{id}/posts/{status}/remove",
            post(groups::post_remove_action),
        )
        .route(
            "/web/groups/{id}/posts/{status}/lock",
            post(groups::post_lock_action),
        )
        .route(
            "/web/groups/{id}/posts/{status}/pin",
            post(groups::post_pin_action),
        )
        .route("/lists/{id}/edit", get(lists::edit_form))
        .route("/lists/{id}/members", get(lists::members_page))
        .route("/web/lists/{id}/edit", post(lists::update_action))
        .route("/web/lists/{id}/delete", post(lists::delete_action))
        .route(
            "/web/lists/{id}/members/add",
            post(lists::add_member_action),
        )
        .route(
            "/web/lists/{id}/members/remove",
            post(lists::remove_member_action),
        )
        .route(
            "/web/accounts/{id}/lists",
            get(lists::account_lists_form).post(lists::account_lists_action),
        )
        .route(
            "/web/accounts/{id}/collections",
            get(collections::account_collections_form)
                .post(collections::account_collections_action),
        )
        .route(
            "/web/collections/{id}/leave",
            post(collections::leave_action),
        )
        .route("/settings/strikes", get(strikes::page))
        .route(
            "/web/settings/strikes/{id}/appeal",
            post(strikes::submit_appeal),
        )
        .route("/settings/invites", get(invites::page))
        .route("/settings/invites/new", get(invites::new_page))
        .route("/web/settings/invites", post(invites::create_action))
        .route(
            "/web/settings/invites/{id}/expire",
            post(invites::expire_action),
        )
        .route(
            "/web/settings/profile",
            post(settings::update_profile_action),
        )
        .route(
            "/web/settings/preferences",
            post(settings::update_preferences_action),
        )
        .route(
            "/web/settings/languages",
            post(settings::update_languages_action),
        )
        .route(
            "/web/settings/privacy",
            post(settings::update_privacy_action),
        )
        .route("/web/settings/filters", post(filters::create_action))
        .route("/web/settings/filters/{id}", post(filters::update_action))
        .route(
            "/web/settings/filters/{id}/delete",
            post(filters::delete_action),
        )
        .route(
            "/web/settings/account/email",
            post(settings::update_email_action),
        )
        .route(
            "/web/settings/account/delete",
            post(settings::delete_account_action),
        )
        .route("/web/tags/{tag}/follow", post(actions::tag_follow))
        .route("/web/tags/{tag}/unfollow", post(actions::tag_unfollow))
        .route("/interact", get(interact::page).post(interact::submit))
        .route(
            "/login",
            get(session::login_form).post(session::login_submit),
        )
        .route("/login/challenge", post(session::login_challenge_submit))
        .route(
            "/signup",
            get(register::signup_form).post(register::signup_submit),
        )
        .route("/signup/altcha/challenge", get(register::altcha_challenge))
        .route("/auth/confirmation", get(register::confirm))
        .route("/auth/password/new", get(password::request_form))
        .route("/auth/password", post(password::request_submit))
        .route(
            "/auth/password/edit",
            get(password::edit_form).post(password::edit_submit),
        )
        .route("/logout", post(session::logout))
        .route("/web/accounts/switch", post(session::switch_account))
        .route("/web/statuses/{id}", get(pages::status_redirect))
        .route("/web/statuses/{id}/embed", get(pages::status_embed))
        .route(
            "/web/statuses/{id}/video-settings",
            get(pages::video_settings).post(pages::save_video_settings),
        )
        .route("/web/statuses/{id}/favourite", post(actions::favourite))
        .route("/web/statuses/{id}/unfavourite", post(actions::unfavourite))
        // Group-post vote cluster; upvote == favourite underneath.
        .route("/web/statuses/{id}/upvote", post(actions::upvote))
        .route("/web/statuses/{id}/unupvote", post(actions::unupvote))
        .route("/web/statuses/{id}/downvote", post(actions::downvote))
        .route("/web/statuses/{id}/undownvote", post(actions::undownvote))
        // Event RSVP (E2): a negotiation with the organizer, not a toggle — the
        // verdict arrives later as an Accept/Reject, or never.
        .route("/web/statuses/{id}/participate", post(actions::participate))
        .route(
            "/web/statuses/{id}/unparticipate",
            post(actions::unparticipate),
        )
        .route(
            "/web/statuses/{id}/participants/{account_id}/approve",
            post(actions::approve_participant),
        )
        .route(
            "/web/statuses/{id}/participants/{account_id}/reject",
            post(actions::reject_participant),
        )
        // Cancelling is its own action, not a field in the edit form: it notifies
        // every attendee and is the one thing about an event that must not be
        // doable by accident.
        .route(
            "/web/statuses/{id}/cancel-event",
            post(actions::cancel_event),
        )
        .route("/web/statuses/{id}/reblog", post(actions::reblog))
        .route("/web/statuses/{id}/unreblog", post(actions::unreblog))
        .route("/web/statuses/{id}/bookmark", post(actions::bookmark))
        .route("/web/statuses/{id}/translate", post(actions::translate))
        .route("/web/statuses/{id}/unbookmark", post(actions::unbookmark))
        .route("/web/statuses/{id}/vote", post(actions::vote))
        .route("/web/statuses/{id}/poll", get(pages::poll_fragment))
        .route("/web/statuses/{id}/rsvp", get(pages::rsvp_fragment))
        .route("/web/statuses/{id}/delete", post(actions::delete))
        .route(
            "/web/statuses/{id}/edit",
            get(pages::edit_page).post(actions::edit),
        )
        .route(
            "/web/statuses/{id}/report",
            get(pages::report_page).post(actions::report),
        )
        .route("/web/statuses/{id}/redraft", post(actions::redraft))
        .route("/web/statuses/{id}/pin", post(actions::pin))
        .route("/web/statuses/{id}/unpin", post(actions::unpin))
        .route("/web/statuses/{id}/mute", post(actions::mute))
        .route("/web/statuses/{id}/unmute", post(actions::unmute))
        .route(
            "/web/statuses/{id}/reaction",
            get(pages::reaction_picker_page),
        )
        .route("/web/statuses/{id}/react", post(actions::react_selected))
        .route("/web/statuses/{id}/react/{emoji}", post(actions::react))
        .route("/web/statuses/{id}/unreact/{emoji}", post(actions::unreact))
        .route(
            "/web/statuses/{id}/reactions",
            get(pages::reactions_fragment),
        )
        .route(
            "/web/statuses/{id}/quotes/{quote_id}/revoke",
            post(actions::revoke_quote),
        )
        .route(
            "/web/statuses/{id}/quote_policy",
            post(actions::quote_policy),
        )
        .route("/web/accounts/{id}/follow", post(actions::follow))
        .route(
            "/web/accounts/{id}/remote_history",
            get(actions::remote_history_state).post(actions::remote_history),
        )
        .route("/web/accounts/{id}/unfollow", post(actions::unfollow))
        .route(
            "/web/accounts/{id}/boosts/{verb}",
            post(actions::author_boosts),
        )
        .route(
            "/web/accounts/{id}/follow_settings",
            post(actions::follow_settings),
        )
        .route("/web/accounts/{id}/note", post(actions::account_note))
        .route("/web/accounts/{id}/endorse", post(actions::endorse))
        .route("/web/accounts/{id}/unendorse", post(actions::unendorse))
        .route("/web/accounts/{id}/mute", post(actions::mute_account))
        .route("/web/accounts/{id}/unmute", post(actions::unmute_account))
        .route("/web/accounts/{id}/block", post(actions::block_account))
        .route("/web/accounts/{id}/unblock", post(actions::unblock_account))
        .route(
            "/web/accounts/{id}/report",
            get(pages::report_account_page).post(actions::report_account),
        )
        .route("/web/domains/block", post(actions::block_domain))
        .route("/web/domains/unblock", post(actions::unblock_domain))
        .route("/assets/app.css", get(assets::css))
        .route("/assets/interface/{tag}", get(assets::browser_messages))
        .route("/assets/app.js", get(assets::js))
        .route("/assets/timeline-worker.js", get(assets::timeline_worker))
        .route("/assets/altcha.min.js", get(assets::altcha_js))
        .route(assets::EMOJI_CATALOG_RU_PATH, get(assets::emoji_catalog_ru))
        .route(assets::EMOJI_CATALOG_PATH, get(assets::emoji_catalog))
        .route("/assets/webxdc-host.js", get(assets::webxdc_host_js))
        .route("/assets/hls.min.js", get(assets::hls_js))
        .route(
            "/assets/p2p-media-loader-hlsjs.min.js",
            get(assets::p2p_hls_js),
        )
        .route("/assets/live-broadcast.js", get(assets::live_broadcast_js))
        .route("/manifest.webmanifest", get(assets::manifest))
        .route("/sw.js", get(assets::sw_js))
        .route("/offline", get(assets::offline))
        .route("/pwa/{asset}", get(assets::pwa_image))
        .route("/apple-touch-icon.png", get(assets::apple_touch_icon))
        .route("/thumbnail.png", get(assets::instance_thumbnail))
        .route("/custom.css", get(assets::custom_css))
        .route("/favicon.ico", get(assets::favicon))
        .route(crate::video::LIVE_STANDBY_PATH, get(assets::live_standby))
        .route("/static/missing.png", get(assets::missing_image))
        .route(
            "/static/avatars/{id}/v1.png",
            get(crate::avatar::placeholder),
        )
        .merge(admin::router())
        .merge(import_upload_route())
        .merge(compose_route())
        // A static second segment, so matchit prefers it over the profile
        // thread/engagement param routes below.
        .route("/{handle}/collections/{id}", get(collections::public_page))
        .route("/{handle}/{status_id}", get(pages::thread))
        .route("/{handle}/{status_id}/{list}", get(pages::engagement))
        .layer(axum::middleware::from_fn(upload_storage::quota_response))
        .layer(axum::middleware::from_fn(i18n::request_scope))
}

/// The CSV-import upload endpoint, isolated so its 20 MB body limit applies to
/// this route alone (the rest of the web UI keeps the small default).
fn import_upload_route() -> Router<AppState> {
    Router::new()
        .route("/web/settings/import", post(import::upload))
        .layer(axum::extract::DefaultBodyLimit::max(
            crate::bulk_import::FILE_SIZE_LIMIT + 1024 * 1024,
        ))
}

/// The compose endpoint, isolated so axum's default 2 MB body limit is turned
/// off for it. Unlike the media API (one file per request), the web composer
/// submits every attachment in a single multipart body, and the ceiling depends
/// on the runtime-configurable `max_media_attachments` — which a static router
/// layer can't see. So the handler applies its own body limit per request,
/// derived from the current setting (see `actions::compose`); a modest
/// multi-image post would otherwise overrun the 2 MB default and multer would
/// reject the truncated stream.
fn compose_route() -> Router<AppState> {
    Router::new()
        .route("/web/compose", post(actions::compose))
        .layer(axum::extract::DefaultBodyLimit::disable())
}

fn music_asset_upload_route() -> Router<AppState> {
    Router::new()
        .route("/web/music/assets/import", post(music_assets::import))
        .layer(axum::extract::DefaultBodyLimit::max(
            crate::media_processing::MAX_AV_UPLOAD_BYTES + 1024 * 1024,
        ))
}

fn music_local_router() -> Router<AppState> {
    #[cfg(unix)]
    {
        Router::new()
            .route("/music/folders", get(music_local::index))
            .route("/music/folders/{id}/files", get(music_local::files))
            .route(
                "/web/music/folders/{folder}/files/{file}/mutate",
                post(music_local::mutate_file),
            )
            .route(
                "/web/music/folders/{id}/disconnect",
                post(music_local::disconnect),
            )
            .route(
                "/web/music/folders/{folder}/files/{file}/restore",
                post(music_local::restore),
            )
            .route("/web/music/folders/assign", post(music_local::assign))
            .route(
                "/web/music/folders/{id}/refresh",
                post(music_local::refresh),
            )
    }
    #[cfg(not(unix))]
    {
        Router::new()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn badge_color_accepts_only_hex_literals() {
        // #rgb, #rgba, #rrggbb and #rrggbbaa, surrounding space tolerated.
        for good in ["#fff", "#ff50", "#ff5050", "#ff5050aa", "  #abc  "] {
            assert_eq!(
                super::badge_color(good),
                Some(good.trim()),
                "{good} is a hex colour"
            );
        }
        // A CSS declaration list smuggled through the colour field is what the
        // `style` attribute would otherwise happily accept: an extra
        // declaration that fetches a third-party URL for every viewer of a
        // badged profile, or an attribute selector that exfiltrates a token
        // from the same page.
        for bad in [
            "",
            "#",
            "red",
            "#gggggg",
            "#fffff",
            "red;background-image:url(https://evil.example/beacon)",
            "#fff;background-image:url(https://evil.example/beacon)",
            "var(--x)",
            "#ff5050 ;",
        ] {
            assert_eq!(super::badge_color(bad), None, "{bad} must be refused");
        }
    }
}
