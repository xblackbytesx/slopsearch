//! Instance-wide site rules and bangs (M6): kept in Postgres, held in
//! memory for every search, reloaded after each admin write.

use std::collections::HashMap;
use std::sync::Arc;

use arc_swap::ArcSwap;
use slopsearch_core::bangs::{self, Bang};
use slopsearch_core::rules::{Rule, Rules};
use sqlx::PgPool;

pub struct Sites {
    pool: PgPool,
    rules: ArcSwap<Rules>,
    /// Built-ins, with admin bangs laid over them, by trigger.
    bangs: ArcSwap<HashMap<String, Bang>>,
    /// Only the admin's own (for the admin page).
    custom: ArcSwap<Vec<Bang>>,
}

impl Sites {
    pub fn new(pool: PgPool) -> Self {
        let all = bangs::built_in().into_iter().map(|b| (b.trigger.clone(), b)).collect();
        Sites {
            pool,
            rules: ArcSwap::from_pointee(Rules::new()),
            bangs: ArcSwap::from_pointee(all),
            custom: ArcSwap::from_pointee(Vec::new()),
        }
    }

    pub async fn reload(&self) -> anyhow::Result<()> {
        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT domain, rule FROM site_rules").fetch_all(&self.pool).await?;
        let rules: Rules = rows.into_iter().filter_map(|(d, r)| Some((d, Rule::parse(&r)?))).collect();
        let custom: Vec<Bang> =
            sqlx::query_as::<_, (String, String, String)>("SELECT trigger, name, url FROM bangs ORDER BY trigger")
                .fetch_all(&self.pool)
                .await?
                .into_iter()
                .map(|(trigger, name, url)| Bang { trigger, name, url })
                .collect();
        let mut all: HashMap<String, Bang> = bangs::built_in().into_iter().map(|b| (b.trigger.clone(), b)).collect();
        for b in &custom {
            all.insert(b.trigger.clone(), b.clone());
        }
        self.rules.store(Arc::new(rules));
        self.bangs.store(Arc::new(all));
        self.custom.store(Arc::new(custom));
        Ok(())
    }

    pub fn rules(&self) -> Arc<Rules> {
        self.rules.load_full()
    }

    pub fn bang(&self, trigger: &str) -> Option<Bang> {
        self.bangs.load().get(trigger).cloned()
    }

    pub fn custom_bangs(&self) -> Arc<Vec<Bang>> {
        self.custom.load_full()
    }

    pub async fn set_rule(&self, domain: &str, rule: Rule) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO site_rules (domain, rule) VALUES ($1, $2)
             ON CONFLICT (domain) DO UPDATE SET rule = EXCLUDED.rule",
        )
        .bind(domain)
        .bind(rule.as_str())
        .execute(&self.pool)
        .await?;
        self.reload().await
    }

    pub async fn remove_rule(&self, domain: &str) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM site_rules WHERE domain = $1").bind(domain).execute(&self.pool).await?;
        self.reload().await
    }

    pub async fn set_bang(&self, b: &Bang) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO bangs (trigger, name, url) VALUES ($1, $2, $3)
             ON CONFLICT (trigger) DO UPDATE SET name = EXCLUDED.name, url = EXCLUDED.url",
        )
        .bind(&b.trigger)
        .bind(&b.name)
        .bind(&b.url)
        .execute(&self.pool)
        .await?;
        self.reload().await
    }

    pub async fn remove_bang(&self, trigger: &str) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM bangs WHERE trigger = $1").bind(trigger).execute(&self.pool).await?;
        self.reload().await
    }
}
