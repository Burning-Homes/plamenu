//! Initial live announcements and independent recordings must not silently
//! drop creator-selected terms or content warnings. Scoped cookies stay scoped.
mod common;
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use plamenu::{actions::PostParams, video_metadata::Input};
use plamenu_db::{PgPool, native_live};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tower::ServiceExt;

fn options() -> native_live::PlaybackOptions {
    native_live::PlaybackOptions {
        dvr_window_seconds: 600,
        latency_mode: 1,
    }
}
fn selected() -> Input {
    Input {
        category: Some(json!(15)),
        licence: Some(json!(2)),
        spoiler_text: Some("Flashing test imagery".into()),
        sensitive: Some(json!(false)),
    }
}
async fn text(response: axum::response::Response) -> String {
    String::from_utf8(
        response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap()
}

async fn create(
    state: &plamenu::AppState,
    owner: &plamenu_db::account::Account,
    channel: i64,
    input: &Input,
) -> Result<plamenu::native_live::Created, plamenu::error::ApiError> {
    plamenu::native_live::create(
        state,
        owner,
        channel,
        "Warning-bearing live",
        "Test pattern",
        Some("en"),
        "public",
        false,
        options(),
        &[],
        input,
    )
    .await
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn initial_announcement_metadata_is_validated_before_allocation_and_matches_create(
    pool: PgPool,
) {
    let owner = common::create_local_account(&pool, "alice", "Alice").await;
    let peer = common::RemoteUser::new("remote.test", "viewer");
    let state = common::test_state_with(pool.clone(), common::StubFederation::with_users(&[&peer]));
    let channel = plamenu::video::create_channel(&state, &owner, "films", "Films")
        .await
        .unwrap();
    let viewer = plamenu::remote::store_remote_actor(&pool, &peer.actor)
        .await
        .unwrap();
    plamenu_db::follow::create(&pool, viewer.id, channel.id, None)
        .await
        .unwrap();
    plamenu_db::follow::create(&pool, viewer.id, owner.id, None)
        .await
        .unwrap();
    for input in [
        Input {
            category: Some(json!(19)),
            ..Default::default()
        },
        Input {
            licence: Some(json!(-1)),
            ..Default::default()
        },
        Input {
            licence: Some(json!(10)),
            ..Default::default()
        },
        Input {
            spoiler_text: Some("a".repeat(501)),
            ..Default::default()
        },
    ] {
        assert!(create(&state, &owner, channel.id, &input).await.is_err());
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM native_live_broadcasts")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(
            count, 0,
            "invalid authoring fields must not allocate a broadcast or key"
        );
    }
    let created = create(&state, &owner, channel.id, &selected())
        .await
        .unwrap();
    assert!(created.status.sensitive);
    assert_eq!(created.status.spoiler_text, "Flashing test imagery");
    let wire = plamenu::note::note_for_status(&state, &created.status, &owner)
        .await
        .unwrap();
    assert_eq!(wire["category"]["identifier"], "15");
    assert_eq!(wire["licence"]["identifier"], "2");
    assert_eq!(
        wire["licence"]["url"],
        plamenu::video_metadata::licence_url(2).unwrap()
    );
    assert_eq!(wire["summary"], "Flashing test imagery");
    assert_eq!(wire["sensitive"], true);
    let activity:Value=sqlx::query_scalar("SELECT activity FROM delivery_jobs WHERE activity->>'type'='Create' AND activity->'object'->>'id'=$1 LIMIT 1")
        .bind(wire["id"].as_str().unwrap()).fetch_one(&pool).await.unwrap();
    for key in ["category", "licence", "sensitive", "summary"] {
        assert_eq!(activity["object"][key], wire[key]);
    }
    let announced:Value=sqlx::query_scalar("SELECT activity FROM delivery_jobs WHERE activity->>'type'='Announce' AND activity->>'object'=$1 LIMIT 1")
        .bind(wire["id"].as_str().unwrap()).fetch_one(&pool).await.unwrap();
    assert_eq!(
        announced["object"], wire["id"],
        "channel subscribers dereference the same labelled canonical Video"
    );
    let default = create(&state, &owner, channel.id, &Input::default())
        .await
        .unwrap();
    let wire = plamenu::note::note_for_status(&state, &default.status, &owner)
        .await
        .unwrap();
    assert!(wire["licence"].is_null() || wire["licence"]["identifier"] == "0");
    assert!(wire["category"].is_null() || wire["category"]["identifier"] == "0");
    assert!(!default.status.sensitive);
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn recurring_replay_snapshots_terms_and_keeps_warnings_across_retries_and_new_sessions(
    pool: PgPool,
) {
    let owner = common::create_local_account(&pool, "alice", "Alice").await;
    let state = common::test_state_with(pool.clone(), common::StubFederation::with_actors([]));
    let channel = plamenu::video::create_channel(&state, &owner, "films", "Films")
        .await
        .unwrap();
    let live = plamenu::native_live::create(
        &state,
        &owner,
        channel.id,
        "Reusable warning-bearing live",
        "Test pattern",
        Some("en"),
        "unlisted",
        true,
        options(),
        &[],
        &selected(),
    )
    .await
    .unwrap();
    let live_media: i64 =
        sqlx::query_scalar("SELECT media_id FROM video_publications WHERE status_id=$1")
            .bind(live.status.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let distribution = plamenu_db::video_distribution::Policy {
        media_id: live_media,
        download_enabled: false,
        embed_enabled: false,
        mirror_allowed: false,
    };
    plamenu_db::video_distribution::upsert(&pool, distribution)
        .await
        .unwrap();
    let first = native_live::claim_owned(&pool, live.status.id, owner.id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        native_live::finish(&pool, &first, native_live::FinishReason::Stopped)
            .await
            .unwrap()
    );
    let replay = native_live::Replay {
        file_name: "episode.mp4",
        poster_name: "episode.jpg",
        file_size: 100,
        poster_size: 20,
        width: Some(320),
        height: Some(180),
        poster_width: 320,
        poster_height: 180,
        duration: 5.,
        frame_rate: Some("15"),
        bitrate: Some(1000),
        blurhash: None,
    };
    let keys = vec!["episode.mp4".into(), "episode.jpg".into()];
    assert!(
        native_live::reserve_replay(
            &pool,
            &first,
            &keys,
            &[100, 20],
            &plamenu_db::video_storage::Limits {
                per_account: 1000,
                global: 1000
            }
        )
        .await
        .unwrap()
    );
    let id = native_live::prepare_recurring_replay(&pool, &first, &replay)
        .await
        .unwrap()
        .unwrap();
    let metadata = plamenu_db::video_metadata::for_media(&pool, &[id])
        .await
        .unwrap()
        .remove(&id)
        .unwrap();
    assert_eq!(
        plamenu_db::video_distribution::for_media(&pool, &[id])
            .await
            .unwrap()[&id],
        plamenu_db::video_distribution::Policy {
            media_id: id,
            ..distribution
        }
    );
    assert_eq!(metadata.category, Some(15));
    assert_eq!(metadata.licence, Some(2));
    assert!(metadata.licence_version_known && metadata.sensitive);
    assert_eq!(metadata.spoiler_text, "Flashing test imagery");
    // A later session/parent clear must not erase an already prepared episode's
    // warning or turn its first Create into an unlabelled video on retry.
    let second = native_live::claim_owned(&pool, live.status.id, owner.id)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(first.session_id, second.session_id);
    sqlx::query("UPDATE statuses SET sensitive=false,spoiler_text='' WHERE id=$1")
        .bind(live.status.id)
        .execute(&pool)
        .await
        .unwrap();
    plamenu_db::video_distribution::upsert(
        &pool,
        plamenu_db::video_distribution::Policy::default_for(live_media),
    )
    .await
    .unwrap();
    assert_eq!(
        native_live::prepare_recurring_replay(&pool, &first, &replay)
            .await
            .unwrap(),
        Some(id)
    );
    assert_eq!(
        plamenu_db::video_distribution::for_media(&pool, &[id])
            .await
            .unwrap()[&id],
        plamenu_db::video_distribution::Policy {
            media_id: id,
            ..distribution
        }
    );
    let publication = native_live::recurring_replay_publication(&pool, &first)
        .await
        .unwrap()
        .unwrap();
    assert!(publication.sensitive);
    assert_eq!(publication.spoiler_text, "Flashing test imagery");
    let (posted, _) = plamenu::actions::post_recurring_live_replay(
        &state,
        PostParams {
            username: &publication.username,
            text: &publication.text,
            title: Some(&publication.title),
            media_ids: &[id],
            visibility: &publication.visibility,
            language: publication.language.as_deref(),
            spoiler_text: &publication.spoiler_text,
            sensitive: publication.sensitive,
            ..Default::default()
        },
        channel.id,
        &first.session_id,
    )
    .await
    .unwrap();
    assert_ne!(posted.id, live.status.id);
    assert!(posted.sensitive);
    let wire = plamenu::note::note_for_status(&state, &posted, &owner)
        .await
        .unwrap();
    assert_eq!(wire["licence"]["identifier"], "2");
    assert_eq!(wire["category"]["identifier"], "15");
    assert_eq!(wire["summary"], "Flashing test imagery");
    assert_eq!(wire["downloadEnabled"], false);
    assert_eq!(
        native_live::claim_owned(&pool, live.status.id, owner.id)
            .await
            .unwrap()
            .map(|s| s.session_id),
        None
    );
    sqlx::query("UPDATE statuses SET spoiler_text='Newer warning',sensitive=true WHERE id=$1")
        .bind(live.status.id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        native_live::finish(&pool, &second, native_live::FinishReason::Stopped)
            .await
            .unwrap()
    );
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn html_creation_and_live_controls_respect_csrf_scopes_and_preserve_invalid_form(
    pool: PgPool,
) {
    let owner = common::create_local_account(&pool, "alice", "Alice").await;
    let state = common::test_state_with(pool.clone(), common::StubFederation::with_actors([]));
    let channel = plamenu::video::create_channel(&state, &owner, "films", "Films")
        .await
        .unwrap();
    let user = plamenu_db::user::create(&pool, owner.id, Some("alice@example.test"), "unused")
        .await
        .unwrap();
    let web = plamenu::web::session::ensure_web_app(&state).await.unwrap();
    let app = plamenu::build_router(state.clone());
    let mut live_id = 0_i64;
    for scope in ["read", "write:media", "write:statuses", "read write"] {
        let raw = format!("live-{scope}");
        let csrf = plamenu::auth::hash_secret(&format!("plamenu-csrf:{raw}"));
        plamenu_db::oauth::create_token(
            &pool,
            &plamenu::auth::hash_secret(&raw),
            web.id,
            Some(user.id),
            scope,
        )
        .await
        .unwrap();
        let request = |path: String, body: String| {
            Request::builder()
                .method("POST")
                .uri(path)
                .header("Cookie", format!("__Host-plamenu_session={raw}"))
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap()
        };
        let form = |csrf: &str, category: &str| {
            format!(
                "csrf={csrf}&channel={}&title=Preserved+live&description=Preserved+description&visibility=unlisted&category={category}&licence=2&spoiler_text=Flashing+test+imagery&permanent=yes",
                channel.id
            )
        };
        assert_eq!(
            app.clone()
                .oneshot(request("/web/videos/live".into(), form("wrong", "15")))
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        if scope == "read write" {
            let invalid = app
                .clone()
                .oneshot(request("/web/videos/live".into(), form(&csrf, "99")))
                .await
                .unwrap();
            assert_eq!(invalid.status(), StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(invalid.headers()["Cache-Control"], "private, no-store");
            let body = text(invalid).await;
            for retained in [
                "value=\"Preserved live\"",
                "Preserved description",
                "value=\"Flashing test imagery\"",
                "role=\"alert\"",
            ] {
                assert!(body.contains(retained), "{retained}");
            }
            assert!(!body.contains("name=\"ingest_key\""));
            let valid = app
                .clone()
                .oneshot(request("/web/videos/live".into(), form(&csrf, "15")))
                .await
                .unwrap();
            assert_eq!(valid.status(), StatusCode::OK);
            assert_eq!(valid.headers()["Referrer-Policy"], "no-referrer");
            let body = text(valid).await;
            assert!(body.contains("Stream key"));
            live_id = sqlx::query_scalar("SELECT status_id FROM native_live_broadcasts")
                .fetch_one(&pool)
                .await
                .unwrap();
        } else {
            assert_eq!(
                app.clone()
                    .oneshot(request("/web/videos/live".into(), form(&csrf, "15")))
                    .await
                    .unwrap()
                    .status(),
                StatusCode::FORBIDDEN
            );
        }
    }
    assert!(live_id > 0);
    for (scope, rotation, schedule) in [
        ("read", StatusCode::FORBIDDEN, StatusCode::FORBIDDEN),
        ("write:media", StatusCode::OK, StatusCode::FORBIDDEN),
        (
            "write:statuses",
            StatusCode::FORBIDDEN,
            StatusCode::SEE_OTHER,
        ),
    ] {
        let raw = format!("live-{scope}");
        let csrf = plamenu::auth::hash_secret(&format!("plamenu-csrf:{raw}"));
        let request = |path: String, body: String| {
            Request::builder()
                .method("POST")
                .uri(path)
                .header("Cookie", format!("__Host-plamenu_session={raw}"))
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap()
        };
        assert_eq!(
            app.clone()
                .oneshot(request(
                    format!("/web/videos/live/{live_id}/rotate-key"),
                    format!("csrf={csrf}")
                ))
                .await
                .unwrap()
                .status(),
            rotation
        );
        assert_eq!(
            app.clone()
                .oneshot(request(
                    format!("/web/videos/live/{live_id}/schedule"),
                    format!("csrf={csrf}")
                ))
                .await
                .unwrap()
                .status(),
            schedule
        );
        assert_eq!(
            app.clone()
                .oneshot(request(
                    format!("/web/videos/live/{live_id}/playback"),
                    format!("csrf={csrf}&latency=balanced&dvr_minutes=5")
                ))
                .await
                .unwrap()
                .status(),
            schedule
        );
    }
    // Exercise an actual HTTP upgrade, not an oneshot request missing
    // hyper's OnUpgrade extension. No capture data or stream key is supplied.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    for (scope, origin, allowed) in [
        ("read", state.config.domain.as_str(), false),
        ("write:statuses", state.config.domain.as_str(), false),
        ("write:media", "foreign.test", false),
        ("write:media", state.config.domain.as_str(), true),
    ] {
        let mut request = format!("ws://{addr}/web/videos/live/{live_id}/publish")
            .into_client_request()
            .unwrap();
        request.headers_mut().insert(
            "Cookie",
            format!("__Host-plamenu_session=live-{scope}")
                .parse()
                .unwrap(),
        );
        request
            .headers_mut()
            .insert("Origin", format!("https://{origin}").parse().unwrap());
        let result = tokio_tungstenite::connect_async(request).await;
        if allowed {
            let (mut socket, response) = result.unwrap();
            assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
            socket.close(None).await.unwrap();
        } else {
            let tokio_tungstenite::tungstenite::Error::Http(response) = result.unwrap_err() else {
                panic!("expected refused HTTP upgrade")
            };
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
        }
    }
    server.abort();
    let _ = server.await;
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn watch_link_and_chat_work_before_publication_without_creating_a_public_post(pool: PgPool) {
    let owner = common::create_local_account(&pool, "alice", "Alice").await;
    let state = common::test_state_with(pool.clone(), common::StubFederation::with_actors([]));
    let channel = plamenu::video::create_channel(&state, &owner, "films", "Films")
        .await
        .unwrap();
    let router = plamenu::build_router(state.clone());
    for timing in ["never", "start"] {
        let created = plamenu::native_live::create_with_options(
            &state,
            &owner,
            channel.id,
            "Live link",
            "Waiting",
            None,
            "public",
            false,
            options(),
            &[],
            &Input::default(),
            native_live::StudioOptions::default(),
            timing,
        )
        .await
        .unwrap();
        assert_eq!(created.status.visibility, "direct");
        let publication = plamenu_db::video::publications(&pool, &[created.status.id])
            .await
            .unwrap()
            .pop()
            .unwrap();
        let watch = router
            .clone()
            .oneshot(
                Request::get(format!("/watch/{}", publication.uuid))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(watch.status(), StatusCode::OK);
        assert!(
            text(watch)
                .await
                .contains(&format!("/chat/{}", publication.uuid))
        );
        let status = router
            .clone()
            .oneshot(
                Request::get(format!("/api/v1/statuses/{}", created.status.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(status.status(), StatusCode::NOT_FOUND);
        plamenu::native_live::federate_state(&state, created.status.id)
            .await
            .unwrap();
        assert!(
            !sqlx::query_scalar::<_, bool>(
                "SELECT announced FROM live_watch_links WHERE media_id=$1"
            )
            .bind(publication.media_id)
            .fetch_one(&pool)
            .await
            .unwrap()
        );
    }
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn a_live_frame_replaces_the_announced_icon_and_survives_the_stream(pool: PgPool) {
    let owner = common::create_local_account(&pool, "streamer", "Streamer").await;
    let peer = common::RemoteUser::new("peer.test", "viewer");
    let state = common::test_state_with(pool.clone(), common::StubFederation::with_users(&[&peer]));
    let channel = plamenu::video::create_channel(&state, &owner, "films", "Films")
        .await
        .unwrap();
    let follower = plamenu::remote::store_remote_actor(&pool, &peer.actor)
        .await
        .unwrap();
    plamenu_db::follow::create(&pool, follower.id, channel.id, None)
        .await
        .unwrap();
    let live = create(&state, &owner, channel.id, &Input::default())
        .await
        .unwrap();
    let waiting = plamenu::note::note_for_status(&state, &live.status, &owner)
        .await
        .unwrap();
    let session = native_live::claim_owned(&pool, live.status.id, owner.id)
        .await
        .unwrap()
        .unwrap();
    let mid = session.media_id;
    let directory = state
        .config
        .media_dir
        .join("native-live")
        .join(mid.to_string())
        .join(&session.session_id);
    std::fs::create_dir_all(&directory).unwrap();
    write_portrait_segment(&state.config.ffmpeg_path, &directory, false);
    // Source dimensions come from the stream, even when the live poster is
    // a 640x360 canvas and the encoder sent portrait video.
    let master = plamenu::build_router(state.clone())
        .oneshot(
            Request::get(format!("/media/hls/{mid}/master.m3u8"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(master.status(), StatusCode::OK);
    assert!(text(master).await.contains("RESOLUTION=120x160\n"));
    plamenu::live_ingest::refresh_preview(&state, mid)
        .await
        .unwrap();
    let wire = plamenu::note::note_for_status(&state, &live.status, &owner)
        .await
        .unwrap();
    let icon = &wire["icon"][0];
    assert_ne!(icon["url"], waiting["icon"][0]["url"]);
    assert_eq!(icon["mediaType"], "image/jpeg");
    assert_eq!(
        (icon["width"].as_i64(), icon["height"].as_i64()),
        (Some(640), Some(360))
    );
    let delivery:Value=sqlx::query_scalar("SELECT activity FROM delivery_jobs WHERE activity->>'type'='Update' AND activity->'object'->>'id'=$1 LIMIT 1")
        .bind(wire["id"].as_str().unwrap()).fetch_one(&pool).await.unwrap();
    assert_eq!(delivery["object"]["icon"], wire["icon"]);
    let url = icon["url"].as_str().unwrap();
    let poster_path = url.strip_prefix("https://plamenu.test").unwrap();
    let router = plamenu::build_router(state.clone());
    let fetch = |etag: Option<String>| {
        let mut request = Request::get(poster_path);
        if let Some(etag) = etag {
            request = request.header("If-None-Match", etag);
        }
        router.clone().oneshot(request.body(Body::empty()).unwrap())
    };
    let response = fetch(None).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let etag = response.headers()["etag"].to_str().unwrap().to_owned();
    assert!(
        response.headers()["cache-control"]
            .to_str()
            .unwrap()
            .contains("max-age=30")
    );
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        fetch(Some(etag.clone())).await.unwrap().status(),
        StatusCode::NOT_MODIFIED
    );
    let queue_before = plamenu_db::job::pending_count(&pool).await.unwrap();
    plamenu::live_ingest::refresh_preview(&state, mid)
        .await
        .unwrap();
    assert_eq!(
        plamenu_db::job::pending_count(&pool).await.unwrap(),
        queue_before
    );
    let refreshed = fetch(Some(etag.clone())).await.unwrap();
    assert_eq!(refreshed.status(), StatusCode::OK);
    assert_ne!(refreshed.headers()["etag"], etag);

    // A PeerTube cache refresh uses the canonical UUID filename, expires, and
    // is cancelled by the following durable broadcast transition.
    assert!(url.ends_with(&format!("/{}.jpg", wire["uuid"].as_str().unwrap())));
    sqlx::query("UPDATE media_attachments SET live_poster_announced_at=now()-interval '2 hours' WHERE id=$1")
        .bind(mid).execute(&pool).await.unwrap();
    plamenu::live_ingest::refresh_preview(&state, mid)
        .await
        .unwrap();
    let poster: i64 = sqlx::query_scalar(
        "SELECT id FROM delivery_jobs WHERE poster_status_id=$1 AND expires_at>now()",
    )
    .bind(live.status.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(plamenu_db::job::sendable(&pool, poster).await.unwrap());
    let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg)
        .unwrap()
        .to_rgb8();
    assert_eq!(image.dimensions(), (640, 360));
    let center = image.get_pixel(320, 180).0;
    assert!(center[0] > 220 && center[1] < 20 && center[2] < 20);
    assert!(
        image
            .get_pixel(0, 180)
            .0
            .into_iter()
            .all(|value| value < 20),
        "portrait video must be pillarboxed"
    );
    assert!(
        native_live::finish(&pool, &session, native_live::FinishReason::Stopped)
            .await
            .unwrap()
    );
    assert!(!plamenu_db::job::sendable(&pool, poster).await.unwrap());
    plamenu::native_live::federate_state(&state, live.status.id)
        .await
        .unwrap();
    assert!(!plamenu_db::job::still_queued(&pool, poster).await.unwrap());
    std::fs::remove_dir_all(&directory).unwrap();
    assert_eq!(fetch(None).await.unwrap().status(), StatusCode::OK);
    let media = plamenu_db::media::find_by_ids(&pool, &[mid])
        .await
        .unwrap()
        .pop()
        .unwrap();
    let attachment = plamenu::entities::media_json_hls("plamenu.test", &media, false, None);
    assert_eq!(attachment["live"]["state"], "ended");
    assert!(
        attachment["preview_url"]
            .as_str()
            .unwrap()
            .ends_with(".liveposter.jpg")
    );
    assert!(attachment["url"].is_null());
    assert_eq!(
        plamenu::note::note_for_status(&state, &live.status, &owner)
            .await
            .unwrap()["icon"][0],
        *icon
    );
    sqlx::query("UPDATE statuses SET deleted_at=now() WHERE id=$1")
        .bind(live.status.id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        fetch(Some(etag)).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn live_audio_rendition_requires_completed_segments_and_follows_the_session(pool: PgPool) {
    let owner = common::create_local_account(&pool, "streamer", "Streamer").await;
    let state = common::test_state_with(pool.clone(), common::StubFederation::with_actors([]));
    let channel = plamenu::video::create_channel(&state, &owner, "films", "Films")
        .await
        .unwrap();
    let live = create(&state, &owner, channel.id, &Input::default())
        .await
        .unwrap();
    let session = native_live::claim_owned(&pool, live.status.id, owner.id)
        .await
        .unwrap()
        .unwrap();
    let mid = session.media_id;
    let directory = state
        .config
        .media_dir
        .join("native-live")
        .join(mid.to_string())
        .join(&session.session_id);
    std::fs::create_dir_all(&directory).unwrap();
    write_portrait_segment(&state.config.ffmpeg_path, &directory, true);
    let app = plamenu::build_router(state);
    let get = |uri: String| {
        app.clone()
            .oneshot(Request::get(uri).body(Body::empty()).unwrap())
    };
    let base = format!("/media/hls/{mid}");
    let master = format!("{base}/master.m3u8");
    let child = format!("{base}/local/{}", session.session_id);
    let audio = format!("{child}/audio.m3u8");
    let name = "audio-segment000001.ts";
    let segment = format!("{child}/{name}");
    std::fs::write(
        directory.join("audio.m3u8"),
        format!("#EXTM3U\n#EXTINF:1,\n{name}\n"),
    )
    .unwrap();
    let pending = get(master.clone()).await.unwrap();
    assert_eq!(pending.status(), StatusCode::OK);
    assert!(!text(pending).await.contains("TYPE=AUDIO"));

    std::fs::write(directory.join(name), b"abc").unwrap();
    let body = text(get(master).await.unwrap()).await;
    assert!(body.contains(&format!(r#"URI="{audio}""#)));
    assert!(body.contains(r#"RESOLUTION=120x160,AUDIO="audio""#));
    assert!(
        text(get(audio.clone()).await.unwrap())
            .await
            .contains(&segment)
    );
    assert_eq!(text(get(segment.clone()).await.unwrap()).await, "abc");
    let hashes: Value =
        serde_json::from_str(&text(get(format!("{base}/sha256.json")).await.unwrap()).await)
            .unwrap();
    assert_eq!(
        hashes[name],
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );

    std::fs::write(directory.join("audio.m3u8"), "#EXTM3U\nsegment000001.ts\n").unwrap();
    assert_eq!(get(audio).await.unwrap().status(), StatusCode::NOT_FOUND);
    assert!(
        native_live::finish(&pool, &session, native_live::FinishReason::Stopped)
            .await
            .unwrap()
    );
    assert_eq!(get(segment).await.unwrap().status(), StatusCode::NOT_FOUND);
}

fn write_portrait_segment(ffmpeg: &str, directory: &std::path::Path, with_audio: bool) {
    let mut command = std::process::Command::new(ffmpeg);
    command.args([
        "-v",
        "error",
        "-f",
        "lavfi",
        "-i",
        "color=red:size=120x160:rate=10",
    ]);
    if with_audio {
        command.args(["-f", "lavfi", "-i", "sine", "-c:a", "aac"]);
    }
    let output = command
        .args([
            "-t",
            "1",
            "-c:v",
            "mpeg2video",
            "-threads",
            "1",
            "-f",
            "mpegts",
        ])
        .arg(directory.join("segment000001.ts"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    std::fs::write(
        directory.join("index.m3u8"),
        "#EXTM3U\n#EXTINF:1,\nsegment000001.ts\n",
    )
    .unwrap();
}
