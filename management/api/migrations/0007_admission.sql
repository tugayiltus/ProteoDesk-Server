-- What people with a role may not do on a device. A role never adds anything the device forbids.
CREATE TABLE control_roles (
    id uuid PRIMARY KEY,
    name text NOT NULL,
    forbidden text[] NOT NULL CHECK (forbidden <@ ARRAY[
        'keyboard', 'remote_printer', 'clipboard', 'file', 'audio', 'camera', 'terminal',
        'tunnel', 'restart', 'recording', 'block_input', 'settings', 'privacy_mode'
    ]),
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX control_roles_by_name ON control_roles (lower(name));

-- Ordinary roles to start with. Administrators may change or delete them.
INSERT INTO control_roles (id, name, forbidden) VALUES
    (gen_random_uuid(), 'Full control', '{}'),
    (gen_random_uuid(), 'View only', ARRAY[
        'keyboard', 'remote_printer', 'clipboard', 'file', 'audio', 'camera', 'terminal',
        'tunnel', 'restart', 'recording', 'block_input', 'settings', 'privacy_mode'
    ]);

-- Without a role the members only see the devices. Grants from before this migration start like that.
ALTER TABLE device_group_access ADD COLUMN control_role_id uuid REFERENCES control_roles (id);
CREATE INDEX device_group_access_by_role ON device_group_access (control_role_id);

ALTER TABLE devices ADD COLUMN disabled_at timestamptz;

-- One record for each connection attempt. The names stay when an account or device is deleted.
CREATE TABLE connections (
    -- The random reference that only the asked device gets.
    id uuid PRIMARY KEY,
    decided_at timestamptz NOT NULL DEFAULT now(),
    user_id uuid REFERENCES users (id) ON DELETE SET NULL,
    username text,
    device_id uuid REFERENCES devices (id) ON DELETE SET NULL,
    rustdesk_id text NOT NULL,
    address text NOT NULL,
    connection_type text,
    transport text NOT NULL,
    allowed boolean NOT NULL,
    reason text NOT NULL,
    roles text[] NOT NULL,
    forbidden text[] NOT NULL,
    attempts integer NOT NULL DEFAULT 1
);
CREATE INDEX connections_by_time ON connections (decided_at DESC);
CREATE INDEX connections_by_device ON connections (rustdesk_id, decided_at DESC);
CREATE INDEX connections_by_user ON connections (user_id);
CREATE INDEX connections_by_device_id ON connections (device_id);

-- What the device reported. The direct attempt and the relay can both reach it for one record.
CREATE TABLE connection_sessions (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    connection_id uuid NOT NULL REFERENCES connections (id) ON DELETE CASCADE,
    -- Counted by the device, from the start again after each restart.
    conn_id integer NOT NULL,
    reached_at timestamptz NOT NULL DEFAULT now(),
    authorized_at timestamptz,
    ended_at timestamptz,
    UNIQUE (connection_id, conn_id)
);
