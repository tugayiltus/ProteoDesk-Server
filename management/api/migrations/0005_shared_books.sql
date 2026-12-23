-- A book with a name is shared, a book without one is personal. An account has one personal book.
ALTER TABLE address_books
    DROP CONSTRAINT address_books_owner_id_key,
    ADD COLUMN name text;
CREATE UNIQUE INDEX address_books_personal ON address_books (owner_id) WHERE name IS NULL;
CREATE INDEX address_books_owner ON address_books (owner_id);
-- The stock client keeps books by name.
CREATE UNIQUE INDEX address_books_name ON address_books (lower(name));

CREATE TABLE address_book_shares (
    id uuid PRIMARY KEY,
    book_id uuid NOT NULL REFERENCES address_books (id) ON DELETE CASCADE,
    user_id uuid REFERENCES users (id) ON DELETE CASCADE,
    user_group_id uuid REFERENCES user_groups (id) ON DELETE CASCADE,
    -- Said openly, so a lost account or group never turns a share into one for everyone.
    everyone boolean NOT NULL DEFAULT false,
    -- The numbers of the client protocol: 1 read, 2 write, 3 full control.
    rule smallint NOT NULL CHECK (rule BETWEEN 1 AND 3),
    CHECK (num_nonnulls(user_id, user_group_id) + everyone::int = 1),
    UNIQUE NULLS NOT DISTINCT (book_id, user_id, user_group_id)
);
CREATE INDEX address_book_shares_user ON address_book_shares (user_id);
CREATE INDEX address_book_shares_user_group ON address_book_shares (user_group_id);

-- What each account may do with each book. Several shares give the strongest rule.
CREATE VIEW address_book_access AS
    SELECT user_id, book_id, shared, max(rule) AS rule
    FROM (
        SELECT owner_id AS user_id, id AS book_id, name IS NOT NULL AS shared, 3::smallint AS rule FROM address_books
        UNION ALL
        SELECT user_id, book_id, true, rule FROM address_book_shares WHERE user_id IS NOT NULL
        UNION ALL
        SELECT m.user_id, s.book_id, true, s.rule
        FROM address_book_shares s JOIN user_group_members m ON m.user_group_id = s.user_group_id
        UNION ALL
        SELECT u.id, s.book_id, true, s.rule FROM address_book_shares s CROSS JOIN users u WHERE s.everyone
    ) AS rules
    GROUP BY user_id, book_id, shared;
