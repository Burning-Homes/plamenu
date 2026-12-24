//! Fixed, synthetic relevance judgments. Run the ordinary web test with
//! --nocapture for one machine-readable record per case. These are developer
//! judgments about this fixture, not user research or production estimates.
use super::{PgPool, StatusCode, common, get, login, seed_alice};
use serde::Deserialize;
use serde_json::json;
use std::collections::{BTreeMap, HashSet};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Judgment {
    case: String,
    q: String,
    locale: Option<String>,
    first: Option<String>,
    #[serde(default)]
    exhaustive: bool,
    grade: BTreeMap<String, u8>,
}

fn identities(html: &str) -> Vec<String> {
    html.split("data-search-hit=\"")
        .skip(1)
        .map(|hit| {
            let id = hit.split('"').next().unwrap();
            // Use stable destination fragments, not label text or directory order.
            if id.starts_with("setting-")
                && let Some((_, target)) = hit.split_once("#setting-")
            {
                format!("setting-{}", target.split('"').next().unwrap())
            } else {
                id.to_owned()
            }
        })
        .collect()
}

fn dcg(scores: impl Iterator<Item = u8>) -> f64 {
    scores
        .take(10)
        .zip(2_u32..)
        .map(|(grade, rank)| (2_f64.powi(i32::from(grade)) - 1.) / f64::from(rank).log2())
        .sum()
}

impl Judgment {
    fn record(&self, hits: &[String], personal: bool) -> bool {
        let mut grades = self.grade.values().copied().collect::<Vec<_>>();
        grades.sort_unstable_by(|a, b| b.cmp(a));
        let actual = hits
            .iter()
            .map(|hit| self.grade.get(hit).copied().unwrap_or_default());
        let rank = actual.clone().position(|grade| grade == 3).map(|i| i + 1);
        let ndcg = dcg(actual) / dcg(grades.into_iter());
        let found = self
            .grade
            .keys()
            .filter(|id| hits.iter().take(20).any(|hit| hit == *id))
            .count();
        let exact = self
            .first
            .as_ref()
            .is_none_or(|id| hits.first() == Some(id));
        let exhaustive =
            !self.exhaustive || (hits.len() == self.grade.len() && found == hits.len());
        let unique = hits.iter().collect::<HashSet<_>>().len() == hits.len();
        let allowed = hits.iter().all(|hit| {
            !matches!(
                hit.as_str(),
                "actor-407" | "post-427" | "post-428" | "tag-433" | "app-461"
            )
        });
        let passed = allowed && unique && exact && exhaustive && rank.is_some_and(|n| n <= 3);
        let measure = json!({
            "case":self.case, "personal":personal, "rank":rank, "ndcg10":ndcg,
            "hits":hits,"found":found,"expected":self.grade.len(),"passed":passed,
            "scoped":self.exhaustive,"exact":self.first.is_some(),
        });
        println!("search-judgment {measure}");
        passed
    }
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn judged_queries_preserve_identity_access_and_rank(pool: PgPool) {
    let viewer = seed_alice(&pool).await;
    sqlx::raw_sql(include_str!("fixtures/search_ranking.sql"))
        .execute(&pool)
        .await
        .unwrap();
    let cases: Vec<Judgment> =
        serde_json::from_str(include_str!("fixtures/search_judgments.json")).unwrap();
    let app = common::test_app(pool.clone());
    let cookie = login(&app).await;
    let mut failures = Vec::new();
    for item in cases {
        sqlx::query("UPDATE users SET locale=$1 WHERE account_id=$2")
            .bind(item.locale.as_deref().unwrap_or("en-US"))
            .bind(viewer.id)
            .execute(&pool)
            .await
            .unwrap();
        for personal in [true, false] {
            let encoded = serde_urlencoded::to_string([
                ("q", item.q.as_str()),
                ("personal", if personal { "1" } else { "0" }),
            ])
            .unwrap();
            let result = get(&app, &format!("/search?{encoded}"), Some(&cookie)).await;
            let ids = identities(&result.body);
            if !item.record(&ids, personal)
                || result.status != StatusCode::OK
                || result.body.contains("data-incomplete")
                || result.body.contains("class=\"settings__error\"")
            {
                failures.push((item.case.clone(), personal, ids));
            }
        }
    }
    assert!(failures.is_empty(), "Unexpected results {failures:?}");
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn compact_search_has_no_per_author_or_per_post_query(pool: PgPool) {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tracing_subscriber::layer::SubscriberExt;

    seed_alice(&pool).await;
    sqlx::query(
        "INSERT INTO accounts(id,username,display_name,public_key,indexable,discoverable)
         SELECT n,'searchperson'||n, 'Everyone '||n ||
            CASE WHEN n<=5 THEN ' handful' ELSE '' END ||
            CASE WHEN n=1 THEN ' unique' ELSE '' END, '', true,true
         FROM generate_series(1,20) n",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO statuses(id,account_id,content,visibility)
        SELECT id,id,display_name,'public' FROM accounts WHERE id BETWEEN 1 AND 20",
    )
    .execute(&pool)
    .await
    .unwrap();
    let app = common::test_app(pool);
    let cookie = login(&app).await;
    let counter = Arc::new(AtomicUsize::new(0));
    let subscriber = tracing_subscriber::registry().with(common::QueryCounter(counter.clone()));
    // Parallel libtest threads can be the first to use a SQLx call site.
    // With a single registered dispatcher tracing caches that thread's
    // interest for everyone. Keep the silent dispatcher registered too,
    // so tracing checks the current thread. No global subscriber is set.
    let _silent = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    let _guard = tracing::subscriber::set_default(subscriber);
    for scope in ["posts", "people"] {
        let url = |q: &str| format!("/search?scope={scope}&q={q}");
        get(&app, &url("everyone"), Some(&cookie)).await;
    }
    for scope in ["posts", "people"] {
        let mut costs = vec![];
        for (term, expected) in [("unique", 1), ("handful", 5), ("everyone", 20)] {
            let url = format!("/search?scope={scope}&q={term}");
            counter.store(0, Ordering::Relaxed);
            let result = get(&app, &url, Some(&cookie)).await;
            costs.push(counter.load(Ordering::Relaxed));
            assert_eq!(result.status, StatusCode::OK);
            assert_eq!(identities(&result.body).len(), expected, "{scope} {term}");
        }
        println!("search-query-count {scope} {costs:?}");
        assert!(costs[0] > 0, "the counter must be active");
        assert_eq!(costs, [costs[0]; 3], "{scope}");
    }
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn directory_pages_check_visible_people_before_the_limit(pool: PgPool) {
    let alice = seed_alice(&pool).await;
    sqlx::query("UPDATE accounts SET discoverable=false WHERE id=$1")
        .bind(alice.id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO accounts(id,username,display_name,public_key,discoverable,actor_type)
         SELECT n,'browse'||n,'Directory member '||n,'',n<>29,
            CASE WHEN n=28 THEN 'Group' ELSE 'Person' END
         FROM generate_series(1,30) n",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO blocks(id,account_id,target_account_id) VALUES(1,$1,30)")
        .bind(alice.id)
        .execute(&pool)
        .await
        .unwrap();
    let app = common::test_app(pool.clone());
    let cookie = login(&app).await;
    let first = get(&app, "/search?scope=people", Some(&cookie)).await;
    assert_eq!(first.status, StatusCode::OK);
    assert_eq!(
        identities(&first.body),
        (8..=27)
            .rev()
            .map(|id| format!("actor-{id}"))
            .collect::<Vec<_>>()
    );
    let next = regex::Regex::new(r#"href="(/search\?[^"]*cursor=[^"]+)""#).unwrap();
    let path = next.captures(&first.body).unwrap()[1].replace("&amp;", "&");
    sqlx::query("INSERT INTO blocks(id,account_id,target_account_id) VALUES(2,7,$1)")
        .bind(alice.id)
        .execute(&pool)
        .await
        .unwrap();
    let second = get(&app, &path, Some(&cookie)).await;
    assert_eq!(
        identities(&second.body),
        (1..=6)
            .rev()
            .map(|id| format!("actor-{id}"))
            .collect::<Vec<_>>()
    );
    assert!(!next.is_match(&second.body));
    let groups = get(&app, "/search?scope=groups", Some(&cookie)).await;
    assert_eq!(identities(&groups.body), ["actor-28"]);
}

#[sqlx::test(migrator = "plamenu_db::MIGRATOR")]
async fn following_uses_id_order_and_retries_after_an_inaccessible_burst(pool: PgPool) {
    let alice = seed_alice(&pool).await;
    let app = common::test_app(pool.clone());
    let cookie = login(&app).await;
    sqlx::query(
        "INSERT INTO accounts(id,username,display_name,public_key,indexable,discoverable)
         SELECT n,'writer'||n,'Writer '||n,'',true,true FROM generate_series(101,200) n",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO follows(id,account_id,target_account_id,pending)
         SELECT n,$1,n,n=200 FROM generate_series(101,200) n",
    )
    .bind(alice.id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO blocks(id,account_id,target_account_id) VALUES(1,199,$1)")
        .bind(alice.id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO statuses(id,account_id,content,visibility,deleted_at)
         SELECT n,n,'Article '||n,CASE WHEN n=197 THEN 'unlisted' ELSE 'public' END,
                CASE WHEN n=198 THEN now() END FROM generate_series(101,200) n",
    )
    .execute(&pool)
    .await
    .unwrap();
    // Both a single prolific booster and dozens of other authors have
    // newer rows than any original. Boosts cannot take up the first page.
    sqlx::query(
        "INSERT INTO statuses(id,account_id,reblog_of_id,content,visibility)
         SELECT n+1000,101,n,'','public' FROM generate_series(102,196) n
         UNION ALL
         SELECT n+2000,n,101,'','public' FROM generate_series(102,196) n",
    )
    .execute(&pool)
    .await
    .unwrap();
    let path = "/search?scope=posts&rule=in%3Afollowing";
    let expected = |end| {
        (end - 19..=end)
            .rev()
            .map(|n| format!("post-{n}"))
            .collect::<Vec<_>>()
    };
    let first = get(&app, path, Some(&cookie)).await;
    assert_eq!(identities(&first.body), expected(196));
    let next = regex::Regex::new(r#"href="(/search\?[^"]*cursor=[^"]+)""#).unwrap();
    let second = next.captures(&first.body).unwrap()[1].replace("&amp;", "&");
    sqlx::query("DELETE FROM follows WHERE target_account_id=176")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        identities(&get(&app, &second, Some(&cookie)).await.body),
        expected(175)
    );

    // One prolific account outranks all other heads. Then a blocked actor
    // fills the entire fast window. The same next 20 posts must survive.
    for (author, start) in [(101, 201), (199, 271)] {
        sqlx::query(
            "INSERT INTO statuses(id,account_id,content,visibility)
            SELECT n,$1,'News '||n,'public' FROM generate_series($2::int,$2::int+69) n",
        )
        .bind(i64::from(author))
        .bind(start)
        .execute(&pool)
        .await
        .unwrap();
        let page = get(&app, &format!("{path}&sort=received"), Some(&cookie)).await;
        assert_eq!(identities(&page.body), expected(270));
    }
}
