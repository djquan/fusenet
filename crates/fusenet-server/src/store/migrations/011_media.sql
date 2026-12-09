-- The TV library. The writer connection has foreign_keys = ON, which is what makes these
-- REFERENCES hold. A wanted episode is monitored, has no row in episode_file, and has no air
-- date or one that is already here (air_date_secs <= the clock the caller passes).
--
-- episode_file has no UNIQUE on episode_id, so more than one file can name one episode.
--
-- Quality text is Quality::as_str.

CREATE TABLE root_folder (
  id   INTEGER PRIMARY KEY,
  path TEXT NOT NULL UNIQUE
);

CREATE TABLE quality_profile (
  id     INTEGER PRIMARY KEY,
  name   TEXT NOT NULL UNIQUE,
  cutoff TEXT NOT NULL CHECK (cutoff IN (
    'hdtv_720', 'hdtv_1080', 'web_720', 'web_1080', 'web_2160',
    'bluray_720', 'bluray_1080', 'bluray_2160'))
);

CREATE TABLE quality_item (
  profile_id INTEGER NOT NULL REFERENCES quality_profile(id) ON DELETE CASCADE,
  position   INTEGER NOT NULL CHECK (position >= 0),
  quality    TEXT NOT NULL CHECK (quality IN (
    'hdtv_720', 'hdtv_1080', 'web_720', 'web_1080', 'web_2160',
    'bluray_720', 'bluray_1080', 'bluray_2160')),
  allowed    INTEGER NOT NULL CHECK (allowed IN (0, 1)),
  PRIMARY KEY (profile_id, position),
  UNIQUE (profile_id, quality)
);

CREATE TABLE series (
  id             INTEGER PRIMARY KEY,
  tmdb_id        INTEGER NOT NULL,
  title          TEXT NOT NULL,
  sort_title     TEXT NOT NULL,
  root_folder_id INTEGER NOT NULL REFERENCES root_folder(id),
  path_relative  TEXT NOT NULL,
  profile_id     INTEGER NOT NULL REFERENCES quality_profile(id),
  monitor        TEXT NOT NULL CHECK (monitor IN ('all', 'future', 'none')),
  added_secs     INTEGER NOT NULL
);
CREATE UNIQUE INDEX series_tmdb ON series(tmdb_id);

CREATE TABLE season (
  id        INTEGER PRIMARY KEY,
  series_id INTEGER NOT NULL REFERENCES series(id) ON DELETE CASCADE,
  number    INTEGER NOT NULL CHECK (number >= 0),
  monitored INTEGER NOT NULL CHECK (monitored IN (0, 1)),
  UNIQUE (series_id, number)
);

CREATE TABLE episode (
  id             INTEGER PRIMARY KEY,
  series_id      INTEGER NOT NULL REFERENCES series(id) ON DELETE CASCADE,
  season_id      INTEGER NOT NULL REFERENCES season(id) ON DELETE CASCADE,
  season_number  INTEGER NOT NULL CHECK (season_number >= 0),
  episode_number INTEGER NOT NULL CHECK (episode_number >= 0),
  title          TEXT NOT NULL,
  air_date_secs  INTEGER,
  monitored      INTEGER NOT NULL CHECK (monitored IN (0, 1)),
  UNIQUE (series_id, season_number, episode_number)
);
-- Wanted reads monitored episodes and the series they belong to.
CREATE INDEX episode_wanted ON episode(monitored, series_id);

CREATE TABLE episode_file (
  id            INTEGER PRIMARY KEY,
  series_id     INTEGER NOT NULL REFERENCES series(id) ON DELETE CASCADE,
  episode_id    INTEGER NOT NULL REFERENCES episode(id) ON DELETE CASCADE,
  relative_path TEXT NOT NULL,
  quality       TEXT NOT NULL CHECK (quality IN (
    'hdtv_720', 'hdtv_1080', 'web_720', 'web_1080', 'web_2160',
    'bluray_720', 'bluray_1080', 'bluray_2160')),
  size          INTEGER NOT NULL CHECK (size >= 0)
);
CREATE INDEX episode_file_episode ON episode_file(episode_id);
