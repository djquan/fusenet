ALTER TABLE movie ADD COLUMN availability TEXT NOT NULL DEFAULT 'released'
    CHECK (availability IN ('announced', 'inCinemas', 'released'));
