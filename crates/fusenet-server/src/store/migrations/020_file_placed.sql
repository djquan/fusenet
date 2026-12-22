-- Whether fusenet placed the file an episode or a movie has. A file it only found is a person's, and a
-- grab leaves it where it is (docs/features/plan.md, Upgrades and Replace). file_first cannot say so: a
-- file that came by Replace, or beside a person's, is fusenet's own and has no window.
ALTER TABLE episode ADD COLUMN file_placed INTEGER NOT NULL DEFAULT 0 CHECK (file_placed IN (0, 1));
ALTER TABLE movie ADD COLUMN file_placed INTEGER NOT NULL DEFAULT 0 CHECK (file_placed IN (0, 1));

-- Since 018 and 019 only a file that was placed has a first time.
UPDATE episode SET file_placed = 1 WHERE file IS NOT NULL AND file_first IS NOT NULL;
UPDATE movie SET file_placed = 1 WHERE file IS NOT NULL AND file_first IS NOT NULL;
