use super::{
    Resp, Router, compose, create_local_account, csrf_of, get, login, post_form, seed_alice,
};
use axum::http::StatusCode;
use plamenu_db::{
    PgPool,
    bookmark::{self, folders},
    status,
};

struct Reader {
    app: Router,
    account: i64,
    cookie: String,
    csrf: String,
}

impl Reader {
    async fn new(pool: &PgPool) -> Self {
        let account = seed_alice(pool).await.id;
        let app = super::common::test_app(pool.clone());
        let cookie = login(&app).await;
        let csrf = csrf_of(&get(&app, "/", Some(&cookie)).await.body);
        Self {
            app,
            account,
            cookie,
            csrf,
        }
    }

    async fn get(&self, path: &str) -> Resp {
        get(&self.app, path, Some(&self.cookie)).await
    }

    async fn post(&self, path: &str, values: &[(&str, &str)]) -> Resp {
        let mut fields = values.to_vec();
        fields.push(("csrf", self.csrf.as_str()));
        post_form(&self.app, path, &self.cookie, &fields).await
    }

    async fn enable(&self, value: bool) {
        let value = if value { "true" } else { "false" };
        assert_eq!(
            self.post(
                "/web/settings/preferences",
                &[("bookmark_folders_enabled", value)]
            )
            .await
            .status,
            StatusCode::SEE_OTHER
        );
    }
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn preserves_existing_bookmarks_and_replaces_folder_choices(pool: PgPool) {
    let reader = Reader::new(&pool).await;
    let post = compose(&reader.app, &reader.cookie, "saved before folders").await;
    let id = post.rsplit('/').next().unwrap().parse().unwrap();
    let picker = format!("/web/statuses/{id}/bookmark-folders");
    let key = bookmark::create(&pool, reader.account, id).await.unwrap();
    assert!(
        !reader
            .get(&post)
            .await
            .body
            .contains("data-bookmark-picker")
    );
    assert_eq!(reader.get(&picker).await.status, StatusCode::NOT_FOUND);

    reader.enable(true).await;
    let all = reader.get("/bookmarks").await;
    assert_eq!(all.cache_control, "private, no-store");
    assert!(all.body.contains("<h1>All Bookmarks</h1>"));
    assert!(all.body.contains("saved before folders"));
    assert!(all.body.contains("data-bookmark-picker"));
    assert_eq!(
        reader
            .post("/web/bookmark-folders", &[("name", " Reading ")])
            .await
            .status,
        StatusCode::SEE_OTHER
    );
    let reading = folders::list(&pool, reader.account, None).await.unwrap()[0]
        .id
        .to_string();
    let save = reader
        .post(
            &picker,
            &[
                ("folder", &reading),
                ("new_name", "Recipes"),
                ("return_to", &post),
            ],
        )
        .await;
    assert_eq!(save.location.as_deref(), Some(post.as_str()));
    let choices = folders::list(&pool, reader.account, Some(id))
        .await
        .unwrap();
    assert_eq!(choices.len(), 2);
    assert!(choices.iter().all(|f| f.selected));
    let recipes = choices
        .iter()
        .find(|f| f.name == "Recipes")
        .unwrap()
        .id
        .to_string();
    let page = reader.get(&post).await;
    assert_eq!(page.cache_control, "private, no-store");
    assert_eq!(page.body.matches("data-bookmark-template").count(), 1);
    let (_, selected) = page
        .body
        .split_once(&format!(r#"data-bookmark-picker="{id}" data-folders=""#))
        .unwrap();
    let selected: Vec<_> = selected.split('"').next().unwrap().split(' ').collect();
    assert_eq!(selected.len(), 2);
    assert!(selected.contains(&recipes.as_str()) && selected.contains(&reading.as_str()));
    let form = reader.get(&picker).await;
    for folder in [&recipes, &reading] {
        let row = form
            .body
            .split_once(&format!(r#"name="folder" value="{folder}""#))
            .unwrap()
            .1
            .split("</form>")
            .next()
            .unwrap();
        assert!(row.contains(r#"aria-pressed="true""#));
        assert!(
            reader
                .get(&format!("/bookmarks?folder={folder}"))
                .await
                .body
                .contains("saved before folders")
        );
    }
    let both = [("folder", recipes.as_str()), ("folder", reading.as_str())];
    assert_eq!(
        reader.post(&picker, &both).await.status,
        StatusCode::SEE_OTHER
    );
    assert!(
        folders::list(&pool, reader.account, Some(id))
            .await
            .unwrap()
            .iter()
            .all(|f| f.selected)
    );
    assert_eq!(
        reader.post(&picker, &both[..1]).await.status,
        StatusCode::SEE_OTHER
    );
    assert!(
        !reader
            .get(&format!("/bookmarks?folder={reading}"))
            .await
            .body
            .contains("saved before folders")
    );
    assert_eq!(
        bookmark::list(&pool, reader.account, None, None, None, 5)
            .await
            .unwrap()[0]
            .row_id,
        key
    );
    assert_eq!(
        reader.post(&picker, &[]).await.status,
        StatusCode::SEE_OTHER
    );
    assert!(
        !folders::list(&pool, reader.account, Some(id))
            .await
            .unwrap()
            .iter()
            .any(|f| f.selected)
    );
    assert!(
        reader
            .get("/bookmarks")
            .await
            .body
            .contains("saved before folders")
    );
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn disabling_hides_folders_and_deleting_one_preserves_bookmarks(pool: PgPool) {
    let reader = Reader::new(&pool).await;
    reader.enable(true).await;
    let post = status::create_local(
        &pool,
        status::NewLocalStatus::new(reader.account, "saved post", "public", None),
    )
    .await
    .unwrap();
    let folder = folders::create(&pool, reader.account, "Recipes")
        .await
        .unwrap();
    assert!(
        folders::save(&pool, reader.account, post.id, vec![folder], None)
            .await
            .unwrap()
    );
    let rename = format!("/web/bookmark-folders/{folder}/rename");
    assert_eq!(
        reader.post(&rename, &[("name", "Cookbook")]).await.status,
        StatusCode::SEE_OTHER
    );
    reader.enable(false).await;
    let flat = reader.get("/bookmarks").await;
    assert!(flat.body.contains("saved post"));
    assert!(!flat.body.contains("Cookbook"));
    assert_eq!(
        reader.get("/bookmarks/folders").await.status,
        StatusCode::NOT_FOUND
    );
    reader.enable(true).await;
    let url = format!("/bookmarks?folder={folder}");
    assert!(reader.get(&url).await.body.contains("<h1>Cookbook</h1>"));
    assert!(
        folders::list(&pool, reader.account, Some(post.id))
            .await
            .unwrap()[0]
            .selected
    );

    // Removing the bookmark through an ordinary client clears its memberships.
    bookmark::delete(&pool, reader.account, post.id)
        .await
        .unwrap();
    bookmark::create(&pool, reader.account, post.id)
        .await
        .unwrap();
    assert!(
        !folders::list(&pool, reader.account, Some(post.id))
            .await
            .unwrap()[0]
            .selected
    );
    assert!(
        folders::save(&pool, reader.account, post.id, vec![folder], None)
            .await
            .unwrap()
    );
    assert_eq!(
        reader
            .post(&format!("/web/bookmark-folders/{folder}/delete"), &[])
            .await
            .status,
        StatusCode::SEE_OTHER
    );
    assert_eq!(reader.get(&url).await.status, StatusCode::NOT_FOUND);
    assert!(reader.get("/bookmarks").await.body.contains("saved post"));
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn rejects_foreign_folders_and_invisible_posts(pool: PgPool) {
    let reader = Reader::new(&pool).await;
    reader.enable(true).await;
    let bob = create_local_account(&pool, "bob", "Bob").await;
    let secret = status::create_local(
        &pool,
        status::NewLocalStatus::new(bob.id, "secret bookmark", "private", None),
    )
    .await
    .unwrap();
    let public = status::create_local(
        &pool,
        status::NewLocalStatus::new(bob.id, "public bookmark", "public", None),
    )
    .await
    .unwrap();
    let foreign = folders::create(&pool, bob.id, "private folder name")
        .await
        .unwrap()
        .to_string();
    let own = folders::create(&pool, reader.account, "Mine")
        .await
        .unwrap();
    let picker = format!("/web/statuses/{}/bookmark-folders", public.id);
    assert!(
        !reader
            .get(&picker)
            .await
            .body
            .contains("private folder name")
    );
    assert_eq!(reader.get("/").await.cache_control, "private, no-cache");
    let timeline = reader.get("/public").await;
    assert_eq!(timeline.cache_control, "private, no-cache");
    assert!(timeline.body.contains("data-bookmark-template") && timeline.body.contains("Mine"));
    assert!(!timeline.body.contains("private folder name"));
    assert!(
        !get(&reader.app, "/public", None)
            .await
            .body
            .contains("data-bookmark-template")
    );
    let fields = [("folder", foreign.as_str()), ("new_name", "Rejected")];
    assert_eq!(
        reader.post(&picker, &fields).await.status,
        StatusCode::NOT_FOUND
    );
    assert!(
        bookmark::bookmarked_of(&pool, reader.account, &[public.id])
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        folders::list(&pool, reader.account, None)
            .await
            .unwrap()
            .len(),
        1
    );
    for op in ["rename", "delete"] {
        let url = format!("/web/bookmark-folders/{foreign}/{op}");
        assert_eq!(
            reader.post(&url, &[("name", "Stolen")]).await.status,
            StatusCode::NOT_FOUND
        );
    }
    assert_eq!(
        reader
            .get(&format!("/bookmarks?folder={foreign}"))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    let forged = post_form(&reader.app, &picker, &reader.cookie, &[("csrf", "wrong")]).await;
    assert_eq!(forged.status, StatusCode::FORBIDDEN);
    for bad in ["", "All Bookmarks", "mine"] {
        assert_eq!(
            reader
                .post("/web/bookmark-folders", &[("name", bad)])
                .await
                .status,
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let forbidden = format!("/web/statuses/{}/bookmark-folders", secret.id);
    assert_eq!(reader.get(&forbidden).await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        reader.post(&forbidden, &[]).await.status,
        StatusCode::NOT_FOUND
    );
    // A bookmark made while a post was visible may outlive that permission.
    assert!(
        folders::save(&pool, reader.account, secret.id, vec![own], None)
            .await
            .unwrap()
    );
    for url in ["/bookmarks".to_owned(), format!("/bookmarks?folder={own}")] {
        assert!(!reader.get(&url).await.body.contains("secret bookmark"));
    }
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn folder_paging_uses_bookmark_order_and_keeps_the_folder_filter(pool: PgPool) {
    let reader = Reader::new(&pool).await;
    reader.enable(true).await;
    let folder = folders::create(&pool, reader.account, "Paging")
        .await
        .unwrap();
    let mut posts = Vec::new();
    for n in 0..21 {
        posts.push(
            status::create_local(
                &pool,
                status::NewLocalStatus::new(
                    reader.account,
                    &format!("ordered-{n:02}"),
                    "public",
                    None,
                ),
            )
            .await
            .unwrap()
            .id,
        );
    }
    // Deliberately save in the reverse of publication order.
    for id in posts.iter().rev() {
        assert!(
            folders::save(&pool, reader.account, *id, vec![folder], None)
                .await
                .unwrap()
        );
    }
    let other = status::create_local(
        &pool,
        status::NewLocalStatus::new(reader.account, "outside folder", "public", None),
    )
    .await
    .unwrap();
    bookmark::create(&pool, reader.account, other.id)
        .await
        .unwrap();
    let page = reader.get(&format!("/bookmarks?folder={folder}")).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("ordered-00"));
    assert!(!page.body.contains("ordered-20"));
    assert!(!page.body.contains("outside folder"));
    let href = page
        .body
        .split_once(r#"class="pager__more" href=""#)
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap()
        .replace("&amp;", "&");
    assert!(href.starts_with(&format!("/bookmarks?folder={folder}&max_id=")));
    let older = reader.get(&href).await;
    assert_eq!(older.status, StatusCode::OK);
    assert!(older.body.contains("ordered-20"));
    assert!(!older.body.contains("ordered-19"));
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn folder_clicks_edit_only_one_membership_and_never_revive_a_removed_bookmark(pool: PgPool) {
    let reader = Reader::new(&pool).await;
    reader.enable(true).await;
    let id = status::create_local(
        &pool,
        status::NewLocalStatus::new(reader.account, "saved", "public", None),
    )
    .await
    .unwrap()
    .id;
    let a = folders::create(&pool, reader.account, "A")
        .await
        .unwrap()
        .to_string();
    let b = folders::create(&pool, reader.account, "B")
        .await
        .unwrap()
        .to_string();
    let change = format!("/web/statuses/{id}/bookmark-folders/change");
    let add_a = [("folder", a.as_str()), ("selected", "true")];
    let add_b = [("folder", b.as_str()), ("selected", "true")];
    assert_eq!(
        reader.post(&change, &add_a).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        reader
            .post(&format!("/web/statuses/{id}/bookmark"), &[])
            .await
            .status,
        StatusCode::SEE_OTHER
    );
    let (first, second) = tokio::join!(reader.post(&change, &add_a), reader.post(&change, &add_b));
    assert_eq!(first.status, StatusCode::SEE_OTHER);
    assert_eq!(second.status, StatusCode::SEE_OTHER);
    assert!(
        folders::list(&pool, reader.account, Some(id))
            .await
            .unwrap()
            .iter()
            .all(|f| f.selected)
    );
    let stranger = create_local_account(&pool, "stranger", "Stranger").await;
    let foreign = folders::create(&pool, stranger.id, "Private")
        .await
        .unwrap()
        .to_string();
    assert_eq!(
        reader
            .post(&change, &[("folder", &foreign), ("selected", "true")])
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        reader
            .post(&change, &[("folder", &a), ("selected", "false")])
            .await
            .status,
        StatusCode::SEE_OTHER
    );
    let choices = folders::list(&pool, reader.account, Some(id))
        .await
        .unwrap();
    assert!(!choices[0].selected);
    assert!(choices[1].selected);
    assert_eq!(
        reader
            .post(&format!("/web/statuses/{id}/unbookmark"), &[])
            .await
            .status,
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        reader.post(&change, &[("new_name", "Stale")]).await.status,
        StatusCode::NOT_FOUND
    );
    assert!(
        bookmark::bookmarked_of(&pool, reader.account, &[id])
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        folders::list(&pool, reader.account, None)
            .await
            .unwrap()
            .len(),
        2
    );
}
