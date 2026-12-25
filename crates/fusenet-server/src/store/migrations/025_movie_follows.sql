-- A new follow gets its own id. A response still in flight for a deleted follow cannot
-- add movies for the next one, even when it follows the same list.
CREATE TABLE movie_follow (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    kind TEXT NOT NULL CHECK (kind IN ('collection', 'person', 'director', 'list')),
    tmdb INTEGER NOT NULL,
    name TEXT NOT NULL,
    resolution TEXT NOT NULL,
    upgrade INTEGER NOT NULL,
    availability TEXT NOT NULL,
    baseline INTEGER NOT NULL,
    page INTEGER NOT NULL,
    next_read INTEGER NOT NULL,
    UNIQUE (kind, tmdb)
);

-- A NULL due date remembers a movie we have already seen, even after the user removes it.
CREATE TABLE movie_member (
    follow INTEGER NOT NULL REFERENCES movie_follow(id) ON DELETE CASCADE,
    tmdb INTEGER NOT NULL,
    due INTEGER,
    PRIMARY KEY (follow, tmdb)
) WITHOUT ROWID;
CREATE INDEX movie_member_due ON movie_member(due) WHERE due IS NOT NULL;

-- An export is a one-time import. Only the provider IDs and the user's choices survive.
-- Clearing a batch cannot reuse the id of a lookup that is still in flight.
CREATE TABLE movie_watchlist (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    tmdb INTEGER UNIQUE,
    imdb TEXT UNIQUE,
    resolution TEXT NOT NULL,
    upgrade INTEGER NOT NULL,
    availability TEXT NOT NULL,
    due INTEGER,
    CHECK ((tmdb IS NULL) <> (imdb IS NULL))
);
