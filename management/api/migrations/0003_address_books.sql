CREATE TABLE address_books (
    id uuid PRIMARY KEY,
    owner_id uuid NOT NULL UNIQUE REFERENCES users (id)
);

-- Entries belong to their book, not to devices: a book may name any ID or direct address.
-- Device passwords and their hashes are not stored. Either one opens the device.
CREATE TABLE address_book_peers (
    book_id uuid NOT NULL REFERENCES address_books (id) ON DELETE CASCADE,
    rustdesk_id text NOT NULL,
    alias text NOT NULL DEFAULT '',
    username text NOT NULL DEFAULT '',
    hostname text NOT NULL DEFAULT '',
    platform text NOT NULL DEFAULT '',
    note text NOT NULL DEFAULT '',
    tags text[] NOT NULL DEFAULT '{}',
    PRIMARY KEY (book_id, rustdesk_id)
);

CREATE TABLE address_book_tags (
    book_id uuid NOT NULL REFERENCES address_books (id) ON DELETE CASCADE,
    name text NOT NULL,
    color bigint NOT NULL,
    PRIMARY KEY (book_id, name)
);
