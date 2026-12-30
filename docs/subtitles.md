# Subtitles for watched movies and episodes

Fusenet looks for subtitle files beside a video when it imports a watched download.
The same rules apply when you choose a video under **Needs attention**.
The subtitle takes the video's new name and keeps its language and accessibility tags.

| In the finished folder | In the library |
| --- | --- |
| `Show.S01E01.mkv` | `Show - S01E01 - Pilot [1080p WEB-DL].mkv` |
| `Show.S01E01.en.forced.srt` | `Show - S01E01 - Pilot [1080p WEB-DL].en.forced.srt` |
| `Show.S01E01.pt-BR.sdh.ass` | `Show - S01E01 - Pilot [1080p WEB-DL].pt-BR.sdh.ass` |

The video and subtitle must be in the same folder and have the same stem, including case.
Fusenet recognizes SRT, ASS, SSA, VTT, SUB, IDX and SUP extensions in any case.
A subtitle can have a two- or three-letter language code, regional tags such as `pt-BR`,
and flags such as `forced`, `default`, `sdh`, `cc`, `hi` or `foreign`.

## Files that stay behind

If both `Film.mkv` and `Film.mp4` could own `Film.en.srt`, the subtitle stays in
the finished folder. Separate subtitle folders, links, empty subtitles and edited
files also stay put. An existing destination always wins. The video can still
be filed, and automatic cleanup leaves the finished folder in place if any
recognized subtitle remains. For VobSub pairs, a conflict at either the `.idx` or
`.sub` destination keeps both originals in place.

Fusenet matches up to 32 subtitles per video and skips files larger than 128 MiB.
It skips the match if the download listing was incomplete, the new name would exceed
255 bytes or a folder in the path is a symbolic link. A copy between disks needs
Linux, `/proc/self/fd` and a destination that supports unnamed temporary files.
If a restart interrupts a copy between disks and Fusenet can no longer prove
which copy it made, it leaves the subtitle in place for manual recovery.
On a filesystem that uses hard links to move files without overwriting, an
interrupted move can leave two names for one subtitle. Fusenet keeps both
names because it cannot tell who created the second link.

## Upgrades and undo

An upgrade moves the old video's own subtitles into its seven-day retention folder.
[Undo upgrade](undo-upgrades.md) puts those subtitles back and keeps the displaced
release with its own subtitles. If a subtitle's original name is occupied, its retained
copy stays under `.fusenet/replaced/<number>/` for manual recovery.

Only subtitles that Fusenet recorded at import can move or expire with a library
video. Subtitles you add or edit later stay where you put them. Older library files
without an import record keep their existing subtitles in place.
