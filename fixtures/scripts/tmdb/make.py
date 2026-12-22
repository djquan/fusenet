#!/usr/bin/env python3
"""Writes fixtures/tmdb/: a search and a movie in the shape TMDB's API reference gives, of movies that
do not exist. No answer is captured, because TMDB answers only with a person's own key.

Run from the root of the repository: python3 -I fixtures/scripts/tmdb/make.py
"""

import json
from pathlib import Path


def hit(number, title, original, language, day, popularity):
    return {
        "adult": False,
        "backdrop_path": None,
        "genre_ids": [18],
        "id": number,
        "original_language": language,
        "original_title": original,
        "overview": "",
        "popularity": popularity,
        "poster_path": None,
        "release_date": day,
        "title": title,
        "video": False,
        "vote_average": 6.1,
        "vote_count": 12,
    }


def release(day, kind, note=""):
    return {
        "certification": "",
        "descriptors": [],
        "iso_639_1": "",
        "note": note,
        "release_date": f"{day}T00:00:00.000Z",
        "type": kind,
    }


def country(code, *releases):
    return {"iso_3166_1": code, "release_dates": list(releases)}


harbor = hit(900001, "Quiet Harbor", "Stiller Hafen", "de", "2019-02-10", 12.5)
search = {
    "page": 1,
    "results": [
        harbor,
        hit(900002, "Quiet Harbor", "Quiet Harbor", "en", "1984-10-05", 3.1),
        hit(900003, "Quiet Harbor: Low Tide", "Quiet Harbor: Low Tide", "en", "", 0.4),
    ],
    "total_pages": 1,
    "total_results": 3,
}
movie = {name: value for name, value in harbor.items() if name != "genre_ids"} | {
    "belongs_to_collection": None,
    "budget": 0,
    "genres": [{"id": 18, "name": "Drama"}],
    "homepage": "",
    "imdb_id": "tt9000001",
    "origin_country": ["DE"],
    "production_companies": [],
    "production_countries": [{"iso_3166_1": "DE", "name": "Germany"}],
    "revenue": 0,
    "runtime": 112,
    "spoken_languages": [{"english_name": "German", "iso_639_1": "de", "name": "Deutsch"}],
    "status": "Released",
    "tagline": "",
    "release_dates": {
        "results": [
            country("DE", release("2019-02-10", 1, "Festival"), release("2019-02-21", 3)),
            country("GB", release("2019-04-05", 2), release("2019-08-01", 6, "TV")),
            country(
                "US",
                release("2019-03-01", 1),
                release("2019-06-18", 5),
                release("2019-06-04", 4),
                release("2019-03-22", 3),
                release("2019-03-15", 3),
                release("2019-03-08", 2),
            ),
        ]
    },
}
root = Path(__file__).resolve().parents[2] / "tmdb"
for name, document in {"search": search, "movie": movie}.items():
    folder = root / name
    folder.mkdir(parents=True, exist_ok=True)
    text = json.dumps(document, indent=2, ensure_ascii=False)
    (folder / f"{name}.json").write_text(text + "\n")
