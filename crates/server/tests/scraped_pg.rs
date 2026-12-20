//! M5: scraped sources (Bing, DuckDuckGo) against the stand-in, serving the
//! recorded result pages and DuckDuckGo's recorded bot check.

mod common;

use axum::http::StatusCode;
use common::stand_in::{Mode, setup};
use common::{Browser, Db};
use slopsearch_server::Access;
use slopsearch_server::auth::Role;

const DDG: &str = include_str!("../../core/fixtures/duckduckgo.html");
const DDG_CHECK: &str = include_str!("../../core/fixtures/duckduckgo_challenge.html");
const BING: &str = include_str!("../../core/fixtures/bing.html");

async fn turn_on(db: &Db, admin: &mut Browser, kind: &str) {
    let r = admin
        .post(
            &format!("/admin/providers/{kind}"),
            &[("enabled", "1"), ("weight", "0.9"), ("deadline_ms", "1500"), ("budget", "")],
        )
        .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let on: bool = sqlx::query_scalar("SELECT enabled FROM providers WHERE kind = $1")
        .bind(kind)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert!(on);
}

#[tokio::test]
async fn scraped_sources_are_off_until_the_admin_turns_them_on() {
    let Some((db, s)) = setup(Access::Open).await else { return };
    s.set("duckduckgo", Mode::Answer(DDG.into()));
    s.set("bing", Mode::Answer(BING.into()));
    let mut b = Browser::new(db.app());
    let r = b.get("/search?q=rust+programming+language").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!((s.calls("duckduckgo"), s.calls("bing")), (0, 0), "off on a fresh install");
    assert!(!r.body.contains("Scraped"));

    db.person("admin@example.org", Role::Admin).await;
    let mut admin = Browser::signed_in(db.app(), "admin@example.org").await;
    let page = admin.get("/admin/providers").await;
    assert!(page.body.contains(">Scraped</span>") && page.body.contains("DuckDuckGo"), "{}", page.body);
    turn_on(&db, &mut admin, "duckduckgo").await;
    turn_on(&db, &mut admin, "bing").await;

    let r = b.get("/search?q=rust+programming+language").await;
    assert_eq!((s.calls("duckduckgo"), s.calls("bing")), (1, 1));
    // Tracker links decoded offline into the real addresses.
    assert!(r.body.contains(r#"href="https://rust-lang.org/learn/get-started/""#), "{}", r.body);
    assert!(!r.body.contains("duckduckgo.com/l/") && !r.body.contains("bing.com/ck/"));
    assert!(r.body.contains("<span>Bing</span>") && r.body.contains("<span>DuckDuckGo</span>"));
    // A browser's User-Agent and language, no cookies, no referrer.
    for kind in ["duckduckgo", "bing"] {
        let ua = s.header(kind, "user-agent").unwrap();
        assert!(ua.starts_with("Mozilla/5.0") && !ua.contains("slopsearch"), "{ua}");
        assert!(s.header(kind, "accept-language").is_some());
        assert_eq!((s.header(kind, "cookie"), s.header(kind, "referer")), (None, None));
    }
    // API providers keep the honest one.
    assert!(s.header("wikipedia", "user-agent").unwrap().starts_with("slopsearch/"));

    // DuckDuckGo gives page 1 only; Bing pages on.
    let _ = b.get("/search?q=rust+programming+language&p=2").await;
    assert_eq!((s.calls("duckduckgo"), s.calls("bing")), (1, 2));

    // The privacy text says what scraping means.
    let settings = b.get("/settings").await;
    assert!(settings.body.contains("Scraped from big search engines:</strong> Bing, DuckDuckGo"), "{}", settings.body);
    assert!(settings.body.contains("Bing and DuckDuckGo are read from their results pages as a browser would"));
    db.drop().await;
}

#[tokio::test]
async fn a_bot_check_rests_the_source_and_reset_brings_it_back() {
    let Some((db, s)) = setup(Access::Open).await else { return };
    db.person("admin@example.org", Role::Admin).await;
    let mut admin = Browser::signed_in(db.app(), "admin@example.org").await;
    turn_on(&db, &mut admin, "duckduckgo").await;
    s.set("duckduckgo", Mode::Status(202, DDG_CHECK.into()));

    let mut b = Browser::new(db.app());
    let r = b.get("/search?q=first+search").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(s.calls("duckduckgo"), 1);
    assert!(r.body.contains("asked for a bot check"), "{}", r.body);
    // The other sources still answered.
    assert!(r.body.contains("wikipedia.org"));

    // Resting: a new search does not ask it again, not even once.
    s.set("duckduckgo", Mode::Answer(DDG.into()));
    let _ = b.get("/search?q=second+search").await;
    let _ = b.get("/search?q=third+search").await;
    assert_eq!(s.calls("duckduckgo"), 1, "never retried while resting");
    let page = admin.get("/admin/providers").await;
    assert!(page.body.contains("Asked for a bot check; resting until"), "{}", page.body);
    assert!(page.body.contains("UTC"));
    let errors: i32 = sqlx::query_scalar("SELECT errors FROM provider_usage WHERE kind = 'duckduckgo'")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(errors, 1);

    // Reset: asked again, and a normal answer clears the mark.
    let r = admin.post("/admin/providers/duckduckgo/reset", &[]).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    let r = b.get("/search?q=fourth+search").await;
    assert_eq!(s.calls("duckduckgo"), 2);
    assert!(r.body.contains("<span>DuckDuckGo</span>"));
    let page = admin.get("/admin/providers").await;
    assert!(!page.body.contains("resting until"));
    db.drop().await;
}

#[tokio::test]
async fn an_unrecognized_page_is_a_failure_not_an_empty_answer() {
    let Some((db, s)) = setup(Access::Open).await else { return };
    db.person("admin@example.org", Role::Admin).await;
    let mut admin = Browser::signed_in(db.app(), "admin@example.org").await;
    turn_on(&db, &mut admin, "bing").await;
    s.set("bing", Mode::Answer("<html><body>A redesigned page</body></html>".into()));
    let r = admin.post("/admin/providers/bing/test", &[]).await;
    assert!(r.body.contains("page layout not recognized"), "{}", r.body);
    db.drop().await;
}
