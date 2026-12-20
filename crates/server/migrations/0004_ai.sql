-- M4: AI answers. Connections to OpenAI-compatible servers, their models,
-- the shared answer cache and the fresh-answer limits.

CREATE TABLE ai_connections (
    id          uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name        text NOT NULL UNIQUE CHECK (length(name) BETWEEN 1 AND 60),
    base_url    text NOT NULL,
    -- XChaCha20-Poly1305, AAD "ai:<id>:key"; NULL for servers without keys.
    key_sealed  bytea,
    -- Seconds until the first text must arrive (slow local models).
    first_token_secs integer NOT NULL DEFAULT 30 CHECK (first_token_secs BETWEEN 5 AND 300),
    created_at  timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE ai_models (
    connection_id uuid NOT NULL REFERENCES ai_connections (id) ON DELETE CASCADE,
    model         text NOT NULL CHECK (length(model) BETWEEN 1 AND 200),
    -- People may pick it in Settings.
    enabled       boolean NOT NULL DEFAULT false,
    PRIMARY KEY (connection_id, model)
);

-- Shared by everyone (decision 8). The key is a salted hash of the query,
-- region, model and prompt version: the query text is never stored.
CREATE TABLE ai_answers (
    key         text PRIMARY KEY,
    model       text NOT NULL,
    answer      text NOT NULL,
    -- [{url, title}], the results the citations point at.
    sources     jsonb NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    expires_at  timestamptz NOT NULL
);
CREATE INDEX ai_answers_expires ON ai_answers (expires_at);

ALTER TABLE instance_settings
    -- The default model: a (connection, model) pair; NULL = AI answers off.
    ADD COLUMN ai_connection_id uuid REFERENCES ai_connections (id) ON DELETE SET NULL,
    ADD COLUMN ai_model text,
    -- Fresh answers per anonymous client IP per hour (open mode).
    ADD COLUMN ai_per_ip_hour integer NOT NULL DEFAULT 10 CHECK (ai_per_ip_hour >= 0),
    -- Fresh answers per day for the whole instance; 0 = AI off for anonymous visitors.
    ADD COLUMN ai_daily_cap integer NOT NULL DEFAULT 300 CHECK (ai_daily_cap >= 0),
    -- Salts the answer cache keys; never shown.
    ADD COLUMN ai_salt text NOT NULL DEFAULT replace(gen_random_uuid()::text || gen_random_uuid()::text, '-', '');

-- Fresh answers per UTC day (the daily cap survives restarts). Counts only.
CREATE TABLE ai_usage (
    day      date PRIMARY KEY,
    answers  integer NOT NULL DEFAULT 0,
    failures integer NOT NULL DEFAULT 0
);
