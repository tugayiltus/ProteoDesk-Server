-- Changes of a RustDesk ID that the service leads (ADR-0014).
CREATE TABLE device_id_changes (
    -- The device names the change by this number.
    number bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    device_id uuid NOT NULL REFERENCES devices (id) ON DELETE CASCADE,
    old_id text NOT NULL,
    new_id text NOT NULL,
    state text NOT NULL DEFAULT 'waiting' CHECK (state IN ('waiting', 'done', 'refused', 'expired')),
    requested_by text NOT NULL,
    requested_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL,
    finished_at timestamptz
);
-- A waiting change reserves the new ID.
CREATE UNIQUE INDEX device_id_changes_reserved ON device_id_changes (new_id) WHERE state = 'waiting';
CREATE UNIQUE INDEX device_id_changes_one ON device_id_changes (device_id) WHERE state = 'waiting';
CREATE INDEX device_id_changes_device ON device_id_changes (device_id, number DESC);

-- IDs that a device gave up. No other device gets one until an administrator frees it.
CREATE TABLE former_device_ids (
    rustdesk_id text PRIMARY KEY,
    device_id uuid NOT NULL REFERENCES devices (id) ON DELETE CASCADE
);
CREATE INDEX former_device_ids_device ON former_device_ids (device_id);
