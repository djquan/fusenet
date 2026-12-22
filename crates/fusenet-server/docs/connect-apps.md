# Connecting Sonarr, Radarr and Lidarr (M10)

The user pastes an app's address and API key on Settings, Apps. fusenet adds itself to the app as its Newznab indexers, one for each of its own, and as its SABnzbd download client, makes the category in its own settings if it has none, and keeps all of it right: every 6 hours, 20 seconds after it starts, and soon after a key, an indexer or an app of the settings changes. The plan is [Connect Sonarr, Radarr or Lidarr in one step](../../../docs/web-server/plan.md#connect-sonarr-radarr-or-lidarr-in-one-step), HP12, HP15 and HP21. The code is `src/apps/` and `src/domain/appsync.rs`, with `src/store/apps.rs` for what fusenet made, and `src/http/ui/settings/apps.rs` for the page.

```mermaid
flowchart TB
  form["Connect form: kind, address, API key, fusenet's address, category"] --> probe["probe: GET system/status with the key"]
  probe -->|"wrong app, wrong key, no answer, a redirect, not JSON"| field["the message on its field, nothing written"]
  probe -->|"it is the app"| write["config writer: [[app]] and its category, in one edit"]
  write --> run
  keys["a key, an indexer or an [[app]] changes (ConfigWriter::follow_up)"] --> signal["Notify"] --> sweep
  timer["20 s after start, then every 6 hours"] --> sweep["sweep: each app whose inputs differ from its last good run, or all"]
  away["an app that could not be asked: after 1 minute, then 2, 4, up to an hour"] --> run
  sweep --> run["run: one lock, one app"]
  click["Sync now, Test, Disconnect"] --> run
  run --> status["system/status"] --> cat["the category, if fusenet has none"]
  cat --> client["download client: list, plan_client, create or update"]
  client --> indexers["indexers: caps of each, list, plan_indexers, create, update or delete"]
  client -->|"rows"| remote[("app_remote")]
  indexers -->|"rows"| remote
  indexers --> report["Report: one line each, kept for the page"]
```

## What it writes in the app

| In the app | Made as | Kept right by each sync |
| --- | --- | --- |
| A SABnzbd download client called `fusenet` | The schema's own entry for `Sabnzbd`, turned on, with `host`, `port`, `useSsl` and `urlBase` from `fusenet_url`, `apiKey` the full key, and the kind's category field (`tvCategory`, `movieCategory`, `musicCategory`) | The name, the address, the category, the key |
| One Newznab indexer for each enabled indexer of fusenet's that shares a category with the app, called `<name> (fusenet)` | The schema's own entry for `Newznab`, searched in every way, with `baseUrl` `{fusenet_url}/{id}/`, `apiPath` `/api`, `apiKey` the feed key, `categories` and `animeCategories`, `downloadClientId` the client above, `priority` fusenet's own for the indexer | The name, the address, the API path, the categories, the download client, the key |

The categories of an indexer are those the app searches (the sync categories of Prowlarr: Sonarr 5000, 5010, 5020, 5030, 5040, 5045, 5050 and 5090, and 5070 as anime; Radarr 2000 to 2090; Lidarr 3000, 3010, 3030 to 3060) that its caps list, a sub-category's number included. An indexer that lists none of them gets no entry. The schema of each app is read at run time, and only the fields above are filled, so a field the app has and fusenet does not know keeps the app's own default, and a field the app lacks (Radarr has no anime categories) is not added. `fixtures/apps/` holds the three schemas as the pinned images served them.

What the user changes in the app after the entry exists is the user's: the enable flags, the priority, the tags, the advanced fields. A sync writes an entry back as the app listed it with only its own fields changed.

## The diff

`domain/appsync.rs` is pure. It takes what fusenet wants (`Wanted`), what `app_remote` says fusenet made (`Owned`), and what the app lists (`RemoteClient`, `RemoteIndexer`), and says one `Change` for each entry: `Create`, `Update` with the fields that differ, `Keep`, `Delete`, `Forget` (a row whose entry the app lost, with nothing wanted), `Wait` (fusenet cannot say yet, so the entry is left), `Absent` (none wanted, none made). A sync changes only what differs, so a second one changes nothing.

An app lists its keys as `********`, so a key that changed cannot be seen in what the app lists. `app_remote.key_digest` holds a SHA-256 of the key each entry was last given, and a different digest is an update of the key. The app reads `********` in a `PUT` as "keep the key you have", so an entry that is not being re-keyed goes back as the app showed it.

Whose entry is it, in this order:

1. A row of `app_remote` names it, the app still lists it, and it still looks like what fusenet wrote: a SABnzbd client at the address of `fusenet_url` or named `fusenet`, or a Newznab indexer at the address fusenet gives that number or with ` (fusenet)` at the end of its name. An app gives numbers again once its database is made again or restored, or `url` names another instance, and an entry of the user's at a number a row names is not fusenet's: the row is forgotten and the entry is neither written nor deleted.
2. Else it is unmistakably fusenet's own address: an indexer whose `baseUrl` is the one fusenet would give it (compared without a trailing `/`), or a SABnzbd client at the host, port, TLS and base of `fusenet_url`. It is **adopted**: its row is written and its key is set, so a database that was lost does not leave a second copy.
3. Everything else the app lists is the user's. It is never changed or deleted. Only a name that is taken can stop fusenet making an entry: the app refuses a name that is used, and the line says so.

## Decisions the plan left open

- **The app tests an entry when it is saved.** Sonarr, Radarr and Lidarr test a provider when it is made or changed and refuse it with the reason, even with `forceSave=true`, which only passes warnings such as "no results in configured categories". So a client or an indexer the app cannot use is never half made, and the line shows the app's own words. `POST /indexer/test` and `POST /downloadclient/test` are the **Test** button, which tests each entry fusenet made and nothing else; a sync does not call them, so a sync of an app in step costs the indexers no query.
- **Keys travel in the query** (`apikey=`), because the outbound client has no way to set a header, so none can follow a redirect, and an `App` follows none (HP12). The apps accept `apikey` as they accept `X-Api-Key`. Every log line has it redacted by value and by name.
- **The probe comes first.** Connect and a change of address or key ask the app `system/status` before the file changes. A wrong key, an address that is another app (`appName` is read), a redirect, a login page, and an address nobody answers are each told on the field they are about.
- **`app_remote` has a digest column.** Migration 4 adds `key_digest`. The plan's table had none, and an app that masks its keys has no other way to tell that a key is old.
- **A category is made by a sync as well as by Connect**, when fusenet has none by the app's category, with its folder named like it and the Newznab category of the kind (5000, 2000, 3000). A user who deletes it and keeps the app connected gets it back, since the app's client names it.
- **A sweep skips an app that is in step.** A change of the settings kicks the syncer, which waits a second and then runs the apps whose last good run was made from other inputs than the settings have now (`Snapshot::app_inputs`, a digest of the app, its key, the full and feed keys, and each indexer's number, name, state and priority). The scheduled sweep and the buttons run regardless.
- **A sweep syncs every app at once**, each under its own lock, so an app that takes the connection and does not answer (90 seconds for each call) holds up no other, nor a new key for them.
- **An app that could not be asked is asked again**: a minute later, then after 2, 4, 8, 16 and 32 minutes, then every hour, until it answers. An app that starts after fusenet, or was away when a key changed, is in step soon after it is back. A try costs one `system/status`. An entry the app refused is not tried again before the next sweep, since the app tests an entry against the indexer behind it.
- **A reply from an app is read under 16 MiB** (`BodyCap::App`), since an indexer weighs 8 KB in Sonarr's list and a user with a hundred of them passes 1 MiB.
- **An indexer whose caps cannot be fetched** is `Wait`: nothing is made for it, and an entry already made is left as it is, so an indexer that is down for an hour does not leave the app and come back.
- **Disconnect asks the app first.** It removes fusenet's entries, then the `[[app]]`. An app that cannot be asked, or an entry that cannot be removed, stops it with the reason, and the card offers **Remove from fusenet only**, which takes the app out of the settings and leaves what is in it. An app fusenet made nothing in is removed without being asked. The category stays, because jobs may be in it.
- **Kind and name do not change.** The row of an entry is by the app's name, and a kind is a different API.
- **Sync off** leaves the app alone: no sweep touches it, and it is asked nothing. Connect, Save, Test and Disconnect still work.
- **The report is memory.** The page shows the last run's report, which starts empty after a restart until the first sweep, 20 seconds later.

## The page

`GET /settings/apps`: a card for each `[[app]]` and the form that connects one, all plain forms (`Disconnect` and `Remove from fusenet only` ask for a confirmation through htmx).

| Button | Posts | Does |
| --- | --- | --- |
| Connect | `/settings/apps/new/connect` | The checks of the form, the probe, the `[[app]]` and its category in one edit, then a sync. The address of fusenet starts as the one the visitor used (`public_url` when there is one), which the page says may not be the one the app needs |
| Save | `/settings/apps/{n}/save` | The same for an app that is connected; a typed key or a changed address is probed first. A key that comes from an environment variable or a file is refused with the variable named; the mask or nothing keeps the key, at the scheme, host and port it was stored for; with a new address the key is typed again |
| Sync now | `/settings/apps/{n}/sync` | A run now |
| Test | `/settings/apps/{n}/test` | The app's own test of each entry fusenet made |
| Disconnect | `/settings/apps/{n}/disconnect` | Above |
| Remove from fusenet only | `/settings/apps/{n}/forget` | Offered after a Disconnect that could not finish |

The chip is **In step**, **Tests pass**, **Needs attention** (a line failed), **Cannot sync** (the app could not be asked: the reason is under it), **Sync is off**, **Not synced yet**, or **Not disconnected**. A key is the mask or nothing, in the page and in every answer, and is in no log.

## Tests

| What | Where | Proves |
| --- | --- | --- |
| The diff | `domain/appsync.rs` | Create, keep, update of exactly the fields that differ, a rotated full key and a rotated feed key (the key alone), a renamed indexer under its number, an entry the user deleted made again, adoption by address and only once, delete only what fusenet made, a turned-off indexer, one with no category in common and one whose caps are unknown, a row whose entry is gone, the user's own entries never touched, a user's entry at a number a row names forgotten and not touched, fusenet's entries still its own after `fusenet_url` changes |
| What an app says and is told | `apps/wire.rs` | The recorded schemas of Sonarr, Radarr and Lidarr turned into a client and an indexer with fusenet's values in the fields each names, no field added or lost, anime categories only where the app has them, an entry written back keeps what is not fusenet's and its masked key |
| The syncer | `tests/app_sync.rs` | An app that hangs keeps no other waiting, for a sync or for a new key; an app that was away is synced soon after it is back |
| `app_remote` | `tests/app_remote.rs` | Rows read back with their digests across a restart, replaced and not doubled, one app never sees another's, the rows of an app that left the settings dropped |
| The Apps page | `fusenet-cli`'s `tests/serve_ui_apps.rs` | Each wrong value on its field and nothing written; an app that is another kind, refuses the key, redirects (and the listener behind hears nothing) or is no JSON, refused in words; Connect writing the app and its category with the comments kept and no key in a page or a log; a key from the environment not the form's; an app with sync off asked nothing; disconnect and forget; the token, the same site and a session on every button |
| Real apps | `.claude/skills/verify/scripts/serve-connect-app.sh` | Connect against real Sonarr, Radarr and Lidarr: what each holds, each app's own test, a second sync that changes nothing, a rotated key that Sonarr's own test fails on until the sync, a grab through Sonarr that fusenet downloads and Sonarr imports, a client the user deleted, a renamed, turned-off, added and deleted indexer, the user's own entries untouched, Disconnect. [`features/serve-connect-app.md`](../../../.claude/skills/verify/features/serve-connect-app.md) |
