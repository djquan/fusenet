-- Watched series (docs/series/plan.md): the shows the user watches, their episodes as TVmaze lists
-- them, the downloads made for them, the releases that failed, and the searches that wait to run.
-- Nothing here stores an episode's state: it is worked out from the air date, the file and a live
-- grab, so it cannot disagree with the job or the clock.

CREATE TABLE series (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,    -- never reused: a link to a removed show finds nothing
  tvmaze       INTEGER NOT NULL UNIQUE,
  tvdb         INTEGER,
  imdb         TEXT,
  title        TEXT NOT NULL,
  year         INTEGER,
  status       TEXT NOT NULL,        -- TVmaze's: Running, Ended, To Be Determined, In Development
  network      TEXT,
  country      TEXT,                 -- the network's country, ISO 3166 (US, GB), for release names that add it
  folder       TEXT NOT NULL,        -- "Show (Year)", made safe once at add, never renamed
  resolution   TEXT NOT NULL,        -- any, or one resolution: 480p, 576p, 720p, 1080p, 2160p, unknown
  monitored    INTEGER NOT NULL CHECK (monitored IN (0, 1)),  -- the show is watched: no episode is wanted while 0
  monitor_new  INTEGER NOT NULL DEFAULT 1 CHECK (monitor_new IN (0, 1)),  -- a new episode is monitored when 1
  added        INTEGER NOT NULL,
  refreshed    INTEGER               -- the last good read of TVmaze
);

-- Two shows never share a folder of the library, whatever the case of their names.
CREATE UNIQUE INDEX series_folder ON series (folder COLLATE NOCASE);

CREATE TABLE episode (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  series       INTEGER NOT NULL REFERENCES series(id) ON DELETE CASCADE,
  tvmaze       INTEGER NOT NULL UNIQUE,
  season       INTEGER NOT NULL,
  number       INTEGER,              -- NULL for a special TVmaze gives no number: listed, never wanted
  title        TEXT NOT NULL,
  aired        INTEGER,              -- unix seconds of the airstamp, NULL when unknown
  monitored    INTEGER NOT NULL CHECK (monitored IN (0, 1)),
  file         TEXT,                 -- path below the library once imported
  file_size    INTEGER,
  file_quality TEXT,
  searched     INTEGER,              -- the last search that asked for it, for the backlog schedule
  UNIQUE (series, season, number)
);

CREATE TABLE series_grab (
  nzo_id       TEXT PRIMARY KEY,     -- the job; its row is the truth about its state
  series       INTEGER NOT NULL REFERENCES series(id) ON DELETE CASCADE,
  indexer      INTEGER NOT NULL,
  guid         TEXT NOT NULL,
  title        TEXT NOT NULL,
  quality      TEXT NOT NULL,
  grabbed      INTEGER NOT NULL,
  settled      INTEGER,              -- set once imported or blocked; the row stays as history
  outcome      TEXT,                 -- why it settled: NULL while live, 'imported', or the block reason
  tries        INTEGER NOT NULL DEFAULT 0,  -- imports that failed
  next_try     INTEGER               -- no import before this time after a failure
);

CREATE INDEX series_grab_series ON series_grab (series);
CREATE INDEX series_grab_live ON series_grab (grabbed) WHERE settled IS NULL;

CREATE TABLE series_grab_episode (
  nzo_id       TEXT NOT NULL REFERENCES series_grab(nzo_id) ON DELETE CASCADE,
  episode      INTEGER NOT NULL REFERENCES episode(id) ON DELETE CASCADE,
  PRIMARY KEY (nzo_id, episode)
);

CREATE INDEX series_grab_episode_episode ON series_grab_episode (episode);

CREATE TABLE series_block (
  series       INTEGER NOT NULL REFERENCES series(id) ON DELETE CASCADE,
  title        TEXT NOT NULL,        -- a release is blocked by its title, on every indexer
  reason       TEXT NOT NULL,
  blocked      INTEGER NOT NULL,
  PRIMARY KEY (series, title)
);

-- A durable queue of searches and their results. Both NULL is the whole show; a season alone is
-- that season; an episode is that episode. A search that is asked again while it waits is one row;
-- a finished row keeps what it found until it is pruned.
CREATE TABLE series_search (
  id           INTEGER PRIMARY KEY,
  series       INTEGER NOT NULL REFERENCES series(id) ON DELETE CASCADE,
  season       INTEGER,
  episode      INTEGER REFERENCES episode(id) ON DELETE CASCADE,
  asked        INTEGER NOT NULL,
  finished     INTEGER,              -- NULL while it waits; a finished row is its result
  grabbed      INTEGER,              -- releases it grabbed
  note         TEXT,                 -- why it grabbed nothing: no indexer answered, nothing wanted
  CHECK (episode IS NULL OR season IS NULL)
);

CREATE UNIQUE INDEX series_search_once
  ON series_search (series, COALESCE(season, -1), COALESCE(episode, -1)) WHERE finished IS NULL;
CREATE INDEX series_search_episode ON series_search (episode);
