-- Source identities live on the grab until filing commits. Series grabs
-- and manual candidates already keep JSON with each video.
ALTER TABLE movie_grab ADD COLUMN placing_subtitles TEXT;

-- Keep evidence of ownership with each video, including during Undo.
-- A missing record never grants permission to move or delete a subtitle.
ALTER TABLE episode ADD COLUMN subtitles TEXT;
ALTER TABLE movie ADD COLUMN subtitles TEXT;
ALTER TABLE replaced_file ADD COLUMN subtitles TEXT;
