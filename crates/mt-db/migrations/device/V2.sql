-- E9.S3: metadata for tracks whose files are still downloading. Rows move to
-- `tracks` in one small transaction when their album batch is verified, so the
-- visible library is always a set of complete albums (ADR-0033).
CREATE TABLE sync_staged_tracks (
    id TEXT PRIMARY KEY NOT NULL,
    plan_id TEXT NOT NULL,
    rel_path TEXT NOT NULL,
    row TEXT NOT NULL CHECK (json_valid(row) AND json_type(row) = 'object')
) STRICT, WITHOUT ROWID;

CREATE INDEX sync_staged_tracks_plan ON sync_staged_tracks (plan_id);
