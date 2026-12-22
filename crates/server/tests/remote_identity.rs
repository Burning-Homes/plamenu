//! Remote actor URI/handle binding and rename security.

mod common;

use common::{RemoteUser, StubFederation, test_config, test_state_with};
use plamenu::remote::{refresh_remote_actor, store_remote_actor_from_resolution};
use plamenu_db::{PgPool, account};
use plamenu_federation::{ResolvedAcct, WebfingerCandidate};

fn resolution(acct: &str, actors: &[(&str, Option<&str>)]) -> ResolvedAcct {
    let acct = acct.parse().unwrap();
    let candidates: Vec<_> = actors
        .iter()
        .map(|(uri, kind)| WebfingerCandidate {
            actor_uri: (*uri).to_owned(),
            advertised_type: kind.map(str::to_owned),
        })
        .collect();
    ResolvedAcct {
        acct,
        actor_uri: candidates[0].actor_uri.clone(),
        candidates,
        subscribe_template: None,
        hls_stream_url: None,
    }
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn handle_change_requires_loopback_and_preserves_profile_refresh(pool: PgPool) {
    let mut alice = RemoteUser::new("old.example", "alice");
    alice.actor.webfinger = Some("alice@old.example".into());
    let federation = StubFederation::with_users(&[&alice]);
    let state = test_state_with(pool.clone(), federation.clone());

    let original = refresh_remote_actor(&state, &alice.actor).await.unwrap();
    assert_eq!(original.username, "alice");
    assert_eq!(original.domain.as_deref(), Some("old.example"));
    assert!(
        !account::webfinger_is_stale(&pool, original.id)
            .await
            .unwrap()
    );

    let mut claim = alice.actor.clone();
    claim.webfinger = Some("alice@new.example".into());
    claim.preferred_username = "alice".into();
    claim.name = Some("profile updated while WebFinger is offline".into());

    // Offline/unavailable WebFinger: non-identity profile data refreshes, but
    // the last verified handle and its timestamp do not move.
    let offline = refresh_remote_actor(&state, &claim).await.unwrap();
    assert_eq!(offline.id, original.id);
    assert_eq!(offline.domain.as_deref(), Some("old.example"));
    assert_eq!(
        offline.display_name,
        "profile updated while WebFinger is offline"
    );

    // A live WebFinger document naming somebody else's actor is a takeover,
    // not a rename.
    federation.webfinger.lock().unwrap().insert(
        "alice@new.example".into(),
        vec![WebfingerCandidate {
            actor_uri: "https://new.example/users/mallory".into(),
            advertised_type: Some("Person".into()),
        }],
    );
    let takeover = refresh_remote_actor(&state, &claim).await.unwrap();
    assert_eq!(takeover.domain.as_deref(), Some("old.example"));

    // Once the claimed acct loops back to the exact stable actor URI the
    // rename is accepted without changing row identity or relationships.
    federation.webfinger.lock().unwrap().insert(
        "alice@new.example".into(),
        vec![WebfingerCandidate {
            actor_uri: claim.id.clone(),
            advertised_type: Some("Person".into()),
        }],
    );
    let renamed = refresh_remote_actor(&state, &claim).await.unwrap();
    assert_eq!(renamed.id, original.id);
    assert_eq!(renamed.username, "alice");
    assert_eq!(renamed.domain.as_deref(), Some("new.example"));
    assert!(
        !account::webfinger_is_stale(&pool, renamed.id)
            .await
            .unwrap()
    );
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn reused_and_shared_handle_never_merges_actor_uris(pool: PgPool) {
    let first = RemoteUser::new("shared.example", "sam");
    let mut second = RemoteUser::new("shared.example", "other");
    second.actor.id = "https://shared.example/groups/sam".into();
    second.actor.kind = "Group".into();
    second.actor.preferred_username = "sam".into();
    second.actor.webfinger = Some("sam@shared.example".into());
    second.actor.public_key.owner = second.actor.id.clone();
    second.actor.public_key.id = format!("{}#main-key", second.actor.id);

    let federation = StubFederation::default();
    let federation = std::sync::Arc::new(federation);
    let state = test_state_with(pool.clone(), federation);
    let resolved = resolution(
        "sam@shared.example",
        &[
            (&first.actor.id, Some("Person")),
            (&second.actor.id, Some("Group")),
        ],
    );
    let a = store_remote_actor_from_resolution(&state, &first.actor, &resolved)
        .await
        .unwrap();
    let b = store_remote_actor_from_resolution(&state, &second.actor, &resolved)
        .await
        .unwrap();

    assert_ne!(a.id, b.id);
    assert_eq!(a.username, b.username);
    assert_eq!(a.domain, b.domain);
    assert_eq!(
        account::find_by_uri(&pool, &first.actor.id)
            .await
            .unwrap()
            .unwrap()
            .id,
        a.id
    );
    assert_eq!(
        account::find_by_uri(&pool, &second.actor.id)
            .await
            .unwrap()
            .unwrap()
            .id,
        b.id
    );
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn external_fep_521a_method_is_guarded_and_exactly_controller_bound(pool: PgPool) {
    let pair = plamenu_ap::keys::generate_ed25519_keypair();
    let mut alice = RemoteUser::new("remote.example", "alice");
    let method = "https://keys.remote.example/alice/ed25519";
    alice.actor.assertion_method = vec![serde_json::Value::String(method.into())];
    let federation = StubFederation::with_actors([alice.actor.clone()]);
    federation.objects.lock().unwrap().insert(
        method.into(),
        serde_json::json!({
            "id": method,
            "type": "Multikey",
            "controller": alice.actor.id,
            "publicKeyMultibase": pair.public_multibase,
            "expires": "2030-01-01T00:00:00Z",
        }),
    );
    let state = test_state_with(pool.clone(), federation.clone());
    let stored = refresh_remote_actor(&state, &alice.actor).await.unwrap();
    let key = plamenu_db::actor_key::usable_by_uri(&pool, method)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(key.account_id, Some(stored.id));
    assert_eq!(key.controller_uri, alice.actor.id);
    assert_eq!(key.algorithm, "ed25519");
    assert_eq!(key.source, "multikey-external");
    assert!(federation.fetches().contains(&method.to_owned()));

    let mut mallory = RemoteUser::new("evil.example", "mallory");
    let bad_method = "https://keys.evil.example/mallory/key";
    mallory.actor.assertion_method = vec![serde_json::Value::String(bad_method.into())];
    federation.objects.lock().unwrap().insert(
        bad_method.into(),
        serde_json::json!({
            "id": bad_method,
            "type": "Multikey",
            "controller": alice.actor.id,
            "publicKeyMultibase": pair.public_multibase,
        }),
    );
    assert!(refresh_remote_actor(&state, &mallory.actor).await.is_err());
    assert!(
        account::find_by_uri(&pool, &mallory.actor.id)
            .await
            .unwrap()
            .is_none(),
        "key validation completes before actor state is mutated"
    );

    let mut unsafe_actor = RemoteUser::new("unsafe.example", "unsafe");
    unsafe_actor.actor.assertion_method = vec![serde_json::Value::String(
        "http://127.0.0.1/private-key".into(),
    )];
    let mut strict_config = test_config();
    strict_config.allow_private_fetch = false;
    let strict_state = plamenu::AppState::new(
        pool.clone(),
        strict_config,
        federation.clone(),
        std::sync::Arc::new(plamenu::storage::MemoryStore::default()),
    )
    .unwrap();
    assert!(
        refresh_remote_actor(&strict_state, &unsafe_actor.actor)
            .await
            .is_err()
    );
    // The production fetcher performs DNS/IP/redirect SSRF enforcement; the
    // in-memory stub deliberately records the attempted URL and answers 404.
    // Either way, no actor/key mutation is permitted on fetch failure.
    assert!(
        account::find_by_uri(&pool, &unsafe_actor.actor.id)
            .await
            .unwrap()
            .is_none()
    );
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn external_classic_key_document_is_guarded_and_owner_bound(pool: PgPool) {
    let pair = plamenu_ap::keys::generate_keypair().unwrap();
    let actor_id = "https://remote.example/users/classic";
    let method = "https://keys.remote.example/classic/main-key";
    let actor: plamenu_ap::actor::RemoteActor = serde_json::from_value(serde_json::json!({
        "id": actor_id,
        "type": "Person",
        "preferredUsername": "classic",
        "inbox": format!("{actor_id}/inbox"),
        "publicKey": method,
    }))
    .unwrap();
    let federation = StubFederation::default();
    federation.objects.lock().unwrap().insert(
        method.into(),
        serde_json::json!({
            "id": method,
            "owner": actor_id,
            "publicKeyPem": pair.public_pem,
        }),
    );
    let state = test_state_with(pool.clone(), std::sync::Arc::new(federation));
    let resolved = resolution("classic@remote.example", &[(actor_id, Some("Person"))]);
    let stored = store_remote_actor_from_resolution(&state, &actor, &resolved)
        .await
        .unwrap();
    let key = plamenu_db::actor_key::usable_by_uri(&pool, method)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(key.account_id, Some(stored.id));
    assert_eq!(key.controller_uri, actor_id);
    assert_eq!(key.algorithm, "rsa");
    assert_eq!(key.source, "classic-external");
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn locally_suspended_actor_refresh_fetches_no_claimed_identity_or_key(pool: PgPool) {
    let mut alice = RemoteUser::new("remote.example", "alice");
    let federation = StubFederation::with_actors([alice.actor.clone()]);
    let state = test_state_with(pool.clone(), federation.clone());
    let stored = refresh_remote_actor(&state, &alice.actor).await.unwrap();
    plamenu_db::account::suspend(&pool, stored.id, "local")
        .await
        .unwrap();
    federation.fetches.lock().unwrap().clear();

    alice.actor.webfinger = Some("acct:stolen@evil.example".into());
    alice.actor.assertion_method = vec![serde_json::Value::String(
        "https://keys.evil.example/attacker".into(),
    )];
    let frozen = refresh_remote_actor(&state, &alice.actor).await.unwrap();
    assert_eq!(frozen.id, stored.id);
    assert_eq!(frozen.username, stored.username);
    assert!(federation.fetches().is_empty());
}

fn replacement() -> RemoteUser {
    let mut actor = RemoteUser::new("social.example", "second");
    actor.actor.preferred_username = "sam".into();
    actor.actor.webfinger = Some("sam@social.example".into());
    actor.acct = "sam@social.example".into();
    actor
}

fn advertise(stub: &StubFederation, name: &str, actors: &[&RemoteUser]) {
    stub.webfinger.lock().unwrap().insert(
        format!("{name}@social.example"),
        actors
            .iter()
            .map(|user| WebfingerCandidate {
                actor_uri: user.actor.id.clone(),
                advertised_type: Some("Person".to_string()),
            })
            .collect(),
    );
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn confirmed_reassignment_preserves_identity_and_recovers(pool: PgPool) {
    use plamenu::{
        compose::{PostFormat, compose},
        entities::account_json,
        remote::resolve_remote_account,
    };
    use plamenu_db::{follow, status};
    let original = RemoteUser::new("social.example", "sam");
    let next = replacement();
    let stub = StubFederation::with_users(&[&original]);
    let state = test_state_with(pool.clone(), stub.clone());
    let reader = common::create_local_account(&pool, "reader", "Reader").await;
    let first = refresh_remote_actor(&state, &original.actor).await.unwrap();
    assert_eq!(first.handle_state, "verified");
    follow::create(&pool, reader.id, first.id, None)
        .await
        .unwrap();
    let post = status::create_local(
        &pool,
        status::NewLocalStatus::new(reader.id, "old mention", "public", None),
    )
    .await
    .unwrap();
    plamenu_db::mention::attach(&pool, post.id, first.id, false)
        .await
        .unwrap();
    let acct = original.acct.parse().unwrap();
    stub.actors
        .lock()
        .unwrap()
        .insert(next.actor.id.clone(), next.actor.clone());
    advertise(&stub, "sam", &[&next]);
    sqlx::query("UPDATE accounts SET last_webfingered_at=NULL WHERE id=$1")
        .bind(first.id)
        .execute(&pool)
        .await
        .unwrap();

    // The first send detected a new owner. It must never reach either inbox.
    let text = "private message @sam@social.example";
    assert!(matches!(
        compose(&state, text, PostFormat::Plain).await,
        Err(plamenu::error::ApiError::Unprocessable(_))
    ));
    let second = resolve_remote_account(&state, &acct, account::ActorClass::PersonLike)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(second.uri.as_deref(), Some(next.actor.id.as_str()));
    assert_ne!(first.id, second.id);
    assert!(follow::exists(&pool, reader.id, first.id).await.unwrap());
    assert!(!follow::exists(&pool, reader.id, second.id).await.unwrap());
    let old = account::find_by_id(&pool, first.id).await.unwrap().unwrap();
    assert!(old.invalid_handle());
    assert_eq!(old.public_key, first.public_key);
    let former = account_json(&pool, "plamenu.test", &old, None)
        .await
        .unwrap();
    let synthetic = format!("{}@handle.invalid", first.id);
    assert_eq!(former["invalid_handle"], true);
    assert_eq!(former["acct"], synthetic);
    assert_eq!(former["username"], first.id.to_string());
    assert_eq!(former["uri"], original.actor.id);
    assert_eq!(
        resolve_remote_account(
            &state,
            &synthetic.parse().unwrap(),
            account::ActorClass::PersonLike
        )
        .await
        .unwrap()
        .unwrap()
        .id,
        first.id
    );
    let old_post = plamenu::entities::render_status(&pool, "plamenu.test", &post, Some(reader.id))
        .await
        .unwrap();
    assert_eq!(old_post["mentions"][0]["acct"], synthetic);
    assert_eq!(old_post["mentions"][0]["id"], first.id.to_string());
    let send = compose(&state, text, PostFormat::Plain).await.unwrap();
    assert_eq!(send.mentions[0].id, second.id);

    // Receiving another Update without proof must not revive the old handle.
    let stale = refresh_remote_actor(&state, &original.actor).await.unwrap();
    assert!(stale.invalid_handle());
    let mut restored = original.actor.clone();
    restored.preferred_username = "renamed".into();
    restored.webfinger = Some("renamed@social.example".into());
    advertise(&stub, "renamed", &[&original]);
    let recovered = refresh_remote_actor(&state, &restored).await.unwrap();
    assert_eq!(recovered.id, first.id);
    assert_eq!(recovered.username, "renamed");
    assert_eq!(recovered.handle_state, "verified");
    assert!(
        account_json(&pool, "plamenu.test", &recovered, None)
            .await
            .unwrap()
            .get("invalid_handle")
            .is_none()
    );
    assert!(
        resolve_remote_account(
            &state,
            &synthetic.parse().unwrap(),
            account::ActorClass::PersonLike
        )
        .await
        .unwrap()
        .is_none()
    );
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn conflicting_unreachable_actor_is_disputed_then_restored(pool: PgPool) {
    use plamenu::{
        compose::{PostFormat, compose},
        remote::resolve_remote_account,
    };
    let original = RemoteUser::new("social.example", "sam");
    let next = replacement();
    let stub = StubFederation::with_users(&[&original]);
    let state = test_state_with(pool.clone(), stub.clone());
    let first = refresh_remote_actor(&state, &original.actor).await.unwrap();
    stub.actors.lock().unwrap().remove(&original.actor.id);
    stub.actors
        .lock()
        .unwrap()
        .insert(next.actor.id.clone(), next.actor.clone());
    advertise(&stub, "sam", &[&next]);
    let second = refresh_remote_actor(&state, &next.actor).await.unwrap();
    let acct = original.acct.parse().unwrap();
    assert!(
        account::find_by_id(&pool, first.id)
            .await
            .unwrap()
            .unwrap()
            .disputed_handle()
    );
    assert!(
        resolve_remote_account(&state, &acct, account::ActorClass::PersonLike)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        compose(&state, "@sam@social.example hello", PostFormat::Plain)
            .await
            .is_err()
    );
    stub.actors
        .lock()
        .unwrap()
        .insert(original.actor.id.clone(), original.actor.clone());
    advertise(&stub, "sam", &[&next, &original]);
    let both = plamenu::remote::resolve_remote_accounts(&state, &acct, account::ActorClass::Any)
        .await
        .unwrap();
    assert_eq!(both.len(), 2);
    assert!(both.iter().all(|a| a.handle_state == "verified"));
    assert!(
        resolve_remote_account(&state, &acct, account::ActorClass::PersonLike)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        compose(&state, "@sam@social.example hello", PostFormat::Plain)
            .await
            .is_err()
    );
    assert!(
        !account::invalidate_claim(&pool, first.id, second.id)
            .await
            .unwrap()
    );
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn recheck_finds_missed_rename_without_changing_keys(pool: PgPool) {
    let original = RemoteUser::new("social.example", "sam");
    let next = replacement();
    let stub = StubFederation::with_users(&[&original]);
    let state = test_state_with(pool.clone(), stub.clone());
    let first = refresh_remote_actor(&state, &original.actor).await.unwrap();
    let mut renamed = original.actor.clone();
    renamed.preferred_username = "newname".into();
    renamed.webfinger = Some("newname@social.example".into());
    renamed.public_key.public_key_pem = next.actor.public_key.public_key_pem.clone();
    stub.actors
        .lock()
        .unwrap()
        .insert(original.actor.id.clone(), renamed);
    advertise(&stub, "newname", &[&original]);
    advertise(&stub, "sam", &[&next]);
    let second = refresh_remote_actor(&state, &next.actor).await.unwrap();
    let recovered = account::find_by_id(&pool, first.id).await.unwrap().unwrap();
    assert_eq!(recovered.username, "newname");
    assert_eq!(recovered.public_key, first.public_key);
    assert_eq!(recovered.handle_state, "verified");
    assert_eq!(
        account::find_remote_person_by_acct(&pool, "sam", "social.example")
            .await
            .unwrap()
            .unwrap()
            .id,
        second.id
    );
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn partial_discovery_fails_closed_until_reverified(pool: PgPool) {
    use plamenu::remote::resolve_remote_account;
    let first = RemoteUser::new("social.example", "sam");
    let other = replacement();
    let stub = StubFederation::with_users(&[&first]);
    let state = test_state_with(pool.clone(), stub.clone());
    let initial = refresh_remote_actor(&state, &first.actor).await.unwrap();
    let acct = first.acct.parse().unwrap();
    sqlx::query("UPDATE accounts SET last_webfingered_at=NULL WHERE id=$1")
        .bind(initial.id)
        .execute(&pool)
        .await
        .unwrap();
    // Discovery outage alone does not discard the binding.
    stub.webfinger.lock().unwrap().clear();
    assert_eq!(
        resolve_remote_account(&state, &acct, account::ActorClass::PersonLike)
            .await
            .unwrap()
            .unwrap()
            .id,
        initial.id
    );
    // A new advertised URI whose document fetch fails is different.
    advertise(&stub, "sam", &[&other]);
    assert!(
        resolve_remote_account(&state, &acct, account::ActorClass::PersonLike)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        account::find_by_id(&pool, initial.id)
            .await
            .unwrap()
            .unwrap()
            .disputed_handle()
    );
    advertise(&stub, "sam", &[&first]);
    let restored = resolve_remote_account(&state, &acct, account::ActorClass::PersonLike)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(restored.id, initial.id);
    assert_eq!(restored.handle_state, "verified");
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn moderation_and_exports_never_target_replacement(pool: PgPool) {
    use plamenu_db::{block, export, mute};
    let first = RemoteUser::new("social.example", "sam");
    let other = replacement();
    let stub = StubFederation::with_users(&[&first]);
    let state = test_state_with(pool.clone(), stub.clone());
    let local = common::create_local_account(&pool, "reader", "Reader").await;
    let prior = refresh_remote_actor(&state, &first.actor).await.unwrap();
    block::create(&pool, local.id, prior.id, None)
        .await
        .unwrap();
    mute::upsert(&pool, local.id, prior.id, true, None)
        .await
        .unwrap();
    advertise(&stub, "sam", &[&other]);
    let current = refresh_remote_actor(&state, &other.actor).await.unwrap();
    assert!(block::exists(&pool, local.id, prior.id).await.unwrap());
    assert!(!block::exists(&pool, local.id, current.id).await.unwrap());
    assert!(
        mute::find_active(&pool, local.id, prior.id)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        mute::find_active(&pool, local.id, current.id)
            .await
            .unwrap()
            .is_none()
    );
    let blocks = export::blocked_accounts(&pool, local.id, None, 10)
        .await
        .unwrap();
    let mutes = export::muted_accounts(&pool, local.id, None, 10)
        .await
        .unwrap();
    assert_eq!(blocks[0].domain.as_deref(), Some("handle.invalid"));
    assert_eq!(blocks[0].username, prior.id.to_string());
    assert_eq!(mutes[0].domain.as_deref(), Some("handle.invalid"));
    assert_eq!(mutes[0].username, prior.id.to_string());
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn a_third_party_webfinger_alias_cannot_rename_a_known_actor(pool: PgPool) {
    let first = RemoteUser::new("social.example", "sam");
    let stub = StubFederation::with_users(&[&first]);
    let state = test_state_with(pool.clone(), stub);
    let prior = refresh_remote_actor(&state, &first.actor).await.unwrap();
    for address in [
        "sam@unrelated.example",
        "sam@plamenu.test",
        "sam@handle.invalid",
    ] {
        let result = store_remote_actor_from_resolution(
            &state,
            &first.actor,
            &resolution(address, &[(&first.actor.id, Some("Person"))]),
        )
        .await;
        assert!(result.is_err(), "{address}");
    }
    let current = account::find_by_id(&pool, prior.id).await.unwrap().unwrap();
    assert_eq!(current.domain, prior.domain);
    assert_eq!(current.username, prior.username);
    assert_eq!(current.handle_state, "verified");
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn follow_by_handle_refuses_multiple_people_before_caching(pool: PgPool) {
    let first = RemoteUser::new("social.example", "sam");
    let other = replacement();
    let stub = StubFederation::with_users(&[&first, &other]);
    let state = test_state_with(pool.clone(), stub);
    common::create_local_account(&pool, "reader", "Reader").await;
    let result = plamenu::actions::follow_remote(&state, "reader", &first.acct).await;
    assert!(matches!(
        result,
        Err(plamenu::error::ApiError::Unprocessable(_))
    ));
}
