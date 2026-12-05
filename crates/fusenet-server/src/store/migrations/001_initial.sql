CREATE TABLE meta (key TEXT PRIMARY KEY, value BLOB NOT NULL);
-- keys: link_secret (32 random bytes), history_counter (SABnzbd last_history_update),
--       boot_id (/proc/sys/kernel/random/boot_id at start), clean_exit (0 or 1),
--       pause_reasons (JSON set: user, disk), pause_until (epoch seconds, pause_int),
--       setup_token_hash (until the first password is set), indexer_ids_used (JSON list),
--       categories_seeded (set once the default categories were written)

CREATE TABLE job (
  id             INTEGER PRIMARY KEY AUTOINCREMENT,
  nzo_id         TEXT NOT NULL UNIQUE,
  content        BLOB,                         -- JobId, 32 bytes; NULL while grabbing or after a failed fetch
  name           TEXT NOT NULL,
  output_dir     TEXT,                         -- absolute; set at add, frozen once the engine has a work dir
  folder         TEXT,                         -- engine-safe, numbered; set at add, frozen once the engine has a work dir
  category       TEXT NOT NULL DEFAULT '*',
  priority       INTEGER NOT NULL,             -- -1..2
  paused         INTEGER NOT NULL DEFAULT 0,
  position       INTEGER NOT NULL,
  pp             INTEGER NOT NULL,             -- 0..3
  script         TEXT,                         -- NULL until M11
  passwords      TEXT NOT NULL DEFAULT '[]',   -- JSON list
  source         TEXT NOT NULL,                -- upload, url, local, watched, grab
  source_name    TEXT,                         -- file name, path, or the URL with key values blanked
  fetch_url      TEXT,                         -- the real addurl URL; kept for grabbing and failed-fetch rows only
  grab_origin    TEXT,                         -- ui, api_v1, newznab_link
  release_id     INTEGER REFERENCES release(id) ON DELETE SET NULL,
  release_indexer TEXT,                        -- copied at link time, survives the release prune
  release_title  TEXT,
  grab_attempts  INTEGER NOT NULL DEFAULT 0,
  next_try       INTEGER,
  hold           TEXT CHECK (hold IN ('servers','disk','busy')),
  hold_needed    INTEGER,                      -- bytes, for a disk hold
  hold_path      TEXT,                         -- the directory on the short disk, for a disk hold
  hold_since     INTEGER,
  strikes        INTEGER NOT NULL DEFAULT 0,   -- HP20: ends in a row with one hold cause and no new bytes
  bytes_total    INTEGER NOT NULL DEFAULT 0,
  bytes_done     INTEGER NOT NULL DEFAULT 0,
  files_total    INTEGER NOT NULL DEFAULT 0,
  added          INTEGER NOT NULL,             -- epoch seconds
  phase          TEXT NOT NULL CHECK (phase IN ('grabbing','waiting','held','active','finished')),
  first_submit   INTEGER,                      -- when the dispatcher first submitted; display only (V21)
  started        INTEGER,
  post_step      TEXT CHECK (post_step IN ('moving','running')),
  post_input     TEXT,                         -- JSON {files:[...], renames:[{from,to}]}, set with post_step
  script_started INTEGER,
  outcome        TEXT CHECK (outcome IN ('completed','failed')),
  fail_kind      TEXT,
  fail_message   TEXT,
  storage        TEXT,
  finished       INTEGER,
  download_secs  INTEGER,
  postproc_secs  INTEGER,
  bytes_fetched  INTEGER,
  stage_log      TEXT,                         -- JSON [{name, actions:[...]}]
  script_line    TEXT,
  label          TEXT,                         -- ALTERNATIVE, DUPLICATE
  archived       INTEGER NOT NULL DEFAULT 0,   -- SABnzbd history archive
  journal_untrusted INTEGER NOT NULL DEFAULT 0, -- set by the power-loss rule on a retryable Failed row
  CHECK ((phase = 'finished') = (outcome IS NOT NULL)),
  CHECK (phase <> 'grabbing' OR content IS NULL),
  CHECK (phase NOT IN ('waiting','held','active') OR (content IS NOT NULL AND folder IS NOT NULL)),
  CHECK ((phase = 'held') = (hold IS NOT NULL)),
  CHECK (outcome IS NULL OR content IS NOT NULL OR folder IS NULL),
  CHECK (post_step IS NULL OR phase = 'active'),
  CHECK (outcome <> 'completed' OR (storage IS NOT NULL AND content IS NOT NULL AND folder IS NOT NULL)),
  CHECK (journal_untrusted = 0 OR outcome = 'failed')
);
CREATE INDEX job_queue   ON job(phase, priority DESC, position) WHERE phase != 'finished';
CREATE INDEX job_history ON job(finished DESC) WHERE phase = 'finished';
CREATE INDEX job_content ON job(content);
CREATE INDEX job_target  ON job(output_dir, folder COLLATE NOCASE);

CREATE TABLE release (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  indexer_id   INTEGER NOT NULL,
  guid         TEXT NOT NULL,
  title        TEXT NOT NULL,
  size         INTEGER,
  posted       INTEGER,
  category     INTEGER,                        -- Newznab number
  upstream_url TEXT NOT NULL,                  -- the indexer key replaced by {{indexer_key}}
  info_url     TEXT,                           -- http or https only, else NULL
  content      BLOB,                           -- JobId of the last NZB served for it
  content_at   INTEGER,                        -- when; repeats within 24 h come from nzb/
  last_seen    INTEGER NOT NULL,
  UNIQUE (indexer_id, guid)
);

CREATE TABLE grab (
  id          INTEGER PRIMARY KEY AUTOINCREMENT,
  release_id  INTEGER REFERENCES release(id) ON DELETE SET NULL,
  indexer_id  INTEGER NOT NULL,
  at          INTEGER NOT NULL,
  origin      TEXT NOT NULL,
  user_agent  TEXT,
  content     BLOB,                            -- JobId of the bytes served, NULL on failure
  ok          INTEGER NOT NULL,
  from_cache  INTEGER NOT NULL DEFAULT 0,
  error       TEXT
);
CREATE INDEX grab_content ON grab(content, at);

CREATE TABLE indexer_event (                   -- limits, backoff, /api/v1/history, indexerstats
  id INTEGER PRIMARY KEY, indexer_id INTEGER NOT NULL, at INTEGER NOT NULL,
  kind TEXT NOT NULL,                          -- query, rss, grab, auth, caps
  ok INTEGER NOT NULL, millis INTEGER, user_agent TEXT, host TEXT, error TEXT
);
CREATE INDEX indexer_event_window ON indexer_event(indexer_id, kind, at);

CREATE TABLE indexer_state (
  indexer_id INTEGER PRIMARY KEY, caps BLOB, caps_fetched INTEGER,
  failures INTEGER NOT NULL DEFAULT 0, disabled_until INTEGER, last_error TEXT, apilimits TEXT
);

CREATE TABLE server_day (                      -- SABnzbd server_stats and history *_size
  server TEXT NOT NULL, day TEXT NOT NULL, bytes INTEGER NOT NULL,
  articles_tried INTEGER NOT NULL, articles_ok INTEGER NOT NULL,
  PRIMARY KEY (server, day)
);

CREATE TABLE session (token_hash BLOB PRIMARY KEY, created INTEGER NOT NULL, last_seen INTEGER NOT NULL);
CREATE TABLE warning (id INTEGER PRIMARY KEY, at INTEGER NOT NULL, kind TEXT NOT NULL, text TEXT NOT NULL);
CREATE TABLE app_remote (app TEXT NOT NULL, kind TEXT NOT NULL, local_id INTEGER NOT NULL, -- 0 for the download client
  remote_id INTEGER NOT NULL, PRIMARY KEY (app, kind, local_id));
