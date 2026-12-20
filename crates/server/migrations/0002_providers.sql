-- Search providers (AGENTS.md M2 plan step 4). One row per kind, seeded
-- here: the three that need no key start on, Brave and Mojeek wait for one.

CREATE TABLE providers (
    kind           text PRIMARY KEY
                   CHECK (kind IN ('brave', 'mojeek', 'marginalia', 'mwmbl', 'wikipedia')),
    enabled        boolean NOT NULL,
    weight         double precision NOT NULL CHECK (weight > 0 AND weight <= 5),
    deadline_ms    integer NOT NULL DEFAULT 1500 CHECK (deadline_ms BETWEEN 200 AND 3000),
    -- XChaCha20-Poly1305 under SLOPSEARCH_SECRET_KEY, AAD "provider:<kind>:key".
    key_sealed     bytea,
    -- Requests per calendar month (UTC); NULL: no budget.
    monthly_budget integer CHECK (monthly_budget IS NULL OR monthly_budget >= 0),
    -- The provider said its credit or quota is gone: skipped until then.
    spent_until    timestamptz,
    spent_reason   text,
    updated_at     timestamptz NOT NULL DEFAULT now()
);

INSERT INTO providers (kind, enabled, weight) VALUES
    ('brave',      false, 1.0),
    ('mojeek',     false, 0.8),
    ('marginalia', true,  0.5),
    ('mwmbl',      true,  0.4),
    ('wikipedia',  true,  0.6);

-- Counts only, never queries (decision 5).
CREATE TABLE provider_usage (
    kind          text NOT NULL REFERENCES providers (kind) ON DELETE CASCADE,
    month         date NOT NULL,
    requests      integer NOT NULL DEFAULT 0,
    errors        integer NOT NULL DEFAULT 0,
    last_error    text,
    last_error_at timestamptz,
    PRIMARY KEY (kind, month)
);
