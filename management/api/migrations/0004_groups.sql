CREATE TABLE user_groups (
    id uuid PRIMARY KEY,
    name text NOT NULL,
    -- Members see each other's accounts. This never shows devices.
    members_visible boolean NOT NULL DEFAULT false,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX user_groups_by_name ON user_groups (lower(name));

CREATE TABLE user_group_members (
    user_group_id uuid NOT NULL REFERENCES user_groups (id) ON DELETE CASCADE,
    user_id uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    PRIMARY KEY (user_group_id, user_id)
);
CREATE INDEX user_group_members_by_user ON user_group_members (user_id);

-- Administration only. A right shows or changes records in the console and never
-- makes a device visible in a client. Global administrators have users.is_admin instead.
CREATE TABLE admin_rights (
    user_id uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    user_group_id uuid NOT NULL REFERENCES user_groups (id) ON DELETE CASCADE,
    name text NOT NULL CHECK (name IN ('view_members', 'manage_members', 'assign_devices')),
    PRIMARY KEY (user_id, user_group_id, name)
);
CREATE INDEX admin_rights_by_group ON admin_rights (user_group_id);

CREATE TABLE device_groups (
    id uuid PRIMARY KEY,
    name text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX device_groups_by_name ON device_groups (lower(name));

-- The members of a user group see the devices of a device group.
CREATE TABLE device_group_access (
    device_group_id uuid NOT NULL REFERENCES device_groups (id) ON DELETE CASCADE,
    user_group_id uuid NOT NULL REFERENCES user_groups (id) ON DELETE CASCADE,
    PRIMARY KEY (device_group_id, user_group_id)
);
CREATE INDEX device_group_access_by_user_group ON device_group_access (user_group_id);

-- Without a group only the owner sees a device.
ALTER TABLE devices ADD COLUMN device_group_id uuid REFERENCES device_groups (id) ON DELETE SET NULL;
CREATE INDEX devices_by_group ON devices (device_group_id);

-- The only definition of what an account sees in its client. It is about lists, not
-- about permission to connect.
CREATE VIEW visible_devices AS
    SELECT owner_id AS viewer_id, id AS device_id FROM devices
    UNION
    SELECT m.user_id, d.id
    FROM user_group_members m
    JOIN device_group_access a ON a.user_group_id = m.user_group_id
    JOIN devices d ON d.device_group_id = a.device_group_id;

CREATE VIEW visible_users AS
    SELECT id AS viewer_id, id AS user_id FROM users
    UNION
    SELECT me.user_id, other.user_id
    FROM user_group_members me
    JOIN user_groups g ON g.id = me.user_group_id AND g.members_visible
    JOIN user_group_members other ON other.user_group_id = g.id
    JOIN users u ON u.id = other.user_id AND u.disabled_at IS NULL;
