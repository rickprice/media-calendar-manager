# media-calendar-manager

A server-rendered app for running a company's video production calendar, built on
`axum`, `askama` and `sqlx`: no JSON API, no custom JavaScript. The design is in
[docs/data-model.md](docs/data-model.md), and the day-to-day work it supports, from a new series
to a video going out, is in [docs/workflow.md](docs/workflow.md). [docs/README.md](docs/README.md)
lists every document. What it does:

- **People and access:** users, groups, roles and grants per screen, auditors, and an audit log of
  every change. A new installation starts with [standard roles](docs/roles.md).
- **Planning:** calendars, channels, series with cadences typed in English, videos and their
  rundowns, milestones, templates and versioned workflows (`crates/workflow`), with a calendar
  (list, week or month) and a problems report. Every list has saved views, filters and CSV and
  Excel export.
- **Shoots and gear:** appointments with crews, rooms and talent and no double booking, shoot
  needs, kits, packing and check-out, printed slates, and footage uploads from a phone.
- **Media on the NAS** ([docs/nas-layout.md](docs/nas-layout.md)): a folder for every calendar,
  series, video and shoot, new files found and filed by folder, slate and camera, and Kdenlive
  starter projects (`crates/kdenlive`) that the app keeps in step with.
- **Releases and publishing:** release forms to print, sign and scan, a check that holds up
  publishing until everything is signed, and a publication per channel.
- **Google Calendar sync** ([docs/google-calendar.md](docs/google-calendar.md)).

## Stack

- **axum** 0.8 — web framework
- **sqlx** 0.9 (Postgres) — compile-time checked queries
- **axum-login** 0.19 + **tower-sessions** 0.15 (`tower-sessions-sqlx-store`
  for Postgres-backed sessions) — auth & session management
- **password-auth** (Argon2) — password hashing
- **askama** 0.16 — server-side templates
- Pico.css, HTMX and Mermaid via pinned CDN URLs with integrity hashes, zero custom JS
- `pulldown-cmark` + `ammonia` (Markdown), `csv` + `rust_xlsxwriter` (exports)
- `field-label` (QR codes and timecode for slates and paperwork)

## Setup

Building needs LibRaw's development files and libclang (camera RAW slates, via field-label):
`libraw-dev libclang-dev pkg-config` on Debian/Ubuntu; `nix develop` brings them. FFmpeg
(`ffmpeg`, `ffprobe`) is needed at run time for clip lengths, frame rates and slates.

1. Make a key for two-factor sign-in (git ignores `*.key`), and a `.env` file with it and a
   `DATABASE_URL`:

   ```
   openssl rand -base64 32 > two-factor.key
   ```

   ```
   DATABASE_URL=postgres://user:password@localhost:5432/media-calendar-manager-app
   TWO_FACTOR_KEY_FILE=two-factor.key
   PUBLIC_URL=http://localhost:3000
   ```

   `PUBLIC_URL` turns on passkeys; leave it out to do without them.

2. Run migrations (requires [`sqlx-cli`](https://github.com/launchbadge/sqlx/tree/main/sqlx-cli)):

   ```
   sqlx migrate run
   ```

3. Check and run:

   ```
   cargo check
   cargo run
   ```

   The server listens on `0.0.0.0:3000`; set `PORT` to use another port.

4. Give the first admin a password. The migrations create a user `admin` with no password,
   so nobody can sign in until you run this once on the server:

   ```
   cargo run -- bootstrap-admin
   ```

   It prints a one-time password to your terminal only. Sign in as `admin` with it and you
   are asked to choose your own, then to set up two-factor sign-in with an authenticator app
   on your phone or a passkey, one of which every admin must have. The command refuses to run again after that.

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
[docs/deployment.md](docs/deployment.md). To put it behind NGINX with passkeys, or have an AI
assistant do it, see [docs/nginx-passkeys.md](docs/nginx-passkeys.md).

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
the video's publications to Scheduled (uploaded) or Published. A location marked **No release
needed** (such as one the company owns) holds nothing up; people filmed there still need their own.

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

## Release forms

Talent (model) releases and location releases print from the app, ready to sign by hand:

- **A shoot's page** ("Release forms to print"): a talent release for each person booked, and a
  location release for the shoot's place, filled in from the shoot (its name, day, video,
  calendar and place, and the person's part on it).
- **A person's or a place's page** ("Print a release form to sign"), filled in with them.
- **Blank forms** at `/release-forms/talent` and `/release-forms/location` (linked from those
  pages and from Admin > Settings), with only the company filled in.

Every form names the company as the Producer: set its name and address in **Admin > Settings >
Release forms**. A form printed for someone ends with a page of its own holding its field-label QR
code, as large as the page allows, and what the code says (form number, release, person or place,
who grants it, Producer, when printed) in 15 point type; scanned into `_company/paperwork/inbox/` once signed,
it files itself as their signed release (see "Scanned paperwork" in
[docs/nas-layout.md](docs/nas-layout.md)). A blank form has no code and is filed by hand. The built-in wording fits on one US Letter page (11 point type, half-inch margins, the numbered terms in two columns),
with the code page after it; longer wording of your own simply runs onto a second page. Each
printed form keeps its filled-in text, so a reprint always says what the signed copy says.

> **Not legal advice.** The built-in wording (`templates/release_forms/`) was written for
> Ontario, Canada, as a starting point: governed by Ontario law, with performer's consent and a
> moral rights waiver under the *Copyright Act* (Canada), a parent or guardian's signature for
> anyone under 18, and a note on personal information. Have a lawyer review it before relying on
> it, or use theirs instead.

### Using your own wording (a lawyer's)

The wording is a Markdown template, so it can be replaced without touching the code or
rebuilding:

1. Download the built-in wording from Admin > Settings > Release forms ("Built-in wording"), or
   copy `templates/release_forms/talent_release.md` / `location_release.md`.
2. Put the lawyer's text in it, keeping the fields below where the details go. Headings
   (`#`), **bold**, numbered lists and `---` lines all print.
3. Save it on the NAS, below the file root, as
   `_company/paperwork/forms/talent_release.md` or `_company/paperwork/forms/location_release.md`.

The next form printed uses it, and Admin > Settings says which wording each form uses. Anything
in double braces that isn't a field below prints as written, and the settings page lists it so a
typo shows. If the file is there but can't be used (empty, unreadable, over 256 KB), forms
refuse to print instead of falling back to other wording. Delete the file to go back to the
built-in wording. To change the built-in wording for everyone, edit the files in
`templates/release_forms/` (they are built into the app).

| Field | Prints |
|---|---|
| `{{ company }}` | The company's name (Admin > Settings), the Producer |
| `{{ company_address }}` | The company's address (Admin > Settings) |
| `{{ name }}` | Talent release: the person's name |
| `{{ part }}` | Talent release printed from a shoot: their part on it (Host, Guest) |
| `{{ location }}` | The place's name (on a talent release: the shoot's place) |
| `{{ location_address }}` | The place's address |
| `{{ holder }}` | Location release: who signs for the place |
| `{{ covers }}` | What the release covers, as typed when printing (Markdown) |
| `{{ term }}` | How long it lasts: "in perpetuity (it does not expire)" or "for 2 years from the day it is signed" |
| `{{ shoot }}` | Printed from a shoot: the shoot's name |
| `{{ shoot_date }}` | Printed from a shoot: the day it starts |
| `{{ video }}` | Printed from a shoot: the video's working title |
| `{{ calendar }}` | Printed from a shoot: the video's calendar (brand) |
| `{{ form_number }}` | The form's number, also in its QR code ("(blank)" on a blank form) |
| `{{ printed_on }}` | The day the form was made |
| `{{ today }}` | The day it was made (today, on a blank form) |
| `{{ line }}` | Always a long line to write on (signatures, names) |
| `{{ short_line }}` | Always a short line to write on (dates) |

A field with nothing to fill it (a blank form, a form printed from a person's page with no
shoot) prints a line to write on instead.

## Google Calendar

Shoots, releases and deadlines can go to one or more Google calendars as they change, and shoots
moved or edited in Google come back. Setup and rules: [docs/google-calendar.md](docs/google-calendar.md).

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
| `/login/code` | GET, POST | The code from your authenticator app, when two-factor sign-in is on |
| `/logout` | POST | Sign out |
| `/account/password` | GET, POST | Change your password (forced on first sign-in) |
| `/login/passkey` | POST | Sign in with a passkey |
| `/account/two-factor`, `/start`, `/confirm`, `/off` | GET, POST | Set up two-factor sign-in (forced for admins), or turn it off |
| `/account/passkeys`, `/start`, `/remove` | POST | Add or remove a passkey |
| `/dashboard` | GET | Links to the pages you can open, and the admin pages |
| `/admin/users`, `/admin/groups`, `/admin/roles`, `/admin/grants` | GET, POST | Admin lists (`?c=…&s=…&f=…&v=…` arranges them), new (`/new`), record pages (`/{id}`) |
| `/admin/users/{id}/password`, `/two-factor/reset`, `/lock`, `/unlock`, `/roles`, `/roles/{role_id}/end` | POST | Temporary password, two-factor reset, locks, admin and auditor roles |
| `/admin/groups/{id}/members`, `/members/{member_id}/end` | POST | Group membership |
| `/admin/roles/{id}/permissions` | POST | A role's screens and permissions |
| `/{list}/export/{csv,xlsx}` | GET | Download a list as shown (audit-logged, at most 50,000 rows) |
| `/{list}/views`, `/{list}/views/{id}` | POST | Save, update, make default or remove a saved view |
| `/{list}/new/from` | POST | "New talent" or "New location" beside a picker: adds one, then returns to the half-filled form |
| `/{list}/{id}/archive` | POST | Archive a record (nothing is deleted) |
| `/{record}/tick?field=…` | POST | Tick a checklist item in a Markdown field (HTMX) |
| `/activity` | GET | The audit log (admins, auditors, History roles) |
| `/markdown/preview` | POST | Preview Markdown from any form |
| `/workflows` | GET, POST | Workflow versions (Workflows screen); new draft (`/new`) |
| `/workflows/{id}` | GET, POST | One version; every button posts an `action` (stages, steps, types, publish, default, new version, retire, discard) |
| `/workflows/states` | GET, POST | The shared states stages are picked from; new (`/new`), edit (`/{id}`) |
| `/admin/calendars`, `/admin/channels`, `/admin/calendar-grants`, `/admin/channel-grants`, `/admin/auditor-calendars` | GET, POST | Calendars, primary and follower channels, grants on one calendar or channel, and which calendars each auditor sees (admins) |
| `/series`, `/videos`, `/segments`, `/milestones` | GET, POST | Series, Videos, Rundown and Milestones screens, on the calendars a person's grants cover |
| `/videos/{id}/step`, `/segments/{id}/step` | POST | Move a video or segment one step along its workflow |
| `/series/wizard` | GET, POST | New series: its cadences and every episode slot, after a review |
| `/series/{id}/cadences`, `/cadences/{cadence}/archive`, `/slots` | POST | Add or retire a cadence; lay out more slots |
| `/videos/{id}/move-to-slot`, `/videos/move-to-slot`, `/videos/{id}/shift-later` | POST | Reorder episodes within the fixed slots; move this and every later episode |
| `/videos/{id}/starter-project`, `/videos/{id}/sync-project` | POST | Make the starter Kdenlive project; read which files the project uses |
| `/video-templates`, `/segment-templates`, `/series-templates` | GET, POST | Templates, with their parts under `/template-rundown`, `/template-assets`, `/segment-template-assets`, `/template-milestones`, `/template-kits` and `/publishing-defaults` |
| `/videos/{id}/save-as-template`, `/video-templates/{id}/new-video`, `/segment-templates/{id}/add-to-video` | POST | Save a video as a template, start one from a template, or drop in a library segment |
| `/video-kits` | GET, POST | The kit lists each video's shoots will need |
| `/calendar` | GET | Everything due in your zone, as a list, week or month (`?from=YYYY-MM-DD&layout=…&days=…&calendar=…`) |
| `/assets`, `/video-assets`, `/segment-assets` | GET, POST | The asset library (with Where used on each asset) and the videos and segments using each |
| `/publications` | GET, POST | Publishing: one per video and channel, with title, tags, visibility; channel grants see their channel's |
| `/clearance-needs`, `/clearances` | GET, POST | Releases screen: the clearances each video needs and the signed copies |
| `/asset-people` | GET, POST | Who appears in each piece of footage |
| `/assets/{id}/step`, `/publications/{id}/step` | POST | Move an asset or publication one step along its workflow |
| `/{record}/{id}/upload` | POST | Upload a file from a phone or browser: assets, equipment models, clearances, signed releases, and footage to a shoot (`/appointments/{id}/upload`) |
| `/found-files` | GET | New files on the NAS; `/scan`, `/upload`, `/bulk` and `/{id}/…` look again, upload into an inbox, and add, match, ignore or file them |
| `/appointments`, `/my-appointments` | GET, POST | Shoots and other bookings, and your own |
| `/appointments/{id}/slate` | GET | A shoot's slate, with its QR code |
| `/appointment-people`, `/appointment-resources`, `/talent-bookings`, `/shoot-needs` | GET, POST | Who and what each shoot books, and what it needs |
| `/crews`, `/crew-members`, `/rooms`, `/vendors`, `/talent`, `/locations` | GET, POST | The company-wide lists |
| `/talent-releases`, `/location-releases` | GET, POST | Signed releases, kept with the person or the place |
| `/equipment`, `/equipment-models`, `/equipment-issues`, `/storage-locations` | GET, POST | Gear: tagged pieces, models, damage and where each is kept |
| `/kits`, `/kit-lists`, `/kit-list-items` | GET, POST | Persistent crates and what a kind of job needs |
| `/packages`, `/package-needs`, `/package-supplies`, `/packed-items` | GET, POST | Gear packed for each shoot, checked out and back in |
| `/talent/{id}/release-form`, `/locations/{id}/release-form` | POST | Make a release form to print (with `appointment_id`: filled in from that shoot) |
| `/paperwork`, `/paperwork/look` | GET, POST | Scanned paperwork: what each scan became, and look for new files now |
| `/paperwork/{number}` | GET | A printed form or folder label, with its QR code |
| `/release-forms/{talent,location}`, `/release-forms/{kind}/wording.md` | GET | A blank release form; the built-in wording to start your own from |
| `/admin/settings` | GET, POST | File root, standard folders, slate page, Google, release forms, Upgrade NAS folders (`/upgrade`) and Move a folder (admins) |
| `/admin/file-folders`, `/admin/paperwork-folders` | GET, POST | Which folder means which asset kind; cover sheets for scanned paperwork (admins) |
| `/calendar-sync`, `/calendar-sync/pull` | GET, POST | Google Calendar sync: how it is going, reading Google now, and what was changed there |
| `/admin/google-calendars`, `/admin/google-routes` | GET, POST | Google calendars, and what goes to each (admins) |
| `/problems` | GET | Late stages, overdue milestones, assets not ready, uploads due and releases missing or expiring, problems first |

## License

BSD-3-Clause — see [LICENSE](LICENSE).
