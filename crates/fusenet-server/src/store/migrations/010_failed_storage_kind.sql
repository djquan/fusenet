-- Whose a failed job's storage is: 'work' for the engine's work directory, which only the
-- engine's discard removes, or 'published' for the folder its server step published to before it
-- failed (its script, or putting the files in place), which is the user's and goes only when a
-- delete asks for the files. Set exactly when a failed job has a storage path; the parser of the
-- row refuses the other shapes, because ALTER TABLE cannot add a CHECK that reads another column.
-- A row of a version without the column is read from its path: the published folder is the job's
-- output_dir and folder.
ALTER TABLE job ADD COLUMN storage_kind TEXT CHECK (storage_kind IN ('work', 'published'));

UPDATE job SET storage_kind = CASE
    WHEN storage = rtrim(output_dir, '/') || '/' || folder THEN 'published'
    ELSE 'work'
  END
WHERE outcome = 'failed' AND storage IS NOT NULL;
