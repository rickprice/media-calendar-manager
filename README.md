# media-calendar-manager

A server-rendered app for running a company's video production calendar, built on
`axum`, `askama` and `sqlx`: no JSON API, no custom JavaScript. The design is in
[docs/data-model.md](docs/data-model.md). Stages 1 and 2 are built: people, access and the audit log, and the CRUD toolkit
(lists with saved views, filters, CSV and Excel export, safe Markdown) with the admin screens on it.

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

To run it on a real server (NixOS examples), back it up and upgrade it, see
[docs/deployment.md](docs/deployment.md).

## Tests

The tests run against a real Postgres (16 or later); `sqlx::test` makes a fresh database for
each test, with every migration applied. With `DATABASE_URL` pointing at a server where that
user can create databases:

```
cargo test
```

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

## License

BSD-3-Clause — see [LICENSE](LICENSE).
