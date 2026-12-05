-- Sequence numbers are never reused, even after clearing the draft. This
-- lets a delayed acknowledgement delete only the rows from its snapshot.
CREATE TABLE on_the_go_items (
    position INTEGER PRIMARY KEY AUTOINCREMENT,
    track_id TEXT NOT NULL REFERENCES tracks (id) ON DELETE CASCADE
) STRICT;

CREATE INDEX on_the_go_track_id ON on_the_go_items (track_id);

CREATE TABLE on_the_go_upload (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    event_id BLOB NOT NULL REFERENCES events (event_id) ON DELETE CASCADE,
    through_position INTEGER NOT NULL
) STRICT;

CREATE TRIGGER on_the_go_uploaded AFTER UPDATE OF acked ON events
WHEN old.acked = 0 AND new.acked = 1 AND new.kind = 'otg'
BEGIN
    DELETE FROM on_the_go_items
    WHERE position <= (
        SELECT through_position FROM on_the_go_upload WHERE event_id = new.event_id
    );
    DELETE FROM on_the_go_upload WHERE event_id = new.event_id;
END;
