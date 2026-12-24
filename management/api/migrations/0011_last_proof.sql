-- When the device last proved its key under its present ID. Heartbeats have no proof, so last_seen_at cannot tell this.
ALTER TABLE devices ADD COLUMN last_proven_at timestamptz;
