-- How often a device took the package of an offer without a result since then (ADR-0027).
ALTER TABLE update_offers ADD COLUMN downloads integer NOT NULL DEFAULT 0;
