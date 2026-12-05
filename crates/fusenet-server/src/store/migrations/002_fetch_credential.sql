-- Which key an addurl came with, which decides how far its fetch may reach: a link on this
-- machine that Prowlarr added with the full key must be fetched with the full key's reach after
-- a restart too. It is set exactly when fetch_url is, for a job that is grabbing and for one
-- whose fetch failed; the parser of the row refuses the other shapes, because ALTER TABLE
-- cannot add a CHECK that reads another column.
ALTER TABLE job ADD COLUMN fetch_credential TEXT CHECK (fetch_credential IN ('full', 'nzb'));

-- A link a version without the column was fetching was fetched as the NZB key's, which reaches
-- the least. It is still.
UPDATE job SET fetch_credential = 'nzb' WHERE fetch_url IS NOT NULL;
