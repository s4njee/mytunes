-- A first successful pairing enables sync by default. Explicit choices win.
INSERT OR IGNORE INTO settings (key, value)
SELECT 'desktop.sync', '{"enabled":true}'
WHERE EXISTS (SELECT 1 FROM devices);

CREATE TRIGGER devices_enable_sync_after_first_pairing
AFTER INSERT ON devices
BEGIN
    INSERT OR IGNORE INTO settings (key, value) VALUES ('desktop.sync', '{"enabled":true}');
END;
