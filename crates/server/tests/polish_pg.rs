//! M6: bangs, instant answers, site rules (personal and instance-wide) and
//! the infobox, against the stand-in providers.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use common::stand_in::{Mode, setup, summary};
use common::{Browser, Resp};
use slopsearch_server::Access;
use slopsearch_server::auth::Role;

async fn htmx_post(b: &mut Browser, path: &str, body: &str) -> Resp {
    b.send(
        Request::post(path)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header("hx-request", "true"),
        Body::from(body.to_string()),
        None,
    )
    .await
}

#[tokio::test]
async fn bangs_leave_before_any_provider_is_asked() {
    let Some((db, s)) = setup(Access::Open).await else { return };
    let mut b = Browser::new(db.app());
    let r = b.get("/search?q=%21w+G%C3%B6del+%26+Escher").await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(r.location(), "https://en.wikipedia.org/wiki/Special:Search?search=G%C3%B6del%20%26%20Escher");
    assert_eq!(r.headers.get(header::REFERRER_POLICY).unwrap(), "no-referrer");
    assert_eq!(r.headers.get(header::CACHE_CONTROL).unwrap(), "no-store");
    assert_eq!(s.calls("wikipedia"), 0, "no provider asked");
    // At the end too; a boosted search box gets HX-Redirect.
    let r = b.htmx_get("/search?q=serde+%21crates", "body").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers.get("hx-redirect").unwrap(), "https://crates.io/search?q=serde");
    // An unknown bang is an ordinary search.
    let r = b.get("/search?q=%21nosuchbang+rust").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(s.calls("wikipedia"), 1);

    // Admin bangs: new ones, and replacing a built-in.
    db.person("admin@example.org", Role::Admin).await;
    let mut admin = Browser::signed_in(db.app(), "admin@example.org").await;
    let r = admin
        .post("/admin/bangs", &[("trigger", "!Wiki"), ("name", "Our wiki"), ("url", "https://wiki.example.org/?s={q}")])
        .await;
    assert_eq!(r.location(), "/admin/sites?saved=bang#bangs");
    let r = admin
        .post(
            "/admin/bangs",
            &[("trigger", "w"), ("name", "Dutch first"), ("url", "https://nl.wikipedia.org/w/index.php?search={q}")],
        )
        .await;
    assert_eq!(r.location(), "/admin/sites?saved=bang#bangs");
    for (form, err) in [
        (("x", "X", "http://example.org/?q={q}"), "url"),
        (("x", "X", "https://example.org/"), "url-q"),
        (("bad bang", "X", "https://example.org/?q={q}"), "trigger"),
    ] {
        let r = admin.post("/admin/bangs", &[("trigger", form.0), ("name", form.1), ("url", form.2)]).await;
        assert_eq!(r.location(), format!("/admin/sites?error={err}#bangs"));
    }
    assert_eq!(b.get("/search?q=%21wiki+lamp").await.location(), "https://wiki.example.org/?s=lamp");
    assert_eq!(b.get("/search?q=%21w+lamp").await.location(), "https://nl.wikipedia.org/w/index.php?search=lamp");
    let page = admin.get("/admin/sites").await;
    assert!(page.body.contains("<kbd>!wiki</kbd> Our wiki") && page.body.contains("Built-in bangs"));
    admin.post("/admin/bangs/delete", &[("trigger", "w")]).await;
    assert!(b.get("/search?q=%21w+lamp").await.location().starts_with("https://en.wikipedia.org/"));
    db.drop().await;
}

#[tokio::test]
async fn instant_answers_sit_above_the_results() {
    let Some((db, _s)) = setup(Access::Open).await else { return };
    let mut b = Browser::new(db.app());
    let r = b.get("/search?q=12*(3%2B4)").await;
    assert!(r.body.contains(r#"<output id="instant-a">84</output>"#), "{}", r.body);
    let r = b.get("/search?q=10+km+in+miles").await;
    assert!(r.body.contains("10 km in mi =") && r.body.contains("6.213711922 mi"));
    // Dutch region: decimal comma.
    let r = b
        .post("/settings", &[("theme", "auto"), ("safe_search", "moderate"), ("region", "nl-nl"), ("ai", "auto")])
        .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert!(b.get("/search?q=1%2C5+%2B+1").await.body.contains(r#"<output id="instant-a">2,5</output>"#));
    assert!(!b.get("/search?q=rust").await.body.contains("instant-a"));
    db.drop().await;
}

#[tokio::test]
async fn personal_rules_apply_after_the_shared_cache() {
    let Some((db, s)) = setup(Access::Open).await else { return };
    let mut b = Browser::new(db.app());
    let r = b.get("/search?q=rust").await;
    assert!(r.body.contains(r#"href="https://rust-lang.org/""#));
    assert!(r.body.contains(r#"name="domain" value="rust-lang.org""#), "menu on each result");

    // Block from the result's menu: replaced in place, with Undo.
    let r = htmx_post(&mut b, "/prefs/site", "domain=rust-lang.org&rule=block").await;
    assert!(r.body.contains("rust-lang.org is blocked from your results.") && r.body.contains(r#"value="clear""#));
    let r = b.get("/search?q=rust").await;
    assert!(!r.body.contains(r#"href="https://rust-lang.org/""#), "blocked");
    assert_eq!(s.calls("wikipedia"), 1, "the cache stays shared");
    // Someone else still sees it.
    let mut other = Browser::new(db.app());
    assert!(other.get("/search?q=rust").await.body.contains(r#"href="https://rust-lang.org/""#));
    // Settings lists it; Remove clears it.
    let settings = b.get("/settings").await;
    assert!(
        settings.body.contains(r#"<span class="rule-domain">rust-lang.org</span> <span class="badge">Blocked</span>"#)
    );
    let r = b.post("/prefs/site", &[("domain", "rust-lang.org"), ("rule", "clear")]).await;
    assert_eq!(r.location(), "/settings?saved=sites#sites");
    assert!(b.get("/search?q=rust").await.body.contains(r#"href="https://rust-lang.org/""#));

    // Pasted links work, junk does not; 30 at most.
    assert_eq!(
        b.post("/prefs/site", &[("domain", "https://www.Example.org/x"), ("rule", "lower")]).await.location(),
        "/settings?saved=sites#sites"
    );
    assert_eq!(
        b.post("/prefs/site", &[("domain", "localhost"), ("rule", "lower")]).await.location(),
        "/settings?saved=sites-bad#sites"
    );
    for i in 1..30 {
        b.post("/prefs/site", &[("domain", &format!("site{i}.org")), ("rule", "block")]).await;
    }
    let r = htmx_post(&mut b, "/prefs/site", "domain=one-too-many.org&rule=block").await;
    assert!(r.body.contains("You already have 30 site rules"), "{}", r.body);
    assert!(b.get("/settings").await.body.contains("example.org</span> <span class=\"badge\">Lowered"));

    // Accounts keep theirs in the database.
    db.person("pat@example.org", Role::User).await;
    let mut pat = Browser::signed_in(db.app(), "pat@example.org").await;
    htmx_post(&mut pat, "/prefs/site", "domain=rust-lang.org&rule=raise").await;
    let stored: serde_json::Value = sqlx::query_scalar("SELECT prefs FROM users WHERE email = 'pat@example.org'")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(stored["d"]["rust-lang.org"], "r");
    db.drop().await;
}

#[tokio::test]
async fn instance_rules_apply_to_everyone_and_people_can_override() {
    let Some((db, _s)) = setup(Access::Open).await else { return };
    db.person("admin@example.org", Role::Admin).await;
    let mut admin = Browser::signed_in(db.app(), "admin@example.org").await;
    let r = admin.post("/admin/sites/rules", &[("domain", "https://en.wikipedia.org/"), ("rule", "block")]).await;
    assert_eq!(r.location(), "/admin/sites?saved=rule#rules");
    assert_eq!(
        admin.post("/admin/sites/rules", &[("domain", "10.0.0.1"), ("rule", "block")]).await.location(),
        "/admin/sites?error=domain#rules"
    );

    let mut b = Browser::new(db.app());
    let r = b.get("/search?q=rust").await;
    assert!(!r.body.contains("en.wikipedia.org/wiki/"), "blocked for everyone");
    assert!(b.get("/settings").await.body.contains("This search engine's own rules (1)"));
    // A personal rule for the same site replaces the instance's.
    htmx_post(&mut b, "/prefs/site", "domain=en.wikipedia.org&rule=raise").await;
    assert!(b.get("/search?q=rust").await.body.contains("en.wikipedia.org/wiki/"));
    admin.post("/admin/sites/rules/delete", &[("domain", "en.wikipedia.org")]).await;
    let mut c = Browser::new(db.app());
    assert!(c.get("/search?q=rust").await.body.contains("en.wikipedia.org/wiki/"));
    db.drop().await;
}

#[tokio::test]
async fn the_infobox_loads_after_the_page_and_only_for_named_articles() {
    let Some((db, s)) = setup(Access::Open).await else { return };
    s.set(
        "wikisummary",
        Mode::Answer(summary("Rust (programming language)", "Rust is a <b>general-purpose</b> language.")),
    );
    let mut b = Browser::new(db.app());
    let r = b.get("/search?q=rust").await;
    let start = r.body.find(r#"hx-get="/infobox?"#).expect("placeholder") + r#"hx-get=""#.len();
    let path = r.body[start..].split('"').next().unwrap().replace("&#38;", "&").replace("&amp;", "&");
    assert_eq!(s.calls("wikisummary"), 0, "never delays the page");

    let r = b.htmx_get(&path, "infobox").await;
    assert!(r.body.contains("<h2 id=\"infobox-title\">Rust (programming language)</h2>"), "{}", r.body);
    assert!(r.body.contains("Rust is a general-purpose language."));
    assert!(r.body.contains(r#"href="https://en.wikipedia.org/wiki/Rust_(programming_language)""#));
    assert!(!r.body.contains("evil.example"), "the link is built here");
    assert!(s.header("wikisummary-path", "x-path").unwrap().ends_with("summary/Rust_(programming_language)"));
    assert!(s.header("wikisummary", "user-agent").unwrap().starts_with("slopsearch/"));
    // Next time it is in the page at once, without asking again.
    let r = b.get("/search?q=rust").await;
    assert!(r.body.contains("infobox-title") && !r.body.contains(r#"hx-get="/infobox?"#));
    assert_eq!(s.calls("wikisummary"), 1);
    // Never a fetcher for titles no results page named.
    let r = b.htmx_get("/infobox?l=en&t=Something_else", "infobox").await;
    assert_eq!((r.status, r.body.as_str()), (StatusCode::OK, ""));
    assert_eq!(s.calls("wikisummary"), 1);
    // No article named: no infobox.
    assert!(!b.get("/search?q=fast+languages").await.body.contains("infobox"));
    db.drop().await;
}
