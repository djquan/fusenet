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
| Broken import | An import has failed and awaits another attempt, or a download contained no matching video and the title still lacks a file. Open the title to review its downloads and search options. |

A multi-episode file counts once. The check uses existing episode assignments before it considers the filename.
It does not decode video, compare file contents or assume that two editions can replace one another.

## Review a repair

1. Choose **Preview folder** beside the finding. Check the title and the paths in the fresh [Import preview](library-and-automation.md#bring-in-existing-files).
2. For a series, expand **Episodes** to correct a match. For a new movie, choose its main video.
3. Select only the rows you want to change. Check **Forget missing files** only to clear an obsolete association. This can make a monitored title wanted again.
4. Choose **Apply selected**. Review any conflict before you try again. Run **Check files** to see what remains.

If the whole title folder has gone, use **Open title** to review replacement options or restore the original folder.
Library health never offers a delete button for media.

## Check the scan limits

**Library unavailable** means the root is absent, unsafe or unreadable. Restore the mount before you reconcile files.
A check skips hidden names, symbolic links and unassigned samples. It recognizes MKV, MP4, M4V, AVI, TS and WMV.
It looks up to eight directories below each title folder and at most 100,000 directory entries across the selected root.
The catalogue read also stops at 100,000 titles, file associations and import failures each.
**Incomplete scan** means a limit, a read error or a concurrent change interrupted the check.
Fusenet withholds missing-file reports when the directory walk is incomplete.
