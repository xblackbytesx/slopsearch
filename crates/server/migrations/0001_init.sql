-- People, web logins and invites. Searches themselves are never stored
-- (AGENTS.md decision 5).

CREATE TABLE users (
    id            uuid PRIMARY KEY,
    email         text NOT NULL UNIQUE,
    display_name  text NOT NULL DEFAULT '',
    role          text NOT NULL DEFAULT 'user' CHECK (role IN ('admin', 'user')),
    -- NULL: web login disabled until a password is set.
    password_hash text,
    -- Search preferences (slopsearch_core::prefs::Prefs as JSON). Anonymous
    -- people keep the same thing in a cookie instead.
    prefs         jsonb NOT NULL DEFAULT '{}',
    created_at    timestamptz NOT NULL DEFAULT now(),
    disabled_at   timestamptz
);

-- Browser sessions: only the SHA-256 of the cookie value is stored.
CREATE TABLE web_sessions (
    token_sha256 bytea PRIMARY KEY,
    user_id      uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    created_at   timestamptz NOT NULL DEFAULT now(),
    expires_at   timestamptz NOT NULL
);
CREATE INDEX web_sessions_user ON web_sessions (user_id);

-- One-time invite links made by an admin. Hash only; single use, expiring.
CREATE TABLE invites (
    id           uuid PRIMARY KEY,
    token_sha256 bytea NOT NULL UNIQUE,
    role         text NOT NULL DEFAULT 'user' CHECK (role IN ('admin', 'user')),
    note         text NOT NULL DEFAULT '',
    created_by   uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    created_at   timestamptz NOT NULL DEFAULT now(),
    expires_at   timestamptz NOT NULL,
    used_at      timestamptz,
    used_by      uuid REFERENCES users (id) ON DELETE SET NULL
);
