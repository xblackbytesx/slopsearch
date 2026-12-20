-- Search stats (AGENTS.md M8 plan step 5). Counts per UTC day only: never
-- a query, an address or a person. Histograms are bucket counts over the
-- fixed bounds in core stats.rs (SEARCH_BOUNDS, AI_BOUNDS), so days add up.
-- Rows older than 90 days are deleted by the hourly sweep.

CREATE TABLE stats_provider_daily (
    day        date NOT NULL,
    kind       text NOT NULL REFERENCES providers (kind) ON DELETE CASCADE,
    asked      integer NOT NULL DEFAULT 0,
    answered   integer NOT NULL DEFAULT 0,
    timed_out  integer NOT NULL DEFAULT 0,
    failed     integer NOT NULL DEFAULT 0,
    -- busy or out of monthly credit
    limited    integer NOT NULL DEFAULT 0,
    challenged integer NOT NULL DEFAULT 0,
    -- not asked: resting, spent or over budget
    skipped    integer NOT NULL DEFAULT 0,
    results    bigint  NOT NULL DEFAULT 0,
    top_hits   integer NOT NULL DEFAULT 0,
    only_hits  integer NOT NULL DEFAULT 0,
    latency    integer[] NOT NULL DEFAULT '{}',
    PRIMARY KEY (day, kind)
);

CREATE TABLE stats_search_daily (
    day        date PRIMARY KEY,
    fresh      integer NOT NULL DEFAULT 0,
    cached     integer NOT NULL DEFAULT 0,
    -- fresh searches no provider answered
    unanswered integer NOT NULL DEFAULT 0,
    -- top-10 places filled (core stats::TOP), for providers' top shares
    top_slots  integer NOT NULL DEFAULT 0,
    took       integer[] NOT NULL DEFAULT '{}'
);

CREATE TABLE stats_ai_daily (
    day      date NOT NULL,
    model    text NOT NULL CHECK (length(model) <= 300),
    fresh    integer NOT NULL DEFAULT 0,
    failed   integer NOT NULL DEFAULT 0,
    cached   integer NOT NULL DEFAULT 0,
    joined   integer NOT NULL DEFAULT 0,
    first_ms integer[] NOT NULL DEFAULT '{}',
    total_ms integer[] NOT NULL DEFAULT '{}',
    PRIMARY KEY (day, model)
);

-- Element-wise sum of two bucket arrays (the shorter one padded with 0).
CREATE FUNCTION stats_add(a integer[], b integer[]) RETURNS integer[]
LANGUAGE sql IMMUTABLE AS $$
    SELECT coalesce(array_agg(coalesce(x, 0) + coalesce(y, 0) ORDER BY i), '{}')
      FROM unnest(a, b) WITH ORDINALITY AS u(x, y, i)
$$;
