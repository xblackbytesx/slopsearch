//! M4: AI answers against the stand-in providers and a stand-in
//! OpenAI-compatible server (`/ai/v1`).

mod common;

use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::stand_in::{AiMode, address, answer_lines, setup};
use common::{Browser, Db};
use slopsearch_server::Access;
use slopsearch_server::auth::Role;

/// An admin with a connection to the stand-in and `m-small` as default.
async fn with_ai(db: &Db) -> Browser {
    db.person("admin@example.org", Role::Admin).await;
    let mut a = Browser::signed_in(db.app(), "admin@example.org").await;
    let base = format!("{}/ai/v1", address(db));
    let r = a
        .post(
            "/admin/ai/connections",
            &[("name", "Stand-in"), ("base_url", &base), ("key", "sk-test"), ("first_token_secs", "5")],
        )
        .await;
    assert_eq!((r.status, r.location()), (StatusCode::SEE_OTHER, "/admin/ai?saved=created"), "{}", r.body);
    let page = a.get("/admin/ai").await.body;
    assert!(page.contains("m-small") && page.contains("m-big"), "{page}");
    assert!(!page.contains("sk-test"), "keys are write-only");
    let value = model_value(&page, "m-small");
    let r = a.post("/admin/ai/models", &[("enabled", &value), ("default", &value)]).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    a
}

/// The `<connection>:<model>` form value of a model on the admin page.
fn model_value(page: &str, model: &str) -> String {
    let needle = format!(":{model}\"");
    let end = page.find(&needle).unwrap() + needle.len() - 1;
    let start = page[..end].rfind("value=\"").unwrap() + 7;
    page[start..end].to_string()
}

/// The card's stream URL on a results page.
fn stream_url(page: &str) -> String {
    let start = page.find("data-stream=\"").expect("an AI card") + 13;
    let end = start + page[start..].find('"').unwrap();
    page[start..end].replace("&#61;", "=").replace("&amp;", "&")
}

/// The event names and data of a finished stream.
fn events(body: &str) -> Vec<(String, String)> {
    body.split("\n\n")
        .filter_map(|block| {
            let mut name = None;
            let mut data = Vec::new();
            for line in block.lines() {
                if let Some(n) = line.strip_prefix("event: ") {
                    name = Some(n.to_string());
                } else if let Some(d) = line.strip_prefix("data: ").or(line.strip_prefix("data:")) {
                    data.push(d.to_string());
                }
            }
            name.map(|n| (n, data.join("\n")))
        })
        .collect()
}

fn last(evs: &[(String, String)], name: &str) -> Option<String> {
    evs.iter().rev().find(|(n, _)| n == name).map(|(_, d)| d.clone())
}

async fn answer(b: &mut Browser, query: &str) -> Vec<(String, String)> {
    let page = b.get(&format!("/search?q={query}")).await.body;
    events(&b.get(&stream_url(&page)).await.body)
}

async fn answers_stored(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM ai_answers").fetch_one(&db.pool).await.unwrap()
}

#[tokio::test]
async fn off_until_an_admin_picks_a_default() {
    let Some((db, _s)) = setup(Access::Open).await else { return };
    let mut b = Browser::new(db.app());
    let page = b.get("/search?q=why+is+the+sky+blue").await.body;
    assert!(!page.contains("ai-card") && !page.contains("Ask for an AI answer"));
    db.drop().await;
}

#[tokio::test]
async fn questions_stream_a_cited_answer_and_the_next_visitor_gets_the_cache() {
    let Some((db, s)) = setup(Access::Open).await else { return };
    let mut a = with_ai(&db).await;
    // Spaced out, so a listener sees the reasoning before the text.
    s.set_ai(AiMode::Stream {
        first: Duration::ZERO,
        gap: Duration::from_millis(150),
        lines: answer_lines(&["Light scatters [1].", " Blue wins [2]."]),
    });
    let mut b = Browser::new(db.app());
    let page = b.get("/search?q=why+is+the+sky+blue").await.body;
    assert!(page.contains(r#"<span class="ai-badge" id="ai-label">AI answer</span>"#), "{page}");
    assert!(page.contains(r#"<span class="ai-model">m-small</span>"#));
    let evs = events(&b.get(&stream_url(&page)).await.body);
    let html = last(&evs, "answer").expect("an answer");
    assert!(html.contains("Light scatters") && html.contains("Blue wins"), "{evs:?}");
    assert!(html.contains(r#"<a class="cite" href="https://rust-lang.org/""#), "[1] links the first result: {html}");
    assert_eq!(last(&evs, "status").as_deref(), Some("Thinking..."), "reasoning shows as Thinking");
    // M8: a fresh answer says how long it took.
    let meta = last(&evs, "meta").unwrap();
    assert!(meta.starts_with("just now · first words ") && meta.ends_with(" in all"), "{meta}");
    assert_eq!(last(&evs, "end").as_deref(), Some("done"), "non-empty, or browsers never dispatch it");

    // The request: the model, streaming, the sources numbered, the key.
    let req = s.last_ai_request();
    assert_eq!(req["model"], "m-small");
    assert_eq!(req["stream"], true);
    let user = req["messages"][1]["content"].as_str().unwrap();
    assert!(
        user.starts_with("Search: why is the sky blue") && user.contains("[1] rust-lang.org\nhttps://rust-lang.org/"),
        "{user}"
    );
    assert_eq!(s.ai_auth.lock().unwrap().as_deref(), Some("Bearer sk-test"));

    // Stored without the query; the next visitor is served from it.
    let (key, answer_text): (String, String) =
        sqlx::query_as("SELECT key, answer FROM ai_answers").fetch_one(&db.pool).await.unwrap();
    assert_eq!(key.len(), 64);
    assert!(!key.contains("sky") && answer_text.contains("Light scatters"));
    let evs = answer(&mut Browser::new(db.app()), "Why+is+the+SKY+blue").await;
    assert_eq!(s.ai_calls(), 1, "cache hit");
    assert_eq!(last(&evs, "meta").as_deref(), Some("cached just now"));
    assert!(last(&evs, "answer").unwrap().contains("class=\"cite\""));

    // M8: counted per model, the cache hit too, with its timings.
    db.state().stats.flush().await.unwrap();
    let (fresh, cached, failed, first, total): (i32, i32, i32, Vec<i32>, Vec<i32>) =
        sqlx::query_as("SELECT fresh, cached, failed, first_ms, total_ms FROM stats_ai_daily WHERE model = 'm-small'")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!((fresh, cached, failed), (1, 1, 0));
    assert_eq!((first.iter().sum::<i32>(), total.iter().sum::<i32>()), (1, 1));
    let stats = a.get("/admin/stats").await.body;
    assert!(stats.contains(r#"<span class="model-name">m-small</span>"#), "{stats}");

    // The privacy text names the model and its host.
    let sources = a.get("/settings").await.body;
    assert!(sources.contains("AI answers are written by m-small at 127.0.0.1"), "{sources}");
    db.drop().await;
}

#[tokio::test]
async fn keyword_searches_get_an_ask_button_and_live_queries_are_never_cached() {
    let Some((db, s)) = setup(Access::Open).await else { return };
    with_ai(&db).await;
    let mut b = Browser::new(db.app());
    let page = b.get("/search?q=rust").await.body;
    assert!(!page.contains("data-stream") && page.contains(r#"hx-get="/search?q=rust&amp;ask=1""#), "{page}");
    let page = b.get("/search?q=rust&ask=1").await.body;
    assert!(page.contains("data-stream"));
    // "Only when I ask" and "Always" follow the person's setting.
    b.post("/settings", &[("theme", "auto"), ("safe_search", "moderate"), ("region", "all"), ("ai", "always")]).await;
    assert!(b.get("/search?q=rust").await.body.contains("data-stream"));
    b.post("/settings", &[("theme", "auto"), ("safe_search", "moderate"), ("region", "all"), ("ai", "on_request")])
        .await;
    assert!(!b.get("/search?q=why+is+the+sky+blue").await.body.contains("data-stream"));

    let mut c = Browser::new(db.app());
    answer(&mut c, "what+is+the+weather+today").await;
    answer(&mut c, "what+is+the+weather+today").await;
    assert_eq!(s.ai_calls(), 2, "live: asked every time");
    assert_eq!(answers_stored(&db).await, 0);
    db.drop().await;
}

#[tokio::test]
async fn simultaneous_readers_share_one_answer() {
    let Some((db, s)) = setup(Access::Open).await else { return };
    with_ai(&db).await;
    s.set_ai(AiMode::Stream {
        first: Duration::from_millis(300),
        gap: Duration::from_millis(50),
        lines: answer_lines(&["Shared [1]."]),
    });
    let mut b = Browser::new(db.app());
    let url = stream_url(&b.get("/search?q=how+do+lighthouses+work").await.body);
    let mut tasks = Vec::new();
    for _ in 0..4 {
        let (mut b, url) = (b.clone(), url.clone());
        tasks.push(tokio::spawn(async move { events(&b.get(&url).await.body) }));
    }
    for t in tasks {
        let evs = t.await.unwrap();
        assert!(last(&evs, "answer").unwrap().contains("Shared"), "{evs:?}");
        assert!(last(&evs, "end").is_some());
    }
    assert_eq!(s.ai_calls(), 1, "single-flight");
    db.drop().await;
}

#[tokio::test]
async fn regenerate_replaces_the_shared_answer_once_per_token() {
    let Some((db, s)) = setup(Access::Open).await else { return };
    with_ai(&db).await;
    let mut b = Browser::new(db.app());
    let page = b.get("/search?q=why+is+the+sky+blue").await.body;
    let url = stream_url(&page);
    b.get(&url).await;
    let key = url.trim_start_matches("/answer/").to_string();

    s.set_ai(AiMode::Stream { first: Duration::ZERO, gap: Duration::ZERO, lines: answer_lines(&["Second take [2]."]) });
    let r = b
        .send(Request::post(format!("/answer/{key}/regenerate")).header("hx-request", "true"), Body::empty(), None)
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let fresh = stream_url(&r.body);
    assert!(fresh.contains("?fresh="), "{}", r.body);
    let evs = events(&b.get(&fresh).await.body);
    assert!(last(&evs, "answer").unwrap().contains("Second take"));
    assert_eq!(s.ai_calls(), 2);
    // Everyone now gets the new one; the token is spent.
    let evs = events(&Browser::new(db.app()).get(&url).await.body);
    assert!(last(&evs, "answer").unwrap().contains("Second take"));
    b.get(&fresh).await;
    assert_eq!(s.ai_calls(), 2, "a token works once");
    // Unknown keys and cross-site regenerate are refused.
    let evs = events(&b.get("/answer/nope").await.body);
    assert!(last(&evs, "fail").unwrap().contains("no longer available"));
    let r =
        b.send(Request::post(format!("/answer/{key}/regenerate")), Body::empty(), Some("https://evil.example")).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    db.drop().await;
}

#[tokio::test]
async fn limits_stop_anonymous_visitors_only() {
    let Some((db, s)) = setup(Access::Open).await else { return };
    let mut a = with_ai(&db).await;
    assert_eq!(
        a.post("/admin/ai/limits", &[("per_ip_hour", "1"), ("daily_cap", "300")]).await.status,
        StatusCode::SEE_OTHER
    );
    let mut b = Browser::new(db.app());
    assert!(last(&answer(&mut b, "why+is+the+sky+blue").await, "end").is_some());
    let evs = answer(&mut b, "why+is+grass+green").await;
    assert!(last(&evs, "fail").unwrap().contains("many AI answers"), "{evs:?}");
    // Cached answers stay free.
    assert!(last(&answer(&mut b, "why+is+the+sky+blue").await, "end").is_some());
    // Accounts are not limited.
    assert!(last(&answer(&mut a, "why+is+grass+green").await, "end").is_some());

    a.post("/admin/ai/limits", &[("per_ip_hour", "100"), ("daily_cap", "0")]).await;
    let evs = answer(&mut Browser::new(db.app()), "why+do+cats+purr").await;
    assert!(last(&evs, "fail").unwrap().contains("resting for today"));
    assert_eq!(s.ai_calls(), 2);
    assert!(a.get("/admin/ai").await.body.contains("<strong>2</strong> fresh answers today"));
    db.drop().await;
}

#[tokio::test]
async fn failures_are_quiet_and_markup_is_stripped() {
    let Some((db, s)) = setup(Access::Open).await else { return };
    with_ai(&db).await;
    let mut b = Browser::new(db.app());
    s.set_ai(AiMode::Status(429, "slow down".into()));
    let evs = answer(&mut b, "why+is+the+sky+blue").await;
    assert_eq!(last(&evs, "fail").as_deref(), Some("The AI server is busy; try again in a minute."));
    assert_eq!(answers_stored(&db).await, 0, "failures are not cached");

    s.set_ai(AiMode::Stream {
        first: Duration::ZERO,
        gap: Duration::ZERO,
        lines: vec![r#"{"error":{"message":"model overloaded"}}"#.into()],
    });
    let evs = answer(&mut b, "why+is+grass+green").await;
    assert!(last(&evs, "fail").unwrap().contains("model overloaded"));

    s.set_ai(AiMode::Stream {
        first: Duration::ZERO,
        gap: Duration::ZERO,
        lines: answer_lines(&[
            "<script>alert(1)</script>\n\nSafe [1] [javascript](javascript:alert(1)) ![x](https://evil.example/x.png)",
        ]),
    });
    let html = last(&answer(&mut b, "why+do+cats+purr").await, "answer").unwrap();
    assert!(!html.contains("<script") && !html.contains("javascript:") && !html.contains("evil.example"), "{html}");
    assert!(html.contains("Safe"));
    db.drop().await;
}

#[tokio::test]
async fn a_silent_model_times_out() {
    let Some((db, s)) = setup(Access::Open).await else { return };
    with_ai(&db).await;
    s.set_ai(AiMode::Stream { first: Duration::from_secs(7), gap: Duration::ZERO, lines: answer_lines(&["late"]) });
    let started = std::time::Instant::now();
    let evs = answer(&mut Browser::new(db.app()), "why+is+the+sky+blue").await;
    assert_eq!(last(&evs, "fail").as_deref(), Some("The model took too long to answer."));
    assert!(started.elapsed() < Duration::from_secs(7), "the 5 s wait applies");
    db.drop().await;
}

#[tokio::test]
async fn people_may_pick_an_enabled_model() {
    let Some((db, s)) = setup(Access::Open).await else { return };
    let mut a = with_ai(&db).await;
    let page = a.get("/admin/ai").await.body;
    let (small, big) = (model_value(&page, "m-small"), model_value(&page, "m-big"));
    a.post("/admin/ai/models", &[("enabled", &small), ("enabled", &big), ("default", &small)]).await;

    let mut b = Browser::new(db.app());
    let settings = b.get("/settings").await.body;
    assert!(settings.contains("Default (m-small)") && settings.contains("m-big (Stand-in)"), "{settings}");
    fn form(m: &str) -> Vec<(&'static str, &str)> {
        vec![("theme", "auto"), ("safe_search", "moderate"), ("region", "all"), ("ai", "auto"), ("model", m)]
    }
    b.post("/settings", &form(&big)).await;
    let page = b.get("/search?q=why+is+the+sky+blue").await.body;
    assert!(page.contains(r#"<span class="ai-model">m-big</span>"#));
    b.get(&stream_url(&page)).await;
    assert_eq!(s.last_ai_request()["model"], "m-big");

    // A model that is not offered falls back to the default.
    b.post("/settings", &form("00000000-0000-0000-0000-000000000000:evil")).await;
    assert!(b.get("/search?q=why+is+grass+green").await.body.contains(r#"<span class="ai-model">m-small</span>"#));
    // Turning AI off removes the card.
    a.post("/admin/ai/models", &[("enabled", &small), ("default", "")]).await;
    assert!(!b.get("/search?q=why+is+grass+green").await.body.contains("ai-card"));
    db.drop().await;
}
