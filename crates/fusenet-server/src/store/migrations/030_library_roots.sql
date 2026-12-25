-- NULL follows the category folder, including any later settings change.
CREATE TABLE library_root (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    kind TEXT NOT NULL CHECK (kind IN ('movies','series')),
    path TEXT NOT NULL UNIQUE
);
ALTER TABLE movie ADD COLUMN root_id INTEGER REFERENCES library_root(id);
ALTER TABLE series ADD COLUMN root_id INTEGER REFERENCES library_root(id);
DROP INDEX movie_folder;
DROP INDEX series_folder;
CREATE UNIQUE INDEX movie_folder ON movie (COALESCE(root_id,0), folder COLLATE NOCASE);
CREATE UNIQUE INDEX series_folder ON series (COALESCE(root_id,0), folder COLLATE NOCASE);
