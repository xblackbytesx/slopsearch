//! M3: the privacy card, the Sources section, egress proxies and site icons,
//! against the stand-in provider server.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::stand_in::{Mode, address, setup};
use common::{Browser, Db};
use slopsearch_server::Access;
use slopsearch_server::auth::Role;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR fake but sniffable";

async fn dismiss(b: &mut Browser) -> common::Resp {
    b.send(Request::post("/privacy/seen").header("hx-request", "true"), Body::empty(), None).await
}

async fn admin(db: &Db) -> Browser {
    db.person("admin@example.org", Role::Admin).await;
    Browser::signed_in(db.app(), "admin@example.org").await
}

#[tokio::test]
async fn anonymous_card_shows_until_dismissed_and_settings_keep_the_text() {
    let Some((db, _s)) = setup(Access::Open).await else { return };
    let mut b = Browser::new(db.app());
    let home = b.get("/").await.body;
    assert!(home.contains(r#"id="privacy-card""#), "{home}");
    assert!(home.contains("<strong>Free, independent indexes:</strong> Marginalia, Mwmbl, Wikipedia"));
    assert!(home.contains("this server&#39;s address") || home.contains("this server's address"));
    assert!(!home.contains("Paid, independent") && !home.contains("Site icons are fetched"));
    assert!(b.get("/search?q=rust").await.body.contains(r#"id="privacy-card""#));

    let r = dismiss(&mut b).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.is_empty(), "HTMX swaps the card away");
    assert!(b.cookies.contains_key("slopsearch_prefs"));
    assert!(!b.get("/").await.body.contains("privacy-card"));
    assert!(!b.get("/search?q=rust").await.body.contains("privacy-card"));
    // Settings always show the same text; saving preferences keeps the card away.
    let settings = b.get("/settings").await.body;
    assert!(settings.contains(r#"id="sources""#) && settings.contains("Marginalia, Mwmbl, Wikipedia"));
    let form = [("theme", "dark"), ("safe_search", "moderate"), ("region", "all"), ("ai", "auto")];
    assert_eq!(b.post("/settings", &form).await.status, StatusCode::SEE_OTHER);
    assert!(!b.get("/").await.body.contains("privacy-card"));

    // Without JavaScript: back home.
    let mut plain = Browser::new(db.app());
    let r = plain.post("/privacy/seen", &[]).await;
    assert_eq!((r.status, r.location()), (StatusCode::SEE_OTHER, "/"));
    db.drop().await;
}

#[tokio::test]
async fn accounts_remember_the_card_and_it_follows_the_providers() {
    let Some((db, _s)) = setup(Access::Open).await else { return };
    let mut a = admin(&db).await;
    // Brave and Mojeek on: both classes listed, Brave's logs named.
    for kind in ["brave", "mojeek"] {
        a.post(&format!("/admin/providers/{kind}/key"), &[("key", "k-123")]).await;
        let r = a
            .post(
                &format!("/admin/providers/{kind}"),
                &[("enabled", "1"), ("weight", "1"), ("deadline_ms", "1500"), ("budget", "")],
            )
            .await;
        assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    }
    let home = a.get("/").await.body;
    assert!(home.contains("<strong>Free, independent indexes:</strong> Brave, Marginalia, Mwmbl, Wikipedia"), "{home}");
    assert!(home.contains("<strong>Paid, independent indexes:</strong> Mojeek"));
    assert!(home.contains("Brave keeps query logs for 90 days"));

    assert_eq!(dismiss(&mut a).await.status, StatusCode::OK);
    assert!(!a.cookies.contains_key("slopsearch_prefs"), "accounts keep it server-side");
    let mut again = Browser::signed_in(db.app(), "admin@example.org").await;
    assert!(!again.get("/").await.body.contains("privacy-card"), "remembered in the account");
    assert!(Browser::new(db.app()).get("/").await.body.contains("privacy-card"), "not for anyone else");

    // Nothing enabled: no card (there is nothing to explain yet).
    sqlx::query("UPDATE providers SET enabled = false").execute(&db.pool).await.unwrap();
    db.state().engine.reload().await.unwrap();
    assert!(!Browser::new(db.app()).get("/").await.body.contains("privacy-card"));
    db.drop().await;
}

#[tokio::test]
async fn egress_proxy_carries_the_traffic_and_never_falls_back() {
    let Some((db, s)) = setup(Access::Open).await else { return };
    let mut a = admin(&db).await;
    for bad in ["gluetun:1080", "ftp://x:21", "http://x:1/path"] {
        let r = a.post("/admin/providers/wikipedia/proxy", &[("proxy", bad)]).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    // The stand-in doubles as an HTTP proxy; credentials never shown back.
    let proxy = address(&db).replace("http://", "http://user:pw-secret@");
    let r = a.post("/admin/providers/wikipedia/proxy", &[("proxy", &proxy)]).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let page = a.get("/admin/providers").await.body;
    assert!(!page.contains("pw-secret") && !page.contains("user:"), "credentials stay hidden");
    assert!(page.contains(&format!("<code>{}</code>", address(&db))), "{page}");
    let sealed: Vec<u8> = sqlx::query_scalar("SELECT proxy_sealed FROM providers WHERE kind = 'wikipedia'")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert!(!String::from_utf8_lossy(&sealed).contains("pw-secret"), "sealed at rest");

    let mut b = Browser::new(db.app());
    let r = b.get("/search?q=proxied").await;
    assert!(r.body.contains("Rust (programming language)"));
    assert!(s.via_proxy("wikipedia"), "Wikipedia went through the proxy");
    assert!(!s.via_proxy("mwmbl"), "the others go direct");
    let settings = b.get("/settings").await.body;
    assert!(settings.contains("for Wikipedia, a proxy"), "Sources says so: {settings}");
    assert!(r.body.contains("Private by design"), "the results page has the short note");
    assert_eq!(s.header("wikipedia", "proxy-authorization").as_deref(), Some("Basic dXNlcjpwdy1zZWNyZXQ="));

    // A dead proxy fails the provider; it is never asked directly instead.
    a.post("/admin/providers/wikipedia/proxy", &[("proxy", "http://127.0.0.1:9")]).await;
    let calls = s.calls("wikipedia");
    let r = b.get("/search?q=dead+proxy").await;
    assert_eq!(s.calls("wikipedia"), calls, "no direct fallback");
    // The stats panel says so (M8; the old line is for people who hide it).
    let row = common::stats_row(&r.body, "Wikipedia");
    assert!(row.contains("unavailable, after") || row.contains("unavailable, at once"), "{row}");

    // Removed: direct again.
    assert_eq!(a.post("/admin/providers/wikipedia/proxy/delete", &[]).await.status, StatusCode::SEE_OTHER);
    b.get("/search?q=direct+again").await;
    assert_eq!(s.calls("wikipedia"), calls + 1);
    assert!(!s.via_proxy("wikipedia"));
    db.drop().await;
}

#[tokio::test]
async fn site_icons_are_off_by_default_and_guarded_when_on() {
    let Some((db, s)) = setup(Access::Open).await else { return };
    s.set("icon-src", Mode::Bytes(PNG.to_vec()));
    let mut b = Browser::new(db.app());
    let r = b.get("/search?q=rust").await;
    assert!(!r.body.contains("site-icon"), "off by default");
    assert_eq!(b.get("/icon/en.wikipedia.org").await.status, StatusCode::NOT_FOUND);

    let mut a = admin(&db).await;
    assert_eq!(a.post("/admin/privacy", &[("favicons", "1")]).await.status, StatusCode::SEE_OTHER);
    assert!(a.get("/admin/providers").await.body.contains(r#"name="favicons" value="1" checked"#));
    // Hosts must come from a results page first.
    assert_eq!(b.get("/icon/rust-lang.org").await.status, StatusCode::NOT_FOUND);
    let r = b.get("/search?q=rust+icons").await;
    assert!(r.body.contains(r#"<img class="site-icon" src="/icon/en.wikipedia.org""#), "{}", r.body);
    assert!(b.get("/settings").await.body.contains("Site icons are fetched by this server too"));

    let icon = b.get("/icon/en.wikipedia.org").await;
    assert_eq!(icon.status, StatusCode::OK);
    assert_eq!(icon.headers["content-type"], "image/png");
    assert_eq!(icon.headers["cache-control"], "public, max-age=604800");
    assert_eq!(s.calls("icon-src"), 1);
    b.get("/icon/en.wikipedia.org").await;
    assert_eq!(s.calls("icon-src"), 1, "cached");

    // Never an open proxy: unknown hosts, IP literals, local names.
    for path in ["/icon/example.com", "/icon/127.0.0.1", "/icon/localhost", "/icon/metadata.internal"] {
        assert_eq!(b.get(path).await.status, StatusCode::NOT_FOUND, "{path}");
    }

    // SVG (script-capable) and oversize answers get our own tile.
    s.set("icon-src", Mode::Answer("<svg xmlns='http://www.w3.org/2000/svg' onload='alert(1)'/>".into()));
    let r = b.get("/icon/rust-lang.org").await;
    assert_eq!(r.headers["content-type"], "image/svg+xml");
    assert!(r.body.contains(">R</text>") && !r.body.contains("onload"), "{}", r.body);
    s.set("icon-src", Mode::Bytes([PNG, &vec![0u8; 70 * 1024]].concat()));
    let r = b.get("/icon/doc.rust-lang.org").await;
    assert!(r.body.contains(">D</text>"), "oversize: the tile");

    // Off again: icons gone at once.
    a.post("/admin/privacy", &[]).await;
    assert_eq!(b.get("/icon/en.wikipedia.org").await.status, StatusCode::NOT_FOUND);
    assert!(!b.get("/search?q=rust+icons").await.body.contains("site-icon"));
    db.drop().await;
}
