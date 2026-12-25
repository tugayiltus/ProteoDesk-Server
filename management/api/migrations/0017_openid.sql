-- Sign-in through OpenID Connect providers (ADR-0018). The secret of the service at each one is in sealed_secrets.
CREATE TABLE identity_providers (
    id uuid PRIMARY KEY,
    name text NOT NULL,
    -- Never changes, because accounts belong to it.
    issuer text NOT NULL UNIQUE,
    client_id text NOT NULL,
    -- Whether a first sign-in creates an account. Otherwise an account needs an invitation.
    sign_up boolean NOT NULL,
    -- Whether the provider already checks a second factor.
    checks_factor boolean NOT NULL
);
CREATE UNIQUE INDEX identity_providers_by_name ON identity_providers (lower(name));

-- Groups that the provider names, and the user groups whose members they decide.
CREATE TABLE provider_groups (
    provider_id uuid NOT NULL REFERENCES identity_providers (id) ON DELETE CASCADE,
    name text NOT NULL,
    user_group_id uuid NOT NULL REFERENCES user_groups (id) ON DELETE CASCADE,
    PRIMARY KEY (provider_id, name, user_group_id)
);

-- An account signs in with a password here or at one provider, never both.
ALTER TABLE users
    ADD COLUMN provider_id uuid REFERENCES identity_providers (id),
    -- How the provider names the person. Its names and addresses can move to someone else.
    ADD COLUMN subject text,
    ADD CONSTRAINT users_by_identity UNIQUE (provider_id, subject),
    ADD CONSTRAINT users_identity_check CHECK (
        (provider_id IS NULL) = (subject IS NULL) AND (provider_id IS NULL OR password_hash IS NULL)
    );

-- Set for an invitation that is accepted at this provider instead of with a password.
ALTER TABLE one_time_codes ADD COLUMN provider_id uuid REFERENCES identity_providers (id) ON DELETE CASCADE;

-- When the person last signed in at the provider. A new session here can come from an old sign-in there.
ALTER TABLE sessions ADD COLUMN authenticated_at timestamptz;

ALTER TABLE sign_in_steps
    DROP CONSTRAINT sign_in_steps_kind_check,
    ADD CONSTRAINT sign_in_steps_kind_check CHECK (kind IN ('console', 'client', 'email', 'provider'));

-- A sign-in on its way through a provider.
CREATE TABLE sign_in_flows (
    state_hash bytea PRIMARY KEY,
    provider_id uuid NOT NULL REFERENCES identity_providers (id) ON DELETE CASCADE,
    kind text NOT NULL CHECK (kind IN ('console', 'client')),
    -- Where it started, for the limit of open sign-ins.
    network text NOT NULL,
    nonce text NOT NULL,
    -- Proves to the provider that whoever returns the code also asked for it (PKCE).
    verifier text NOT NULL,
    expires_at timestamptz NOT NULL,
    -- The only browser that can go on.
    browser_hash bytea UNIQUE,
    -- What the stock client asks with, and the device that it named.
    code_hash bytea UNIQUE,
    device_id text,
    device_uuid text,
    device_name text,
    device_os text,
    device_address text,
    -- The invitation that this sign-in accepts.
    invite_hash bytea,
    -- Set when the browser comes back, so each state works once.
    returned_at timestamptz,
    -- What the provider said.
    user_id uuid REFERENCES users (id) ON DELETE CASCADE,
    subject text,
    groups text[] NOT NULL DEFAULT '{}',
    authenticated_at timestamptz,
    -- Set when the person confirmed the device. The client then gets its session.
    confirmed_at timestamptz,
    CHECK (kind = 'console' OR (code_hash IS NOT NULL AND device_id IS NOT NULL AND device_uuid IS NOT NULL)),
    CHECK ((user_id IS NULL) = (subject IS NULL))
);
CREATE INDEX sign_in_flows_by_user ON sign_in_flows (user_id);
CREATE INDEX sign_in_flows_by_network ON sign_in_flows (network);
