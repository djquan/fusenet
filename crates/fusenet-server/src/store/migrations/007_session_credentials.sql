-- The digest of the keys and the password hash a session was made under. A session is good only
-- while the live settings have the same digest, so a login that was checked against a password
-- the operator has changed since opens nothing, even if its row is written after the change ended
-- every session. NULL for a session made before fusenet kept it, which opens nothing.
ALTER TABLE session ADD COLUMN credentials BLOB;
