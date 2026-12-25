-- The second factor (ADR-0017). Its key is in sealed_secrets.
ALTER TABLE users
    ADD COLUMN totp_since timestamptz,
    -- The time step of the last accepted code. No code of this step or an earlier one is accepted again.
    ADD COLUMN totp_step bigint NOT NULL DEFAULT 0;

ALTER TABLE sessions
    -- Names a session to its owner without its token.
    ADD COLUMN id uuid NOT NULL DEFAULT gen_random_uuid() UNIQUE,
    ADD COLUMN second_factor boolean NOT NULL DEFAULT false;

-- Each code replaces the app once and is deleted then. Only hashes are stored.
CREATE TABLE recovery_codes (
    user_id uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    code_hash bytea NOT NULL,
    PRIMARY KEY (user_id, code_hash)
);

-- A sign-in with a correct password that still needs a code.
CREATE TABLE sign_in_steps (
    reference_hash bytea PRIMARY KEY,
    user_id uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    kind text NOT NULL CHECK (kind IN ('console', 'client')),
    tries integer NOT NULL DEFAULT 0,
    expires_at timestamptz NOT NULL
);
CREATE INDEX sign_in_steps_by_user ON sign_in_steps (user_id);

-- One row.
CREATE TABLE sign_in_settings (
    only_row boolean PRIMARY KEY DEFAULT true CHECK (only_row),
    second_factor text NOT NULL DEFAULT 'nobody' CHECK (second_factor IN ('nobody', 'administrators', 'everyone'))
);
INSERT INTO sign_in_settings DEFAULT VALUES;

-- Accounts that must sign in with a second factor. Administrators are all who can open the administration pages.
CREATE VIEW second_factor_required AS
    SELECT u.id AS user_id
    FROM users u CROSS JOIN sign_in_settings s
    WHERE s.second_factor = 'everyone'
       OR s.second_factor = 'administrators' AND (
           u.is_admin
           OR EXISTS (SELECT FROM admin_rights WHERE user_id = u.id)
           OR EXISTS (SELECT FROM address_book_access WHERE user_id = u.id AND shared AND rule = 3)
       );
