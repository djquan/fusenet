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
