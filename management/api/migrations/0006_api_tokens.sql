CREATE TABLE api_tokens (
    id uuid PRIMARY KEY,
    name text NOT NULL,
    token_hash bytea NOT NULL UNIQUE,
    -- The global administrator who created it. The token works only while this account is one.
    user_id uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    scopes text[] NOT NULL CHECK (cardinality(scopes) > 0 AND scopes <@ ARRAY['enroll', 'assign', 'address_books']),
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    last_used_at timestamptz
);

-- Enrollment records who a machine says it is. It is no proof (ADR-0004).
ALTER TABLE devices
    ADD COLUMN enrolled_at timestamptz,
    ADD COLUMN public_key text;
