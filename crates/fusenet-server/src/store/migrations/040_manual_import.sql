-- A completed download with unfiled videos. Only the watcher records sources.
-- A confirmation survives a crash between the move and the catalogue update.
CREATE TABLE manual_import (
    nzo_id TEXT PRIMARY KEY REFERENCES job(nzo_id) ON DELETE CASCADE,
    videos TEXT NOT NULL,
    dismissed INTEGER NOT NULL DEFAULT 0,
    pending TEXT
);

-- Outstanding confirmations are rare and checked on each watcher step.
CREATE INDEX manual_pending ON manual_import(nzo_id) WHERE pending IS NOT NULL;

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
