# media-calendar-manager

A server-rendered app for running a company's video production calendar, built on
`axum`, `askama` and `sqlx`: no JSON API, no custom JavaScript. The design is in
[docs/data-model.md](docs/data-model.md). Stages 1 to 5 are built: people, access and the audit log; the CRUD toolkit
(lists with saved views, filters, CSV and Excel export, safe Markdown) with the admin screens on it;
the workflow crate (`crates/workflow`) with the Workflows screen; calendars, channels, series,
videos, their rundowns and milestones, with the calendar and the problems report; and the asset
library, publications per channel, and clearances with the check that holds up publishing until
they are signed.

## Stack

- **axum** 0.8 — web framework
- **sqlx** 0.9 (Postgres) — compile-time checked queries
- **axum-login** 0.19 + **tower-sessions** 0.15 (`tower-sessions-sqlx-store`
  for Postgres-backed sessions) — auth & session management
- **password-auth** (Argon2) — password hashing
- **askama** 0.16 — server-side templates
- Pico.css, HTMX and Mermaid via pinned CDN URLs with integrity hashes, zero custom JS
- `pulldown-cmark` + `ammonia` (Markdown), `csv` + `rust_xlsxwriter` (exports)

## Setup

Building needs LibRaw's development files and libclang (camera RAW slates, via field-label):
`libraw-dev libclang-dev pkg-config` on Debian/Ubuntu; `nix develop` brings them. FFmpeg
(`ffmpeg`, `ffprobe`) is needed at run time for clip lengths, frame rates and slates.

1. Create a `.env` file with a `DATABASE_URL`:

   ```
   DATABASE_URL=postgres://user:password@localhost:5432/media-calendar-manager-app
   ```

2. Run migrations (requires [`sqlx-cli`](https://github.com/launchbadge/sqlx/tree/main/sqlx-cli)):

   ```
   sqlx migrate run
   ```

3. Check and run:

   ```
   cargo check
   cargo run
   ```

   The server listens on `0.0.0.0:3000`.

4. Give the first admin a password. The migrations create a user `admin` with no password,
   so nobody can sign in until you run this once on the server:

   ```
   cargo run -- bootstrap-admin
   ```

   It prints a one-time password to your terminal only. Sign in as `admin` with it and you
   are asked to choose your own. The command refuses to run again after that.

There is no sign-up: admins create users.

### Starting the database over

On a development database, throw everything away and build it fresh from the migrations.
**This deletes every row in that database**, so never point it at one whose data you need
(back that up first, see [docs/deployment.md](docs/deployment.md)). Stop the server first,
since Postgres won't drop a database that has open connections.

With `sqlx-cli`, using the `DATABASE_URL` from `.env`:

```
sqlx database drop -y     # drop the database named in DATABASE_URL
sqlx database create      # create it again, empty
sqlx migrate run          # apply every migration in migrations/
```

`sqlx database reset -y` does all three in one step.

Without `sqlx-cli`, as a Postgres user allowed to create databases:

```
dropdb --if-exists media-calendar-manager-app
createdb media-calendar-manager-app
sqlx migrate run          # or start the server, which applies the migrations itself
```

A fresh database has only the `admin` user with no password again, so run
`cargo run -- bootstrap-admin` (step 4 above) before signing in.

Start over like this when `sqlx migrate run` says a migration "was previously applied but has
been modified" or is missing: that database ran a migration file that has since changed or
been renumbered (for example the cadences migration, now `0013`, if it ran from a branch as
`0012`).

To run it on a real server (NixOS examples), back it up and upgrade it, see
[docs/deployment.md](docs/deployment.md).

## Tests

The tests run against a real Postgres (16 or later); `sqlx::test` makes a fresh database for
each test, with every migration applied. With `DATABASE_URL` pointing at a server where that
user can create databases:

```
cargo test
```

## Workflows

The repository is a Cargo workspace: the app at the root and the workflow crate in
`crates/workflow`. The crate keeps versioned workflows (kinds, shared states, each version's
stages with deadlines, its allowed steps, and subtypes such as the shoot-need types) and the
database rules behind them: an item starts in its version's first stage and only takes listed
steps, and a published version never changes. Its SQL is in `migrations/0006_workflow.sql`,
which also seeds version 1 of the app's workflows (videos, segments, assets, publications,
gear and shoot needs). Tables that follow a workflow attach with
`SELECT workflow_attach('<table>', '<kind>')`; videos and segments do so in
`migrations/0007_calendars_videos.sql`.

## Release times

A video stores one plan date: its release, a clock time on its series' clock (the series owns
the time zone; channels have none) (`videos.release_local`, the one `TIMESTAMP` in the schema). Everything else is worked out from it
in Postgres, so moving the release moves everything:

- `local_to_utc(clock, zone)` turns a clock time into a moment the way iCalendar does: a time the
  clocks skip uses the offset from before the jump, and a time that happens twice is the first.
- `publication_times`: each publication (one per video and channel, on the primary or one of its
  followers) goes live at the release plus the channel's follow delay and needs the video its
  upload lead before that, both counted on the series' clock.
- `planned_videos`: the release in UTC and the finish: the earliest upload deadline over the
  publications that go out (skipped and taken-down ones don't count; with none, the release).
  Milestones, asset needs and stage deadlines count back from the finish, on the series' clock.
- `calendar_entries` and `schedule_problems` feed the calendar and the problems report.

`tests/release_times.rs` covers both sides of a clock change, skipped and repeated clock times,
zero and one-day delays across a change, upload leads on the primary and its followers, the finish
with channels skipped, zone and delay changes, followers added or moved later, series moving to
another primary, and the refusals.

## Publishing

A new video gets a Draft publication on its series' primary channel and each live follower of it;
leaving a channel out is the Skip step. A follower added later gets Drafts for the videos still to
come. Moving a series (or a video) to another primary swaps its Draft and Skipped publications for
Drafts in the new group; once it is uploaded or live on a channel, the database refuses the move.
A channel grant on the Publishing screen opens that channel's publications only.

A video's clearances (location releases and content clearances) are listed on the Releases
screen. While any is missing or expired, the database (`releases_in_hand`) refuses to move any of
the video's publications to Scheduled (uploaded) or Published.

`cargo test --workspace` runs the crate's own tests too.

## Offline query data (`.sqlx/`)

The `sqlx::query!` macros check every query against a database when compiling. `.sqlx/` holds a
saved copy of those checks so the app builds with no database (`SQLX_OFFLINE=true`, which the Nix
build uses). Your own build checks against your dev database instead, so a stale `.sqlx/` goes
unnoticed until someone builds offline. So: **every change to a query or a migration refreshes
`.sqlx/` in the same commit**, against a database with every migration applied:

```sh
cargo install sqlx-cli --version 0.9.1 --locked --no-default-features --features postgres,rustls,sqlx-toml
sqlx migrate run
cargo sqlx prepare --workspace -- --all-targets          # rewrites .sqlx/
cargo sqlx prepare --workspace --check -- --all-targets  # fails if .sqlx/ is out of date
git add .sqlx
```

The `sqlx offline data` check (`.github/workflows/sqlx-offline.yml`) runs the `--check` on every
pull request and push to `main` against a freshly migrated Postgres, then builds the workspace
offline, so a pull request with stale `.sqlx/` fails before it merges.

## Kdenlive starter projects

`crates/kdenlive` writes a Kdenlive project from a rundown: segments end to end with a coloured
guide over each, every file in the bin, a placeholder on V1 where a segment has nothing there
yet, and a named placeholder for each picture still to be shot or made. It
has no database code, so it runs on its own:

```sh
cargo run -p kdenlive --bin kdenlive-starter -- crates/kdenlive/examples/variety-show.yaml
```

See [crates/kdenlive/README.md](crates/kdenlive/README.md) for the YAML format.

## Routes

| Route | Method | Description |
|---|---|---|
| `/` | GET | Redirects to `/login` |
| `/login` | GET, POST | Sign in with a login name and password |
| `/logout` | POST | Sign out |
| `/account/password` | GET, POST | Change your password (forced on first sign-in) |
| `/dashboard` | GET | Who you are, which screens you can open, admin links |
| `/admin/users`, `/admin/groups`, `/admin/roles`, `/admin/grants` | GET, POST | Admin lists (`?c=…&s=…&f=…&v=…` arranges them), new (`/new`), record pages (`/{id}`) |
| `/admin/users/{id}/password`, `/lock`, `/unlock`, `/roles`, `/roles/{role_id}/end` | POST | Temporary password, locks, admin and auditor roles |
| `/admin/groups/{id}/members`, `/members/{member_id}/end` | POST | Group membership |
| `/admin/roles/{id}/permissions` | POST | A role's screens and permissions |
| `/{list}/export/{csv,xlsx}` | GET | Download a list as shown (audit-logged, at most 50,000 rows) |
| `/{list}/views`, `/{list}/views/{id}` | POST | Save, update, make default or remove a saved view |
| `/{record}/tick?field=…` | POST | Tick a checklist item in a Markdown field (HTMX) |
| `/activity` | GET | The audit log (admins, auditors, History roles) |
| `/markdown/preview` | POST | Preview Markdown from any form |
| `/workflows` | GET, POST | Workflow versions (Workflows screen); new draft (`/new`) |
| `/workflows/{id}` | GET, POST | One version; every button posts an `action` (stages, steps, types, publish, default, new version, retire, discard) |
| `/workflows/states` | GET, POST | The shared states stages are picked from; new (`/new`), edit (`/{id}`) |
| `/admin/calendars`, `/admin/channels`, `/admin/calendar-grants`, `/admin/channel-grants`, `/admin/auditor-calendars` | GET, POST | Calendars, primary and follower channels, grants on one calendar or channel, and which calendars each auditor sees (admins) |
| `/series`, `/videos`, `/segments`, `/milestones` | GET, POST | Series, Videos, Rundown and Milestones screens, on the calendars a person's grants cover |
| `/videos/{id}/step`, `/segments/{id}/step` | POST | Move a video or segment one step along its workflow |
| `/calendar` | GET | Everything due, day by day in your zone (`?from=YYYY-MM-DD&days=…&calendar=…`) |
| `/assets`, `/video-assets`, `/segment-assets` | GET, POST | The asset library (with Where used on each asset) and the videos and segments using each |
| `/publications` | GET, POST | Publishing: one per video and channel, with title, tags, visibility; channel grants see their channel's |
| `/clearance-needs`, `/clearances` | GET, POST | Releases screen: the clearances each video needs and the signed copies |
| `/assets/{id}/step`, `/publications/{id}/step` | POST | Move an asset or publication one step along its workflow |
| `/problems` | GET | Late stages, overdue milestones, assets not ready, uploads due and releases missing or expiring, problems first |

## License

BSD-3-Clause — see [LICENSE](LICENSE).
