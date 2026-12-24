//! Diagnostic comparison only. Run the same fixed Home reads and fan-out
//! writes with and without concurrent web searches. Keep this outside the
//! three release scenarios so a diagnostic cannot certify a release.

use super::{
    Arc, AtomicU64, Body, BodyExt, Instant, Phase, REQUEST_TIMEOUT, Request, Router, StatusCode,
    cleanup, header, json, post_once, read_home_once, two_xx, writer_fanout_groups,
    writer_statuses,
};
use tokio::sync::Barrier;

pub(super) struct Work<'a> {
    pub pool: &'a plamenu_db::PgPool,
    pub router: &'a Router,
    pub writer: i64,
    pub token: &'a str,
    pub reader: &'a str,
    pub counter: &'a Arc<AtomicU64>,
    pub workers: usize,
    pub posts: usize,
    pub reads: usize,
    pub fanout: i64,
}

#[derive(Clone, Copy)]
enum Client {
    Home,
    Write,
    Search,
}

async fn lookup(app: &Router, token: &str, index: usize) -> (StatusCode, std::time::Duration) {
    let (url, expected) = match index % 5 {
        0 => ("/search?q=meadow", "data-search-hit="),
        1 => ("/search?scope=people", "data-search-type=\"people\""),
        2 => (
            "/search?scope=posts&rule=in%3Afollowing",
            "data-search-type=\"posts\"",
        ),
        3 => ("/search?q=noresultsxyzqq", "No results"),
        _ => (
            "/search?scope=settings&q=notification+volume",
            "#setting-notification-volume",
        ),
    };
    let request = Request::builder()
        .uri(url)
        .header(header::COOKIE, format!("__Host-plamenu_session={token}"))
        .body(Body::empty())
        .expect("valid benchmark request");
    let started = Instant::now();
    let status = tokio::time::timeout(REQUEST_TIMEOUT, async {
        let response = app.clone().oneshot(request).await.expect("router");
        let status = response.status();
        if !status.is_success() {
            return status;
        }
        let body = response
            .into_body()
            .collect()
            .await
            .expect("drain search")
            .to_bytes();
        let text = std::str::from_utf8(&body).expect("HTML");
        if text.contains(expected) && !text.contains("Some results are unavailable") {
            status
        } else {
            // Treat an incomplete answer or a missing fixture as a failure,
            // even when a correctly rendered partial page is a 200.
            StatusCode::FAILED_DEPENDENCY
        }
    })
    .await
    .unwrap_or(StatusCode::REQUEST_TIMEOUT);
    (status, started.elapsed())
}

fn samples(phase: &Phase) -> serde_json::Value {
    let ms = phase
        .latencies
        .iter()
        .map(|t| t.as_micros() as f64 / 1000.)
        .collect::<Vec<_>>();
    let failures = phase
        .failures
        .iter()
        .map(StatusCode::as_u16)
        .collect::<Vec<_>>();
    json!({"ms":ms,"failures":failures})
}

impl Work<'_> {
    async fn trial(&self, pair: usize, searchers: usize) -> bool {
        let home = self.workers.div_ceil(2);
        let n = self.workers + searchers;
        let barrier = Arc::new(Barrier::new(n + 1));
        let mut tasks = Vec::new();
        for worker in 0..n {
            let kind = if worker < home {
                Client::Home
            } else if worker < self.workers {
                Client::Write
            } else {
                Client::Search
            };
            let (token, count) = match kind {
                Client::Write => (self.token, self.posts),
                Client::Home | Client::Search => (self.reader, self.reads),
            };
            let token = token.to_owned();
            let router = self.router.clone();
            let counter = Arc::clone(self.counter);
            let ready = Arc::clone(&barrier);
            tasks.push(tokio::spawn(async move {
                let mut phase = Phase::default();
                ready.wait().await;
                for i in 0..count {
                    let (code, elapsed) = match kind {
                        Client::Home => read_home_once(&router, &token).await,
                        Client::Write => post_once(&router, &token, &counter).await,
                        Client::Search => lookup(&router, &token, i + worker).await,
                    };
                    phase.record(code, elapsed, two_xx);
                }
                (kind, phase)
            }));
        }
        let mut home_reads = Phase::default();
        let mut writes = Phase::default();
        let mut search = Phase::default();
        let start = Instant::now();
        barrier.wait().await;
        for task in tasks {
            let (client, phase) = task.await.expect("load worker");
            match client {
                Client::Home => home_reads.merge(phase),
                Client::Write => writes.merge(phase),
                Client::Search => search.merge(phase),
            }
        }
        let elapsed = start.elapsed();
        let posts = (self.workers - home) * self.posts;
        let groups = writer_fanout_groups(self.pool, self.writer).await;
        let ok = home_reads.latencies.len() == home * self.reads
            && writes.latencies.len() == posts
            && search.latencies.len() == searchers * self.reads
            && writer_statuses(self.pool, self.writer).await == posts as i64
            && groups.len() == posts
            && groups
                .iter()
                .all(|g| g.jobs == self.fanout && g.distinct_inboxes == self.fanout);
        println!(
            "{}",
            json!({"pair":pair,"searchers":searchers,"workers":self.workers,"fanout":self.fanout,
            "home":samples(&home_reads),"post":samples(&writes),"search":samples(&search),
            "seconds":elapsed.as_secs_f64(),"ok":ok})
        );
        cleanup(self.pool, self.writer).await;
        ok
    }

    pub(super) async fn compare(&self, searchers: usize) -> bool {
        assert!(self.workers >= 2 && searchers > 0 && self.reads > 0 && self.posts > 0);
        // Exclude cold router, session, query plan and locale initialization.
        let mut ok = true;
        for i in 0..5 {
            ok &= lookup(self.router, self.reader, i).await.0.is_success();
        }
        ok &= read_home_once(self.router, self.reader)
            .await
            .0
            .is_success();
        for pair in 0..3 {
            let order = if pair % 2 == 0 {
                [0, searchers]
            } else {
                [searchers, 0]
            };
            for n in order {
                ok &= self.trial(pair, n).await;
            }
        }
        ok
    }
}

use tower::ServiceExt;
