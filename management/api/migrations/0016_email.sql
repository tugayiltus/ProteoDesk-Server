-- A verified email address is a second factor when no app is set up (ADR-0017).
ALTER TABLE users ADD COLUMN email text;
CREATE UNIQUE INDEX users_by_email ON users (lower(email));

ALTER TABLE sign_in_steps
    -- Set when the code went out by email. The hash covers the reference too, which is not stored readable.
    ADD COLUMN code_hash bytea,
    -- The address that a step of the kind 'email' verifies.
    ADD COLUMN address text,
    DROP CONSTRAINT sign_in_steps_kind_check,
    ADD CONSTRAINT sign_in_steps_kind_check CHECK (kind IN ('console', 'client', 'email')),
    ADD CONSTRAINT sign_in_steps_email_check CHECK ((kind = 'email') = (address IS NOT NULL) AND (kind <> 'email' OR code_hash IS NOT NULL));

-- At most one row. The password is in sealed_secrets.
CREATE TABLE mail_settings (
    only_row boolean PRIMARY KEY DEFAULT true CHECK (only_row),
    host text NOT NULL,
    port integer NOT NULL CHECK (port BETWEEN 1 AND 65535),
    security text NOT NULL CHECK (security IN ('tls', 'starttls')),
    username text,
    sender text NOT NULL
);
