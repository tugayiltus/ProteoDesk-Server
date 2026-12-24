-- Update policies and installed versions (ADR-0013). The first policy of device, device group and global counts.
CREATE TABLE update_settings (
    only_row boolean PRIMARY KEY DEFAULT true CHECK (only_row),
    policy jsonb NOT NULL,
    -- Devices with an older version are outdated. Null until an administrator names one.
    expected_version text
);
INSERT INTO update_settings (policy) VALUES ('{"channel": "stable", "rule": {"mode": "disabled"}}');

ALTER TABLE device_groups ADD COLUMN update_policy jsonb;
ALTER TABLE devices ADD COLUMN update_policy jsonb;

-- Each change of the version that a device reports.
CREATE TABLE device_versions (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    device_id uuid NOT NULL REFERENCES devices (id) ON DELETE CASCADE,
    version text NOT NULL,
    previous text,
    at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX device_versions_device ON device_versions (device_id, id);
INSERT INTO device_versions (device_id, version) SELECT id, version FROM devices WHERE version <> '';

-- The numbers of a version for comparing. Null when it has another form.
CREATE FUNCTION version_key(version text) RETURNS integer[] LANGUAGE sql IMMUTABLE PARALLEL SAFE RETURN
    CASE WHEN version ~ '^[0-9]{1,6}([.-][0-9]{1,6}){1,3}$' THEN string_to_array(translate(version, '-', '.'), '.')::integer[] END;
