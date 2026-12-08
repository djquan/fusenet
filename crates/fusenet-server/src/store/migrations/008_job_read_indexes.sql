-- The finished jobs by archive, newest first, with the outcome and category beside: a count of
-- history (every mode=history poll, every /metrics scrape, the UI's totals) reads this index
-- alone, and a page of history walks it in the order it is shown, with no sort. job_history
-- stays for the retention, which reads by time across the archive and the rest.
CREATE INDEX job_finished ON job(archived, finished DESC, id DESC, outcome, category)
  WHERE phase = 'finished';

-- The jobs by the release they were grabbed from, and by name in any case: the Search page's
-- marks find a release's jobs by its id, its NZB (job_content) or its title, one indexed search
-- each, where the join's OR walked the table for every release.
CREATE INDEX job_release ON job(release_id) WHERE release_id IS NOT NULL;
CREATE INDEX job_name ON job(name COLLATE NOCASE);
