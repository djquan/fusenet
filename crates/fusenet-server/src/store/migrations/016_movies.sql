-- Watched movies (docs/features/plan.md): the movies the user wants, the downloads made for them,
-- the releases that failed, and the searches that wait to run. A movie's state is never stored: it
-- is worked out from its dates, its file and a live grab.

CREATE TABLE movie (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,   -- never reused: a link to a removed movie finds nothing
  tmdb          INTEGER NOT NULL UNIQUE,
  imdb          TEXT,
  title         TEXT NOT NULL,
  original      TEXT,                 -- the title in its own language, when it is another
  year          INTEGER,
  year_was      INTEGER,              -- the year before TMDB last moved it: a release may name either
  status        TEXT NOT NULL,        -- TMDB's: Rumored, Planned, In Production, Post Production, Released, Canceled
  runtime       INTEGER,              -- in minutes
  cinemas       INTEGER,              -- the start in UTC of the day it comes to cinemas in the region
  digital       INTEGER,              -- the same of its digital release
  physical      INTEGER,              -- the same of its release on disc
  folder        TEXT NOT NULL,        -- "Title (Year)", made safe, kept once a file is in it
  resolution    TEXT NOT NULL,        -- as series.resolution
  upgrade       INTEGER NOT NULL DEFAULT 0 CHECK (upgrade IN (0, 1)),
  monitored     INTEGER NOT NULL CHECK (monitored IN (0, 1)),
  added         INTEGER NOT NULL,
  refreshed     INTEGER,              -- the last good read of TMDB
  searched      INTEGER,              -- the last search for it, for the schedule
  file          TEXT,                 -- path below the library once imported
  file_size     INTEGER,
  file_quality  TEXT,
  file_revision INTEGER NOT NULL DEFAULT 1,
  file_release  TEXT,
  file_first    INTEGER,
  file_at       INTEGER,
  replace_asked INTEGER
);

-- Two movies never share a folder of the library, whatever the case of their names.
CREATE UNIQUE INDEX movie_folder ON movie (folder COLLATE NOCASE);
CREATE INDEX movie_arrived ON movie (file_at) WHERE file_at IS NOT NULL;

CREATE TABLE movie_grab (
  nzo_id       TEXT PRIMARY KEY,     -- the job; its row is the truth about its state
  movie        INTEGER NOT NULL REFERENCES movie(id) ON DELETE CASCADE,
  indexer      INTEGER NOT NULL,
  guid         TEXT NOT NULL,
  title        TEXT NOT NULL,
  quality      TEXT NOT NULL,
  revision     INTEGER NOT NULL DEFAULT 1,
  grabbed      INTEGER NOT NULL,
  settled      INTEGER,              -- set once imported or blocked; the row stays as history
  outcome      TEXT,                 -- NULL while live, 'imported', or the block reason
  tries        INTEGER NOT NULL DEFAULT 0,  -- imports that failed
  next_try     INTEGER               -- no import before this time after a failure
);

CREATE INDEX movie_grab_movie ON movie_grab (movie);
CREATE INDEX movie_grab_live ON movie_grab (grabbed) WHERE settled IS NULL;

CREATE TABLE movie_block (
  movie        INTEGER NOT NULL REFERENCES movie(id) ON DELETE CASCADE,
  title        TEXT NOT NULL,        -- a release is blocked by its title, on every indexer
  reason       TEXT NOT NULL,
  blocked      INTEGER NOT NULL,
  PRIMARY KEY (movie, title)
);

CREATE TABLE movie_search (
  id           INTEGER PRIMARY KEY,
  movie        INTEGER NOT NULL REFERENCES movie(id) ON DELETE CASCADE,
  asked        INTEGER NOT NULL,
  finished     INTEGER,              -- NULL while it waits; a finished row is its result
  grabbed      INTEGER,
  note         TEXT                  -- as series_search.note
);

CREATE UNIQUE INDEX movie_search_once ON movie_search (movie) WHERE finished IS NULL;
