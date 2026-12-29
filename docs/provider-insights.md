# Provider and indexer performance

## Check a backup news server

Open **System → Status → News servers → Article delivery**. The table covers
today and the previous 29 UTC days. It uses the answers Fusenet already
received, so viewing the table costs no extra requests.

| Column | What counts |
| --- | --- |
| Completion | Intact articles divided by articles answered. An unanswered request, such as a connection reset, has no vote. |
| Missing or damaged | Negative article replies and damaged articles. These count even when the download failed. |
| Segments supplied | Distinct segments retained from each provider at the end of completed engine runs. A rejected article or a segment resumed from an earlier run adds nothing. |
| After another server failed | Of those segments, how many a different server had already tried unsuccessfully. A peer at the same priority can fill a gap. |
| Jobs as backup | Completed runs this provider supplied at least one segment for while a higher-priority provider was configured. |

For example, a primary that cannot log in never answers an article request.
The second server can supply a whole job as backup without filling an observed
article gap. If the primary instead reports three articles missing and the
backup supplies all three, the backup gets credit for three rescues in one job.
Fusenet does not ask the other providers for copies to try to establish
exclusivity.

The three contribution counts start with this version. They belong to the UTC
day the engine finished. The answer counts include work on failed and paused
downloads and can span several days. **History → Servers** shows backup and
rescue counts for a completed job. The completed event from
`fusenet download --json` includes `segments_supplied`, `segments_rescued`
and `is_backup` per server.
