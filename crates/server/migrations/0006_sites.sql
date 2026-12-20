-- Instance-wide site rules and admin bangs (AGENTS.md M6 plan, owner
-- answers 1 and 2).

CREATE TABLE site_rules (
    -- Lowercase, no `www.` (core rules::rule_domain).
    domain     text PRIMARY KEY CHECK (length(domain) BETWEEN 3 AND 253),
    rule       text NOT NULL CHECK (rule IN ('raise', 'lower', 'block')),
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE bangs (
    -- Without the `!` (core bangs::is_trigger); replaces a built-in of the
    -- same name.
    trigger    text PRIMARY KEY CHECK (trigger ~ '^[a-z0-9._-]{1,20}$'),
    name       text NOT NULL CHECK (length(name) BETWEEN 1 AND 80),
    -- https only, with {q} (core bangs::check_url).
    url        text NOT NULL CHECK (length(url) <= 500),
    created_at timestamptz NOT NULL DEFAULT now()
);
