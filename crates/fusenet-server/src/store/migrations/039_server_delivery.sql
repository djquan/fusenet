-- Only a completed run has a final supplier for each downloaded segment.
ALTER TABLE server_day ADD COLUMN supplied INTEGER NOT NULL DEFAULT 0;
ALTER TABLE server_day ADD COLUMN rescued INTEGER NOT NULL DEFAULT 0;
ALTER TABLE server_day ADD COLUMN backup_jobs INTEGER NOT NULL DEFAULT 0;
