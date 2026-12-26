-- The maintenance window of the server (ADR-0027). Null means that the server can be updated at any time.
ALTER TABLE update_settings ADD COLUMN server_window jsonb;
