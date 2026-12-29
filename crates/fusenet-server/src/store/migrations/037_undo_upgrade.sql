-- Retention predates Undo. Leave the old rows without a guessed owner.
ALTER TABLE replaced_file ADD COLUMN identity TEXT;
ALTER TABLE replaced_file ADD COLUMN after_undo INTEGER NOT NULL DEFAULT 0;

CREATE TABLE upgrade (
    replaced INTEGER PRIMARY KEY REFERENCES replaced_file(id) ON DELETE CASCADE,
    movie INTEGER REFERENCES movie(id) ON DELETE CASCADE,
    episode INTEGER REFERENCES episode(id) ON DELETE CASCADE,
    root_id INTEGER,
    quality TEXT,
    revision INTEGER NOT NULL,
    release TEXT,
    arrived INTEGER,
    placed INTEGER NOT NULL,
    current_path TEXT NOT NULL,
    current_size INTEGER NOT NULL,
    current_identity TEXT NOT NULL,
    restoring INTEGER NOT NULL DEFAULT 0,
    CHECK ((movie IS NULL) != (episode IS NULL))
);

-- A later upgrade supersedes the offer, but keeps the earlier file for its full week.
CREATE UNIQUE INDEX upgrade_episode ON upgrade(episode) WHERE episode IS NOT NULL;
CREATE UNIQUE INDEX upgrade_movie ON upgrade(movie) WHERE movie IS NOT NULL;
CREATE INDEX episode_file ON episode(file) WHERE file IS NOT NULL;
CREATE INDEX movie_file ON movie(file) WHERE file IS NOT NULL;
