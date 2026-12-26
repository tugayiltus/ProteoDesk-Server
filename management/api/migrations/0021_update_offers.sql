-- Which releases may be offered and how the installations went (ADR-0024).
ALTER TABLE update_releases
    ADD approved_at timestamptz,
    -- No device gets a paused release. Too many failures of a staged rollout or an administrator set it.
    ADD paused_at timestamptz,
    -- The publisher took it out of the signed metadata.
    ADD withdrawn boolean NOT NULL DEFAULT false;

-- The release that an administrator started for this device.
ALTER TABLE devices ADD started_update text REFERENCES update_releases (version) ON DELETE SET NULL;

-- The last result of each release on a device.
CREATE TABLE update_results (
    device_id uuid NOT NULL REFERENCES devices (id) ON DELETE CASCADE,
    version text NOT NULL REFERENCES update_releases (version) ON DELETE CASCADE,
    failed boolean NOT NULL,
    reason text NOT NULL DEFAULT '',
    at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (device_id, version)
);
CREATE INDEX update_results_version ON update_results (version);
