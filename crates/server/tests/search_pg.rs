//! M2: search against a stand-in provider server. Every test points all five
//! providers at a local axum app that answers, fails, stalls or refuses as
//! the test tells it to, and counts what it was asked.

mod common;

use std::time::{Duration, Instant};

use axum::http::StatusCode;
use common::stand_in::{Mode, marginalia, mwmbl, setup, wiki};
use common::{Browser, Db, stats_row};
use slopsearch_server::Access;
use slopsearch_server::auth::Role;

fn count(hay: &str, needle: &str) -> usize {
    hay.matches(needle).count()
}

async fn spent_until(db: &Db, kind: &str) -> bool {
    sqlx::query_scalar::<_, bool>("SELECT spent_until IS NOT NULL FROM providers WHERE kind = $1")
        .bind(kind)
        .fetch_one(&db.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn fresh_install_merges_three_free_providers_and_caches() {
    let Some((db, s)) = setup(Access::Open).await else { return };
    let mut b = Browser::new(db.app());
    let r = b.get("/search?q=rust").await;
    assert_eq!(r.status, StatusCode::OK);
    // Duplicates (www., tracking param, trailing slash) merge into one result.
    assert_eq!(count(&r.body, "rust-lang.org/\""), 1, "{}", r.body);
    assert!(!r.body.contains("www.rust-lang.org") && !r.body.contains("utm_source"));
    assert!(r.body.contains(r#"<a href="https://rust-lang.org/" rel="noreferrer noopener">"#));
    // Marginalia (0.5) outweighs Mwmbl (0.4): its title and snippet lead,
    // and both are listed as sources.
    assert!(r.body.contains("<span>Marginalia</span><span>Mwmbl</span>"), "{}", r.body);
    // Snippets are plain text: provider markup never reaches the page.
    assert!(r.body.contains("Fast, reliable, productive pick"));
    assert!(!r.body.contains("searchmatch") && !r.body.contains("<b>pick"));
    assert!(r.body.contains("https://en.wikipedia.org/wiki/Rust_(programming_language)"));
    assert!(!r.body.contains("Not every source answered"));
    // Brave and Mojeek are off on a fresh install: never asked.
    assert_eq!((s.calls("brave"), s.calls("mojeek")), (0, 0));
    assert_eq!(s.calls("wikipedia"), 1);
    // The honest User-Agent with the operator's contact.
    let ua = s.header("wikipedia", "user-agent").unwrap();
    assert!(ua.starts_with("slopsearch/") && ua.ends_with("(+test@example.org)"), "{ua}");

    // Same search, different case and spacing: served from the cache.
    let r = b.get("/search?q=%20RUST%20").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(s.calls("wikipedia"), 1, "cache hit");
    // Usage is counted per provider and month.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let n: i32 = sqlx::query_scalar("SELECT requests FROM provider_usage WHERE kind = 'wikipedia'")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(n, 1);
    db.drop().await;
}

#[tokio::test]
async fn slow_failing_and_spent_providers_do_not_sink_the_page() {
    let Some((db, s)) = setup(Access::Open).await else { return };
    db.person("admin@example.org", Role::Admin).await;
    let mut admin = Browser::signed_in(db.app(), "admin@example.org").await;
    let r = admin
        .post(
            "/admin/providers/marginalia",
            &[("enabled", "1"), ("weight", "0.5"), ("deadline_ms", "200"), ("budget", "")],
        )
        .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    s.set("marginalia", Mode::Slow(Duration::from_secs(5), marginalia(&[])));
    s.set("mwmbl", Mode::Status(429, "monthly limit".into()));

    let mut b = Browser::new(db.app());
    let started = Instant::now();
    let r = b.get("/search?q=rust").await;
    assert!(started.elapsed() < Duration::from_millis(1500), "bounded by the deadline: {:?}", started.elapsed());
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("Rust (programming language)"), "Wikipedia still answered");
    // Said in the stats panel since M8.
    assert!(stats_row(&r.body, "Marginalia").contains("timed out"), "{}", r.body);
    assert!(stats_row(&r.body, "Mwmbl").contains("monthly limit reached"));
    assert!(spent_until(&db, "mwmbl").await, "Mwmbl's 429 marks it spent");

    // Spent: not asked again this month.
    let r = b.get("/search?q=rust+again").await;
    assert_eq!(s.calls("mwmbl"), 1);
    let row = stats_row(&r.body, "Mwmbl");
    assert!(row.contains("not asked") && row.contains("monthly limit reached"), "{row}");
    let page = admin.get("/admin/providers").await.body;
    assert!(page.contains("Used up: monthly quota used up"), "{page}");

    // Reset clears it.
    s.set("mwmbl", Mode::Answer(mwmbl(&[("https://mwmbl.org/", "Mwmbl", "")])));
    let r = admin.post("/admin/providers/mwmbl/reset", &[]).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert!(!spent_until(&db, "mwmbl").await);
    let r = b.get("/search?q=rust+third").await;
    assert_eq!(s.calls("mwmbl"), 2);
    assert!(!r.body.contains("Mwmbl ("));
    db.drop().await;
}

#[tokio::test]
async fn errors_rest_a_provider_and_failed_pages_are_not_cached() {
    let Some((db, s)) = setup(Access::Open).await else { return };
    for k in ["wikipedia", "mwmbl", "marginalia"] {
        s.set(k, Mode::Status(500, "boom".into()));
    }
    let mut b = Browser::new(db.app());
    let r = b.get("/search?q=rust").await;
    assert!(r.body.contains("No source answered"), "{}", r.body);
    let r = b.get("/search?q=rust").await;
    assert!(r.body.contains("No source answered"));
    assert_eq!(s.calls("wikipedia"), 2, "a page nobody answered is not cached");
    // A third failure in a row rests the provider for a minute.
    b.get("/search?q=rust").await;
    let r = b.get("/search?q=rust").await;
    assert_eq!(s.calls("wikipedia"), 3, "resting");
    assert!(stats_row(&r.body, "Wikipedia").contains("resting after errors"));
    // Usage rows are written off the request path.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (errors, last): (i32, Option<String>) =
        sqlx::query_as("SELECT errors, last_error FROM provider_usage WHERE kind = 'wikipedia'")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!((errors, last.as_deref()), (3, Some("provider error (HTTP 500)")));
    db.drop().await;
}

#[tokio::test]
async fn monthly_budget_skips_a_provider() {
    let Some((db, s)) = setup(Access::Open).await else { return };
    db.person("admin@example.org", Role::Admin).await;
    let mut admin = Browser::signed_in(db.app(), "admin@example.org").await;
    let r = admin
        .post(
            "/admin/providers/wikipedia",
            &[("enabled", "1"), ("weight", "0.6"), ("deadline_ms", "1500"), ("budget", "1")],
        )
        .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let mut b = Browser::new(db.app());
    b.get("/search?q=one").await;
    let r = b.get("/search?q=two").await;
    assert_eq!(s.calls("wikipedia"), 1);
    assert!(stats_row(&r.body, "Wikipedia").contains("its monthly budget is used up"));
    tokio::time::sleep(Duration::from_millis(300)).await;
    let page = admin.get("/admin/providers").await.body;
    assert!(page.contains(r#"value="100""#), "budget meter full: {page}");
    db.drop().await;
}

#[tokio::test]
async fn identical_searches_share_one_fan_out() {
    let Some((db, s)) = setup(Access::Open).await else { return };
    s.set("wikipedia", Mode::Slow(Duration::from_millis(300), wiki(&["Rust"])));
    let b = Browser::new(db.app());
    let mut tasks = Vec::new();
    for _ in 0..5 {
        let mut b = b.clone();
        tasks.push(tokio::spawn(async move { b.get("/search?q=rust").await }));
    }
    for t in tasks {
        let r = t.await.unwrap();
        assert!(r.body.contains("Rust"));
    }
    assert_eq!(s.calls("wikipedia"), 1, "single-flight");
    db.drop().await;
}

fn parsed(r: &common::Resp) -> serde_json::Value {
    assert!(r.headers["content-type"].to_str().unwrap().starts_with("application/json"), "{:?}", r.headers);
    serde_json::from_str(&r.body).unwrap()
}

#[tokio::test]
async fn programs_get_searxng_json_from_the_same_search() {
    let Some((db, s)) = setup(Access::Open).await else { return };
    let mut b = Browser::new(db.app());
    // As Hermes asks.
    let r = b.get("/search?q=rust&format=json&pageno=1").await;
    assert_eq!(r.status, StatusCode::OK);
    let v = parsed(&r);
    assert_eq!(v["query"], "rust");
    let results = v["results"].as_array().unwrap();
    assert_eq!(v["number_of_results"], results.len());
    let rust = results.iter().find(|x| x["url"] == "https://rust-lang.org/").expect("merged as on the page");
    assert_eq!(rust["engines"], serde_json::json!(["marginalia", "mwmbl"]));
    assert!(rust["title"].as_str().is_some_and(|t| !t.is_empty()) && rust["content"].is_string());
    let scores: Vec<f64> = results.iter().map(|x| x["score"].as_f64().unwrap()).collect();
    assert!(scores.is_sorted_by(|a, b| a >= b), "best first, for programs that sort by score: {scores:?}");
    assert_eq!(v["unresponsive_engines"], serde_json::json!([]));
    assert_eq!(s.calls("wikipedia"), 1);

    // As Odysseus asks: its engines and plain language are ignored, and the
    // cache is shared with the page.
    let odysseus = "/search?q=rust&format=json&language=en&safesearch=1&categories=general&engines=google%2Cbrave";
    assert_eq!(parsed(&b.get(odysseus).await)["results"], v["results"]);
    assert!(b.get("/search?q=rust").await.body.contains("rust-lang.org"));
    assert_eq!(s.calls("wikipedia"), 1, "one search for all three");

    // Images: nothing, and nobody is asked.
    let v = parsed(&b.get("/search?q=cats&format=json&categories=images").await);
    assert_eq!(v["results"], serde_json::json!([]));
    assert_eq!(s.calls("wikipedia"), 1);

    // A bang is no redirect here; no query is an error, in JSON.
    assert_eq!(b.get("/search?q=%21w+rust&format=json").await.status, StatusCode::OK);
    let r = b.get("/search?q=&format=json").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(parsed(&r)["error"], "no query");

    // A source that fails is named.
    s.set("mwmbl", Mode::Status(500, "down".into()));
    let v = parsed(&b.get("/search?q=another&format=json").await);
    assert_eq!(v["unresponsive_engines"], serde_json::json!([["mwmbl", "unavailable"]]));
    db.drop().await;
}

#[tokio::test]
async fn json_keeps_the_access_mode_site_rules_and_rate_limit() {
    let Some((db, s)) = setup(Access::Closed).await else { return };
    db.person("admin@example.org", Role::Admin).await;
    let r = Browser::new(db.app()).get("/search?q=rust&format=json").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert!(parsed(&r)["error"].as_str().unwrap().contains("account"));
    assert_eq!(s.calls("wikipedia"), 0);
    let mut a = Browser::signed_in(db.app(), "admin@example.org").await;
    let r = a.post("/admin/sites/rules", &[("domain", "rust-lang.org"), ("rule", "block")]).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let r = a.get("/search?q=rust&format=json").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(!r.body.contains("https://rust-lang.org/") && r.body.contains("wikipedia.org"), "{}", r.body);
    db.drop().await;

    let Some((db, _s)) = setup(Access::Open).await else { return };
    let mut b = Browser::new(db.app());
    for i in 0..30 {
        assert_eq!(b.get(&format!("/search?q=query+{i}&format=json")).await.status, StatusCode::OK, "search {i}");
    }
    let r = b.get("/search?q=one+more&format=json").await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(parsed(&r)["error"].is_string());
    assert_eq!(b.get("/search?q=query+3&format=json").await.status, StatusCode::OK, "cached ones stay free");
    db.drop().await;
}

#[tokio::test]
async fn anonymous_fresh_searches_are_rate_limited() {
    let Some((db, s)) = setup(Access::Open).await else { return };
    let mut b = Browser::new(db.app());
    for i in 0..30 {
        let r = b.get(&format!("/search?q=query+{i}")).await;
        assert_eq!(r.status, StatusCode::OK, "search {i}");
    }
    let r = b.get("/search?q=one+more").await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(r.body.contains("Slow down a little"));
    // HTMX would not swap a 429: boosted requests get the page with a 200.
    let r = b.htmx_get("/search?q=one+more", "body").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("Slow down a little"));
    // Cached searches stay free.
    assert_eq!(b.get("/search?q=query+3").await.status, StatusCode::OK);
    let calls = s.calls("wikipedia");
    // Accounts are not limited.
    db.person("ann@example.org", Role::User).await;
    let mut ann = Browser::signed_in(db.app(), "ann@example.org").await;
    assert_eq!(ann.get("/search?q=signed+in").await.status, StatusCode::OK);
    assert_eq!(s.calls("wikipedia"), calls + 1);
    db.drop().await;
}

#[tokio::test]
async fn more_results_returns_just_the_list() {
    let Some((db, _s)) = setup(Access::Open).await else { return };
    let mut b = Browser::new(db.app());
    let r = b.get("/search?q=rust+lang").await;
    assert!(r.body.contains(r#"id="more-2""#));
    assert!(r.body.contains(r#"hx-get="/search?q=rust+lang&amp;p=2""#), "{}", r.body);
    let r = b.htmx_get("/search?q=rust+lang&p=2", "more-2").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(!r.body.contains("<html") && r.body.contains(r#"<ol class="results""#), "{}", r.body);
    assert!(r.body.contains(r#"id="more-3""#));
    db.drop().await;
}

#[tokio::test]
async fn admin_manages_keys_without_ever_showing_them() {
    let Some((db, s)) = setup(Access::Open).await else { return };
    db.person("admin@example.org", Role::Admin).await;
    db.person("ann@example.org", Role::User).await;
    let mut admin = Browser::signed_in(db.app(), "admin@example.org").await;
    let brave_on = [("enabled", "1"), ("weight", "1"), ("deadline_ms", "1500"), ("budget", "")];

    // Brave needs a key before it can be switched on.
    let r = admin.post("/admin/providers/brave", &brave_on).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.body.contains("needs a key"));
    let r = admin.post("/admin/providers/brave/key", &[("key", "BSA-secret-key-123")]).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(admin.post("/admin/providers/brave", &brave_on).await.status, StatusCode::SEE_OTHER);
    let page = admin.get("/admin/providers").await.body;
    assert!(!page.contains("BSA-secret-key-123"), "write-only");
    assert!(page.contains("Key saved; paste a new one"));
    let sealed: Vec<u8> =
        sqlx::query_scalar("SELECT key_sealed FROM providers WHERE kind = 'brave'").fetch_one(&db.pool).await.unwrap();
    assert!(!String::from_utf8_lossy(&sealed).contains("BSA-secret"), "sealed at rest");

    // The key travels in Brave's header, and Brave's answer is merged in.
    s.set(
        "brave",
        Mode::Answer(
            serde_json::json!({"web": {"results": [{"url": "https://brave-only.example/", "title": "Brave only", "description": "From Brave", "age": "2 days ago"}]}})
                .to_string(),
        ),
    );
    let mut b = Browser::new(db.app());
    let r = b.get("/search?q=rust").await;
    assert_eq!(s.header("brave", "x-subscription-token").as_deref(), Some("BSA-secret-key-123"));
    assert!(r.body.contains("Brave only") && r.body.contains("2 days ago"), "{}", r.body);

    // Test button: an HTMX fragment with the count.
    let r = admin
        .send(
            axum::http::Request::post("/admin/providers/brave/test").header("hx-request", "true"),
            axum::body::Body::empty(),
            None,
        )
        .await;
    assert!(r.body.contains("1 results in"), "{}", r.body);

    // Brave out of credit: spent, shown on the admin page.
    s.set("brave", Mode::Status(429, r#"{"error":{"code":"CREDIT_EXHAUSTED","detail":"no credit"}}"#.into()));
    b.get("/search?q=credit+gone").await;
    assert!(spent_until(&db, "brave").await);
    // A new key clears the mark.
    admin.post("/admin/providers/brave/key", &[("key", "BSA-new")]).await;
    assert!(!spent_until(&db, "brave").await);

    // Removing a required key turns the provider off.
    assert_eq!(admin.post("/admin/providers/brave/key/delete", &[]).await.status, StatusCode::SEE_OTHER);
    let on: bool =
        sqlx::query_scalar("SELECT enabled FROM providers WHERE kind = 'brave'").fetch_one(&db.pool).await.unwrap();
    assert!(!on);

    // Members cannot see or change providers; bad input is refused.
    let mut ann = Browser::signed_in(db.app(), "ann@example.org").await;
    assert_eq!(ann.get("/admin/providers").await.status, StatusCode::FORBIDDEN);
    assert_eq!(ann.post("/admin/providers/wikipedia/reset", &[]).await.status, StatusCode::FORBIDDEN);
    let bad = [("enabled", "1"), ("weight", "9"), ("deadline_ms", "1500"), ("budget", "")];
    assert_eq!(admin.post("/admin/providers/wikipedia", &bad).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(admin.post("/admin/providers/nope/reset", &[]).await.status, StatusCode::NOT_FOUND);
    assert_eq!(admin.post("/admin/providers/wikipedia/key", &[("key", "x")]).await.status, StatusCode::BAD_REQUEST);
    db.drop().await;
}

#[tokio::test]
async fn no_providers_on_says_so() {
    let Some((db, _s)) = setup(Access::Open).await else { return };
    sqlx::query("UPDATE providers SET enabled = false").execute(&db.pool).await.unwrap();
    db.state().engine.reload().await.unwrap();
    let mut b = Browser::new(db.app());
    let r = b.get("/search?q=rust").await;
    assert!(r.body.contains("No search providers are on"));
    db.drop().await;
}

#[tokio::test]
async fn cached_search_is_fast() {
    let Some((db, _s)) = setup(Access::Open).await else { return };
    let mut b = Browser::new(db.app());
    b.get("/search?q=rust").await;
    let mut times = Vec::new();
    for _ in 0..200 {
        let t = Instant::now();
        let r = b.get("/search?q=rust").await;
        times.push(t.elapsed());
        assert_eq!(r.status, StatusCode::OK);
    }
    times.sort();
    let p50 = times[times.len() / 2];
    eprintln!("cached search p50 {p50:?}, p99 {:?}", times[times.len() * 99 / 100]);
    assert!(p50 < Duration::from_millis(5), "p50 {p50:?}");
    db.drop().await;
}
