"""The demo's content: four shows on the fake TVmaze, their releases and a few films and an album on
the fake indexer, and the small files behind every release that the news server serves.

  seed.py payload DIR                     write every file a release holds into DIR
  seed.py catalogs --nzb POST --out DIR   split POST, the news server's NZB of DIR, into one NZB per
                                          release under DIR/nzb/, and write DIR/indexer.json (for
                                          serve-indexer --catalog) and DIR/tvmaze.json (serve-tvmaze
                                          --catalog), with air and post dates around now
  seed.py password-hash PASSWORD          print the [web] password_hash of PASSWORD

The files are pseudo-random bytes from a fixed seed, so every run serves the same articles.
"""

import hashlib
import html
import json
import os
import random
import re
import sys
import time
import zlib

DAY = 86_400
HOUR = 3_600
GB = 1_000_000_000

ADJECTIVES = ["Low", "Quiet", "Long", "Salt", "Northern", "Hollow", "Last", "Iron", "Silver", "Broken",
              "Distant", "Narrow", "Open", "Bitter", "Second", "Winter", "Burning", "Lost", "Still", "Red"]
NOUNS = ["Water", "Ferry", "Lantern", "Signal", "Harbor", "Field", "Tide", "Crossing", "Light", "Shore",
         "Bridge", "Orchard", "Station", "Inlet", "Road", "Ledger", "Garden", "Hours", "Mile", "Gate"]


def title_of(show_id, season, number):
    rng = random.Random(show_id * 10_000 + season * 100 + number)
    return f"The {rng.choice(ADJECTIVES)} {rng.choice(NOUNS)}"


def midnight(seconds):
    return seconds - seconds % DAY


def date_of(seconds):
    return time.strftime("%Y-%m-%d", time.gmtime(seconds))


class Content:
    def __init__(self, now):
        self.now = now
        self.today = midnight(now)
        self.shows = []
        self.releases = []

    def show(self, tvmaze, tvdb, name, dotted, status, network, country, episodes, ended=None):
        """episodes: (season, number or None for a special, title, airstamp or None)."""
        dated = [aired for (_, _, _, aired) in episodes if aired is not None]
        entry = {
            "id": tvmaze, "name": name, "premiered": date_of(min(dated)), "status": status,
            "network": network, "country": country, "tvdb": tvdb,
            "episodes": [{"season": season, "number": number, "title": title, "airstamp": aired}
                         for (season, number, title, aired) in episodes],
        }
        if ended:
            entry["ended"] = date_of(max(dated))
        self.shows.append(entry)
        return {"tvdb": tvdb, "dotted": dotted, "aired": {(s, n): a for (s, n, _, a) in episodes if n}}

    def posted(self, aired):
        """An episode's release comes two hours after it airs; one that has not aired leaked an hour ago."""
        return min(aired + 2 * HOUR, self.now - HOUR)

    def episode(self, show, season, number, quality, size, tvdb=None, dotted=None, tag=""):
        name = f"{dotted or show['dotted']}.S{season:02}E{number:02}.{tag}{quality}"
        self.releases.append({
            "title": name, "posted": self.posted(show["aired"][(season, number)]), "size": size,
            "tvdb": tvdb or show["tvdb"], "season": season, "episode": number, "files": [f"{name}.mkv"],
        })

    def pack(self, show, season, quality, size):
        name = f"{show['dotted']}.S{season:02}.{quality}"
        numbers = sorted(n for (s, n) in show["aired"] if s == season)
        files = [f"{show['dotted']}.S{season:02}E{n:02}.{quality}.mkv" for n in numbers]
        last = max(show["aired"][(season, n)] for n in numbers)
        self.releases.append({
            "title": name, "posted": last + 30 * DAY, "size": size, "tvdb": show["tvdb"], "season": season,
            "files": files,
        })

    def other(self, title, categories, size, age_days, files):
        self.releases.append({
            "title": title, "posted": self.now - age_days * DAY, "size": size, "categories": categories,
            "files": files,
        })


def content(now):
    c = Content(now)
    evening = 20 * HOUR

    # A running show: a season that aired a year ago, a second that is airing now, with its fifth
    # episode tomorrow, and three more weekly after it.
    s2e5 = c.today + DAY + evening
    harbor_episodes = [(1, n, title_of(3101, 1, n), c.today - 400 * DAY + evening + (n - 1) * 7 * DAY)
                       for n in range(1, 9)]
    harbor_episodes += [(2, n, title_of(3101, 2, n), s2e5 + (n - 5) * 7 * DAY) for n in range(1, 9)]
    harbor = c.show(3101, 7310101, "Night Harbor", "Night.Harbor", "Running", "Northlight", "US",
                    harbor_episodes)
    for season, last in [(1, 8), (2, 5)]:
        for n in range(1, last + 1):
            c.episode(harbor, season, n, "720p.HDTV.x264-FUSE", 1.1 * GB)
            c.episode(harbor, season, n, "1080p.WEB.h264-FUSE", 2.4 * GB)
            if season == 2:
                c.episode(harbor, season, n, "2160p.WEB.h265-FUSE", 7.8 * GB)
    c.episode(harbor, 2, 3, "1080p.WEB.h264-FUSE", 2.4 * GB, tag="PROPER.")
    # The British original of the same name: another show, by its TheTVDB id.
    c.episode(harbor, 2, 1, "1080p.WEB.h264-FUSE", 2.2 * GB, tvdb=7319901, dotted="Night.Harbor.UK")

    # An ended show of two seasons, whole on the indexer as season packs.
    first = c.today - 2200 * DAY + evening
    coast_episodes = [(season, n, title_of(3102, season, n), first + (season - 1) * 365 * DAY + (n - 1) * 7 * DAY)
                      for season in (1, 2) for n in range(1, 7)]
    coast = c.show(3102, 7310102, "The Quiet Coast", "The.Quiet.Coast", "Ended", "Meridian", "US",
                   coast_episodes, ended=True)
    for season in (1, 2):
        c.pack(coast, season, "1080p.BluRay.x264-FUSE", 14 * GB)
    for n in range(1, 7):
        c.episode(coast, 1, n, "1080p.WEB.h264-FUSE", 2.3 * GB)
        c.episode(coast, 2, n, "720p.HDTV.x264-FUSE", 1.0 * GB)

    # A British show with a Christmas special after its first season, and a second season that has
    # no dates yet.
    first = c.today - 120 * DAY + evening
    ash_episodes = [(1, n, title_of(3103, 1, n), first + (n - 1) * 7 * DAY) for n in range(1, 7)]
    ash_episodes += [(1, None, "A Copper Christmas", first + 60 * DAY)]
    ash_episodes += [(2, n, title_of(3103, 2, n), None) for n in (1, 2)]
    ash = c.show(3103, 7310103, "Copper & Ash", "Copper.and.Ash", "Running", "Bramble One", "GB",
                 ash_episodes)
    for n in range(1, 7):
        c.episode(ash, 1, n, "1080p.WEB.h264-FUSE", 2.1 * GB)
        c.episode(ash, 1, n, "720p.HDTV.x264-FUSE", 0.9 * GB)

    # A long show: ten seasons a year apart, and an eleventh airing weekly, four episodes still to come.
    eleventh = c.today - 41 * DAY + evening
    long_episodes = [(season, n, title_of(3104, season, n), eleventh - (11 - season) * 365 * DAY + (n - 1) * 7 * DAY)
                     for season in range(1, 11) for n in range(1, 11)]
    long_episodes += [(11, n, title_of(3104, 11, n), eleventh + (n - 1) * 7 * DAY) for n in range(1, 11)]
    lantern = c.show(3104, 7310104, "Lanternfield", "Lanternfield", "Running", "Northlight", "US",
                     long_episodes)
    c.pack(lantern, 10, "1080p.BluRay.x264-FUSE", 22 * GB)
    for n in range(1, 7):
        c.episode(lantern, 11, n, "1080p.WEB.h264-FUSE", 2.6 * GB)

    # Not TV: for the Search page, the history and the queue.
    c.other("Paper.Lanterns.2019.1080p.BluRay.x264-FUSE", [2000, 2040], 9.4 * GB, 30,
            ["Paper.Lanterns.2019.1080p.BluRay.x264-FUSE.mkv"])
    c.other("The.Long.Field.2021.2160p.WEB-DL.DDP5.1.H.265-FUSE", [2000, 2045], 18.2 * GB, 12,
            ["The.Long.Field.2021.2160p.WEB-DL.DDP5.1.H.265-FUSE.mkv"])
    c.other("Marrow.Bay-Low.Tide-2022-FLAC-FUSE", [3000, 3040], 0.3 * GB, 5,
            [f"0{n}-Marrow.Bay-{track}.flac" for n, track in enumerate(["Low.Tide", "Salt.Lines", "Ferry.Lights"], 1)])
    return c


def payload(directory):
    os.makedirs(directory, exist_ok=True)
    names = sorted({name for release in content(0).releases for name in release["files"]})
    for name in names:
        rng = random.Random(name)
        with open(os.path.join(directory, name), "wb") as out:
            out.write(rng.randbytes(rng.randrange(300_000, 700_000)))


def catalogs(post, out):
    text = open(post, encoding="utf-8").read()
    blocks = {}
    for block in re.findall(r" <file .*?</file>\n", text, re.S):
        name = html.unescape(re.search(r'&quot;(.*?)&quot;', block).group(1))
        blocks[name] = block
    head = text[: text.index(" <file ")]
    c = content(int(time.time()))
    os.makedirs(os.path.join(out, "nzb"), exist_ok=True)
    indexer = []
    for release in c.releases:
        files = [blocks[name] for name in release["files"]]
        body = "".join(re.sub(r"\[\d+/\d+\]", f"[{i}/{len(files)}]", block, count=1)
                       for i, block in enumerate(files, 1))
        nzb = f"nzb/{release['title']}.nzb"
        with open(os.path.join(out, nzb), "w", encoding="utf-8") as file:
            file.write(head + body + "</nzb>\n")
        entry = {key: value for key, value in release.items() if key != "files"}
        # A grab count the Search page shows, made from the title so every run lists the same.
        grabs = zlib.crc32(release["title"].encode()) % 4000 + 25
        entry.update(guid=release["title"], size=int(release["size"]), nzb=nzb, grabs=grabs)
        indexer.append(entry)
    with open(os.path.join(out, "indexer.json"), "w", encoding="utf-8") as file:
        json.dump(indexer, file, indent=1)
    with open(os.path.join(out, "tvmaze.json"), "w", encoding="utf-8") as file:
        json.dump(c.shows, file, indent=1)


def password_hash(password):
    salt = os.urandom(16)
    rounds = 600_000
    digest = hashlib.pbkdf2_hmac("sha256", password.encode(), salt, rounds)
    return f"pbkdf2-sha256${rounds}${salt.hex()}${digest.hex()}"


def main(args):
    if args[:1] == ["payload"] and len(args) == 2:
        payload(args[1])
    elif args[:1] == ["catalogs"] and len(args) == 5 and args[1] == "--nzb" and args[3] == "--out":
        catalogs(args[2], args[4])
    elif args[:1] == ["password-hash"] and len(args) == 2:
        print(password_hash(args[1]))
    else:
        sys.exit(__doc__)


if __name__ == "__main__":
    main(sys.argv[1:])
