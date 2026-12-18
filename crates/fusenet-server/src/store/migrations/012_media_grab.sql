-- Keep the identity of an attempt even after history cleanup or release pruning.
CREATE TABLE media_grab (
  id INTEGER PRIMARY KEY,
  episode_id INTEGER NOT NULL REFERENCES episode(id) ON DELETE CASCADE,
  release_id INTEGER NOT NULL,
  quality TEXT NOT NULL,
  title TEXT NOT NULL,
  added_secs INTEGER NOT NULL,
  job TEXT UNIQUE,
  error TEXT,
  import_secs INTEGER,
  imported INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX media_episode ON media_grab(episode_id);
CREATE UNIQUE INDEX media_pending ON media_grab(release_id) WHERE job IS NULL AND error IS NULL;

CREATE TABLE media_search (
  id INTEGER PRIMARY KEY,
  episode_id INTEGER NOT NULL REFERENCES episode(id) ON DELETE CASCADE,
  searched INTEGER NOT NULL,
  results INTEGER NOT NULL
);
CREATE INDEX media_search_episode ON media_search(episode_id);

CREATE TABLE media_automation (
  singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
  minutes INTEGER NOT NULL,
  fallback INTEGER NOT NULL
);
INSERT INTO media_automation VALUES (1,0,0);
