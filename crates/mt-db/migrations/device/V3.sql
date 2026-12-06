-- Keep receipts for 30 days after the desktop first acknowledges them.
-- Older schemas did not store that time. Start their retention at migration
-- rather than dropping acknowledged events immediately on upgrade.
ALTER TABLE events ADD COLUMN acknowledged_at INTEGER;
UPDATE events
SET acknowledged_at = CAST(unixepoch('subsec') * 1000 AS INTEGER)
WHERE acked = 1;

DROP TRIGGER events_append;
CREATE TRIGGER events_append BEFORE INSERT ON events
WHEN new.acked <> 0 OR new.acknowledged_at IS NOT NULL
    OR EXISTS (SELECT 1 FROM events WHERE event_id = new.event_id)
BEGIN
    SELECT RAISE(ABORT, 'device events must be new and unacknowledged');
END;

DROP TRIGGER events_immutable;
CREATE TRIGGER events_immutable BEFORE UPDATE ON events
WHEN new.event_id IS NOT old.event_id OR new.ts IS NOT old.ts
    OR new.kind IS NOT old.kind OR new.payload IS NOT old.payload OR new.acked < old.acked
    OR (new.acked = 1 AND new.acknowledged_at IS NULL)
    OR (new.acknowledged_at IS NOT old.acknowledged_at AND NOT (old.acked = 0 AND new.acked = 1))
BEGIN
    SELECT RAISE(ABORT, 'device events are immutable except for acknowledging them');
END;

DROP TRIGGER events_no_delete;
CREATE TRIGGER events_no_delete BEFORE DELETE ON events
WHEN old.acked = 0 OR old.acknowledged_at IS NULL
    OR old.acknowledged_at > CAST(unixepoch('subsec') * 1000 AS INTEGER) - 2592000000
BEGIN
    SELECT RAISE(ABORT, 'device events must be acknowledged for at least 30 days');
END;
CREATE INDEX events_receipts ON events (acknowledged_at) WHERE acked = 1;
