-- Scraped sources (AGENTS.md M5 plan): Bing and DuckDuckGo, off on every
-- install; the admin turns them on.

ALTER TABLE providers DROP CONSTRAINT providers_kind_check;
ALTER TABLE providers ADD CONSTRAINT providers_kind_check
    CHECK (kind IN ('brave', 'mojeek', 'marginalia', 'mwmbl', 'wikipedia', 'bing', 'duckduckgo'));

INSERT INTO providers (kind, enabled, weight) VALUES
    ('bing',       false, 0.9),
    ('duckduckgo', false, 0.9)
ON CONFLICT (kind) DO NOTHING;
