-- A completed download with unfiled videos. Only the watcher records sources.
-- A confirmation survives a crash between the move and the catalogue update.
CREATE TABLE manual_import (
    nzo_id TEXT PRIMARY KEY REFERENCES job(nzo_id) ON DELETE CASCADE,
    videos TEXT NOT NULL,
    dismissed INTEGER NOT NULL DEFAULT 0,
    pending TEXT,
    target TEXT GENERATED ALWAYS AS (json_extract(pending,'$.request.target')) VIRTUAL,
    CHECK(pending IS NULL OR target IS NOT NULL)
);

-- The claim and its reservation appear and disappear in the same write.
CREATE UNIQUE INDEX manual_pending ON manual_import(target) WHERE target IS NOT NULL;

-- Removing a watched title also removes its grabs. A stale pending row
-- would otherwise keep a restore waiting for a watcher that cannot find it.
CREATE TRIGGER forget_movie_import AFTER DELETE ON movie_grab
BEGIN
    DELETE FROM manual_import WHERE nzo_id=OLD.nzo_id;
END;
CREATE TRIGGER forget_series_import AFTER DELETE ON series_grab
BEGIN
    DELETE FROM manual_import WHERE nzo_id=OLD.nzo_id;
END;
