-- A completed download with unfiled videos. Only the watcher records sources.
-- A confirmation survives a crash between the move and the catalogue update.
CREATE TABLE manual_import (
    nzo_id TEXT PRIMARY KEY REFERENCES job(nzo_id) ON DELETE CASCADE,
    videos TEXT NOT NULL,
    dismissed INTEGER NOT NULL DEFAULT 0,
    pending TEXT
);
