-- A recovery code may replace a password and enable the account. An invitation may not.
ALTER TABLE one_time_codes ADD COLUMN recovery boolean NOT NULL DEFAULT false;

-- Secrets that the service must read again (ADR-0016). The key is in a file, never here.
CREATE TABLE sealed_secrets (
    kind text NOT NULL,
    owner uuid NOT NULL,
    key_id text NOT NULL,
    -- The nonce, then the encrypted value with its tag.
    sealed bytea NOT NULL,
    PRIMARY KEY (kind, owner)
);
