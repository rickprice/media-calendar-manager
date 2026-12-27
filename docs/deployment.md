# Deployment

How to run Media Calendar Manager on a real server, back it up, and upgrade it. The examples
use NixOS, but the steps are the same anywhere: Postgres, one binary, and its environment.

## What the server needs

- **PostgreSQL 15 or newer.** The migrations use the `btree_gist` extension, which ships with
  Postgres (NixOS includes it). The database owner can create it; no superuser is needed.
  Saved list views use `UNIQUE ... NULLS NOT DISTINCT`, which is also new in 15.
- **The binary**, `media-calendar-manager`, built from this repo.
- **Environment:**

  | Variable | Needed | Meaning |
  | --- | --- | --- |
  | `DATABASE_URL` | yes | e.g. `postgres:///media_calendar?host=/run/postgresql` (Unix socket, peer auth) |
  | `TWO_FACTOR_KEY_FILE` | yes | The file holding the key that encrypts two-factor sign-in secrets. The app doesn't start without it: see [Two-factor sign-in](#two-factor-sign-in). |
  | `PUBLIC_URL` | no | The address people open the app at, e.g. `https://calendar.example.com`. Turns on passkeys: see [Passkeys](#passkeys). |
  | `TRUSTED_PROXIES` | no | IP addresses of proxies on *other* machines, separated by commas. One on the same machine needs nothing. See [Behind a proxy](#behind-a-proxy). |
  | `TLS_CERT_PATH`, `TLS_KEY_PATH` | no | PEM files. With both set the app serves HTTPS on port 443; without them, plain HTTP on port 3000 (put a TLS proxy such as Caddy or nginx in front). |
  | `PORT` | no | The port to listen on, when the default (443 with TLS, 3000 without) is taken, such as by a second copy of the app on the same server. |
  | `FILE_ROOT` | no | The folder where the company's media share is mounted on the server, e.g. `/mnt/media`. Asset files and equipment thumbnails are paths inside it. When set it wins over the root an admin saves under Admin > Settings. |
  | `UPLOAD_LIMIT_MB` | no | The largest file someone may upload from their browser or phone, in megabytes. Default `4096` (4 GB). |
  | `GOOGLE_SERVICE_ACCOUNT_FILE` | no | The key file of the Google service account that calendars sync with. Without it nothing goes to or comes from Google. Setup: [google-calendar.md](google-calendar.md). |
  | `RUST_LOG` | no | Log level, e.g. `info` |

**The media share** (optional): mount the NAS **read-write** on the server (on NixOS, a
`fileSystems."/mnt/media"` entry) and point the file root at the app's folder on it, e.g.
`/mnt/media/media-calendar-manager`, with `FILE_ROOT` or on the settings page. The folder
layout is in [nas-layout.md](nas-layout.md).

The app both reads and writes there:

- It **reads** files to preview them for people who may see them: pictures, video, audio,
  text and PDFs play or show in the browser (phones too; video streams in ranges, so it can be
  scrubbed). Anything a browser can't show (editing projects, camera originals) is never
  sent: the page gives its path on the NAS instead.
- It **looks for new files** every hour (and when someone presses "Look for new files"),
  reading each calendar's folder to list files no asset has yet. The same look reads the
  scanned paperwork inbox and files what has a label.
- It **writes** new things into the file root: the standard folders (`_company/` and each
  calendar's), an episode's folders, a small `media-calendar.toml` in each folder it knows, a new Kdenlive
  starter project made from a video's rundown ("Make starter project" on a video), and files
  people upload from their browser or phone ("Upload" on an asset or an equipment model, or
  "Upload to the shoot" on an appointment, which takes several files at once). An
  upload streams straight to disk under a hidden name and gets its real name once complete,
  in the folder of the record's current file (else its suggested folder).
- It **moves** files only when asked to, or when a label says where they go: a video's folder
  when the video is reordered into another slot or by Upgrade NAS folders, an `inbox/` file into
  its shoot's folder, and scanned paperwork into the folder its label names.
- It **never deletes or overwrites** anyone's file. A name that is taken gets the next free one
  (`-2` for an upload, `_v02` for a starter project), so nobody's work is ever replaced.

### Two-factor sign-in

Admins must sign in with a password and a code from an authenticator app on their phone, or with
a [passkey](#passkeys); anyone else may. The server keeps each person's secret encrypted with a key that is not in
the database. Make the key once, before the first start:

```sh
sudo install -d -m 700 /var/lib/secrets
sudo sh -c 'umask 077; openssl rand -base64 32 > /var/lib/secrets/two-factor.key'
```

Point `TWO_FACTOR_KEY_FILE` at it. Only the app needs to read it (the NixOS service below hands
it over without opening the folder). On NixOS, never write the key in the configuration itself:
everything there can be read by every user of the machine.

**Back the key up, somewhere other than the database backups.** With both, someone who steals a
backup could make codes. Without the key, nobody who has two-factor on can sign in.

- **Someone lost their phone:** an admin opens their page under Admin > Users and presses
  **Reset two-factor sign-in**, after making sure it is really them asking.
- **The only admin lost their phone, or the key is gone:** on the server, run the binary as the
  app's user, like `bootstrap-admin` below, with `reset-two-factor` and the login name:
  `media-calendar-manager reset-two-factor admin`. The password still works, and the app asks
  that admin to set two-factor up again. They can then reset the others.
- **Every code is refused:** check the server's clock. Codes depend on the time, and more than
  about 30 seconds off is too much.

### Passkeys

To set the server up for them behind NGINX, step by step, follow
[nginx-passkeys.md](nginx-passkeys.md).

With `PUBLIC_URL` set, people can add passkeys on their **Two-factor** page and sign in with a
fingerprint, face or PIN instead of a password and code.

- Set it to exactly what people type, starting with `https://` (plain `http://localhost:3000` also
  works, for development). An IP address won't do: browsers tie a passkey to a name.
- **Choose the name before people add passkeys.** They stop working if the host name changes, and
  each person has to add a new one, signing in with their password and code meanwhile. Someone
  with only a passkey needs a reset, as for a lost phone.
- Some passkeys (iCloud Keychain, Google Password Manager) follow the person to their other
  devices; others stay on one. It is worth having two, or a passkey and the authenticator app.
- **Signing in on a computer with a phone's passkey:** press **Show a QR code for my phone** and
  scan the code. The passkey has to be on the phone first: **Add a passkey on my phone** on the
  Two-factor page. The browser draws the code, not the app. Both devices need Bluetooth on (it
  proves the phone is near) and the internet. Chrome and Edge (128 or later) go straight to the
  code; Safari, and any browser on Windows 11, ask where the passkey is first. Firefox on Linux
  can't do this without an add-on.

### Behind a proxy

After 20 failed sign-ins from one address in 15 minutes, sign-in from that address is refused
for up to 15 minutes. An office behind one internet connection counts as one address. The app
must know each person's own address for this, and for the audit log, so the proxy has to send it:

- **Caddy** does, with nothing to set.
- **nginx** has to be told to. [nginx-passkeys.md](nginx-passkeys.md) has the whole site, for NixOS
  and for other systems.

The app believes these headers only from a proxy on the same machine or one listed in
`TRUSTED_PROXIES`. For a proxy on another machine, list its address: otherwise all its visitors
look like one, and one person's wrong guesses can shut everyone out. With a proxy on the same
machine that doesn't send the headers, there is no limit by address (the lockout of an account
after 5 failures still works).

When the browser is on HTTPS, the app also tells it to use nothing else for this site for a year
(HSTS). So don't go back to plain HTTP at the same name afterwards.

**Uploads through a proxy:** phone videos run to gigabytes. When Caddy or nginx sits in front,
let big request bodies through: nginx needs `client_max_body_size 0;` (no limit; its default is
1 MB) and `proxy_request_buffering off;` so the file streams to the app instead of to the proxy's
own disk first. Caddy has no limit unless you set one. The app itself refuses a file over
`UPLOAD_LIMIT_MB`; one upload to a shoot may hold several files, so a limit in the proxy would
have to fit them all.

Install FFmpeg (`ffprobe` and `ffmpeg`; on NixOS, `pkgs.ffmpeg` in the service's `path`) so
starter projects know each clip's length (without it, clips run for their segment's planned
length), and so video uploaded to a shoot with a variable frame rate (most phones) is
re-encoded at a constant one for Kdenlive. Without it such video is saved as sent. The
re-encode runs one file at a time, after the upload has answered, and takes about as long as
the clip runs; it is staged in `.uploads` at the top of the file root, so leave room there.
FFmpeg also lets the slate reader look for shoot slates in found video and sound
(docs/nas-layout.md, "Slates"); without it only photos are read. Camera RAW photos are read
with LibRaw, linked in at build time: the Nix package brings it, and a build outside Nix needs
LibRaw's development files and libclang (Debian/Ubuntu: `libraw-dev libclang-dev pkg-config`).

Point the office scanner's "scan to folder" at `_company/paperwork/inbox/` so scanned
paperwork is filed by its label (docs/nas-layout.md, "Scanned paperwork"). PDFs are read in
pure Rust, so there is nothing more to install.

To play slates as timecode, host field-label-tools' slate page (`label-qr-gui/web/index.html`,
one static file) anywhere people can open it on a phone or laptop at the shoot, such as beside
this app behind the same proxy, and save its address under Admin > Settings.

So the account the app runs as needs write access to the file root, and what it creates
should be editable by the people who edit: give the share a group the editors and the app
both belong to, and have the app create files group-writable (the service settings below).

Mount the share at the same path (the file root) on every editing computer too: the full
paths the app shows to copy, and the clip paths in starter projects, are the file root's.
Everything stays on the NAS; the app never copies media to anyone's computer.

On start the app applies any migrations the database doesn't have yet (each in its own
transaction, so a failed one leaves the database as it was), then creates its session table
(schema `tower_sessions`) if missing.

**People's browsers** load Pico.css, HTMX and (on pages with a diagram) Mermaid from
`cdn.jsdelivr.net`, each at a pinned version with an integrity hash, so the browser refuses a
file that was changed. The server itself
fetches nothing, except from Google when Google Calendar sync is set up. If your users sit behind a proxy that
blocks jsDelivr, pages still work but look plain, and diagrams show as their text.

## NixOS

### Postgres and nightly backups

```nix
# configuration.nix
{ pkgs, ... }:
{
  services.postgresql = {
    enable = true;
    package = pkgs.postgresql_16;
    ensureDatabases = [ "media_calendar" ];
    ensureUsers = [{
      name = "media_calendar";       # the system user the app runs as (peer auth over the socket)
      ensureDBOwnership = true;
    }];
  };

  # A compressed pg_dump of the database every night, kept in /var/backup/postgresql.
  services.postgresqlBackup = {
    enable = true;
    databases = [ "media_calendar" ];
    startAt = "*-*-* 02:15:00";
    compression = "zstd";
  };
}
```

Copy `/var/backup/postgresql` off the machine too (restic, borg or similar). A backup on the same
disk does not survive the disk.

### The app as a service

```nix
{ pkgs, ... }:
{
  users.users.media_calendar = { isSystemUser = true; group = "media_calendar"; };
  users.groups.media_calendar = { };

  systemd.services.media-calendar-manager = {
    description = "Media Calendar Manager";
    after = [ "network.target" "postgresql.service" ];
    requires = [ "postgresql.service" ];
    wantedBy = [ "multi-user.target" ];
    path = [ pkgs.ffmpeg ];                 # ffprobe/ffmpeg: clip lengths, frame rates, slates
    environment = {
      DATABASE_URL = "postgres:///media_calendar?host=/run/postgresql";
      FILE_ROOT = "/mnt/media/media-calendar-manager";   # omit if not using the media share
      RUST_LOG = "info";
      TWO_FACTOR_KEY_FILE = "%d/two-factor.key";         # %d: where LoadCredential puts it
      PUBLIC_URL = "https://calendar.example.com";       # for passkeys; leave out with nginx-passkeys.md
    };
    serviceConfig = {
      User = "media_calendar";
      ExecStart = "/opt/media-calendar-manager/media-calendar-manager";
      Restart = "on-failure";
      LoadCredential = "two-factor.key:/var/lib/secrets/two-factor.key";
      NoNewPrivileges = true;
      ProtectSystem = "strict";
      ProtectHome = true;
      PrivateTmp = true;
      # The media share: ProtectSystem makes everything read-only except the paths listed here.
      ReadWritePaths = [ "/mnt/media/media-calendar-manager" ];
      SupplementaryGroups = [ "media" ];   # the share's group, shared with the editors
      UMask = "0002";                       # new files and folders are group-writable
    };
  };
}
```

If the app serves TLS itself on port 443, also add `AmbientCapabilities = "CAP_NET_BIND_SERVICE";`
and the two `TLS_*` variables. Running it on port 3000 behind Caddy or nginx is simpler.

### Building on NixOS

The repo's flake has everything the build needs (the Rust toolchain, LibRaw and libclang for
camera RAW, FFmpeg, `sqlx-cli` and Postgres 16). The project uses rustls, so it needs no OpenSSL:

```sh
nix develop               # a shell with all of it
cargo build --release
# result: target/release/media-calendar-manager

nix build                 # or the package itself, built offline from .sqlx/
# result: result/bin/media-calendar-manager
```

The `sqlx::query!` macros check every query against a database when compiling. There are two
ways to give them one:

- **Your development database** (what you use day to day): set `DATABASE_URL` to it and run
  `sqlx migrate run` first, so its schema matches the code.
- **The offline cache** in `.sqlx/` (committed in this repo): build with `SQLX_OFFLINE=true` and no
  database at all. This is what a Nix derivation (`rustPlatform.buildRustPackage`) needs, since
  Nix builds can't reach a database. Whoever changes a query or a migration refreshes the cache
  in the same commit (CI fails a pull request whose `.sqlx/` is stale; see the README):

  ```sh
  cargo install sqlx-cli --version 0.9.1 --locked --no-default-features --features postgres,rustls,sqlx-toml
  cargo sqlx prepare --workspace -- --all-targets     # rewrites .sqlx/ from your dev database
  cargo sqlx prepare --workspace --check -- --all-targets   # fails if .sqlx/ is out of date
  ```

## First install

Every migration must run as the app's own service account (the role `DATABASE_URL` names),
never as `postgres`. A function a migration later needs to `CREATE OR REPLACE` stays owned by
whoever first created it; if that was `postgres` (a stray manual `psql` or `sqlx migrate run`
as the superuser), the app's own role can't replace it and that migration fails the next time
it runs. Starting the service is always safe, since it already runs as that role — this only
bites if someone runs the first migration by hand as `postgres` instead.

1. Deploy the config above (`nixos-rebuild switch`), copy the binary to
   `/opt/media-calendar-manager/`, and start the service. The migrations run on start.
2. Give the first admin a password, once:

   ```sh
   sudo -u media_calendar DATABASE_URL='postgres:///media_calendar?host=/run/postgresql' \
       /opt/media-calendar-manager/media-calendar-manager bootstrap-admin
   ```

   It prints a one-time password for the user `admin`, to that terminal only. Sign in with it
   and choose your own, then set up two-factor sign-in with an authenticator app. The command
   refuses to run again once the admin has a password.

## Upgrading

Every upgrade is the same: back up, swap the binary, restart. New migrations run on start.

```sh
# 1. Build the new version (on your dev machine or the server), from the merged main branch.
git pull && cargo build --release

# 2. Back up just before the upgrade, whatever the nightly job did.
sudo -u postgres pg_dump -Fc media_calendar > ~/media_calendar-$(date +%F-%H%M).dump

# 3. Stop, replace, start.
sudo systemctl stop media-calendar-manager
sudo install -m 755 target/release/media-calendar-manager /opt/media-calendar-manager/
sudo systemctl start media-calendar-manager

# 4. Check the migrations ran and the app is up.
journalctl -u media-calendar-manager -n 50
sudo -u postgres psql media_calendar -c 'SELECT version, description, success FROM _sqlx_migrations ORDER BY version'
```

To apply migrations by hand before starting the new binary (to watch them run, say), use
`DATABASE_URL=... sqlx migrate run` from the repo checkout instead.

Keep the previous binary (`cp` it to `media-calendar-manager.prev` before step 3). A new binary
refuses to start on a database it can't migrate, and an old binary refuses one with migrations
it doesn't know, so the binary and the database move together.

After an upgrade, open **Admin > Settings > Upgrade NAS folders**. If it lists anything
(folders or Kdenlive projects made by an older version), check the list and press Upgrade; it
never deletes or writes over a file. See "Versions" in [nas-layout.md](nas-layout.md).

### Upgrading to stage 1 from the first version

Stage 1 changes the `users` table. Accounts made on the old register page are kept: each one's
login name becomes its email in lower case, its old password still works, and it must choose a
new password at first sign-in. These accounts see no screens until an admin gives them access.
The `admin` user is new. Run `bootstrap-admin` after the upgrade.

### Upgrading to stage 2 (the CRUD toolkit)

Nothing to do beyond the usual steps. Migration `0005_lists` adds the saved list views
(`lists`, `list_views`, `list_view_filters`) and an empty Markdown `description` on groups and
roles. Admins now manage users, groups, roles and grants in the app (Dashboard, Admin), so the
`bootstrap-admin` command is only needed once, for the very first admin. Exports (CSV and Excel)
are written to the audit log as `export.csv` and `export.xlsx`.

### Upgrading a server from before December 2026

Beyond the usual steps:

- The build now needs LibRaw and libclang (above), and the server needs FFmpeg.
- **Upgrade NAS folders** (above) moves `E012_title` folders into slot folders and gives older
  Kdenlive projects relative paths. Close those projects in Kdenlive first.
- Migration `0025` adds the [standard roles and starter groups](roles.md). A role or group you
  already made with the same name is left as it was.
- The app makes its standard folders on the NAS by itself. Point the scanner at
  `_company/paperwork/inbox/`, and set the company's name and address under Admin > Settings so
  release forms name the Producer.
- Google Calendar sync stays off until it has a key ([google-calendar.md](google-calendar.md)).

### Upgrading to two-factor sign-in (migration 0035)

**Before starting the new version**, make the key and set `TWO_FACTOR_KEY_FILE`
([Two-factor sign-in](#two-factor-sign-in)); without it the app says so and stops. If the app is
behind a proxy, check [Behind a proxy](#behind-a-proxy). Each admin is asked to set up two-factor
at their next click, so have an authenticator app ready (or set `PUBLIC_URL` and use a passkey). Nobody else has to do anything.

## Restoring a backup

There are no down migrations: going back means restoring a dump taken before the upgrade, and
running the binary that matches it.

```sh
sudo systemctl stop media-calendar-manager
sudo -u postgres dropdb media_calendar
sudo -u postgres createdb -O media_calendar media_calendar
sudo -u postgres pg_restore -d media_calendar --no-owner --role=media_calendar ~/media_calendar-2026-11-29-0400.dump
sudo install -m 755 /opt/media-calendar-manager/media-calendar-manager.prev /opt/media-calendar-manager/media-calendar-manager
sudo systemctl start media-calendar-manager
```

`services.postgresqlBackup` writes plain SQL (`media_calendar.sql.zstd`). Restore one of those with
`zstdcat media_calendar.sql.zstd | sudo -u postgres psql media_calendar` into a fresh database.

`pg_restore` loads the rows directly, so the audit triggers and the no-delete guard don't get in
its way, and the audit log's hash chain comes back intact. Check it after a restore:

```sh
sudo -u postgres psql media_calendar -c 'SELECT * FROM audit_chain_breaks()'   # no rows = intact
```

Test a restore into a scratch database now and then. A backup you have never restored is a guess.
