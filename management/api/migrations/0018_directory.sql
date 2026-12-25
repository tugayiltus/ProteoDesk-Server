-- Sign-in through one directory over LDAP (ADR-0018). It is a provider without an issuer.
-- The password of its search account is in sealed_secrets.
ALTER TABLE identity_providers
    ALTER COLUMN issuer DROP NOT NULL,
    ALTER COLUMN client_id DROP NOT NULL,
    ADD CONSTRAINT identity_providers_kind_check CHECK ((issuer IS NULL) = (client_id IS NULL));
CREATE UNIQUE INDEX one_directory ON identity_providers ((issuer IS NULL)) WHERE issuer IS NULL;

CREATE TABLE directories (
    provider_id uuid PRIMARY KEY REFERENCES identity_providers (id) ON DELETE CASCADE,
    -- ldaps:// starts encrypted. ldap:// is encrypted with StartTLS before anything else is sent.
    url text NOT NULL,
    -- The full name of the account that searches. It only needs to read.
    search_account text NOT NULL,
    base text NOT NULL,
    -- The filter that people have to match.
    people text NOT NULL,
    -- What people enter as their user name.
    login_attribute text NOT NULL,
    -- What names a person for ever. Cannot change while accounts use it.
    id_attribute text NOT NULL CHECK (id_attribute IN ('objectGUID', 'entryUUID')),
    -- The last regular check that the directory answered.
    answered_at timestamptz NOT NULL DEFAULT now()
);

-- Set while the directory of the account does not have the person any more, or does not answer for too long.
ALTER TABLE users ADD COLUMN absent_since timestamptz;
