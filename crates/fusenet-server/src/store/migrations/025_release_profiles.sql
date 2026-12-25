-- A reusable copy. Changing a title or removing a profile leaves other titles alone.
CREATE TABLE release_profile (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL COLLATE NOCASE UNIQUE CHECK(length(name) BETWEEN 1 AND 64),
    resolution TEXT NOT NULL,
    upgrade INTEGER NOT NULL CHECK(upgrade IN (0, 1))
);
