-- What devices report about file transfers and refused access (ADR-0015).
CREATE TABLE file_events (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    -- Made by the device. It repeats a report until it gets an answer.
    nonce uuid NOT NULL UNIQUE,
    session_id bigint NOT NULL REFERENCES connection_sessions (id) ON DELETE CASCADE,
    at timestamptz NOT NULL DEFAULT now(),
    direction text NOT NULL CHECK (direction IN ('from_device', 'to_device')),
    path text NOT NULL,
    is_file boolean NOT NULL,
    file_count integer NOT NULL,
    -- The largest files as [name, bytes].
    files jsonb NOT NULL
);
CREATE INDEX file_events_by_time ON file_events (at DESC, id DESC);
CREATE INDEX file_events_by_session ON file_events (session_id);

CREATE TABLE alarms (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    device_id uuid REFERENCES devices (id) ON DELETE SET NULL,
    rustdesk_id text NOT NULL,
    kind text NOT NULL,
    first_at timestamptz NOT NULL DEFAULT now(),
    last_at timestamptz NOT NULL DEFAULT now(),
    count integer NOT NULL DEFAULT 1,
    -- Who caused the latest one, as the device reported it.
    peer_id text NOT NULL,
    peer_name text NOT NULL,
    address text NOT NULL,
    message text NOT NULL,
    -- The latest reports that are counted here.
    nonces uuid[] NOT NULL
);
CREATE INDEX alarms_by_time ON alarms (last_at DESC, id DESC);
CREATE INDEX alarms_by_device ON alarms (device_id, kind, first_at DESC);

-- One note of each author on a connection. The event itself never changes.
CREATE TABLE connection_notes (
    connection_id uuid NOT NULL REFERENCES connections (id) ON DELETE CASCADE,
    -- The note stays without a writer after the account is gone.
    author_id uuid REFERENCES users (id) ON DELETE SET NULL,
    author_name text NOT NULL,
    text text NOT NULL,
    changed_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (connection_id, author_id)
);

-- Orders to end a session (ADR-0012). A new order replaces an old one that got no answer.
CREATE TABLE disconnect_orders (
    session_id bigint PRIMARY KEY REFERENCES connection_sessions (id) ON DELETE CASCADE,
    expires_at timestamptz NOT NULL,
    -- When the proven device reported the end.
    confirmed_at timestamptz
);

CREATE TABLE log_retention (
    only_row boolean PRIMARY KEY DEFAULT true CHECK (only_row),
    days integer NOT NULL CHECK (days BETWEEN 7 AND 3650)
);
INSERT INTO log_retention (days) VALUES (180);
