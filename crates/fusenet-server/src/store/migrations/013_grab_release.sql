-- The grabs by the release they were of: the hourly prune deletes old releases, and each delete
-- looks up the grabs that name the release to make them forget it (ON DELETE SET NULL), which
-- walked the table for every release while the writer waited.
CREATE INDEX grab_release ON grab(release_id) WHERE release_id IS NOT NULL;
