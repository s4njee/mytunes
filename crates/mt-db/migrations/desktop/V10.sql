CREATE TABLE device_manual_tracks (
    device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    PRIMARY KEY (device_id, track_id)
);

INSERT INTO device_manual_tracks (device_id, track_id)
SELECT device_tracks.device_id, device_tracks.track_id
FROM device_tracks JOIN devices ON devices.id = device_tracks.device_id
WHERE devices.sync_mode = 'manual';
