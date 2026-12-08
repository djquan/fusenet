-- The grabs that served an app and that the hourly prune removed, per indexer, so that /metrics'
-- fusenet_indexer_grabs_total keeps counting them once their grab rows are gone.
CREATE TABLE grab_pruned (
  indexer_id INTEGER PRIMARY KEY,
  served     INTEGER NOT NULL
);

CREATE INDEX grab_at ON grab(at);
