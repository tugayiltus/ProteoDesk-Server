-- How often a device took the package of an offer since the last decision of an administrator (ADR-0027).
ALTER TABLE update_offers ADD COLUMN downloads integer NOT NULL DEFAULT 0;
