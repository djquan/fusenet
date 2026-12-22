-- The reads that repeat, by an index of what they look for (docs/benchmarks.md has what each saves
-- and costs).

-- What a person asked another file for: the minute's look for searches that are due walked every
-- episode and every movie for the few there are, which is most often none.
CREATE INDEX episode_replace ON episode (replace_asked) WHERE replace_asked IS NOT NULL;
CREATE INDEX movie_replace ON movie (replace_asked) WHERE replace_asked IS NOT NULL;

-- The movies that are looked for and are not here, which Home and the same look read.
CREATE INDEX movie_missing ON movie (id) WHERE file IS NULL AND monitored = 1;

-- The searches of a show, those that ran included: its page read those of every show, and Wanted did so
-- for each of its twenty.
CREATE INDEX series_search_series ON series_search (series);

-- The requests to the indexers by time: a page of /api/v1/history sorted every one of them, and the
-- hourly prune read every one for those past their 90 days while the writer waited.
CREATE INDEX indexer_event_at ON indexer_event (at);
