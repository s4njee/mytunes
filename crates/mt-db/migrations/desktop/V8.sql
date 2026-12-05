-- Keep the phone's default reserve alongside its observed capacity. A desktop
-- override is independent and stays in devices.sync_selection.
ALTER TABLE devices ADD COLUMN reported_reserve_bytes INTEGER;
