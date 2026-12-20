//! Access modes, preferences, accounts, the web guard and every page. Needs
//! `SLOPSEARCH_TEST_DATABASE_URL`; skipped when unset.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{Browser, Db, PASSWORD};
use slopsearch_server::Access;
use slopsearch_server::auth::Role;

#[tokio::test]
async fn open_instance_searches_anonymously() {
    let Some(db) = Db::new().await else { return };
    let mut b = Browser::new(db.app());

    let r = b.get("/").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("data-search-input") && r.body.contains("autofocus"));
    assert!(r.body.contains("href=\"/login\""), "open instances offer an optional sign-in");
    let csp = r.headers.get("content-security-policy").unwrap().to_str().unwrap();
    assert!(csp.contains("script-src 'self'") && !csp.contains("unsafe"), "{csp}");
    assert_eq!(r.headers.get("referrer-policy").unwrap(), "same-origin");
    assert_eq!(r.headers.get("cache-control").unwrap(), "private, no-cache");

    let r = b.get("/search?q=%20%20rust%20%20%20axum%20").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("<title>rust axum · slopsearch</title>"), "normalized query in the title");
    assert!(r.body.contains("value=\"rust axum\""), "query kept in the box");
    assert!(!r.body.contains(" autofocus"), "no keyboard pop-up over the results on phones");

    for empty in ["/search?q=%20%20", "/search", "/search?q="] {
        let r = b.get(empty).await;
        assert_eq!((r.status, r.location()), (StatusCode::SEE_OTHER, "/"), "{empty}");
    }
    assert!(b.cookies.is_empty(), "searching sets no cookie: {:?}", b.cookies);
    let people: i64 = sqlx::query_scalar("SELECT count(*) FROM users").fetch_one(&db.pool).await.unwrap();
    assert_eq!(people, 0);
    db.drop().await;
}

#[tokio::test]
async fn queries_are_escaped() {
    let Some(db) = Db::new().await else { return };
    let mut b = Browser::new(db.app());
    let r = b.get("/search?q=%3Cscript%3Ealert(1)%3C%2Fscript%3E%22%3E").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(!r.body.contains("<script>alert"), "raw markup in the page");
    assert!(r.body.contains("&#60;script&#62;alert(1)&#60;"), "escaped, not dropped");
    db.drop().await;
}

#[tokio::test]
async fn opensearch_and_assets() {
    let Some(db) = Db::new().await else { return };
    let mut b = Browser::new(db.app());
    let r = b.get("/opensearch.xml").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(
        r.headers.get("content-type").unwrap().to_str().unwrap().starts_with("application/opensearchdescription+xml")
    );
    assert!(r.body.contains(r#"template="http://search.test/search?q={searchTerms}""#), "{}", r.body);

    for path in ["/static/app.css", "/static/app.js", "/static/htmx.min.js", "/favicon.svg"] {
        let r = b.get(path).await;
        assert_eq!(r.status, StatusCode::OK, "{path}");
        let etag = r.headers.get("etag").unwrap().to_str().unwrap().to_string();
        let r304 = b.send(Request::get(path).header("if-none-match", &etag), Body::empty(), None).await;
        assert_eq!(r304.status, StatusCode::NOT_MODIFIED, "{path}");
    }
    db.drop().await;
}

#[tokio::test]
async fn anonymous_preferences_live_in_a_cookie_only() {
    let Some(db) = Db::new().await else { return };
    let mut b = Browser::new(db.app());
    let r = b.get("/settings").await;
    assert!(r.body.contains("cookie in this browser only"));

    let form = [("theme", "dark"), ("safe_search", "strict"), ("region", "nl-nl"), ("new_tab", "1"), ("ai", "always")];
    let r = b.post("/settings", &form).await;
    assert_eq!((r.status, r.location()), (StatusCode::SEE_OTHER, "/settings?saved=prefs"));
    let sc = r.headers.get("set-cookie").unwrap().to_str().unwrap();
    assert!(sc.starts_with("slopsearch_prefs=") && sc.contains("HttpOnly") && sc.contains("SameSite=Lax"), "{sc}");

    let r = b.get("/settings?saved=prefs").await;
    assert!(r.body.contains("data-theme=\"dark\""));
    assert!(r.body.contains("value=\"nl-nl\" selected"));
    assert!(r.body.contains("value=\"strict\" checked") && r.body.contains("value=\"always\" checked"));
    assert!(r.body.contains("Preferences saved."));

    let r = b.post("/settings", &[("theme", "neon"), ("safe_search", "off"), ("region", "all"), ("ai", "auto")]).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.body.contains("unknown theme"));

    b.cookies.insert("slopsearch_prefs".into(), "garbage!".into());
    assert!(b.get("/").await.body.contains("data-theme=\"auto\""), "tampered cookie gives the defaults");

    let people: i64 = sqlx::query_scalar("SELECT count(*) FROM users").fetch_one(&db.pool).await.unwrap();
    assert_eq!(people, 0, "nothing stored server-side");
    db.drop().await;
}

#[tokio::test]
async fn signed_in_preferences_follow_the_account() {
    let Some(db) = Db::new().await else { return };
    db.person("ada@example.com", Role::User).await;
    let mut b = Browser::signed_in(db.app(), "ada@example.com").await;
    let r = b
        .post("/settings", &[("theme", "light"), ("safe_search", "off"), ("region", "all"), ("ai", "on_request")])
        .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert!(!b.cookies.contains_key("slopsearch_prefs"), "no cookie when signed in");
    let stored: serde_json::Value = sqlx::query_scalar("SELECT prefs FROM users WHERE email = 'ada@example.com'")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(stored["t"], "light");
    assert_eq!(stored["a"], "on_request");

    let mut other = Browser::signed_in(db.app(), "ada@example.com").await;
    let r = other.get("/search?q=x").await;
    assert!(r.body.contains("data-theme=\"light\""), "another browser sees the same preferences");
    assert!(!r.body.contains("href=\"/login\""));
    assert!(other.get("/settings").await.body.contains("Saved in your account"));
    db.drop().await;
}

#[tokio::test]
async fn closed_instance_needs_an_account() {
    let Some(db) = Db::with_access(Access::Closed).await else { return };
    db.person("ada@example.com", Role::User).await;
    let mut b = Browser::new(db.app());
    for path in ["/", "/search?q=secret", "/settings"] {
        let r = b.get(path).await;
        assert_eq!((r.status, r.location()), (StatusCode::SEE_OTHER, "/login"), "{path}");
    }
    let r = b.send(Request::get("/search?q=x").header("hx-request", "true"), Body::empty(), None).await;
    assert_eq!(r.headers.get("hx-redirect").unwrap(), "/login");
    let r = b.post("/settings", &[("theme", "dark"), ("safe_search", "off"), ("region", "all"), ("ai", "auto")]).await;
    assert_eq!(r.location(), "/login");
    assert!(!b.cookies.contains_key("slopsearch_prefs"));
    for path in ["/login", "/opensearch.xml", "/static/app.css", "/healthz"] {
        assert_eq!(b.get(path).await.status, StatusCode::OK, "{path} stays public");
    }
    assert!(b.get("/login").await.body.contains("This search engine is private"));

    let mut b = Browser::signed_in(db.app(), "ada@example.com").await;
    let r = b.get("/search?q=hello").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(!r.body.contains("href=\"/login\""));
    db.drop().await;
}

#[tokio::test]
async fn login_logout_and_throttling() {
    let Some(db) = Db::new().await else { return };
    db.person("admin@example.com", Role::Admin).await;
    let mut b = Browser::signed_in(db.app(), "admin@example.com").await;
    let token = b.session().unwrap().clone();
    assert!(token.starts_with("sss_"), "{token}");
    assert!(b.get("/").await.body.contains("href=\"/admin\""));

    let r = b.post("/logout", &[]).await;
    assert_eq!((r.status, r.location()), (StatusCode::SEE_OTHER, "/"));
    assert!(b.session().is_none());
    b.cookies.insert("slopsearch_session".into(), token);
    assert_eq!(b.get("/admin/people").await.location(), "/login", "an ended session stays ended");

    let mut b = Browser::new(db.app());
    let r = b.post("/login", &[("email", "nobody@example.com"), ("password", PASSWORD)]).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    for _ in 0..slopsearch_server::limits::PER_ACCOUNT + 1 {
        let r = b.post("/login", &[("email", "admin@example.com"), ("password", "guess guess guess")]).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    }
    let r = b.post("/login", &[("email", "Admin@Example.com"), ("password", PASSWORD)]).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "even the right password waits out the block");
    assert!(b.session().is_none());
    db.drop().await;
}

#[tokio::test]
async fn cross_site_writes_are_refused() {
    let Some(db) = Db::new().await else { return };
    db.person("admin@example.com", Role::Admin).await;
    let mut b = Browser::signed_in(db.app(), "admin@example.com").await;
    for path in ["/admin/invites", "/settings", "/logout"] {
        let r = b
            .send(
                Request::post(path).header("content-type", "application/x-www-form-urlencoded"),
                Body::from("role=admin&note=x&theme=dark&safe_search=off&region=all&ai=auto"),
                Some("https://evil.example"),
            )
            .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{path}");
    }
    let invites: i64 = sqlx::query_scalar("SELECT count(*) FROM invites").fetch_one(&db.pool).await.unwrap();
    assert_eq!(invites, 0);
    let r = b.send(Request::get("/settings"), Body::empty(), Some("https://evil.example")).await;
    assert_eq!(r.status, StatusCode::OK, "reads are fine, and still signed in");
    assert!(r.body.contains("admin@example.com"));
    db.drop().await;
}

#[tokio::test]
async fn invites_are_single_use_and_admin_only() {
    let Some(db) = Db::new().await else { return };
    db.person("admin@example.com", Role::Admin).await;
    db.person("user@example.com", Role::User).await;

    let mut user = Browser::signed_in(db.app(), "user@example.com").await;
    assert_eq!(user.get("/admin/people").await.status, StatusCode::FORBIDDEN);
    assert_eq!(user.post("/admin/invites", &[("role", "admin"), ("note", "")]).await.status, StatusCode::FORBIDDEN);
    assert!(!user.get("/").await.body.contains("href=\"/admin\""));

    let mut admin = Browser::signed_in(db.app(), "admin@example.com").await;
    let r = admin.post("/admin/invites", &[("role", "user"), ("note", "Grace")]).await;
    assert_eq!(r.status, StatusCode::OK);
    let start = r.body.find("http://search.test/invite/").unwrap();
    let link = &r.body[start..];
    let path = link[..link.find('<').unwrap()].trim_start_matches("http://search.test").to_string();
    assert!(admin.get("/admin/people").await.body.contains("Grace"));

    let mut guest = Browser::new(db.app());
    assert_eq!(guest.get(&path).await.status, StatusCode::OK);
    let form = [("email", "grace@example.com"), ("name", "Grace"), ("password", PASSWORD), ("password2", PASSWORD)];
    let r = guest.post(&path, &form).await;
    assert_eq!((r.status, r.location()), (StatusCode::SEE_OTHER, "/"));
    assert!(guest.session().is_some(), "signed in right away");

    let mut late = Browser::new(db.app());
    assert_eq!(late.get(&path).await.status, StatusCode::NOT_FOUND);
    let r = late
        .post(&path, &[("email", "x@example.com"), ("name", ""), ("password", PASSWORD), ("password2", PASSWORD)])
        .await;
    assert!(r.body.contains("used up or has expired"));
    assert_eq!(late.get("/invite/ssi_forged").await.status, StatusCode::NOT_FOUND);
    db.drop().await;
}

#[tokio::test]
async fn admins_cannot_lock_everyone_out() {
    let Some(db) = Db::new().await else { return };
    let me = db.person("admin@example.com", Role::Admin).await;
    let other = db.person("user@example.com", Role::User).await;
    let mut admin = Browser::signed_in(db.app(), "admin@example.com").await;
    let r = admin.post(&format!("/admin/people/{me}/role"), &[("role", "user")]).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.body.contains("only admin"));
    assert_eq!(admin.post(&format!("/admin/people/{me}/disable"), &[]).await.status, StatusCode::BAD_REQUEST);

    let mut user = Browser::signed_in(db.app(), "user@example.com").await;
    assert_eq!(admin.post(&format!("/admin/people/{other}/disable"), &[]).await.status, StatusCode::SEE_OTHER);
    let r = user.get("/settings").await;
    assert!(!r.body.contains("user@example.com"), "disabled: the session is gone");
    let r = user.post("/login", &[("email", "user@example.com"), ("password", PASSWORD)]).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    db.drop().await;
}

#[tokio::test]
async fn password_change_needs_the_current_one() {
    let Some(db) = Db::new().await else { return };
    db.person("ada@example.com", Role::User).await;
    let mut a = Browser::signed_in(db.app(), "ada@example.com").await;
    let mut other = Browser::signed_in(db.app(), "ada@example.com").await;
    let new = "a brand new passphrase";
    let r =
        a.post("/settings/password", &[("current", "wrong wrong wrong"), ("password", new), ("password2", new)]).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = a.post("/settings/password", &[("current", PASSWORD), ("password", new), ("password2", new)]).await;
    assert_eq!(r.location(), "/settings?saved=password");
    assert!(a.get("/settings").await.body.contains("ada@example.com"), "this browser stays signed in");
    assert!(!other.get("/settings").await.body.contains("ada@example.com"), "other browsers are signed out");
    db.drop().await;
}
