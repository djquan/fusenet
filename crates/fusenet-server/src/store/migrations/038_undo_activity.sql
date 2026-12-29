-- Keep the filing decision with the displaced file for its retention
-- period. Removing a title or retiring its copy removes the timeline row.
CREATE TABLE undo_activity (
    displaced INTEGER PRIMARY KEY REFERENCES replaced_file(id) ON DELETE CASCADE,
    movie INTEGER REFERENCES movie(id) ON DELETE CASCADE,
    episode INTEGER REFERENCES episode(id) ON DELETE CASCADE,
    restored TEXT NOT NULL,
    CHECK ((movie IS NULL) != (episode IS NULL))
);
CREATE INDEX undo_activity_movie ON undo_activity(movie) WHERE movie IS NOT NULL;
CREATE INDEX undo_activity_episode ON undo_activity(episode) WHERE episode IS NOT NULL;
