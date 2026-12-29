"""The demo's content: seven shows on the fake TVmaze, ten films on the fake TMDB, their releases
on two fake indexers, and the names and sizes of the files behind them, whose bytes the news server
makes up as it serves them. Every title and name is invented.

  seed.py files --now EPOCH                    print NAME:BYTES of every file a release holds, for
                                               serve --synthetic
  seed.py catalogs --now EPOCH --nzb POST --out DIR
                                               split POST, the news server's NZB of those files, into
                                               one NZB per release under DIR/nzb/, and write
                                               DIR/indexer.json and DIR/indexer2.json (serve-indexer
                                               --catalog), DIR/tvmaze.json (serve-tvmaze --catalog) and
                                               DIR/tmdb.json (serve-tmdb --catalog)
  seed.py password-hash PASSWORD               print the [web] password_hash of PASSWORD

Air and release dates are set around EPOCH, in the time zone of this machine, so an evening show is on
in the evening here. The files keep their places in the list from run to run: an article's id is made
of its file's place, and a job that `up.sh --keep` keeps goes on where it was.
"""

import hashlib
import html
import json
import os
import random
import re
import sys
import zlib
from datetime import date, datetime, timedelta

DAY = 86_400
HOUR = 3_600
GB = 1_000_000_000

ADJECTIVES = ["Low", "Quiet", "Long", "Salt", "Northern", "Hollow", "Last", "Iron", "Silver", "Broken",
              "Distant", "Narrow", "Open", "Bitter", "Second", "Winter", "Burning", "Lost", "Still", "Red"]
NOUNS = ["Water", "Ferry", "Lantern", "Signal", "Harbor", "Field", "Tide", "Crossing", "Light", "Shore",
         "Bridge", "Orchard", "Station", "Inlet", "Road", "Ledger", "Garden", "Hours", "Mile", "Gate"]


# The film that downloads while somebody looks: eight hours at the 600 kB/s of up.sh's news server.
SLOW_FILM = "The.Winter.Archive.2022.2160p.UHD.BluRay.REMUX.HEVC-FUSE"
SLOW_BYTES = 18 * GB

# Who is on the talk show: five nights that aired, and two to come.
GUESTS = ["Odile Marsh", "Tobias Renn", "Ines Okafor Lund", "Barnaby Quill", "Mirela Stoyk",
          "Casper Nwosu Hale", "Juniper Vail"]


def title_of(show_id, season, number):
    rng = random.Random(show_id * 10_000 + season * 100 + number)
    return f"The {rng.choice(ADJECTIVES)} {rng.choice(NOUNS)}"


def at(day, hour, minute=0):
    """The moment of an hour of a day here."""
    return int(datetime(day.year, day.month, day.day, hour, minute).timestamp())


def date_of(seconds):
    return date.fromtimestamp(seconds).isoformat()


class Content:
    def __init__(self, now):
        self.now = now
        self.today = date.fromtimestamp(now)
        self.shows = []
        self.movies = []
        self.releases = []

    def weekly(self, show_id, season, count, first, hour=20):
        """A season of one episode a week from the day `first` on, in the evening."""
        return [(season, n, title_of(show_id, season, n), at(first + timedelta(weeks=n - 1), hour))
                for n in range(1, count + 1)]

    def show(self, tvmaze, tvdb, name, dotted, status, network, country, episodes, ended=None, **more):
        """episodes: (season, number or None for a special, title, airstamp or None)."""
        dated = [aired for (_, _, _, aired) in episodes if aired is not None]
        entry = {
            "id": tvmaze, "name": name, "premiered": date_of(min(dated)), "status": status,
            "network": network, "country": country, "tvdb": tvdb, **more,
            "episodes": [{"season": season, "number": number, "title": title, "airstamp": aired,
                          "airdate": date_of(aired) if aired else None}
                         for (season, number, title, aired) in episodes],
        }
        if ended:
            entry["ended"] = date_of(max(dated))
        self.shows.append(entry)
        return {"tvdb": tvdb, "dotted": dotted, "aired": {(s, n): a for (s, n, _, a) in episodes if n}}

    def posted(self, aired):
        """An episode's release comes two hours after it airs; one that has not aired leaked an hour ago."""
        return min(aired + 2 * HOUR, self.now - HOUR)

    def movie(self, tmdb, title, cinemas, home=None, original=None, runtime=104):
        """`cinemas` and `home` are days. fusenet looks for a film from the day it is at home."""
        releases = [{"country": "US", "kind": "theatrical", "day": cinemas.isoformat()}]
        if home:
            releases.append({"country": "US", "kind": "digital", "day": home.isoformat()})
        self.movies.append({
            "id": tmdb, "title": title, "original_title": original or title, "runtime": runtime,
            "release_date": cinemas.isoformat(), "releases": releases,
            "status": "Released" if cinemas <= self.today else "Post Production",
        })

    def film(self, title, size, age_days, tmdb=None, late=False):
        """A release of a film. With no `tmdb` it is known by its name alone."""
        categories = [2000, 2045 if "2160p" in title else 2040]
        self.other(title, categories, size, age_days, [f"{title}.mkv"], tmdb=tmdb, late=late)

    def episode(self, show, season, number, quality, size, tvdb=None, dotted=None, tag="", late=False):
        name = f"{dotted or show['dotted']}.S{season:02}E{number:02}.{tag}{quality}"
        self.releases.append({
            "title": name, "posted": self.posted(show["aired"][(season, number)]), "size": size,
            "tvdb": tvdb or show["tvdb"], "season": season, "episode": number, "files": [f"{name}.mkv"],
            "late": late,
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

    def other(self, title, categories, size, age_days, files, **more):
        self.releases.append({
            "title": title, "posted": self.now - age_days * DAY, "size": size, "categories": categories,
            "files": files, **more,
        })


def content(now):
    c = Content(now)
    day = lambda days: c.today + timedelta(days=days)

    # The files of these two come first: their jobs are in the queue when `up.sh --keep` starts the
    # news server again. The film is as large as what a night downloads at the news server's speed.
    c.other(SLOW_FILM, [2000, 2045], SLOW_BYTES, 2, [f"{SLOW_FILM}.mkv"])
    c.other("Marrow.Bay-Low.Tide-2022-FLAC-FUSE", [3000, 3040], 0.3 * GB, 5,
            [f"0{n}-Marrow.Bay-{track}.flac" for n, track in enumerate(["Low.Tide", "Salt.Lines", "Ferry.Lights"], 1)])

    # A running show: a season that aired a year ago, a second that is airing now, with its fifth
    # episode tomorrow, and three more weekly after it.
    harbor = c.show(3101, 7310101, "Night Harbor", "Night.Harbor", "Running", "Northlight", "US",
                    c.weekly(3101, 1, 8, day(-400)) + c.weekly(3101, 2, 8, day(1 - 28)))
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
    coast = c.show(3102, 7310102, "The Quiet Coast", "The.Quiet.Coast", "Ended", "Meridian", "US",
                   c.weekly(3102, 1, 6, day(-2200)) + c.weekly(3102, 2, 6, day(-1835)), ended=True)
    for season in (1, 2):
        c.pack(coast, season, "1080p.BluRay.x264-FUSE", 14 * GB)
    for n in range(1, 7):
        c.episode(coast, 1, n, "1080p.WEB.h264-FUSE", 2.3 * GB)
        c.episode(coast, 2, n, "720p.HDTV.x264-FUSE", 1.0 * GB)

    # A British show with a Christmas special after its first season, and a second season that has
    # no dates yet.
    ash = c.show(3103, 7310103, "Copper & Ash", "Copper.and.Ash", "Running", "Bramble One", "GB",
                 c.weekly(3103, 1, 6, day(-120)) + [(1, None, "A Copper Christmas", at(day(-60), 20))] +
                 [(2, n, title_of(3103, 2, n), None) for n in (1, 2)])
    for n in range(1, 7):
        c.episode(ash, 1, n, "1080p.WEB.h264-FUSE", 2.1 * GB)
        c.episode(ash, 1, n, "720p.HDTV.x264-FUSE", 0.9 * GB)

    # A long show: ten seasons a year apart, and an eleventh airing weekly, with its seventh episode
    # tomorrow. Its page has over 200 episodes, so the older seasons come once they are opened.
    long_episodes = [episode for season in range(1, 12)
                     for episode in c.weekly(3104, season, 24, day(-41 - (11 - season) * 365))]
    lantern = c.show(3104, 7310104, "Lanternfield", "Lanternfield", "Running", "Northlight", "US",
                     long_episodes)
    c.pack(lantern, 10, "1080p.BluRay.x264-FUSE", 22 * GB)
    for n in range(1, 7):
        c.episode(lantern, 11, n, "1080p.WEB.h264-FUSE", 2.6 * GB)

    # A show whose first indexer has 720p alone. The second has 1080p of two groups: one for the
    # upgrade, and one to replace it with. Nobody has posted the fifth episode, which aired yesterday.
    clerks = c.show(3105, 7310105, "The Tidewater Clerks", "The.Tidewater.Clerks", "Running", "Meridian", "US",
                    c.weekly(3105, 1, 5, day(-1 - 28)))
    for n in range(1, 5):
        c.episode(clerks, 1, n, "720p.WEB.h264-FUSE", 1.2 * GB)
        c.episode(clerks, 1, n, "1080p.WEB.h264-FUSE", 2.5 * GB, late=True)
        c.episode(clerks, 1, n, "1080p.WEB.h264-KESTREL", 2.7 * GB, late=True)

    # A talk show, every night at half past eleven, numbered by the day of the year. Its releases are
    # named by the date. The next one is tonight, or tomorrow night late in the evening.
    late_night = lambda days: at(day(days), 23, 30)
    tonight = 0 if now < late_night(0) else 1
    nights = {day(tonight + offset): guest for offset, guest in enumerate(GUESTS, -5)}
    c.show(3106, 7310106, "The Late Ferry", "The.Late.Ferry", "Running", "Northlight", "US",
           [(night.year - 2018, night.timetuple().tm_yday, guest, at(night, 23, 30))
            for night, guest in nights.items()],
           premiered="2018-09-10", type="Talk Show", days=["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"])
    for night, guest in nights.items():
        if at(night, 23, 30) < now:
            name = f"The.Late.Ferry.{night:%Y.%m.%d}.{guest.replace(' ', '.')}.1080p.WEB.h264-FUSE"
            c.releases.append({"title": name, "posted": c.posted(at(night, 23, 30)), "size": 1.6 * GB,
                               "tvdb": 7310106, "aired_on": night.isoformat(), "files": [f"{name}.mkv"]})

    # An anime of two seasons, whose releases count over both: a batch of the first, and 13 to 16.
    c.show(3107, 7310107, "Paper Comet Brigade", "Paper.Comet.Brigade", "Running", "Kitebashi TV", "JP",
           c.weekly(3107, 1, 12, day(-300), hour=9) + c.weekly(3107, 2, 12, day(3 - 28), hour=9),
           type="Animation", genres=["Anime", "Adventure"])
    anime = lambda title, age_days, size, files: c.other(title, [5000, 5070], size, age_days, files, tvdb=7310107)
    anime("[Tanuki] Paper Comet Brigade - 01-12 (1080p)", 200, 15 * GB,
          [f"[Tanuki] Paper Comet Brigade - {n:02} (1080p).mkv" for n in range(1, 13)])
    for n in range(13, 17):
        name = f"[Tanuki] Paper Comet Brigade - {n} (1080p) [{zlib.crc32(b'%d' % n):08X}]"
        anime(name, 4 + (16 - n) * 7, 1.4 * GB, [f"{name}.mkv"])

    # Films. One that is found and filed at once.
    c.movie(99000001, "The Glass Orchard", day(-420), day(-330), runtime=118)
    c.film("The.Glass.Orchard.{}.1080p.BluRay.x264-FUSE".format(day(-420).year), 9.1 * GB, 300, tmdb=99000001)
    # One whose first indexer has 720p alone, and the second 1080p, as for the clerks.
    c.movie(99000002, "Eleven Tin Moons", day(-200), day(-90), runtime=97)
    tin = f"Eleven.Tin.Moons.{day(-200).year}"
    c.film(f"{tin}.720p.WEB-DL.H264-FUSE", 3.2 * GB, 80, tmdb=99000002)
    c.film(f"{tin}.1080p.WEB-DL.H264-FUSE", 7.4 * GB, 20, tmdb=99000002, late=True)
    c.film(f"{tin}.1080p.WEB-DL.H264-KESTREL", 7.9 * GB, 10, tmdb=99000002, late=True)
    # One in cinemas with no day for home, one at home in four days, and one that is not out yet.
    c.movie(99000003, "The Cartographer's Wake", day(-12), runtime=131)
    c.movie(99000004, "Ordinary Comets", day(-75), day(4), runtime=109)
    c.movie(99000005, "A Harvest of Static", day(40), day(110), runtime=122)
    # A foreign one, whose release has its own title and no id.
    c.movie(99000006, "The Beekeeper's Silence", date(2023, 3, 8), date(2023, 7, 19),
            original="Le Silence de l'apicultrice", runtime=94)
    c.film("Le.Silence.de.l.apicultrice.2023.MULTi.1080p.BluRay.x264-FUSE", 8.3 * GB, 400)
    # One that is out at home and has been filmed in a cinema only: it stays wanted.
    c.movie(99000007, "Foundry at Midnight", day(-70), day(-3), runtime=101)
    c.film(f"Foundry.at.Midnight.{day(-70).year}.1080p.HDCAM.x264-FUSE", 2.8 * GB, 60, tmdb=99000007)
    # And three to find with Add.
    c.movie(99000008, "Paper Lanterns", date(2019, 5, 3), date(2019, 9, 10), runtime=112)
    c.film("Paper.Lanterns.2019.1080p.BluRay.x264-FUSE", 9.4 * GB, 30, tmdb=99000008)
    c.movie(99000009, "The Long Field", date(2021, 8, 20), date(2021, 11, 2), runtime=126)
    c.film("The.Long.Field.2021.2160p.WEB-DL.DDP5.1.H.265-FUSE", 18.2 * GB, 12, tmdb=99000009)
    c.film("The.Long.Field.2021.1080p.WEB-DL.DDP5.1.H.264-FUSE", 8.0 * GB, 12, tmdb=99000009)
    c.movie(99000010, "Small Hours in Varga", date(2024, 10, 11), date(2025, 1, 14), runtime=88)
    c.film("Small.Hours.in.Varga.2024.1080p.WEB-DL.H264-FUSE", 6.1 * GB, 90, tmdb=99000010)
    return c


def files(now):
    """(name, bytes) of every file, each once. A size is made from the name, so every run has the same."""
    names = dict.fromkeys(name for release in content(now).releases for name in release["files"])
    return [(name, SLOW_BYTES if name == f"{SLOW_FILM}.mkv" else 100_000 + zlib.crc32(name.encode()) % 200_000)
            for name in names]


def write_json(path, value):
    with open(path, "w", encoding="utf-8") as file:
        json.dump(value, file, indent=1)


def catalogs(now, post, out):
    text = open(post, encoding="utf-8").read()
    blocks = {}
    for block in re.findall(r" <file .*?</file>\n", text, re.S):
        name = html.unescape(re.search(r'&quot;(.*?)&quot;', block).group(1))
        blocks[name] = block
    head = text[: text.index(" <file ")]
    c = content(now)
    os.makedirs(os.path.join(out, "nzb"), exist_ok=True)
    indexers = {False: [], True: []}
    for release in c.releases:
        files = [blocks[name] for name in release["files"]]
        body = "".join(re.sub(r"\[\d+/\d+\]", f"[{i}/{len(files)}]", block, count=1)
                       for i, block in enumerate(files, 1))
        nzb = f"nzb/{release['title']}.nzb"
        with open(os.path.join(out, nzb), "w", encoding="utf-8") as file:
            file.write(head + body + "</nzb>\n")
        entry = {key: value for key, value in release.items() if key not in ("files", "late")}
        # A grab count the Search page shows, made from the title so every run lists the same.
        grabs = zlib.crc32(release["title"].encode()) % 4000 + 25
        entry.update(guid=release["title"], size=int(release["size"]), nzb=nzb, grabs=grabs)
        indexers[release.get("late", False)].append(entry)
    # An old upload that the news server no longer carries. Keep it off the
    # indexers so Search similar finds only the two working replacements.
    lost = "The.Long.Field.2021.720p.WEB-DL-LOST"
    with open(os.path.join(out, "nzb", f"{lost}.nzb"), "w", encoding="utf-8") as file:
        file.write(head + f""" <file poster="poster@news.verify" date="{now - 120 * DAY}" subject="&quot;{lost}.mkv&quot; yEnc (1/2)">
  <groups><group>alt.binaries.fusenet.test</group></groups>
  <segments>
   <segment bytes="100000" number="1">expired.1@fusenet.test</segment>
   <segment bytes="100000" number="2">expired.2@fusenet.test</segment>
  </segments>
 </file>
</nzb>
""")
    write_json(os.path.join(out, "indexer.json"), indexers[False])
    write_json(os.path.join(out, "indexer2.json"), indexers[True])
    write_json(os.path.join(out, "tvmaze.json"), c.shows)
    write_json(os.path.join(out, "tmdb.json"), c.movies)


def password_hash(password):
    salt = os.urandom(16)
    rounds = 600_000
    digest = hashlib.pbkdf2_hmac("sha256", password.encode(), salt, rounds)
    return f"pbkdf2-sha256${rounds}${salt.hex()}${digest.hex()}"


def main(args):
    match args:
        case ["files", "--now", now]:
            for name, size in files(int(now)):
                print(f"{name}:{size}")
        case ["catalogs", "--now", now, "--nzb", post, "--out", out]:
            catalogs(int(now), post, out)
        case ["password-hash", password]:
            print(password_hash(password))
        case _:
            sys.exit(__doc__)


if __name__ == "__main__":
    main(sys.argv[1:])
