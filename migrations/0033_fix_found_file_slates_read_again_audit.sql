-- 0032's found_file_slates backfill ran outside a request transaction, same as any other
-- migration, but that table carries an audit trigger (migrations/0004_audit.sql) that requires
-- app.request_id to be set. It passed silently wherever it matched zero rows (nothing to audit)
-- and failed wherever it actually matched rows. Redo it here with the context set, the same way
-- 0009/0021/0023/0024 already do for their own data-changing migrations.
SELECT set_config('app.request_id', gen_random_uuid()::text, true);

UPDATE found_file_slates s SET read_again = TRUE
  FROM found_files f
 WHERE f.pkid = s.found_file_id AND s.label IS NULL AND lower(f.path) LIKE '%.pdf';
