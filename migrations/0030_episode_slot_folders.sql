-- Episode slot folders: a video's folder sits inside a fixed folder for its slot, named for its
-- episode number ('main-brand/sunday-service/E014/advent-hope'), or for the day it is planned
-- for when it has no number ('.../2026-12-24/christmas-eve'). The slot folder never changes.
-- When an episode moves to another slot on its series page it takes that slot's number, and
-- its own folder moves from E014/ to E015/ whole; nothing inside it is renamed. Folders already
-- saved ('E012_advent-hope') keep their names until such a move.

SELECT set_config('app.request_id', gen_random_uuid()::text, true);

-- The slot folder for an episode number, or for a release day when there is none.
CREATE FUNCTION episode_slot_folder(episode_number INT, release_local TIMESTAMP) RETURNS TEXT
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
    SELECT CASE WHEN episode_number IS NOT NULL THEN 'E' || lpad(episode_number::text, 3, '0')
                ELSE to_char(release_local, 'YYYY-MM-DD') END
$$;

CREATE OR REPLACE FUNCTION video_folder(video_id UUID) RETURNS TEXT
LANGUAGE sql VOLATILE AS $$
    SELECT free_folder('videos', s.folder_path || '/' || episode_slot_folder(v.episode_number, v.release_local)
               || '/' || folder_slug(v.working_title))
      FROM videos v JOIN series s ON s.pkid = v.series_id
     WHERE v.pkid = video_id
$$;
