-- What an import is about to put in the library, noted before it does: a JSON list
-- of {"path", "size"}, the path below the library. A file that is there and that no row names is a person's, and nothing moves it by itself.
ALTER TABLE series_grab ADD COLUMN placing TEXT;

-- Nothing says who placed the files that are recorded already, so none has a window of upgrades.
UPDATE episode SET file_first = NULL;

-- 017 wants every show read from TVmaze again. One a minute, the first now, and all of them within the
-- half day after which each is due anyway.
UPDATE series SET refreshed = due.at FROM (
  SELECT id, CAST(strftime('%s', 'now') AS INTEGER) - 43200
    + (row_number() OVER (ORDER BY id) - 1) * min(60, 43200 / count(*) OVER ()) AS at
  FROM series WHERE refreshed IS NULL) AS due
 WHERE series.id = due.id;

-- The other titles of a show, by which its releases may be named (docs/features/plan.md): those
-- TVmaze lists and those a person added. One that a person took away stays as a row, so that the next
-- read of TVmaze does not bring it back. A show that is here gets its titles when it is next read,
-- as every show is twice a day.

CREATE TABLE series_title (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  series       INTEGER NOT NULL REFERENCES series(id) ON DELETE CASCADE,
  key          TEXT NOT NULL,        -- what the title is compared by: a show has each key once
  title        TEXT NOT NULL,
  country      TEXT,                 -- ISO 3166, from TVmaze; NULL for the country the show is from
  source       TEXT NOT NULL CHECK (source IN ('tvmaze', 'person')),
  removed      INTEGER NOT NULL DEFAULT 0 CHECK (removed IN (0, 1)),
  UNIQUE (series, key)
);
