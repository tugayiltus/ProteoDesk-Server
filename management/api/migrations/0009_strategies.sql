-- Strategies: named sets of client options with revisions that never change (ADR-0013).
CREATE TABLE strategies (
    id uuid PRIMARY KEY,
    name text NOT NULL,
    -- The newest row of strategy_revisions.
    revision integer NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX strategies_name ON strategies (lower(name));

CREATE TABLE strategy_revisions (
    strategy_id uuid NOT NULL REFERENCES strategies (id) ON DELETE CASCADE,
    revision integer NOT NULL,
    options jsonb NOT NULL,
    -- Set by a rollback.
    copied_from integer,
    created_by text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (strategy_id, revision)
);

ALTER TABLE devices ADD COLUMN strategy_id uuid REFERENCES strategies (id);
ALTER TABLE users ADD COLUMN strategy_id uuid REFERENCES strategies (id);
ALTER TABLE device_groups ADD COLUMN strategy_id uuid REFERENCES strategies (id);

-- What a device was told last and what it answered. The revision counts for this device alone.
CREATE TABLE device_policies (
    device_id uuid PRIMARY KEY REFERENCES devices (id) ON DELETE CASCADE,
    revision bigint NOT NULL,
    -- Where the options come from. Both are null when no strategy applies any more.
    strategy_id uuid REFERENCES strategies (id) ON DELETE SET NULL,
    strategy_revision integer,
    -- An empty value sets an option back to the default of the client.
    options jsonb NOT NULL,
    offered_at timestamptz NOT NULL DEFAULT now(),
    applied_revision bigint,
    applied_at timestamptz,
    -- Options of applied_revision that the device refused.
    rejected text[] NOT NULL DEFAULT '{}'
);
