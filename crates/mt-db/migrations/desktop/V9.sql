ALTER TABLE tracks ADD COLUMN remember_position INTEGER NOT NULL DEFAULT 0 CHECK (remember_position IN (0, 1));
ALTER TABLE tracks ADD COLUMN skip_when_shuffling INTEGER NOT NULL DEFAULT 0 CHECK (skip_when_shuffling IN (0, 1));
ALTER TABLE tracks ADD COLUMN resume_position_ms INTEGER NOT NULL DEFAULT 0 CHECK (resume_position_ms >= 0);
