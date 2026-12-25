-- Device passwords in address books (ADR-0019). They are in sealed_secrets, of the kind 'book' for a whole
-- shared book and 'book_entry' for one entry.
CREATE TABLE saved_password_settings (
    only_row boolean PRIMARY KEY DEFAULT true CHECK (only_row),
    personal boolean NOT NULL DEFAULT false,
    shared boolean NOT NULL DEFAULT false
);
INSERT INTO saved_password_settings DEFAULT VALUES;

-- Not the start of the transaction, because a change can wait for a lock.
ALTER TABLE sealed_secrets ADD COLUMN changed_at timestamptz NOT NULL DEFAULT clock_timestamp();

-- Names the sealed password of the entry. It stays when the device gets a new ID.
ALTER TABLE address_book_peers ADD COLUMN secret_id uuid NOT NULL UNIQUE DEFAULT gen_random_uuid();

-- Entries and books go in several ways, and none may leave a password behind.
CREATE FUNCTION remove_entry_password() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM sealed_secrets WHERE kind = 'book_entry' AND owner = OLD.secret_id;
    DELETE FROM password_receipts WHERE owner = OLD.secret_id;
    RETURN NULL;
END $$;
CREATE TRIGGER entry_password AFTER DELETE ON address_book_peers
    FOR EACH ROW EXECUTE FUNCTION remove_entry_password();

CREATE FUNCTION remove_book_password() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM sealed_secrets WHERE kind = 'book' AND owner = OLD.id;
    DELETE FROM password_receipts WHERE owner = OLD.id;
    RETURN NULL;
END $$;
CREATE TRIGGER book_password AFTER DELETE ON address_books
    FOR EACH ROW EXECUTE FUNCTION remove_book_password();

-- Without a device it is the password for the whole book.
CREATE VIEW saved_passwords AS
    SELECT s.kind, s.owner, b.id AS book_id, b.name IS NOT NULL AS shared, NULL::text AS rustdesk_id, '' AS alias, s.changed_at
    FROM sealed_secrets s JOIN address_books b ON b.id = s.owner
    WHERE s.kind = 'book'
    UNION ALL
    SELECT s.kind, s.owner, b.id, b.name IS NOT NULL, p.rustdesk_id, p.alias, s.changed_at
    FROM sealed_secrets s JOIN address_book_peers p ON p.secret_id = s.owner JOIN address_books b ON b.id = p.book_id
    WHERE s.kind = 'book_entry';

-- When an account last got or set a password of a shared book. The owner is the one in sealed_secrets.
CREATE TABLE password_receipts (
    owner uuid NOT NULL,
    user_id uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    received_at timestamptz NOT NULL,
    PRIMARY KEY (owner, user_id)
);

-- The passwords that someone knows who has no access any more.
CREATE VIEW known_passwords AS
    SELECT p.kind, p.owner, p.book_id, r.user_id
    FROM saved_passwords p
    JOIN password_receipts r ON r.owner = p.owner AND r.received_at >= p.changed_at
    JOIN users u ON u.id = r.user_id
    WHERE u.disabled_at IS NOT NULL OR u.absent_since IS NOT NULL
       OR NOT EXISTS (SELECT FROM address_book_access a WHERE a.book_id = p.book_id AND a.user_id = r.user_id);
