# Connecting Seerr

[Seerr](https://github.com/seerr-team/seerr) takes requests for shows and movies from the people of a house. fusenet can be its Sonarr and its Radarr: a request that is approved becomes a watched show or movie, Seerr shows the download, and says when it is there. This page is for Seerr 3.5.2.

## Before you start

- Settings, Movies needs a TMDB API key. Without one, every request for a movie fails.
- The series and movie categories supply the default root folders. Register other folders under **Settings → Import** before choosing one in Seerr. A request for an existing title keeps its current folder.

## In Seerr

In Settings, Services, press **Add Radarr Server** for the movies and **Add Sonarr Server** for the shows.

| Field | Radarr server | Sonarr server |
| --- | --- | --- |
| Default Server | on | on |
| 4K Server | off | off |
| Hostname or IP Address | where Seerr reaches fusenet: the container's name on a shared Docker network, such as `fusenet` | the same |
| Port | `7272`, or the port fusenet listens on | the same |
| API Key | fusenet's API key, which Settings, Security shows. The feed, NZB and calendar keys do not work | the same |
| URL Base | `/radarr` | `/sonarr` |
| Quality Profile | what a requested movie is wanted in. `1080p or lower` takes a lower resolution until 1080p is found | the same for shows |
| Root Folder | the one that is offered | the same |
| Minimum Availability | Released for the home release, In Cinemas for a theatrical release, or Announced to start looking immediately | |
| Monitor New Seasons | | `All` to follow the seasons that start later, `None` for the requested ones alone |
| External URL | the address your browser has for fusenet, with `/radarr`: `http://nas:7272/radarr`. "Open in Radarr" leads to the movie's page | the same with `/sonarr` |
| Enable Scan | on. Seerr shows no download, and nothing as available, without it | on |

If fusenet has a `url_base`, it comes first: `/fusenet/sonarr`.

Press **Test** once the key and the URL Base are filled in. The profile and the root folder can be chosen after that.

**Keep the Sonarr and the Radarr you have in Seerr.** Add fusenet beside them and make it the default. Seerr drops what no server lists. If you take the old one out, a title with no file goes back to unknown and its request is declined, and one whose files Plex does not have is marked as deleted. A title that is in Plex stays available.

## What a request does

- A show is found by its TheTVDB id on TVmaze, never by its name.
- The seasons that are asked for are monitored and searched for, and no other. A later request adds its seasons. Asking twice changes nothing.
- A new episode of a requested season is monitored when TVmaze lists it.
- The quality profile is for a title that is new to fusenet. A show or a movie that fusenet knows keeps the resolution it was given there, also one that somebody had stopped.
- A show that somebody had stopped comes back for the seasons asked for alone, without the ones that start later.
- "Remove from Sonarr" or "from Radarr" stops the watching. **No file is deleted.** The log says so.

## When a request fails

Seerr marks the request as failed and writes the reason in its log, under `response`. fusenet logs it too, as `a request through Sonarr's API was refused: ...`.

| Reason | What to do |
| --- | --- |
| `fusenet has no TMDB API key.` | Set one in Settings, Movies |
| `fusenet keeps its shows in ..., not in ....` | The library moved. Choose the root folder again in Seerr's server settings |
| `TVmaze has no show with this TheTVDB id.` | TVmaze does not list the show under that id. Add it by name on fusenet's Series page |
| `TVmaze lists none of the seasons asked for: it has seasons 2019 to 2024.` | TVmaze numbers the seasons in another way than TheTVDB, by year for many daily shows. Add the show on fusenet's Series page |
| `Two shows here have this TheTVDB id: ... and ....` | Remove the wrong one on its page in Series |
| `The library ... is not there.` | The disk is not mounted |

## What is not as with Sonarr and Radarr

- Seerr counts by TVmaze's seasons. When only some of the seasons of a request are ones that TVmaze lists, those are fetched. The request stays open in Seerr until TVmaze lists the others, or until you decline it. Neither log says so.
- A season is available once each episode TVmaze lists of it is there. TVmaze may list the episodes of a season that airs a few at a time.
- TVmaze may give two shows the same TheTVDB id. A request then goes to the one that fusenet read last.
- Specials that TVmaze gives no number are not fetched, so a request for the specials alone fails.
- Series Type `Standard` leaves the numbering to TVmaze, which knows a talk show from a drama. `Anime` and `Daily` are taken as they are.
- With Enable Automatic Search off, fusenet still looks for what is monitored, on its own schedule.
- Tags are accepted and not kept, so Tag Requests has no effect.

## Upgrading

`/sonarr` and `/radarr` are fusenet's own paths now. A `url_base` in `config.toml` that starts with one of them, such as `url_base = "/sonarr"`, is refused, and `fusenet serve` does not start. Choose another, such as `/fusenet`, before the upgrade, and change it in your reverse proxy and in the apps that use it.
