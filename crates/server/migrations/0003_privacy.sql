-- M3: egress proxies per provider and instance-wide privacy switches.

-- XChaCha20-Poly1305 under SLOPSEARCH_SECRET_KEY, AAD "provider:<kind>:proxy":
-- a proxy URL can hold a user name and password.
ALTER TABLE providers ADD COLUMN proxy_sealed bytea;

-- One row, always.
CREATE TABLE instance_settings (
    id       boolean PRIMARY KEY DEFAULT true CHECK (id),
    -- Site icons beside results, fetched by the server (off by default).
    favicons boolean NOT NULL DEFAULT false
);
INSERT INTO instance_settings DEFAULT VALUES;
