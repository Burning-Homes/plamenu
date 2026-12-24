//! Check rendered search responses with real visibility, sessions and permissions.
use super::{
    PgPool, StatusCode, app_with_alice, common, compose, create_local_account, csrf_of, get, login,
    make_staff, post_form, role, seed_alice,
};

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn settings_destinations_follow_exact_role_in_results_and_suggestions(pool: PgPool) {
    let alice = seed_alice(&pool).await;
    common::open_previews(&pool).await;
    let app = common::test_app(pool.clone());
    let cookie = login(&app).await;
    let path = "/search?q=characters+per+post";
    let field = "/admin/settings?open=posting#setting-max-characters";
    let guest = get(&app, path, None).await;
    assert!(!guest.body.contains(field));
    assert!(!guest.body.contains("scope=settings"));
    let csrf = csrf_of(&get(&app, "/search", Some(&cookie)).await.body);
    for (role_id, allowed) in [
        (None, false),
        (Some(1), false),
        (Some(3), true),
        (None, false),
    ] {
        role::assign_to_account(&pool, alice.id, role_id)
            .await
            .unwrap();
        let page = get(&app, path, Some(&cookie)).await;
        assert_eq!(page.status, StatusCode::OK);
        assert_eq!(page.body.contains(field), allowed, "role {role_id:?}");
        let suggestions = post_form(
            &app,
            "/web/search/suggestions",
            &cookie,
            &[("q", "characters per post"), ("csrf", &csrf)],
        )
        .await;
        assert_eq!(suggestions.status, StatusCode::OK);
        assert_eq!(suggestions.body.contains(field), allowed);
        let landing = get(&app, "/admin/settings?open=posting", Some(&cookie)).await;
        assert_eq!(
            landing.body.contains("id=\"setting-max-characters\""),
            allowed
        );
        if allowed {
            assert_eq!(
                landing
                    .body
                    .matches("id=\"setting-max-characters\"")
                    .count(),
                1
            );
        }
    }
    for query in ["notification+volume", "zero+silences+the+cue"] {
        let resp = get(&app, &format!("/search?q={query}"), Some(&cookie)).await;
        assert!(
            resp.body.contains("#setting-notification-volume"),
            "{query}"
        );
    }
    let prefs = get(
        &app,
        "/settings/preferences#setting-notification-volume",
        Some(&cookie),
    )
    .await;
    assert_eq!(
        prefs
            .body
            .matches("id=\"setting-notification-volume\"")
            .count(),
        1
    );
    assert!(prefs.body.contains("data-show-when=\"notification_sound\""));
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn submit_classifies_sensitive_links_before_redirect(pool: PgPool) {
    let app = app_with_alice(pool).await;
    let cookie = login(&app).await;
    let csrf = csrf_of(&get(&app, "/search", Some(&cookie)).await.body);
    let bad = post_form(&app, "/search", &cookie, &[("q", "normal")]).await;
    assert!(!bad.status.is_success() && bad.location.is_none());
    let regular = post_form(
        &app,
        "/search",
        &cookie,
        &[("csrf", &csrf), ("q", "harbour in:library")],
    )
    .await;
    assert_eq!(regular.status, StatusCode::SEE_OTHER);
    let path = regular.location.unwrap();
    assert!(path.starts_with("/search?q=harbour&scope=posts"));
    assert!(!path.contains("csrf"));
    let page = get(&app, &path, Some(&cookie)).await;
    assert!(page.body.contains("value=\"harbour\""));
    assert!(page.body.contains("name=\"f.in\""));
    for url in [
        "https://apps.example/webxdc/invite/a-private-token",
        "https://music.example/music/share?token=private",
        "https://name:password@example.org/secret",
    ] {
        let page = post_form(&app, "/search", &cookie, &[("csrf", &csrf), ("q", url)]).await;
        assert_eq!(page.status, StatusCode::OK);
        assert!(page.location.is_none());
        assert!(page.cache_control.contains("no-store"));
        assert!(!page.body.contains("/search?q="));
        assert!(!page.body.contains("data-refreshable="));
        assert!(!page.body.contains("password@example.org"));
    }
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn ranked_preview_is_bounded_and_withdrawals_are_rechecked(pool: PgPool) {
    let alice = seed_alice(&pool).await;
    let bob = create_local_account(&pool, "harbour", "Harbour Radio").await;
    let app = common::test_app(pool.clone());
    let cookie = login(&app).await;
    compose(&app, &cookie, "At the #harbour").await;
    sqlx::query("UPDATE accounts SET indexable=true WHERE id=$1")
        .bind(bob.id)
        .execute(&pool)
        .await
        .unwrap();
    // Future publication IDs are excluded by the cursor's first-page ceiling.
    sqlx::query(
        "INSERT INTO statuses(id,account_id,content,title,object_type,visibility)
        SELECT n,$1,'A harbour recording '||n,CASE WHEN n=1 THEN 'Harbour' END,'Article','public'
        FROM generate_series(1,2030) n",
    )
    .bind(bob.id)
    .execute(&pool)
    .await
    .unwrap();
    let mixed = get(&app, "/search?q=harbour", Some(&cookie)).await;
    assert_eq!(mixed.status, StatusCode::OK);
    assert!(mixed.body.contains("data-search-hit=\"post-1\""));
    assert!(mixed.body.contains("/@harbour"));
    assert!(mixed.body.contains("/tags/harbour"));
    assert!((3..=12).contains(&mixed.body.matches("data-search-hit=").count()));
    let path = "/search?scope=posts&q=harbour";
    let first = get(&app, path, Some(&cookie)).await;
    assert_eq!(first.body.matches("data-search-hit=").count(), 20);
    let token = first
        .body
        .split("&amp;cursor=")
        .nth(1)
        .expect("next page")
        .split('"')
        .next()
        .unwrap();
    let next = format!("{path}&cursor={token}");
    let second = get(&app, &next, Some(&cookie)).await;
    assert_eq!(second.body.matches("data-search-hit=").count(), 20);
    for part in first.body.split("data-search-hit=\"").skip(1) {
        let id = part.split('"').next().unwrap();
        assert!(!second.body.contains(&format!("data-search-hit=\"{id}\"")));
    }
    sqlx::query("UPDATE accounts SET indexable=false WHERE id=$1")
        .bind(bob.id)
        .execute(&pool)
        .await
        .unwrap();
    let after = get(&app, &next, Some(&cookie)).await;
    assert!(!after.body.contains("data-search-hit=\"post-"));
    let own = get(&app, "/search?q=harbour+from%3Ame", Some(&cookie)).await;
    assert_eq!(own.body.matches("data-search-hit=").count(), 1);
    assert!(!own.body.contains("data-search-hit=\"post-1\""));
    sqlx::query("INSERT INTO bookmarks(id,status_id,account_id) VALUES(1,1,$1)")
        .bind(alice.id)
        .execute(&pool)
        .await
        .unwrap();
    let personal = get(&app, "/search?q=harbour+in%3Abookmarks", Some(&cookie)).await;
    assert!(personal.body.contains("data-search-hit=\"post-1\""));
    sqlx::query("UPDATE statuses SET visibility='private' WHERE id=1")
        .execute(&pool)
        .await
        .unwrap();
    let private = get(&app, "/search?q=harbour+in%3Abookmarks", Some(&cookie)).await;
    assert!(!private.body.contains("data-search-hit=\"post-1\""));
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn core_scopes_support_filter_only_and_helpful_errors(pool: PgPool) {
    let alice = seed_alice(&pool).await;
    make_staff(&pool, alice.id).await;
    let app = common::test_app(pool);
    let cookie = login(&app).await;
    for scope in [
        "people", "groups", "tags", "posts", "videos", "events", "audio", "settings",
    ] {
        let page = get(&app, &format!("/search?scope={scope}"), Some(&cookie)).await;
        assert_eq!(page.status, StatusCode::OK, "{scope}");
        assert!(page.body.contains("data-search-form"));
        assert!(!page.body.contains("class=\"settings__error\""));
    }
    for query in [
        "type:video+duration:1h..20m",
        "type:group+sort:length",
        "from:me+since:2026-02-30",
        "feed:unavailable",
    ] {
        let page = get(&app, &format!("/search?q={query}"), Some(&cookie)).await;
        assert!(page.body.contains("role=\"alert\""), "{query}");
        assert!(!page.body.contains("data-search-hit="));
    }
}

async fn expect_hits(app: &super::Router, cookie: &str, q: &str, expected: &[&str]) {
    let url = serde_urlencoded::to_string([("q", q)]).unwrap();
    let response = get(app, &format!("/search?{url}"), Some(cookie)).await;
    assert_eq!(response.status, StatusCode::OK, "{q}");
    assert!(
        !response.body.contains("Some results are unavailable"),
        "partial: {q}"
    );
    assert!(
        !response.body.contains("class=\"settings__error\""),
        "validation: {q}"
    );
    let ids = response
        .body
        .split("data-search-hit=\"")
        .skip(1)
        .map(|s| s.split('"').next().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(ids, expected, "{q}");
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn collection_membership_counts_and_reverse_lookup_follow_withdrawals(pool: PgPool) {
    let alice = seed_alice(&pool).await;
    let bob = create_local_account(&pool, "bob", "Bob").await;
    let app = common::test_app(pool.clone());
    let cookie = login(&app).await;
    sqlx::query("INSERT INTO collections(id,account_id,name,local,discoverable) VALUES(12,$1,'Cartographers',true,true)")
        .bind(bob.id).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO collection_items(id,collection_id,account_id,state) VALUES(13,12,$1,'accepted')")
        .bind(alice.id).execute(&pool).await.unwrap();
    let actor = format!("actor-{}", alice.id);
    expect_hits(
        &app,
        &cookie,
        "type:person collection:account:12",
        &[&actor],
    )
    .await;
    expect_hits(
        &app,
        &cookie,
        "type:collection contains:@alice size:1",
        &["account-collection-12"],
    )
    .await;
    let public = "/search?scope=people&rule=collection%3Aaccount%3A12";
    let selected = get(&app, public, Some(&cookie)).await;
    assert!(selected.body.contains("Cartographers · @bob"));
    sqlx::query("UPDATE collection_items SET state='revoked' WHERE id=13")
        .execute(&pool)
        .await
        .unwrap();
    expect_hits(&app, &cookie, "type:person collection:account:12", &[]).await;
    expect_hits(&app, &cookie, "type:collection contains:@alice", &[]).await;
    sqlx::query("INSERT INTO post_collections(id,owner_id,uri,title,local,published) VALUES (14,$1,'https://example.org/post-collections/14','Harbour sketches',true,true)")
        .bind(alice.id).execute(&pool).await.unwrap();
    sqlx::query("UPDATE accounts SET indexable=true WHERE id=$1")
        .bind(bob.id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO statuses(id,account_id,content,title,visibility) VALUES(15,$1,'harbour sketches','Harbour','public')")
        .bind(bob.id).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO post_collection_items(collection_id,position,uri,status_id) VALUES (14,1,'https://example.org/posts/15',15)")
        .execute(&pool).await.unwrap();
    expect_hits(&app, &cookie, "type:post collection:post:14", &["post-15"]).await;
    expect_hits(
        &app,
        &cookie,
        "type:collection contains:15",
        &["post-collection-14"],
    )
    .await;
    sqlx::query("INSERT INTO post_collection_withdrawals(collection_id,status_id) VALUES (14,15)")
        .execute(&pool)
        .await
        .unwrap();
    expect_hits(&app, &cookie, "type:post collection:post:14", &[]).await;
    expect_hits(&app, &cookie, "type:collection contains:15", &[]).await;
    expect_hits(
        &app,
        &cookie,
        "type:post-collection size:0",
        &["post-collection-14"],
    )
    .await;
    sqlx::query("UPDATE collections SET discoverable=false WHERE id=12")
        .execute(&pool)
        .await
        .unwrap();
    expect_hits(&app, &cookie, "type:collection Cartographers", &[]).await;
    let hidden = get(&app, public, Some(&cookie)).await;
    assert!(!hidden.body.contains("Cartographers"));
    assert!(hidden.body.contains("role=\"alert\""));
    assert!(!hidden.body.contains("data-search-hit="));
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn track_grants_and_public_playlists_apply_separate_access_checks(pool: PgPool) {
    let alice = seed_alice(&pool).await;
    let bob = create_local_account(&pool, "bob", "Bob").await;
    let app = common::test_app(pool.clone());
    let cookie = login(&app).await;
    sqlx::query("INSERT INTO music_artists(id,owner_id,name) VALUES(20,$1,'Bay ensemble')")
        .bind(bob.id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO music_assets(id,owner_id,title,artist_id,visibility,original_file,stream_file,original_bytes,
       stream_bytes,original_format,audio_hash,duration,release_year,genre)
       VALUES(21,$1,'Meridian',20,'private','music21.orig','music21.mp3',1,1,'mp3',repeat('a',64),300,1985,'ambient')")
       .bind(bob.id).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO music_collections(id,owner_id,name,kind,visibility,share_tracks) VALUES(22,$1,'Highlights','playlist','public',false)")
        .bind(bob.id).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO music_collection_entries(id,collection_id,asset_id,position) VALUES(23,22,21,1)").execute(&pool).await.unwrap();
    let search = "type:track artist:Bay genre:ambient year:1980..1989 duration:5m..20m";
    expect_hits(&app, &cookie, search, &[]).await;
    expect_hits(&app, &cookie, "type:collection contains:Meridian", &[]).await;
    expect_hits(
        &app,
        &cookie,
        "type:playlist Highlights",
        &["music-collection-22"],
    )
    .await;
    sqlx::query("INSERT INTO music_asset_grants(asset_id,account_id) VALUES(21,$1)")
        .bind(alice.id)
        .execute(&pool)
        .await
        .unwrap();
    expect_hits(&app, &cookie, search, &["track-21"]).await;
    let original = "type:audio download:original quality:lossy";
    expect_hits(&app, &cookie, original, &["track-21"]).await;
    expect_hits(&app, &cookie, "type:audio quality:lossless", &[]).await;
    sqlx::query("UPDATE music_assets SET original_format='m4a' WHERE id=21")
        .execute(&pool)
        .await
        .unwrap();
    // A container without a known codec is neither lossless nor lossy.
    expect_hits(&app, &cookie, original, &[]).await;
    expect_hits(&app, &cookie, "type:audio quality:lossless", &[]).await;
    sqlx::query("UPDATE music_assets SET original_format='flac' WHERE id=21")
        .execute(&pool)
        .await
        .unwrap();
    expect_hits(&app, &cookie, "type:track quality:lossless", &["track-21"]).await;
    expect_hits(
        &app,
        &cookie,
        "type:collection contains:Meridian",
        &["music-collection-22"],
    )
    .await;
    expect_hits(
        &app,
        &cookie,
        "type:audio collection:music:22 sort:shortest",
        &["track-21"],
    )
    .await;
    sqlx::query("DELETE FROM music_asset_grants WHERE asset_id=21")
        .execute(&pool)
        .await
        .unwrap();
    expect_hits(&app, &cookie, search, &[]).await;
    expect_hits(&app, &cookie, "type:collection contains:21", &[]).await;
    expect_hits(&app, &cookie, "type:audio download:original", &[]).await;
    expect_hits(&app, &cookie, "type:audio in:subscribed", &[]).await;
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn media_channel_is_independent_of_publisher_and_unknown_duration(pool: PgPool) {
    let alice = seed_alice(&pool).await;
    let channel = create_local_account(&pool, "lab", "Lab TV").await;
    let app = common::test_app(pool.clone());
    let cookie = login(&app).await;
    sqlx::query("UPDATE accounts SET actor_type='Group' WHERE id=$1")
        .bind(channel.id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO video_channels(account_id,owner_account_id) VALUES($1,$2)")
        .bind(channel.id)
        .bind(alice.id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO follows(id,account_id,target_account_id) VALUES(30,$1,$2)")
        .bind(alice.id)
        .bind(channel.id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO statuses(id,account_id,content,title,visibility,object_type) VALUES
        (31,$1,'Workshop','Drift','public','Video'),(32,$1,'Workshop','Current','public','Video')",
    )
    .bind(alice.id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO media_attachments(id,account_id,status_id,content_type,kind,processing,file_name,duration,width,height) VALUES
        (33,$1,31,'video/mp4','video','complete','33.mp4',1200,1920,1080),(34,$1,32,'video/mp4','video','complete','34.mp4',NULL,1920,1080)")
        .bind(alice.id).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO video_publications(status_id,channel_id,media_id) VALUES (31,$1,33),(32,$1,34)").bind(channel.id).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO video_captions(media_id,language,vtt_body) VALUES (33,'en','WEBVTT\n\n00:00.000 --> 00:01.000\nAn estuary.\n')").execute(&pool).await.unwrap();
    expect_hits(&app,&cookie,"type:video in:following channel:@lab from:me duration:5m..20m captions:en height:>=1080 sensitive:exclude",&["post-31"]).await;
    expect_hits(&app, &cookie, "type:video known:unknown", &["post-32"]).await;
    expect_hits(
        &app,
        &cookie,
        "type:video channel:@alice duration:<=20m",
        &[],
    )
    .await;
    expect_hits(
        &app,
        &cookie,
        "type:video field:transcript estuary",
        &["post-31"],
    )
    .await;
    verify_long_captions(&pool, &app, &cookie).await;
    expect_hits(&app, &cookie, "type:video duration:<20m", &[]).await;
    expect_hits(&app, &cookie, "type:video duration:>=20m", &["post-31"]).await;
    expect_hits(
        &app,
        &cookie,
        "type:post has:video sort:received",
        &["post-32", "post-31"],
    )
    .await;
}

// A valid large track can overflow one PostgreSQL tsvector. Exercise the
// real write, a late cue, a phrase across the passage boundary, and a
// different inline caption. Evidence must come from the matching track.
async fn verify_long_captions(pool: &PgPool, app: &super::Router, cookie: &str) {
    sqlx::query(
        "UPDATE media_attachments SET transcript='Unrelated spoken notes',caption_vtt='WEBVTT
        00:00.000 --> 00:01.000
        Inline dunes' WHERE id=33",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO video_captions(media_id,language,vtt_body)
        SELECT 33,'fr','WEBVTT' || chr(10) || chr(10) || '00:00.000 --> 00:01.000' || chr(10)
            || repeat('sea ',4086) || 'blue morning ' || string_agg('line'||n,' ')
            || ' distant tern' FROM generate_series(1,100000) n",
    )
    .execute(pool)
    .await
    .unwrap();
    for phrase in [
        "blue morning",
        "distant tern",
        "inline dunes",
        "spoken notes",
    ] {
        expect_hits(
            app,
            cookie,
            &format!("type:video field:transcript \"{phrase}\""),
            &["post-31"],
        )
        .await;
    }
    let result = get(
        app,
        "/search?scope=videos&rule=field%3Atranscript&q=tern",
        Some(cookie),
    )
    .await;
    assert!(result.body.contains("distant "));
    assert!(!result.body.contains("Unrelated spoken notes"));
    sqlx::query("DELETE FROM video_captions WHERE media_id=33 AND language='fr'")
        .execute(pool)
        .await
        .unwrap();
    expect_hits(app, cookie, "type:video field:transcript tern", &[]).await;
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn package_search_never_joins_a_session_or_exposes_another_library(pool: PgPool) {
    let alice = seed_alice(&pool).await;
    let bob = create_local_account(&pool, "bob", "Bob").await;
    let app = common::test_app(pool.clone());
    let cookie = login(&app).await;
    sqlx::query("INSERT INTO webxdc_packages(digest_multibase,storage_bytes,bundle_bytes) VALUES('digest',256,'a')").execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO webxdc_apps(id,owner_account_id,name,visibility,category) VALUES
        (40,NULL,'Chess clock','instance','Tools'),(41,$1,'Chess log','private','Tools'),(42,$2,'Chess secrets','private','Tools')")
        .bind(alice.id).bind(bob.id).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO webxdc_app_versions(id,app_id,digest_multibase,version,filename,manifest_name,current)
        SELECT id,id,'digest','2.0','clock.xdc',name,true FROM webxdc_apps").execute(&pool).await.unwrap();
    expect_hits(
        &app,
        &cookie,
        "type:app chess version:2.0 size:<=256 category:Tools",
        &["app-41", "app-40"],
    )
    .await;
    expect_hits(&app, &cookie, "type:app kind:instance", &["app-40"]).await;
    let results = get(&app, "/search?q=chess", Some(&cookie)).await;
    assert!(!results.body.contains("Chess secrets"));
    assert!(!results.body.contains("/play\""));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM webxdc_memberships")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn private_notes_only_match_an_explicit_private_post_and_do_not_persist(pool: PgPool) {
    let alice = seed_alice(&pool).await;
    let bob = create_local_account(&pool, "bob", "Bob").await;
    let app = common::test_app(pool.clone());
    let cookie = login(&app).await;
    let csrf = csrf_of(&get(&app, "/search", Some(&cookie)).await.body);
    sqlx::query("INSERT INTO account_notes(id,account_id,target_account_id,comment) VALUES(42,$1,$2,'privatecanary')")
        .bind(alice.id).bind(bob.id).execute(&pool).await.unwrap();
    expect_hits(&app, &cookie, "privatecanary", &[]).await;
    let fields = [
        ("csrf", csrf.as_str()),
        ("q", "type:person notes:privatecanary"),
        ("search_label", "Test"),
        ("save_action", "save"),
    ];
    let page = post_form(&app, "/search", &cookie, &fields).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.location.is_none());
    assert!(page.body.contains("/@bob"));
    for link in page.body.split("href=\"").skip(1) {
        assert!(!link.split('"').next().unwrap().contains("privatecanary"));
    }
    assert!(!page.body.contains("data-refreshable="));
    let denied = post_form(&app, "/web/search/saved", &cookie, &fields).await;
    assert!(denied.status.is_client_error());
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn saved_search_is_viewer_scoped_and_never_replays_a_lookup(pool: PgPool) {
    let alice = seed_alice(&pool).await;
    let bob = super::seed_user(&pool, "bob", "bob@example.com", super::PASSWORD).await;
    let app = common::test_app(pool.clone());
    let cookie = login(&app).await;
    let other = super::login_as(&app, "bob@example.com", super::PASSWORD).await;
    let csrf = csrf_of(&get(&app, "/search", Some(&cookie)).await.body);
    let csrf_b = csrf_of(&get(&app, "/search", Some(&other)).await.body);
    let url = "/web/search/saved";
    for input in [
        "https://example.org/invite/never-persist",
        "@bob@social.example",
        "https://example.org/posts/2",
        "type:person notes:privatecanary",
    ] {
        let r = post_form(
            &app,
            url,
            &cookie,
            &[
                ("csrf", &csrf),
                ("save_action", "save"),
                ("search_label", "Lookups"),
                ("q", input),
            ],
        )
        .await;
        assert!(r.status.is_client_error(), "{input}");
    }
    let saved = post_form(
        &app,
        url,
        &cookie,
        &[
            ("csrf", &csrf),
            ("save_action", "save"),
            ("search_label", "Canary private name"),
            ("q", "from:@bob within:week"),
        ],
    )
    .await;
    let path = saved.location.unwrap();
    let id = path.strip_prefix("/search?saved=").unwrap();
    let parameters: String =
        sqlx::query_scalar("SELECT parameters FROM saved_searches WHERE account_id=$1")
            .bind(alice.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(parameters.contains(&bob.id.to_string()));
    assert!(!parameters.contains("csrf"));
    assert_eq!(
        get(&app, &path, Some(&other)).await.status,
        StatusCode::NOT_FOUND
    );
    assert!(
        !get(&app, "/search", Some(&other))
            .await
            .body
            .contains("Canary private name")
    );
    let deleted = post_form(
        &app,
        url,
        &other,
        &[
            ("csrf", &csrf_b),
            ("save_action", "delete"),
            ("saved_id", id),
        ],
    )
    .await;
    assert_eq!(deleted.status, StatusCode::NOT_FOUND);
    let mine = get(&app, &path, Some(&cookie)).await;
    assert!(mine.body.contains("Canary private name"));
    let forged = get(&app, &format!("/search?removed={id}"), Some(&cookie)).await;
    assert!(!forged.body.contains("data-search-removed="));
    sqlx::query("UPDATE saved_searches SET query_version=100 WHERE account_id=$1")
        .bind(alice.id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        get(&app, &path, Some(&cookie)).await.status,
        StatusCode::NOT_FOUND
    );
    let deleted = post_form(
        &app,
        url,
        &cookie,
        &[("csrf", &csrf), ("save_action", "delete"), ("saved_id", id)],
    )
    .await;
    assert_eq!(deleted.status, StatusCode::SEE_OTHER);
    let landing = get(&app, &deleted.location.unwrap(), Some(&cookie)).await;
    assert!(
        landing
            .body
            .contains(&format!("data-search-removed=\"{id}\""))
    );
    assert_eq!(
        get(&app, &path, Some(&cookie)).await.status,
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn fallback_and_independent_load_controls(pool: PgPool) {
    use std::sync::Arc;
    seed_alice(&pool).await;
    let mut state = common::test_state_with(pool.clone(), Arc::default());
    let config = &mut Arc::make_mut(&mut state.config).web_search;
    config.suggestions = false;
    config.live_refresh = false;
    config.disabled_previews = vec!["settings".to_owned()];
    let app = super::build_router(state);
    let cookie = login(&app).await;
    let r = get(&app, "/search?q=notification+volume", Some(&cookie)).await;
    assert!(!r.body.contains("#setting-notification-volume"));
    assert!(!r.body.contains("data-refreshable="));
    assert!(r.body.contains("data-no-suggestions"));
    assert!(
        get(
            &app,
            "/search?scope=settings&q=notification+volume",
            Some(&cookie)
        )
        .await
        .body
        .contains("#setting-notification-volume")
    );
    let mut basic = common::test_state_with(pool, Arc::default());
    Arc::make_mut(&mut basic.config).web_search.enabled = false;
    let app = super::build_router(basic);
    let old = get(&app, "/search?q=alice", Some(&cookie)).await;
    assert!(old.body.contains("/@alice"));
    assert!(!old.body.contains("scope=settings"));
    let advanced = get(&app, "/search?saved=1", Some(&cookie)).await;
    assert!(!advanced.body.contains("data-search-hit="));
}

/// Walk the directory in the same order a reader would. A translation or form
/// refactor must not silently strand a search hit inside a closed disclosure.
#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn every_setting_has_a_unique_reachable_destination(pool: PgPool) {
    use std::collections::{BTreeMap, BTreeSet};
    let alice = seed_alice(&pool).await;
    make_staff(&pool, alice.id).await;
    let app = common::test_app_smtp(pool.clone());
    let cookie = login(&app).await;
    let mut targets = BTreeMap::<String, BTreeSet<String>>::new();
    let mut next = Some("/search?scope=settings&sort=section".to_owned());
    let mut visited = BTreeSet::new();
    let href = regex::Regex::new(r#"class="find-row" href="([^"]+)""#).unwrap();
    let more = regex::Regex::new(r#"href="(/search\?[^"]*cursor=[^"]+)""#).unwrap();
    while let Some(path) = next.take() {
        assert!(
            visited.len() < 32 && visited.insert(path.clone()),
            "pager loop {path}"
        );
        let page = get(&app, &path, Some(&cookie)).await;
        assert_eq!(page.status, StatusCode::OK);
        assert!(!page.body.contains("class=\"settings__error\""), "{path}");
        for cap in href.captures_iter(&page.body) {
            let (path, anchor) = cap[1].split_once('#').unwrap_or((&cap[1], ""));
            assert!(path.starts_with('/'));
            assert!(
                targets
                    .entry(path.replace("&amp;", "&"))
                    .or_default()
                    .insert(anchor.to_owned()),
                "repeated hit {}",
                &cap[1]
            );
        }
        next = more
            .captures(&page.body)
            .map(|c| c[1].replace("&amp;", "&"));
    }
    assert!(
        targets.values().map(BTreeSet::len).sum::<usize>() >= 265,
        "incomplete directory"
    );
    assert!(targets["/settings/security"].contains("setting-sign-in-alert"));
    assert!(targets["/settings/push"].contains("setting-event-invite"));
    assert!(targets["/settings/notification-delivery"].contains("setting-mention"));
    assert!(targets["/admin/settings?open=posting"].contains("setting-max-characters"));
    assert!(targets["/?open=home-settings"].contains("setting-columns-live"));
    let id_attr = regex::Regex::new(r#"id="(setting-[^"]+)""#).unwrap();
    let mut rendered = BTreeSet::new();
    for (path, ids) in &targets {
        let landing = get(&app, path, Some(&cookie)).await;
        assert_eq!(landing.status, StatusCode::OK, "{path}");
        for id in ids.iter().filter(|id| !id.is_empty()) {
            assert_eq!(
                landing.body.matches(&format!("id=\"{id}\"")).count(),
                1,
                "{path}#{id}"
            );
        }
        let base = path.split('?').next().unwrap();
        for cap in id_attr.captures_iter(&landing.body) {
            rendered.insert((base.to_string(), cap[1].to_owned()));
        }
    }
    // A new anchored control needs a destination or an explicit exclusion.
    let missing: Vec<_> = rendered
        .into_iter()
        .filter(|(base, id)| {
            !targets.iter().any(|(path, ids)| {
                path.split('?').next() == Some(base.as_str()) && ids.contains(id)
            })
        })
        .collect();
    assert!(missing.is_empty(), "unclassified control(s) {missing:?}");
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn revoked_role_cannot_replay_a_saved_administration_search(pool: PgPool) {
    let alice = seed_alice(&pool).await;
    make_staff(&pool, alice.id).await;
    let app = common::test_app(pool.clone());
    let cookie = login(&app).await;
    let csrf = csrf_of(&get(&app, "/search", Some(&cookie)).await.body);
    let saved = post_form(
        &app,
        "/web/search/saved",
        &cookie,
        &[
            ("csrf", &csrf),
            ("save_action", "save"),
            ("search_label", "Limits"),
            ("q", "type:setting kind:admin area:admin-settings-posting"),
        ],
    )
    .await;
    let path = saved.location.unwrap();
    let ok = get(&app, &path, Some(&cookie)).await;
    assert!(ok.body.contains("#setting-max-characters"));
    assert!(!ok.body.contains("#setting-notification-volume"));
    role::assign_to_account(&pool, alice.id, None)
        .await
        .unwrap();
    let lost = get(&app, &path, Some(&cookie)).await;
    assert!(!lost.body.contains("data-search-hit="));
    assert!(!lost.body.contains("admin-settings-posting"));
    assert!(!lost.body.contains("option value=\"admin\""));
    assert!(lost.body.contains("class=\"settings__error\""));
    let mail = get(
        &app,
        "/search?scope=settings&q=sign+in+alert",
        Some(&cookie),
    )
    .await;
    assert!(!mail.body.contains("#setting-sign-in-alert"));
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn newer_partial_hits_never_displace_phrase_or_cross_field_matches(pool: PgPool) {
    let alice = seed_alice(&pool).await;
    let app = common::test_app(pool.clone());
    let cookie = login(&app).await;
    sqlx::query(
        "INSERT INTO statuses(id,account_id,content,title,visibility)
        SELECT n,$1,'nothing here','Bench notes '||n,'public' FROM generate_series(100,2210) n",
    )
    .bind(alice.id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO statuses(id,account_id,content,title,visibility)
        VALUES (1,$1,'Bench benchsearch corpus note',NULL,'public'),
        (2,$1,'Bench notes','Benchsearch corpus','public'),
        (3,$1,'Benchsearch corpus','Bench notes','public')",
    )
    .bind(alice.id)
    .execute(&pool)
    .await
    .unwrap();
    expect_hits(
        &app,
        &cookie,
        r#"type:post "bench benchsearch corpus note""#,
        &["post-1"],
    )
    .await;
    expect_hits(
        &app,
        &cookie,
        "type:post bench benchsearch corpus",
        &["post-1", "post-3", "post-2"],
    )
    .await;
    expect_hits(
        &app,
        &cookie,
        "type:post bench benchsearch -notes",
        &["post-1"],
    )
    .await;
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn ranking_window_skips_ineligible_bursts_before_choosing_matches(pool: PgPool) {
    let alice = seed_alice(&pool).await;
    let author = create_local_account(&pool, "noisy", "Noisy").await;
    let app = common::test_app(pool.clone());
    let cookie = login(&app).await;
    sqlx::query(
        "INSERT INTO statuses(id,account_id,content,visibility)
        SELECT n, CASE WHEN n=1 THEN $1::bigint ELSE $2::bigint END, 'Summer snow '||n,'public'
        FROM generate_series(1,2050) n",
    )
    .bind(alice.id)
    .bind(author.id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE accounts SET indexable=false WHERE id=$1")
        .bind(author.id)
        .execute(&pool)
        .await
        .unwrap();
    expect_hits(&app, &cookie, "type:post summer", &["post-1"]).await;
    sqlx::query("UPDATE accounts SET indexable=true WHERE id=$1")
        .bind(author.id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO blocks(id,account_id,target_account_id) VALUES(1,$1,$2)")
        .bind(author.id)
        .bind(alice.id)
        .execute(&pool)
        .await
        .unwrap();
    expect_hits(&app, &cookie, "type:post summer", &["post-1"]).await;
    expect_hits(
        &app,
        &cookie,
        "type:post summer snow -has:media",
        &["post-1"],
    )
    .await;
    sqlx::query("DELETE FROM blocks WHERE id=1")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE statuses SET visibility='unlisted' WHERE account_id=$1")
        .bind(author.id)
        .execute(&pool)
        .await
        .unwrap();
    expect_hits(&app, &cookie, "type:post summer", &["post-1"]).await;
    sqlx::query("INSERT INTO bookmarks(id,status_id,account_id) VALUES(1,25,$1)")
        .bind(alice.id)
        .execute(&pool)
        .await
        .unwrap();
    expect_hits(&app, &cookie, "type:post summer", &["post-25", "post-1"]).await;
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn calendar_days_use_both_sides_of_the_viewers_clock_change(pool: PgPool) {
    let alice = seed_alice(&pool).await;
    sqlx::query("UPDATE users SET time_zone='Europe/Berlin' WHERE account_id=$1")
        .bind(alice.id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO statuses(id,account_id,content,visibility,created_at)
        VALUES (1,$1,'Spring','private','2026-03-28 22:59:59+00'),
        (2,$1,'Spring','private','2026-03-28 23:00:00+00'),
        (3,$1,'Spring','private','2026-03-29 21:59:59.999999+00'),
        (4,$1,'Spring','private','2026-03-29 22:00:00+00'),
        (5,$1,'Autumn','private','2026-10-24 21:59:59+00'),
        (6,$1,'Autumn','private','2026-10-24 22:00:00+00'),
        (7,$1,'Autumn','private','2026-10-25 22:59:59.999999+00'),
        (8,$1,'Autumn','private','2026-10-25 23:00:00+00'),
        (9,$1,'Recent','private',now()-interval '1 hour'),
        (10,$1,'Older','private',now()-interval '2 days')",
    )
    .bind(alice.id)
    .execute(&pool)
    .await
    .unwrap();
    let app = common::test_app(pool);
    let cookie = login(&app).await;
    for (day, expected) in [
        ("2026-03-29", ["post-3", "post-2"]),
        ("2026-10-25", ["post-7", "post-6"]),
    ] {
        expect_hits(&app, &cookie, &format!("type:post during:{day}"), &expected).await;
        expect_hits(
            &app,
            &cookie,
            &format!("type:post since:{day} until:{day}"),
            &expected,
        )
        .await;
    }
    expect_hits(&app, &cookie, "spring before:2026-03-29", &["post-1"]).await;
    expect_hits(&app, &cookie, "autumn after:2026-10-25", &["post-8"]).await;
    expect_hits(
        &app,
        &cookie,
        "type:post (recent OR older) within:day",
        &["post-9"],
    )
    .await;
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn first_lookup_keeps_both_new_actors_and_obeys_blocks(pool: PgPool) {
    let alice = seed_alice(&pool).await;
    let (person, group) = super::shared_lemmy_handle();
    let stub = common::StubFederation::with_users(&[&person, &group]);
    let app = common::test_app_with(pool.clone(), stub);
    let cookie = login(&app).await;
    // No IDs exist until this lookup. They will be newer than the paging
    // ceiling established just before the resolver ran.
    let both = "/search?q=collision%40lemmy.test";
    let first = get(&app, both, Some(&cookie)).await;
    let person_link = r#"href="/@collision@lemmy.test""#;
    let group_link = r#"href="/!collision@lemmy.test""#;
    assert_eq!(first.status, StatusCode::OK);
    assert_eq!(first.body.matches("data-search-hit=").count(), 2);
    assert!(first.body.find(person_link).unwrap() < first.body.find(group_link).unwrap());
    let group_only = get(&app, "/search?q=%21collision%40lemmy.test", Some(&cookie)).await;
    assert!(group_only.body.contains(group_link));
    assert!(!group_only.body.contains(person_link));
    let person_only = get(&app, "/search?q=%40collision%40lemmy.test", Some(&cookie)).await;
    assert!(person_only.body.contains(person_link));
    assert!(!person_only.body.contains(group_link));
    sqlx::query(
        "INSERT INTO follows(id,account_id,target_account_id)
        SELECT 12,$1,id FROM accounts WHERE uri=$2",
    )
    .bind(alice.id)
    .bind(&group.actor.id)
    .execute(&pool)
    .await
    .unwrap();
    let followed = get(&app, both, Some(&cookie)).await;
    assert!(followed.body.find(person_link).unwrap() < followed.body.find(group_link).unwrap());
    sqlx::query(
        "INSERT INTO blocks(id,account_id,target_account_id)
        SELECT 11,$1,id FROM accounts WHERE uri=$2",
    )
    .bind(alice.id)
    .bind(&person.actor.id)
    .execute(&pool)
    .await
    .unwrap();
    let hidden = get(&app, both, Some(&cookie)).await;
    assert!(hidden.body.contains(group_link));
    assert!(!hidden.body.contains("Collision Person"));
    let direct = get(
        &app,
        "/search?q=https%3A%2F%2Flemmy.test%2Fu%2Fcollision",
        Some(&cookie),
    )
    .await;
    assert!(!direct.body.contains("Collision Person"));
    assert!(direct.body.contains("Find posts sharing this link"));
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn common_post_search_retries_short_windows_and_keeps_old_exact_titles(pool: PgPool) {
    let viewer = seed_alice(&pool).await;
    let author = create_local_account(&pool, "observer", "Observer").await;
    let app = common::test_app(pool.clone());
    let cookie = login(&app).await;
    // Both words occur in over ten percent of the full-text index. One
    // has ample recent matches. The other has just one recent match and
    // older private rows, plus one old post the viewer can still read.
    sqlx::query("UPDATE accounts SET indexable=true WHERE id=$1")
        .bind(author.id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO statuses (id,account_id,content,title,visibility)
         SELECT n, CASE WHEN n=2 THEN $1::bigint ELSE $2::bigint END,
            CASE WHEN n=80000 OR n BETWEEN 2 AND 12000 THEN 'Eclipse' ELSE 'Skylight' END,
            CASE WHEN n=1 THEN 'Skylight' END,
            CASE WHEN n BETWEEN 2 AND 12000 THEN 'unlisted' ELSE 'public' END
         FROM generate_series(1,80000) n",
    )
    .bind(viewer.id)
    .bind(author.id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("ANALYZE statuses")
        .execute(&pool)
        .await
        .unwrap();
    let page = get(&app, "/search?q=skylight&scope=posts", Some(&cookie)).await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(page.body.matches("data-search-hit=").count(), 20);
    assert!(
        page.body
            .split_once("data-search-hit=\"")
            .unwrap()
            .1
            .starts_with("post-1\"")
    );
    expect_hits(
        &app,
        &cookie,
        "type:post eclipse",
        &["post-2", "post-80000"],
    )
    .await;
    expect_hits(
        &app,
        &cookie,
        "type:post -from:@observer -has:media",
        &["post-2"],
    )
    .await;
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn removed_feed_cannot_rebind_to_another_feed_with_the_old_id_as_its_name(pool: PgPool) {
    let alice = seed_alice(&pool).await;
    let feed = plamenu_db::list::create(&pool, alice.id, "News", "list", false)
        .await
        .unwrap();
    let app = common::test_app(pool.clone());
    let cookie = login(&app).await;
    let csrf = csrf_of(&get(&app, "/search", Some(&cookie)).await.body);
    let saved = post_form(
        &app,
        "/web/search/saved",
        &cookie,
        &[
            ("csrf", &csrf),
            ("save_action", "save"),
            ("search_label", "Read news"),
            ("q", "type:post feed:News"),
        ],
    )
    .await;
    let link = saved.location.unwrap();
    let before = get(&app, &link, Some(&cookie)).await;
    assert!(!before.body.contains("settings__error"));
    sqlx::query("DELETE FROM lists WHERE id=$1")
        .bind(feed.id)
        .execute(&pool)
        .await
        .unwrap();
    plamenu_db::list::create(&pool, alice.id, &feed.id.to_string(), "list", false)
        .await
        .unwrap();
    let after = get(&app, &link, Some(&cookie)).await;
    assert!(after.body.contains("class=\"settings__error\""));
    assert!(!after.body.contains("data-search-hit="));
    assert!(!after.body.contains("data-refreshable="));
}
