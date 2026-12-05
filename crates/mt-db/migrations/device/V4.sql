-- A sync replaces only playlists it already created, not playlists on the Pod.
CREATE TABLE sync_playlist_ids (
    remote_id TEXT PRIMARY KEY NOT NULL,
    local_id TEXT NOT NULL UNIQUE REFERENCES playlists (id) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
