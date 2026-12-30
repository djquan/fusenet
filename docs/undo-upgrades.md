# Undo a movie or episode upgrade

Fusenet keeps the previous video for seven days after it moves the file out of the library. The title page shows the previous release or filename and the deadline.

1. Open the movie, or open **Details** on the episode.
2. Choose **Undo upgrade**.
3. Check the release or filename in the confirmation and choose **Restore**.

Fusenet puts the video back at its original path. It restores the quality, release, revision, arrival time, and whether Fusenet placed the file or found it in your library. Automatic upgrades stop for this file. You can still use **Replace**.

The **Activity** page records the restore while the displaced upgrade is in retention. The displaced upgrade gets its own seven days in `.fusenet/replaced/` under the same library root. If that destination is occupied, Fusenet leaves the upgrade beside the restored video.

[Subtitles](subtitles.md) filed with each release follow that video through upgrades and undo. A changed subtitle stays in place.

## When Undo is unavailable

Undo applies to the most recent replacement of an individual movie or episode. Another grab, a pending replacement, a shared file, or a different library root can prevent a restore. The server checks the deadline and the identities of both files again when you confirm. It refuses to follow symbolic links below the library root or overwrite an occupied path.

The retained file and its original folder must be on the same filesystem. It needs stable file identities and either a rename that refuses an occupied destination or support for hard links. On other shares you may need to restore the file by hand.

Files already in retention when you install this version keep their original deadline. Fusenet lacks the owner and release information needed to offer Undo for those files. You can find them by filename under `.fusenet/replaced/<number>/` in the original library.
