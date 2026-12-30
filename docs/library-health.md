# Check your library and plan disk space

## Check a library

Open **System → Library health** and choose **Check files** beside a series or movie folder.
Use **Manage folders** to register another root. A check reads the catalogue and local file metadata.
It leaves the files, monitoring settings and download queue alone.

Select an issue type to filter the results. Each page shows up to 50 findings.
**Check again**, a filter change or opening another page reads the current state again.

| Finding | What to check |
| --- | --- |
| Missing file | Fusenet recorded a video that it can no longer find. Check the mount and look for a renamed file before you forget the old path. |
| Linked path | A symbolic link replaced a recorded file or a folder above it. Restore the original path or review the mount. |
| Size changed or Empty file | Compare the recorded size with the file on disk. Check that the copy finished before you update the record. |
| Possible duplicate | Two videos in a series folder match the same episode, or a movie folder has multiple videos. Compare both paths. Extras and alternate cuts can be intentional. |
| Unrecognized | No movie or episode owns the video. A file directly under a root needs a title folder before you can import it. |
| Quality mismatch | The filename and record disagree on a known resolution or source, or the known resolution falls below the target. Check the media details on the title page. |
| Broken import | An import has failed and awaits another attempt, or a download contained no matching video and the title still lacks a file. For a completed download with unfiled videos, [import a video by hand](library-and-automation.md#file-a-completed-download-by-hand) from **Needs attention**. Open the title to review its downloads and search options. |

When two categories share a root, each check skips the other catalogue’s title folders. A nested library has its own check.
A multi-episode file counts once. The check uses existing episode assignments before it considers the filename.
It does not decode video, compare file contents or assume that two editions can replace one another.

## Schedule a daily check

In **System → Library health**, expand **Daily check**. Choose a time in the [schedule time zone](library-and-automation.md#schedule-downloads-and-backups) shown beside the field and save.
The check is off until you choose a time. If today's time has passed, Fusenet runs the check
when you save or when the server next starts that day. A restart keeps a completed check.

The daily check reads all configured roots in turn with the same limits as **Check files**.
**Last check** shows the time and counts for each folder. **Needs attention** links here if
the check found an issue, an incomplete scan or an unavailable root. Destinations subscribed
to **Needs attention** get an alert when the summary changes. Repeated checks with
the same counts stay quiet. A delayed alert includes only the latest unresolved summary,
without filenames.

Choose **Review files** to read the current findings for a folder. After a repair, use
**Check all again** to refresh the summary. A manual folder view leaves the last daily report
alone. **Turn off** cancels future checks and removes the summary. An inspection already
reading a folder may finish, but its result cannot turn checks back on.

## Verify what a release contains

Open **Details** on an episode or **Media info** on a movie to compare its recorded
release with the streams in the file. **Release mismatch** lists differences
in resolution, video codec, SDR or HDR, audio codec and audio language.
Unknown tags stay unclassified. A cropped film can match its advertised
resolution. A cover image is not counted as a video track.

For an automatic check, select **Verify recent imports** when you save the daily
check. Each run inspects up to 20 of the most recently filed videos per library
root, counting a shared episode file once. **Last check** lists mismatches by
title. An unavailable probe or an unreadable video counts separately.
**Needs attention** includes confirmed differences in the library issue count.
Open the title for a fresh reading. No check changes a file, starts a download
or changes the release ranking.

The container includes ffprobe and prlimit. Other installations need both
under `/usr/bin`. Fusenet pipes at most 32 MiB of each file to ffprobe and
stops the process after ten seconds. The sample cannot verify playback,
Dolby Atmos or the exact HDR format. A file with headers at the end may
return no stream information.

## Review a repair

1. Choose **Preview folder** beside the finding. Only that folder opens. Check the title and the paths in the fresh [Import preview](library-and-automation.md#bring-in-existing-files).
2. For a series, expand **Episodes** to correct a match. For a new movie, choose its main video.
3. Select only the rows you want to change. Check **Forget missing files** only to clear an obsolete association. This can make a monitored title wanted again.
4. Choose **Apply selected**. Review any conflict before you try again. Run **Check files** to see what remains.

A replaced library, title folder or video invalidates the preview. Open a fresh preview after a change.
If the whole title folder has gone, use **Open title** to review replacement options or restore the original folder.
Library health never offers a delete button for media.

## Check the scan limits

**Library unavailable** means the root is absent, unsafe or unreadable. Restore the mount before you reconcile files.
A check skips hidden names, symbolic links and unassigned samples. It recognizes MKV, MP4, M4V, AVI, TS and WMV.
It looks up to eight directories below each title folder and at most 100,000 directory entries across the selected root.
The catalogue read also stops at 100,000 titles, file associations and import failures each.
**Incomplete scan** means a limit, a read error or a concurrent change interrupted the check.
Fusenet withholds missing-file reports when the directory walk is incomplete.

## Plan space for downloads

Open **System → Storage**. **To download** includes paused jobs. **Active queue** estimates how
long the unpaused bytes would take at the current transfer rate. It appears when Fusenet has a
measured speed. Holds and changes in speed can delay completion.

Paths on the same filesystem share one bar. The work disk needs the remaining bytes.
A destination on a separate disk needs the whole output, estimated from the NZB size.
**After reserve** is what would remain available after that estimate and **Keep free**.
**Short by** is the gap if the disk would fall below the reserve.
Follow **Downloads** to review the reserve or **Queue** to review jobs.

Leave extra space for repairs, temporary files and unpacking. An archive can expand beyond its NZB size.
A **Partial forecast** can omit jobs without a known size, unavailable destinations or work beyond the
first 10,000 queued jobs and 128 destination folders. Use **Refresh** to read the queue and disks again.

## Measure folders

Choose **Measure folders** to read allocated file sizes in the data folder, backups, downloads and libraries.
The scan counts a hard-linked file once across these totals and lists a nested folder separately from its parent.
Library totals include retained versions. Symbolic links are skipped. An unavailable folder has no size.

## Review cleanup

**Reclaimable** estimates the allocated blocks of files in leftover work folders that no job owns.
It excludes symbolic links, files with multiple hard links and any folder the scan could not finish.
Snapshots and shared storage can reduce the space actually released.
With the downloader offline, the leftover count and estimate are unavailable.

Choose **Review leftovers** to inspect them in **Orphans**. **Delete** asks for confirmation and Fusenet
rechecks ownership before discarding the folder. Keep any folder you may need for recovery.
The estimate excludes libraries, retained videos and backups.

Folder totals and cleanup each examine up to 100,000 entries and nine directory levels below a root.
Cleanup measures up to 200 leftovers. A read error, change to a folder or scan limit can produce a
**Partial estimate**.
