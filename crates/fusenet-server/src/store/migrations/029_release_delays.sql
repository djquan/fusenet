-- The first delayed offer that could satisfy this item. Recheck the indexer and the
-- current rules at that point. The old offer itself is never reserved or auto-grabbed.
ALTER TABLE episode ADD COLUMN delay_until INTEGER;
ALTER TABLE movie ADD COLUMN delay_until INTEGER;
