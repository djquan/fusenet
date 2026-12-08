-- The indexer's url when it listed the release. A grab reveals the indexer's key into the
-- release's upstream_url, so it is made only while the indexer still has this url: the key of an
-- indexer that was pointed somewhere else never goes to the address the old one listed. NULL for a
-- release listed before fusenet kept it, which no grab uses.
ALTER TABLE release ADD COLUMN indexer_url TEXT;
