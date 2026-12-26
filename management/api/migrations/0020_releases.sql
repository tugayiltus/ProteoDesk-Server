-- Releases whose signed metadata and files were checked (ADR-0011, ADR-0023). The files are in the update folder.
CREATE TABLE update_releases (
    version text PRIMARY KEY,
    channel text NOT NULL,
    manifest jsonb NOT NULL,
    added_at timestamptz NOT NULL DEFAULT now()
);
