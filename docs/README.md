# Design docs

- [deployment.md](deployment.md): running it on a server (NixOS examples), backups, upgrades and restores.
- [nas-layout.md](nas-layout.md): how to lay out footage, assets, Kdenlive projects and exports on the NAS under the file root, with naming rules.
- [workflow.md](workflow.md): the end-to-end user workflow, from creating a series to the videos going out on YouTube, and the steps the app doesn't handle yet.
- [google-calendar.md](google-calendar.md): putting shoots, releases and deadlines on Google Calendar, what changes come back, and the setup steps.
- [roles.md](roles.md): the standard roles and starter groups a new installation starts with, what each role can do on every screen, and where to grant them.
- [data-model.md](data-model.md): glossary, data model, draft Postgres schema, access and audit rules, user-guide notes and open questions.

Apart from roles.md and google-calendar.md, these are Markdown exports of the design docs we edit together in Claude Docs.
The draft SQL in `data-model.md` is a design, not a migration; real schema changes still go in `migrations/`.
When the design doc changes, export it again and replace the file here in the same pull request as any code that depends on it.
