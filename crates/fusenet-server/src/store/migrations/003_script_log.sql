-- What a job's script wrote, the end of it kept, beside the last line that script_line holds. It
-- is set exactly when script_line is, for a job whose server step ran or was to run a script; the
-- parser of the row refuses the other shapes, because ALTER TABLE cannot add a CHECK that reads
-- another column. The API never shows it, as SABnzbd 4.5.4 strips it from history.
ALTER TABLE job ADD COLUMN script_log TEXT;
