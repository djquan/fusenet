# Restore a backup in the browser

Use **Settings → Downloads → Backups** on the running server. The list shows
completed manual and daily backups in its data folder, newest first. To make
one, open **Schedules, quotas and backups** on the Downloads page and select
**Back up now**.

Only restore a copy you trust. Checksums detect changes to files, but anyone
who can replace the files can also replace the checksums. Protect the whole
backup directory like the live credentials.

## Check a copy

1. Select **Verify and preview** beside its UTC time and directory name.
2. Check **Database**. For an older backup, **Upgrade verified** shows the
   saved and target schema versions. Fusenet upgrades a temporary copy
   and checks its structure, integrity and foreign keys. The original
   backup and live database stay unchanged.
3. Compare the current and saved queue, history, series and movie counts.
   Check whether the backup has a local secrets file. If it has none,
   restoring removes the current `secrets.toml`.
4. Make sure you know the password from the backup and still have any
   external credentials. Verification checks the saved settings, database,
   checksums and queued NZBs. It also checks that the server can load the
   saved queue, pause settings and download schedule. It never contacts
   providers or reads external secrets from the backup's settings.

**Restore unavailable** gives the reason. The live queue must be empty,
including paused and held jobs. Let pending imports, media moves, fetches
and post-processing finish. If the backup itself holds unfinished file
operations, choose another copy. A conflicting file in `nzb/` stays untouched.

The browser accepts directory backups with `SHA256SUMS` from schema 34
through the running server's schema. A newer backup needs a newer server.
If the temporary upgrade fails, check free space and write access in
`nzb/tmp/` before trying again. Allow room for the database and its SQLite
journal. Each check discards its temporary copy.

The data folder and web access settings must match, including the
address, URL base, TLS and proxy rules.
Even with proxy or local sign-in, you need a current UI password.
Use regular files for the settings and local secrets and real directories for
`backups/` and `nzb/`. The service needs permission to replace the settings
file. Keep `nzb/` on the data volume with hard links enabled. For a move to
another machine, a backup without checksums or a pre-upgrade snapshot, follow the
[manual recovery instructions](library-and-automation.md#restore-a-backup).

## Replace the current state

Allow disk space for a backup of the current server, a working copy of the
selected backup and temporary replacement files. Keep a separate copy of
your media and unfinished downloads.

1. Enter your **current** password, check **Replace current settings and
   database with this backup**, then select **Restore and restart**.
2. Sign in with the **saved** password. The Backups page shows the restored
   directory and the **Rollback copy** of the previous server.
3. Check the saved paths, credentials and schedules. Update clients whose API
   keys changed. Check the library against the files on disk before resuming
   the queue. Resume Force-priority jobs individually when ready.

Fusenet stops, rechecks the selection and makes a verified manual rollback
copy before replacing the database, settings and local secrets. For an
older backup, it repeats the upgrade on a fresh copy and checks that the
counts still match the preview. It installs missing queued NZBs.

The restore ends all sessions, discards pending notifications to avoid
duplicate sends and pauses downloads. Other automation runs under the
restored settings. The restore leaves media, work folders, external
secrets and history NZBs on disk as they were.

## Roll back or recover from an interruption

To undo the restore, select **Verify and preview** for the named **Rollback
copy** and use the same steps. Daily rotation leaves this manual copy alone.
If jobs are waiting, keep them paused while you take and verify a fresh
backup. Save their work folders separately to preserve partial downloads.
Let the jobs finish before rolling back. If you cannot wait, use
[manual recovery](library-and-automation.md#restore-a-backup) in a separate
empty data folder and keep the original data and work folders intact.
Never run both servers against the same files.

A browser restore restarts the original command even without a supervisor.
If the process cannot start itself again, it exits with code 75. Start the
service as usual with the same configuration. Startup never retries a restore
request. **Restore interrupted** means the previous server state is still in
use. After an interrupted replacement, startup uses the private
`.fusenet-restore` file in the data folder to put the previous files back.
Leave the file and the rollback copy in place. If the files have changed or
the disk is full, startup can stop to protect them. Preserve both sets and
resolve the disk or file problem before starting again.
