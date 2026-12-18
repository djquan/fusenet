# Fusenet UI and feature roadmap

Design proposal against `6cd23e43`. The [media checklist](media/build.md) owns milestone order and sign-off. This review adds interaction details and proposes small changes that can ship independently. Priorities reflect consequences and dependencies. There is no usage telemetry behind the ranking.

## Implementation

The changes below are now in the working tree. See the [TV library quick start](../README.md#tv-library) and [implementation checks](media/build.md#implementation-and-verification). The Library entry appears with a TMDB key or stored series. Automation and fallback start off. History cleanup uses a revision check and stops if the confirmed selection changes. A large cleanup can stop after earlier batches have completed.

## Original priorities

| Order | User problem | Proposed change | Scope |
| --- | --- | --- | --- |
| 1 | I filtered History to one show. What am I about to delete? | Keep global cleanup out of filtered results and keep Clear filters in sync. | Small, History only |
| 2 | The queue is on hold. What can I do? | Link each actionable hold to the relevant diagnostic or setting. | Small, Queue and existing destinations |
| 3 | I want TV management without losing fast access to downloads. | Introduce a Library section with Series in MM4 and add local tabs as each ships. | Medium, shared navigation and MM4 |

Keep the [existing visual language](../crates/fusenet-server/static/app.css#L1). Use rules to align lists, tabular figures for rates and sizes, and one accent for the action that advances the task. Reserve amber for waiting and violet for post-processing. Always pair color with a word. Preserve server-rendered HTML, htmx and live server events. These changes need no client framework or new dependency.

## 1. Make History scope visible

Reproduced in Chrome 158 against the local verification server. Open History with no filters and tick Failed only. The URL changes to `?failed=1` and the empty state mentions filters, but `.clear-filters` is absent. The bulk-action scope below comes from code review. No jobs were deleted in this check.

[The form](../crates/fusenet-server/templates/history.html#L7) replaces results and tabs. Clear filters is conditional inside the unswapped form, so a first filter applied in place can leave the link absent. The [bulk handler](../crates/fusenet-server/src/http/ui/history/mod.rs#L257) operates on all unarchived jobs of the chosen outcome. Failed jobs lose their partial files. The [confirmation](../crates/fusenet-server/src/http/ui/history/view.rs#L104) says “all”, but proximity to filtered rows suggests a narrower scope.

- Put Clear filters in a stable slot within the replaced results header. Keep the search input in place to retain focus and caret. Clear back to the current tab, first page.
- Hide both global actions whenever search, category or Failed only narrows the view. Hide them immediately while a filter request is pending. In unfiltered History put them in a **Manage history** menu with total counts across all pages and the existing file consequences. Keep Archive separate.
- Test with two failures in different categories and a success. Apply each filter without reloading, combine them, trigger a live completion, clear, then use Back. Check URL, rows, clear link and menu together. Cancel cleanup and verify both partial files remain. Check an unfiltered second page too.
- Separate follow-up if exact-count confirmation is required. A new failure can arrive while the dialog is open. Bind confirmation to a server-side selection snapshot or reject stale submissions before deleting anything. Hiding controls alone cannot guarantee that.

## 2. Make holds actionable

The narrow Queue view shows two category selectors before the first job. The [first](../crates/fusenet-server/templates/queue.html#L11) assigns new uploads and the [second](../crates/fusenet-server/templates/queue.html#L48) filters existing jobs. On phones, group category, priority and password under upload Options. Echo a non-default category beside Add NZB so a sticky choice stays visible. Keep Find and All categories together above the list. Check that filtering to TV and uploading to music leaves the filter intact and gives a link to the newly hidden job.

[Queue controls](../crates/fusenet-server/templates/queue_macros.html#L83) show the count and reason. Add one contextual link beside that reason, derived from the typed hold cause. Never infer it by parsing text.

| Condition | First destination | Avoid |
| --- | --- | --- |
| News servers unavailable | Settings → Servers, where a server can be tested | A Resume button that cannot fix an outage |
| Disk guard | Settings → Downloads, focused on the guard and relevant path | Encouraging users to disable the guard |
| Unknown cause | Keep the original reason | Guessing a fix |

Keep Add NZB primary when healthy. When held, put the cause and action above the job list, in the existing live controls. Announce a change of cause once. Keep speed ticks quiet. Test with a real outage and recovery under a URL prefix, including keyboard focus when the link disappears. Use the existing disk filler for a disk journey.

## 3. Fit Library into the shell

The [five destinations](../crates/fusenet-server/src/http/ui/chrome.rs#L10) share a [fixed phone bar](../crates/fusenet-server/static/app.css#L533). Three new peers would give each only 40 CSS pixels at 320 pixels wide. Keep Queue as home. Preserve direct access to global Search for unmanaged releases.

```text
Desktop rail       Library / Wanted                         Phone bar
Queue              Series   Wanted (3)   Calendar           Queue   History   Search   Library   More
History            ──────────────────────────────           More opens Settings and System
Search             North Coast     S02E04    Search         Carry the System warning count on More
Library            Harbor Line     S01E08    In queue
                   Night Shift     S03E01    Review
Settings
System
```

Illustrative rows. Count missing monitored episodes using the same query as the list. Distinguish queued episodes from those ready to search. Ship only Series initially. Add Wanted in MM5 and Calendar in MM8. Retain the current shell for download-only installs with a discoverable entry to enable Library in Settings. The Settings link is under Downloads.

Start Series with a sortable text list showing title, monitored coverage, missing count and next air date. Put **Add series** in the heading. Show title and year before choosing root folder, profile and monitoring. If the title already exists, link to it. Open the relevant season on return from Wanted. Use an agenda grouped by date on phones.

## 4. Explain and recover a grab

```mermaid
flowchart LR
  W[Wanted] --> S[Episode search]
  S -->|Eligible| G[Grab]
  S -->|None eligible| R[Review reasons]
  G --> Q[Queue]
  Q -->|Download complete| I[Library import]
  I -->|File recorded| L[In library]
  I -->|Failed| F[Review import]
  F -->|Retry placement| I
  Q -->|Failed| S
```

**MM6 · Explain the choice.** Reuse [ScoreOutcome](../crates/fusenet-server/src/domain/media/score.rs#L29) and the existing picker. Label its winner “Best match” and show the detected quality and profile. Collapse rejected rows behind “Excluded (n)” with individual reasons for samples, wrong episodes, unknown quality and disallowed quality. A quality below cutoff can still qualify. Do not expose the internal rank as a percentage. Keep partial indexer failures visible even when there is a winner. Test a mixed set, zero results, all excluded and an unavailable indexer separately.

**MM7 · Recover an import without downloading again.** Show download and library placement as separate outcomes in History. Link the episode, job and target folder. Offer Retry import only when the source exists and the destination is safe. Require a durable link between episode and job, conflict checks and idempotent placement first. Test a blocked destination, a restart and two retries. Require one recorded episode file, no overwrite of unrelated files and no additional NNTP bodies.

**Before MM9 · Preview automation.** Run the same selection logic on an explicit search and show what would be chosen or skipped. Reuse the current results so opening the preview spends no further indexer requests. Make no grab, queue or file writes. Compare preview and actual selection on identical inputs. Recheck eligibility at grab time. After manual recovery, test opt-in fallback against a removed release.

## Release checks

- Extend [browser journeys](../crates/fusenet-cli/tests/serve_ui_browser.rs#L642) with real servers and event-driven waits. Review changed sentences in the UI prose snapshot.
- At 320, 390, 768 and 1280 CSS pixels check long release names, a warning badge, open menus and the last focusable row above the phone bar. Run light and dark schemes, keyboard-only navigation and reduced motion. Check status announcements manually with a screen reader. See W3C guidance on [reflow](https://www.w3.org/WAI/WCAG22/Understanding/reflow.html) and [status messages](https://www.w3.org/WAI/WCAG22/Understanding/status-messages.html).
- Retain the [media performance gates](media/build.md#mm4-series-library-ui) for 500 series and 5,000 wanted episodes. Compare before and after on the same machine. No performance improvement is claimed here.
- At operator review, ask someone to identify which jobs a cleanup would affect, find the cause of a hold and explain why a release lost. Record wrong predictions and backtracking before expanding scope.
