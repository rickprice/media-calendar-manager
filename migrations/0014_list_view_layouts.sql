-- A saved view also keeps how its list shows: as a list, or as a week or month grid placed by
-- one of the list's time columns. A grid always names its column; a list never does. The key
-- is checked against the list's columns in Rust, like the view's other keys, and a key the
-- code no longer has falls back to the list's default time column.
ALTER TABLE list_views
    ADD COLUMN layout      TEXT NOT NULL DEFAULT 'list' CHECK (layout IN ('list', 'week', 'month')),
    ADD COLUMN date_column TEXT CHECK (date_column ~ '^[a-z][a-z0-9_]{0,62}$'),
    ADD CONSTRAINT list_views_grid_has_date CHECK ((layout = 'list') = (date_column IS NULL));
