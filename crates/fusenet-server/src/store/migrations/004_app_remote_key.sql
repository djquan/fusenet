-- What an app was given as its key. An app hands every key back masked, so the only way to know
-- whether the key it holds is the one fusenet has now is to remember a digest of what was pushed.
-- NULL for an entry that fusenet took over and has not pushed a key to yet.
ALTER TABLE app_remote ADD COLUMN key_digest BLOB;
