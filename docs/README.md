# Design docs

- [deployment.md](deployment.md): running it on a server (NixOS examples), backups, upgrades and restores.
- [nginx-passkeys.md](nginx-passkeys.md): putting it behind NGINX on HTTPS so passkeys work, step by step, written for an AI assistant (NixOS first).
- [nas-layout.md](nas-layout.md): how to lay out footage, assets, Kdenlive projects and exports on the NAS under the file root, with naming rules.
- [workflow.md](workflow.md): the end-to-end user workflow, from creating a series to the videos going out on YouTube, and the steps the app doesn't handle yet.
- [google-calendar.md](google-calendar.md): putting shoots, releases and deadlines on Google Calendar, what changes come back, and the setup steps.
- [roles.md](roles.md): the standard roles and starter groups a new installation starts with, what each role can do on every screen, and where to grant them.
- [../crates/kdenlive/README.md](../crates/kdenlive/README.md): the Kdenlive starter-project generator: its YAML format, templates and export presets.
- [data-model.md](data-model.md): glossary, data model, draft Postgres schema and what the migrations have added since, access and audit rules, user-guide notes and answered questions.

`workflow.md` is also a Claude Doc ("Series to YouTube: end-to-end workflow"). When one changes, make
the same change in the other. `data-model.md` began as a Claude Doc too, but the copy here is now
the newer one. Edit the others here.

The draft SQL in `data-model.md` is a design, not a migration: `migrations/` is the source of
truth for the schema. Update the documents a change affects in the same pull request as the code.
