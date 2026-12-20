//! M8: the search stats panel, the collector and Admin > Stats, against the
//! stand-in providers.

mod common;

use std::time::Duration;

use axum::http::StatusCode;
use common::stand_in::{Mode, marginalia, setup};
use common::{Browser, Db, stats_row as row};
use slopsearch_server::Access;
use slopsearch_server::auth::Role;

/// Marginalia stalls past a 200 ms deadline, Mwmbl errors, Wikipedia answers.
async fn troubled(db: &Db, s: &common::stand_in::StandIn) -> Browser {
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
    s.set("mwmbl", Mode::Status(500, "boom".into()));
    admin
}

#[tokio::test]
async fn the_panel_shows_every_source_in_words_and_cached_pages_keep_their_numbers() {
    let Some((db, s)) = setup(Access::Open).await else { return };
    troubled(&db, &s).await;
    let mut b = Browser::new(db.app());
    let r = b.get("/search?q=rust").await;
    assert_eq!(r.status, StatusCode::OK);
    let page = &r.body;
    // On by default, closed by default, in the side column.
    assert!(page.contains(r#"<div class="serp-side">"#), "{page}");
    assert!(page.contains(r#"<details class="stats" data-stats>"#), "{page}");
    assert!(page.contains("Answered in "));
    assert!(page.contains("1 of 3 sources answered"));
    assert!(page.contains(r#"class="glyph trouble""#), "a trouble marker beside the count");
    // Every state in words, with its glyph label; fastest answers first.
    let wiki = row(page, "Wikipedia");
    assert!(wiki.contains("2 results · ") && wiki.contains("in the top 2"), "{wiki}");
    assert!(wiki.contains(r#"class="fill""#) && wiki.contains(r#"class="deadline""#), "{wiki}");
    let slow = row(page, "Marginalia");
    assert!(slow.contains("timed out") && slow.contains("no answer within its 200 ms deadline"), "{slow}");
    assert!(slow.contains("url(#hatch-slow)"), "{slow}");
    let failed = row(page, "Mwmbl");
    assert!(failed.contains("unavailable, after ") || failed.contains("unavailable, at once"), "{failed}");
    assert!(failed.contains("url(#hatch-error)"), "{failed}");
    let at = |n: &str| page.find(&format!("<span class=\"stats-source\">{n}</span>")).unwrap();
    assert!(at("Wikipedia") < at("Marginalia") && at("Marginalia") < at("Mwmbl"), "fastest first, then by outcome");
    assert!(page.contains("Server time "));
    // The panel says it, so the old line does not.
    assert!(!page.contains("Not every source answered"), "{page}");
    // Visitors get no admin link.
    assert!(!page.contains("/admin/stats"));
    let timing = r.headers.get("server-timing").and_then(|v| v.to_str().ok()).unwrap().to_string();
    assert!(
        timing.starts_with("search;desc=\"providers and merge\";dur=") && timing.contains("server;dur="),
        "{timing}"
    );

    // From the cache: the first search's numbers, said as such.
    let r = b.get("/search?q=rust").await;
    assert!(r.body.contains("Cached just now"), "{}", r.body);
    assert!(r.body.contains("Served from the cache in ") && r.body.contains("first searched in "));
    assert!(row(&r.body, "Marginalia").contains("timed out"));
    let timing = r.headers.get("server-timing").and_then(|v| v.to_str().ok()).unwrap();
    assert!(timing.starts_with("server;dur="), "{timing}");
    db.drop().await;
}

#[tokio::test]
async fn hiding_the_line_brings_the_old_one_back_and_the_panel_remembers_open() {
    let Some((db, s)) = setup(Access::Open).await else { return };
    let mut admin = troubled(&db, &s).await;
    // Admins get the link to the Stats page.
    assert!(admin.get("/search?q=rust").await.body.contains(r#"<a href="/admin/stats">Provider stats</a>"#));

    let mut b = Browser::new(db.app());
    let r = b.post("/prefs/stats", &[("open", "1")]).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert!(b.cookies.contains_key("slopsearch_prefs"), "anonymous: kept in the cookie");
    let page = b.get("/search?q=rust").await.body;
    assert!(page.contains(r#"<details class="stats" data-stats open>"#), "{page}");
    // Saving Settings keeps the open state; the checkbox shows the line.
    let settings = b.get("/settings").await.body;
    assert!(settings.contains(r#"name="show_stats" value="1" checked"#), "{settings}");
    let form = [("theme", "auto"), ("safe_search", "moderate"), ("region", "all"), ("ai", "auto")];
    assert_eq!(b.post("/settings", &form).await.status, StatusCode::SEE_OTHER);
    let page = b.get("/search?q=rust").await.body;
    assert!(!page.contains("data-stats"), "line hidden: no panel");
    assert!(page.contains("Not every source answered"), "{page}");
    let mut on = form.to_vec();
    on.push(("show_stats", "1"));
    b.post("/settings", &on).await;
    let page = b.get("/search?q=rust").await.body;
    assert!(page.contains(r#"<details class="stats" data-stats open>"#), "still open: {page}");

    // Accounts keep it in their preferences.
    let r = admin.post("/prefs/stats", &[("open", "1")]).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let open: bool = sqlx::query_scalar("SELECT (prefs->>'w')::boolean FROM users WHERE email = 'admin@example.org'")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert!(open);
    db.drop().await;
}

#[tokio::test]
async fn the_collector_counts_once_per_fan_out_and_the_stats_page_sums_it() {
    let Some((db, s)) = setup(Access::Open).await else { return };
    let mut admin = troubled(&db, &s).await;
    let mut b = Browser::new(db.app());
    b.get("/search?q=rust").await;
    b.get("/search?q=rust").await; // cached
    b.get("/search?q=cargo").await;
    db.state().stats.flush().await.unwrap();

    let (fresh, cached, unanswered, took): (i32, i32, i32, Vec<i32>) =
        sqlx::query_as("SELECT fresh, cached, unanswered, took FROM stats_search_daily")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!((fresh, cached, unanswered), (2, 1, 0));
    assert_eq!(took.iter().sum::<i32>(), 2, "one search time per fresh search");
    let rows: Vec<(String, i32, i32, i32, i32, Vec<i32>)> = sqlx::query_as(
        "SELECT kind, asked, answered, timed_out, failed, latency FROM stats_provider_daily ORDER BY kind",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    let get = |k: &str| rows.iter().find(|r| r.0 == k).unwrap_or_else(|| panic!("{k}: {rows:?}")).clone();
    let w = get("wikipedia");
    assert_eq!((w.1, w.2, w.3, w.4), (2, 2, 0, 0));
    assert_eq!(w.5.iter().sum::<i32>(), 2, "answered calls in the latency histogram");
    let m = get("marginalia");
    assert_eq!((m.1, m.2, m.3), (2, 0, 2));
    assert_eq!(m.5.iter().sum::<i32>(), 0, "timeouts stay out of the latency histogram");
    assert_eq!(get("mwmbl").4, 2);
    // Nothing that could name a search or a person is stored.
    let text: String = sqlx::query_scalar("SELECT string_agg(t::text, ' ') FROM (SELECT * FROM stats_search_daily) t")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert!(!text.contains("rust") && !text.contains("cargo"));

    // A later flush adds to the same day, histograms element by element.
    b.get("/search?q=serde").await;
    let r = admin.get("/admin/stats").await; // flushes first
    assert_eq!(r.status, StatusCode::OK);
    let (fresh, took): (i32, Vec<i32>) =
        sqlx::query_as("SELECT fresh, took FROM stats_search_daily").fetch_one(&db.pool).await.unwrap();
    assert_eq!((fresh, took.iter().sum::<i32>()), (3, 3));

    let page = &r.body;
    assert!(page.contains(r#"aria-current="page">Stats</a>"#), "{page}");
    assert!(page.contains(r#"<p class="tile-value">4</p>"#), "4 searches: {page}");
    assert!(page.contains("25%"), "1 of 4 from the cache");
    assert!(page.contains("<h3 id=\"src-") && page.contains(">Wikipedia</h3>"));
    assert!(page.contains("100% timed out"), "Marginalia: {page}");
    assert!(page.contains(r#"<circle class="median""#), "a median dot for Wikipedia");
    assert!(page.contains("No AI answers in this period yet."));
    for days in ["7", "30"] {
        let r = admin.get(&format!("/admin/stats?days={days}")).await;
        assert!(r.body.contains(&format!("href=\"/admin/stats?days={days}\" aria-current=\"page\"")), "{days}");
    }

    // Admins only.
    let r = b.get("/admin/stats").await;
    assert_ne!(r.status, StatusCode::OK);
    db.drop().await;
}

#[tokio::test]
async fn old_days_are_swept() {
    let Some((db, _s)) = setup(Access::Open).await else { return };
    sqlx::query("INSERT INTO stats_search_daily (day, fresh) VALUES (CURRENT_DATE - 91, 5), (CURRENT_DATE - 3, 7)")
        .execute(&db.pool)
        .await
        .unwrap();
    assert_eq!(db.state().stats.sweep().await.unwrap(), 1);
    let left: Vec<i32> = sqlx::query_scalar("SELECT fresh FROM stats_search_daily").fetch_all(&db.pool).await.unwrap();
    assert_eq!(left, [7]);
    db.drop().await;
}
