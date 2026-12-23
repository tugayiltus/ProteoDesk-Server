CREATE TABLE devices (
    -- Permanent identity. The RustDesk ID below can change.
    id uuid PRIMARY KEY,
    rustdesk_id text NOT NULL UNIQUE,
    -- Sent by the stock client without proof. Never use it to authorize anything.
    uuid text NOT NULL,
    owner_id uuid NOT NULL REFERENCES users (id),
    hostname text NOT NULL DEFAULT '',
    os text NOT NULL DEFAULT '',
    os_user text NOT NULL DEFAULT '',
    version text NOT NULL DEFAULT '',
    cpu text NOT NULL DEFAULT '',
    memory text NOT NULL DEFAULT '',
    created_at timestamptz NOT NULL DEFAULT now(),
    last_seen_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX devices_by_owner ON devices (owner_id, rustdesk_id);
