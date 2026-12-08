-- The finished jobs by archive, newest first, with the outcome and category beside: a count of
-- history (every mode=history poll, every /metrics scrape, the UI's totals) reads this index
-- alone, and a page of history walks it in the order it is shown, with no sort. job_history
-- stays for the retention, which reads by time across the archive and the rest.
CREATE INDEX job_finished ON job(archived, finished DESC, id DESC, outcome, category)
  WHERE phase = 'finished';
