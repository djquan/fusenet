-- A release may split a season differently from TVmaze. The library keeps its listed numbers.
CREATE TABLE series_scene (
  series INTEGER PRIMARY KEY REFERENCES series(id) ON DELETE CASCADE,
  mapping TEXT NOT NULL CHECK (length(mapping) BETWEEN 1 AND 4096)
);
