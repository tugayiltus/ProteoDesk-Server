-- When the device first proved that it holds the key in public_key (ADR-0010).
-- A different key from enrollment sets it back to NULL.
ALTER TABLE devices ADD COLUMN verified_at timestamptz;

-- One proof each. The row is deleted when the challenge is used.
CREATE TABLE device_challenges (
    challenge_hash bytea PRIMARY KEY,
    device_id uuid NOT NULL REFERENCES devices (id) ON DELETE CASCADE,
    expires_at timestamptz NOT NULL
);
CREATE INDEX device_challenges_by_expiry ON device_challenges (expires_at);
