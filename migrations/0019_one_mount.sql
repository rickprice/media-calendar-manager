-- The NAS is mounted at the file root's path on the server and on every computer, so the full
-- paths the app shows are the same for everyone. Each person's own mount point goes.

SELECT set_config('app.request_id', gen_random_uuid()::text, true);

ALTER TABLE users DROP COLUMN local_file_root;
