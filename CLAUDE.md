# Project Rules & Tech Stack

## Stack
- **Language:** Rust (2021 edition)
- **Web Framework:** `axum` (0.8)
- **Database:** PostgreSQL via `sqlx` (0.9) — NO heavy ORMs. Use `sqlx::query!` or `sqlx::query_as!`. The one exception is the shared list query, built with `sqlx::QueryBuilder` from whitelisted column SQL only.
- **Auth & Sessions:** `axum-login` (0.19) + `tower-sessions` (0.15) with `tower-sessions-sqlx-store` (Postgres) + `password-auth` (Argon2).
- **Templating:** `askama` (0.16) — Server-side rendered HTML only. Do NOT build a JSON REST API.
- **Frontend:** Plain semantic HTML5 + Pico.css (CDN) + HTMX (CDN) for partial swaps where helpful. Zero custom JavaScript files but one: `static/passkeys.js`, because a browser has no other way to use a passkey. Never grow it or add another. Mermaid (pinned CDN, like HTMX) draws diagrams in Markdown.

## Coding & Workflow Guardrails
1. **Fast Verification:** Always run `cargo check` while iterating on code. Only run `cargo build` or `cargo run` when testing the running server.
2. **Database Migrations:** All schema changes must go into `migrations/` as numbered `.sql` files (e.g., `0001_create_users.sql`). Run `sqlx migrate run` before compiling so `sqlx` compile-time macros verify against the live schema.
   **Offline query data:** `.sqlx/` lets anyone build with no database (`SQLX_OFFLINE=true`, the Nix build).
   Any change to a query macro or a migration must refresh it in the same PR with
   `cargo sqlx prepare --workspace -- --all-targets` (against a freshly migrated database) and commit
   the result; `cargo sqlx prepare --workspace --check -- --all-targets` must pass before pushing.
   CI (`.github/workflows/sqlx-offline.yml`) fails the PR otherwise.
3. **Error Handling:** Use a single `AppError` enum in `src/error.rs` implementing `axum::response::IntoResponse`. Avoid `.unwrap()` or `.expect()` inside route handlers.
4. **Multiuser Security:** Content belongs to the company, not a user. Every query for
   content MUST (a) check the `AuthSession` user's employment covers now(), and (b) require the needed
   permission from `effective_access` for that screen, company-wide or on its calendar or channel:
   view to see it, insert to create, modify to change, delete to archive. Never take a user, calendar or channel
   id from the request as proof of access. Admin-only actions (calendars, channels, groups,
   roles, grants) need a current admin assignment. Reading the audit log needs admin,
   an auditor listed for that calendar, or the `audit_log` (History) screen there; a current
   auditor also reads the rows that belong to no calendar. Auditors only ever view, and are never admins at the same time.
   "Current" always means valid at now(). Store every date and time as TIMESTAMPTZ
   (UTC), never DATE, and show it in the viewer's own time zone. The one exception is
   `videos.release_local`: a TIMESTAMP clock time on the series' clock, turned into UTC
   with the series' zone (`planned_videos`, `publication_times`). Channels have no time zone.
   **No deletes:** Never write `DELETE` for app data. Hide things by setting `archived_at`
   (who did it is in the audit log); end people and their roles with an end date. Normal pages filter
   `archived_at IS NULL`; only the audit view shows archived rows.
5. **Plain CSS:** Rely on Pico.css semantic tags (`<main>`, `<article>`, `<form>`, `<input>`, `<button>`, `<table>`). Do not write custom CSS classes unless strictly necessary.
6. **Audit:** Every write runs in a transaction that first sets `app.user_id`, `app.ip` and
   `app.request_id`, so the audit triggers can record who did it. Auth events (login,
   failed login, logout, password change) are logged by the app; refusals are not. Never update or delete `audit_events`.
   Open that transaction with `audit::begin`; the triggers refuse any change made without it.
   Every new table is attached in its migration with `SELECT audit_attach('<table>')`, which adds
   the audit and no-delete triggers.
7. **Security:** Every POST carries and checks a CSRF token. Never disable Askama escaping, except to print
   Markdown that the one shared `markdown()` helper has rendered and sanitized. That helper
   shows `svg` blocks only as an `<img>`, never inline, and the only scripts are HTMX and
   Mermaid (which draws `mermaid` blocks), both from pinned CDN URLs.
   List filters and sorts are built only from each CRUD trait's whitelisted column SQL, with
   every value bound; exports keep the viewer's access and are audit-logged.
   New CDN scripts or styles need a pinned version and an integrity hash, and their URL in
   the Content-Security-Policy (`src/browser_headers.rs`), which allows nothing else. Never
   add inline scripts, `hx-on` or `js:` values: the browser refuses them. Only the passkey pages
   may run the app's own script (`with_own_script`), and they show nothing people uploaded. Passwords,
   temporary ones included, are only stored as Argon2id hashes and never logged.
   Two-factor secrets are only stored encrypted (`two_factor::Key`), never logged, and shown once.
   There is no sign-up route; only admins create users.
8. **No impossible states:** The database must not be able to hold data that makes no
   sense. Enforce every rule in the schema first: structure (required links, separate
   tables instead of optional parents, composite foreign keys), then CHECK, UNIQUE and
   EXCLUDE constraints. Use a trigger only when none of those can express it. Rust code may
   add friendlier checks in front, but never replaces a database rule.
9. **Workflows:** Workflow tables and rules live in the `workflow` crate (`crates/workflow`),
   which never names an app table. Every table with a workflow state starts from the base
   columns (pkid, workflow_id, workflow_kind, state_id, archived_at) and keys, adds its own
   columns, and is attached in its migration with `SELECT workflow_attach('<table>', '<kind>')`.
   Keep one table per overall type; split a type with workflow subtypes (`workflow_subtype`),
   never with a new table per subtype.
   Change states only through the crate's API plus the app's own `sqlx::query!` UPDATE.
10. **Time tests:** Code that works out times (releases, follower delays, upload leads, cadence
   slots) has unit tests, run against Postgres with `sqlx::test`, for daylight saving changes,
   local times that don't exist or happen twice, follower delays, upload leads and zone changes.
