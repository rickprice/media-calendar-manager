# Media Calendar: Glossary and Data Model (v1)

Nov 27, 2026 · @Frederick Price

## Summary

The app runs one company's video production. Each company gets its own installation and database, so nothing can leak between companies. The company has one or more **content calendars**; each calendar holds **channels** and series; every video belongs to a **series**, breaks into **segments**, and tracks its **assets** until it is **published** on one or more platforms. People sit in **groups**, and each group gets roles across the company, on a whole calendar or on one channel, and a role says what may be viewed, added, changed or archived on each screen. Every change and sign-in is written to an **audit log**. Each video is planned around its release on its series' primary channel, and backwards from when it must be uploaded, so moving the release moves everything tied to it. Times are stored in UTC and shown in each person's own time zone, except a video's release: it is kept as a clock time on its primary channel, so a daylight saving change can't move it. That is 77 tables (counted under Proposed Postgres schema) beside the existing `users` table.

**Status, 24 December 2026:** all eight stages of the Build plan are built, and the app has grown past this design. The glossary, rules and reasons here still hold. The draft SQL does not follow every later change: `migrations/` is the source of truth, and [Since this design](#since-this-design) lists what was added.

How to read this draft:

- **(guess)** marks a choice I made without your input. Change it freely.
- **Q1, Q2, ...** point to the Open questions at the end.

## Glossary

These are the terms the app will use in its screens and its code. The last column says where each term lives in the schema below, or that v1 leaves it out.

### Planning

| Term | Meaning | In the app |
| --- | --- | --- |
| Content calendar | The dated plan of what gets made and published, and when. Also called an editorial calendar. | calendars: the top of the access tree, shown as a month/week view of publish dates and milestones |
| Channel | One destination account on one platform, such as a YouTube channel or a Facebook Page. It has no time zone of its own (the series keeps the clock) but has an upload lead: how long before going live a video must be uploaded there. A channel is either a primary, where series release, or a follower of one primary: it gets every video of that primary's series a fixed delay later (zero means at the same moment). | `channels` |
| Platform | The service a channel lives on: YouTube, Facebook, and later others. | `channels.platform` |
| Series | A named, recurring run of videos with a shared format, such as a weekly show. It releases on a primary channel, whose followers carry it on their own delays. It owns a time zone, the clock every time of its videos counts on, and runs from a start to an optional end; how many episodes that is comes from its cadences. | `series` |
| Cadence | A release rule of a series, typed in English ("every Monday at 10:00", "the first and third Wednesday of the month at 18:00") and stored in the parts of an iCalendar RRULE, with the video template its slots start from. A series can have several, so Mondays can use one template and Fridays another. Used to lay out slots and to count a series' episodes. | `cadences` |
| Slot | A planned episode created ahead of time from a cadence, holding its place on the calendar until its idea is filled in. A slot is an ordinary video in the Pitch stage, with a release date that can be moved; one slot is always one video. | `videos` |
| Video | One finished piece of content. An *episode* is a video in a series. Every video belongs to a series; loose one-off videos go in a catch-all series such as "One-offs". | `videos` |
| Format | The shape of a video: long-form, Short/Reel, or live stream. | `videos.format` |
| Pitch / brief | A short statement of the idea, audience and angle, written before any work starts. A pitch is not a separate kind of thing: it is a video in its first state, Pitch, and green-lighting it moves the same video on. | `videos.brief` |
| Milestone | A checkpoint on the way to finishing, set as a time before the video's finish date (T-minus), such as script done 10 days before, shoot day, picture lock. It moves when the release moves. | `milestones` |
| Appointment | Something booked at a fixed time, such as a shoot with a guest or a studio slot. Unlike a milestone it stays put when the release moves, but it has a T-minus: how long before the finish it must be over. | `appointments` |
| Resource | A studio or room that can only be in one time slot at a time. Appointments book resources, and a resource can never be booked into overlapping times. Locations don't clash. | `resources, appointment_resources` |
| Crew | A named team of users, such as Crew A. Booking a crew books each person on it, so people see their own appointments (a crew lead sees the whole crew's), and nobody can be in two overlapping time slots even if they are on two crews. | `crews, crew_members, appointment_people` |
| Shoot need | Anything a shoot needs that someone has to arrange: food (cooked in-house or catered), rented gear, an outside location, a permit, a guest, transport, hair and makeup, the call sheet. Each one follows a small workflow whose stages have T-minus deadlines counted back from when the need is due (the shoot's start plus an offset, such as lunch 4 hours in), so it moves when the shoot moves. | `shoot_needs, workflow_subtypes` |
| Rental | Gear hired for a shoot: a shoot need of the rental type, following the Rental workflow (Needed, Booked, Picked up, Returned). Each rented piece is entered as an equipment item with an asset tag, and packed, checked out and checked in like the company's own gear. | `shoot_needs, rental_items` |
| Catering | Food a shoot needs, whether the team cooks it or a caterer brings it (crew meals, craft services, a guest lunch): a shoot need of the food type, with what is needed written in Markdown (a menu, dietary notes, a shopping checklist) and the Food workflow (Needed, Ordered or shopping, Ready). | `shoot_needs` |
| Vendor | An outside supplier a shoot need comes from: a caterer, a rental house, a city office. Kept once for the whole company, with contact details in Markdown; typing a new name on a need adds it. | `vendors` |
| Talent | An outside person who appears on camera: an actor, model, guest or extra. Not a user and not an employee; kept once for the whole company with contact details in Markdown, behind its own Talent screen because contact details are personal data. Each shoot lists the talent booked on it. | `talent, appointment_talent` |
| Talent release | The form a person on camera signs to let the company use their image and voice (a model release). It belongs to the person, not to a shoot or a video: one in force covers every shoot and video until it expires. It holds what it covers, the signed copy (a file on the NAS in the person's folder, a link, or both), when it was signed and any expiry. | `talent_releases` |
| Location | A place the company shoots but doesn't own (a cafe, a park, someone's house), with its owner's contact details and its own folder of signed releases. One that needs no release (such as one the company owns) can be marked so, with why; people filmed there still need theirs. | `locations` |
| Location release | The form a place's owner or manager signs to allow filming there. Like a talent release it belongs to the place and covers every video until it expires. | `location_releases` |
| Footage source | Where a piece of footage (A-roll, B-roll, stock, a photo) came from: the shoot it was filmed on, whose booked people and location come with it; anyone else in it, named by hand; the place it was filmed; or that nothing in it needs a release (licensed stock, a sunset). A video that uses the footage needs releases from all of them. Footage that says none of these shows on the Problems report. | `assets.appointment_id`, `assets.location_id`, `asset_talent`, `assets.needs_no_release` |
| Clearance | Signed permission a video needs for what it uses from someone else: a content clearance from a rights holder, such as a publisher for a passage read from a book. Listed on the video as a deliverable and met once the signed copy is filed. A video can also list a location by hand as a need; that need is met by the place's own location release. | `clearance_needs, clearances` |
| Releases a video needs | Worked out, not stored: a talent release from everyone booked on the video's shoots or in footage it uses, a location release from every place it shoots or whose footage it uses, and its listed clearances. A publication can't be uploaded or go live until each is in force. | `video_releases` view |
| Equipment model / item | A model is a kind of gear (Sony FX3). An item is one piece of it with its own asset tag number, printed on a label, and is tracked on its own so wear, damage and where it has been are known. Each item moves through a workflow: Ready, Out on a job, Needs cleaning, Needs restocking, Damaged, Out for repair, Missing. Every model has a kind (crate, case or bag, gear, accessory, consumable): pieces sit inside or attach to others (a battery on a camera, the camera in its bag, the bag in a crate), and consumables such as AA batteries are counted, not tagged. Each item can have a storage location, its home between jobs. | `equipment_kinds, equipment_models, equipment_items, equipment_contents, equipment_issues`, storage\_locations |
| Package template | A kit list for a kind of job, such as Interview kit: models and how many, never serial numbers. Video templates can bring kits along. The same gear can be packed by many templates. | `package_templates, package_template_items` |
| Package | One crate packed for one appointment: what it needs (copied from a template) and the tagged items and counted consumables actually in it. Ticked off on screen as it is packed, and prints as a checklist. An item can't be in two packages at overlapping times. | `packages, package_needs, package_items`, package\_supplies |
| Kit | A real, persistent crate (Interview kit A) that keeps its gear between jobs and names the kit list it should hold. The crate is itself a tagged item, and the kit is whatever is inside it now. Booking a kit packs the crate and everything in it for an appointment. | `kits, kit_bookings` |
| Release (T-0) and finish | The release is the moment a video goes live on its series' primary channel: the date the whole plan aims at. It is stored as that channel's local date and clock time, such as 10:00 in Toronto, so it stays at 10:00 when the clocks change. Every video has one, even a pitch, and follower channels go live their set delay after it (T-plus). The finish is when the video must be done: uploaded in time for every channel it goes to (each channel's go-live minus its upload lead). It is worked out, not stored, and milestones, asset needs and stage deadlines count back from it (T-minus), so moving the release moves the whole plan. | `videos.release_local`, `planned_videos.finish_at` |
| Template | A reusable starting point. A video template holds format, brief, script, a rundown of library segments, the assets it always uses, milestones timed before finish and publishing defaults per channel. Segment templates (a standard intro, a sponsor read) and series templates work the same way. Saved from an existing item or built by hand; a template can never be published itself. | `video_templates` and its child tables |
| Workflow | A named, versioned set of stages, deadlines and allowed steps for one type of item, such as Standard or Short. Picked from a list when an item is created. A published version never changes; a change is a new version. | `workflows` |

### Structure of a video

| Term | Meaning | In the app |
| --- | --- | --- |
| Script | The written words and directions for the whole video. | `videos.script`, plus per-segment text |
| Rundown | The ordered list of a video's segments with their running times. | The segment list of a video, ordered by `position` |
| Segment | A self-contained part of a video in the rundown, such as the intro or one topic. | `segments` |
| Cold open / hook | The first seconds, before the intro, meant to stop viewers leaving. | `segments.kind = cold_open` |
| Intro / outro | The branded opening and closing segments. | `segments.kind` |
| Sponsor read | A paid segment for an advertiser. | `segments.kind = sponsor` |
| CTA | Call to action: what you ask viewers to do (subscribe, click a link). | `segments.kind = cta` |
| End screen | The last 5 to 20 seconds with clickable cards on YouTube. | `segments.kind = end_screen` |
| Scene / shot | Smaller units inside a segment: a scene is one location or moment; a shot is one continuous camera take. | Not in v1 (Q4) |
| Running time | How long a segment or video lasts. | `segments.planned_seconds` |

### Assets

| Term | Meaning | In the app |
| --- | --- | --- |
| Asset | Any media file or item a video needs before it can publish. Assets sit in the calendar's asset library, so one asset (a logo, intro music) can be used by many videos and segments through video\_assets and segment\_assets. | `assets` |
| A-roll | The main footage: the presenter or interview on camera. | `assets.kind = a_roll` |
| B-roll | Supporting footage cut over the A-roll. | `assets.kind = b_roll` |
| Stock footage | B-roll licensed from a library. | `assets.kind = stock` |
| Graphic / motion graphic | Still or animated artwork: titles, charts, overlays. | `assets.kind = graphic` |
| Lower third | The name or caption bar in the lower third of the frame. | `assets.kind = lower_third` |
| Music bed | Background music. | `assets.kind = music` |
| SFX | Sound effects. | `assets.kind = sfx` |
| VO | Voice-over: narration recorded apart from the picture. | `assets.kind = voiceover` |
| Thumbnail | The still image shown before someone clicks. | `assets.kind = thumbnail` |
| Captions / subtitles | Timed text of the dialogue (captions) or a translation (subtitles), usually an .srt file. | `assets.kind = captions` |
| Rights / license | Permission to use an asset you did not create, with its terms and expiry. | License columns on `assets` (guess, Q5) |
| File root | The folder on the server where the company's media share is mounted. An asset's file and an equipment model's thumbnail are stored as paths inside it, so moving the share changes one setting. Set by `FILE_ROOT` or by an admin; the share is mounted at that same path on every computer. The app also writes there (folders, uploads, Kdenlive starter projects) but never deletes or overwrites anyone's file; what it moves is in [nas-layout.md](nas-layout.md). | `app_settings.file_root`, `assets.file_path`, `equipment_models.thumbnail_path` |
| Found file | A file on the NAS that no asset has yet, listed by the hourly scan with a guess at its video and kind. A person adds it as an asset, matches it to a planned one, or ignores it. | `found_files`, `found_file_folders` |
| Slate | A shoot's QR code (also playable as timecode), held up in front of the cameras so its footage is filed with the shoot. Each shoot has its own slate number, never reused. | `appointments.slate_number`, `found_file_slates` |
| Starter project | The Kdenlive project the app writes from a video's rundown and assets. The app then reads it to see which files the video uses. | `videos.project_path`, `video_assets.from_project` |
| Paperwork label | The numbered QR code on a printed release form or a folder's cover sheet, which files the page when it is scanned. | `paperwork_labels`, `paperwork_scans` |

### Production stages

| Term | Meaning | In the app |
| --- | --- | --- |
| Pre-production | Everything before recording: brief, research, script, booking guests, gathering assets. | A video stage |
| Production | Recording the A-roll, B-roll and VO. | A video stage |
| Post-production | Editing, graphics, sound mix, captions. | A video stage |
| Rough cut | The first assembled edit, in order, unpolished. | A milestone |
| Fine cut | The edit after review notes, close to final. | A milestone |
| Picture lock | The point where the edit's timing is frozen; only sound, colour and graphics change after it. | A milestone |
| QC | Quality control: a final check of picture, sound, captions and metadata before release. | The Review stage |
| Approval | The sign-off that a video may publish. | The Ready stage |

### Publishing

| Term | Meaning | In the app |
| --- | --- | --- |
| Publication | One release of a video to one channel, with its own title, description and date. A new video gets one per channel on its calendar; channels it will not go to are marked skipped. | `publications` |
| Metadata | The text that ships with a video: title, description, tags, category. | Columns on `publications` |
| Visibility | Who can see it: public, unlisted (link only) or private. | `publications.visibility` |
| Scheduled | Set to go live at a future time. | The publication's Scheduled state |
| Premiere | A YouTube release that plays at a set time with live chat. | `publications.is_premiere` |
| Go-live / publish date | The moment a publication becomes visible. Planned as a time after the video's release, so it moves with it; published\_at records when it really went live. | `publication_times.go_live_at`, `published_at` |

### Access and sharing

| Term | Meaning | In the app |
| --- | --- | --- |
| Instance | One installation of the app for one company, with its own database. A second company gets its own instance, so a breach or bug cannot cross between them. | settings (name, home time zone) |
| User | One person's time with the company, from a start date to an optional end date; someone who returns gets a new user. Each user has a time zone, used to show every time on screen. | `users`, `time_zones` |
| Admin | A user who creates calendars, channels, groups and roles and hands out access. Admins can do everything on every screen; nobody is an admin and an auditor at the same time. | `system_roles` |
| Auditor | A user who checks the work: views every screen and the history of the calendars listed for them, and changes nothing. Never an admin at the same time. | `system_roles, auditor_calendars` |
| Group | A named set of people, such as Editors or Freelance designers. | `groups`, `group_members` |
| Screen | One area of the app, such as Videos, Assets, Publishing, History or Equipment. Access is set per screen. Most screens show one calendar's work; company-wide screens (Equipment, Kits, Crews, Rooms and studios, Vendors, Talent, Workflows) belong to no calendar. | `screens` |
| Permissions | View, insert, modify and delete, set for each screen in a role. The row itself is view, so a role can never change what it can't see. Delete means archive: nothing is ever deleted. | `role_permissions` |
| Role | A reusable list of the screens it can use, each with what it may do there. Example: Thumbnail designer = Assets (view, insert, modify), Videos and Rundown (view). A group can hold several roles, and a person can be in several groups. | `roles`, `role_permissions` |
| Grant | Gives one group one role across the whole company, on a whole calendar, or on one channel inside it, covering everything underneath. A group can hold several grants at once. | `company_grants`, `calendar_grants`, `channel_grants` |
| Effective access | What a person can actually do on each screen, and where: everything their groups' roles allow, added together, or everything if they are an admin. | `effective_access` view |

## Workflow states

Each video has one **stage** that moves forward as work gets done; segments, assets and publications each have their own smaller status. Which moves are allowed is data, not code (see Steps between states below). The app shows a warning, not a block, when a video moves to Ready with assets still missing (guess).

&#91;embedded content: video stages · 7 stages, 1 loop back\]

Review can send a video back to post-production any number of times; only Ready videos get publications scheduled.

### One shared set of states

Videos, segments, assets and publications all follow the same plan, make, check, release pattern, so they share one `workflow_states` lookup table. A second small table, `workflow_state_usage`, says which states each workflow version uses, in what order, what to call them there and by when. Each row stores the state's `pkid`; a composite key makes sure, for example, that a segment can only hold a state listed for segments. Every state has an `is_active` flag: switching one off hides it from new choices without breaking rows that already use it.

| Shared state | Video | Segment | Asset | Publication |
| --- | --- | --- | --- | --- |
| Pitch | Pitch (start) |  |  |  |
| Planned |  | Planned (start) | Needed (start) | Draft (start) |
| Pre-production | Pre-production | Scripted |  |  |
| Production | Production | Recorded |  |  |
| Post-production | Post-production | Edited |  |  |
| In progress |  |  | In progress |  |
| In review | Review |  |  |  |
| Ready | Ready |  | Ready |  |
| Approved |  | Final | Approved |  |
| Scheduled |  |  |  | Scheduled |
| Published | Published |  |  | Live |
| Not needed | Dropped | Cut | Not needed | Skipped |
| Removed |  |  |  | Removed |

Kinds and options that are not states use the same tiny-table pattern: `platforms`, `video_formats`, `segment_kinds`, `asset_kinds`, `visibilities` (public, unlisted, private) and `workflow_subtypes`, each with a code, a label, an order and `is_active`. The kinds of thing that follow a workflow are a lookup too (`workflow_kinds`, owned by the workflow crate), so the schema has no Postgres enums. Screens are a lookup table like the rest.

### Steps between states

The workflow is data, and there can be several. A **workflow** is a named, versioned set of stages and allowed steps for one type of item, such as "Standard" or "Short" for videos. You pick one from a list when you create an item; the type's default is offered first, and a video template names the workflow its videos use. Each version lists its stages (`workflow_state_usage`, with each stage's deadline) and its allowed steps (`workflow_transitions`, with the button text people see, such as "Green-light", "Send back to edit" or "Skip").

- **Draft, then published.** Someone with the Workflows screen builds or edits a version as a draft. Publishing it freezes it for good, so a video always follows exactly the rules it was planned under. To change a workflow, copy it into the next version, edit the draft and publish that.
- **Items stay on their version.** Videos already under way keep the version they started on. Someone with the Workflows screen can move them to a newer version, one at a time or in bulk, as long as their current stage exists there; the stage never jumps during a move.
- **Old versions stay.** An old version can be archived so nobody picks it for new work, but it is never deleted, and the audit log shows which version every item followed.
- **The database holds the line.** The screen shows only the steps allowed from where an item is now, and triggers refuse anything else: a new item must start in the first stage of a published workflow, each change must be a step listed in its version, and a published version cannot be edited.

A pitch that is turned down moves to **Dropped**, so it stays on record and out of the way.

### The workflow crate

Workflows live in their own crate, `crates/workflow`, in a Cargo workspace with the app. The crate knows nothing about videos or gear: it knows kinds, states, versions and steps, so the same code and the same rules run every workflow.

- **The crate owns** `workflow_kinds`, `workflow_states`, `workflows`, `workflow_state_usage` and `workflow_transitions`, the subtype tables (workflow\_subtypes, workflow\_subtype\_usage), the step trigger, the frozen-version trigger and `workflow_attach`. Their SQL still sits in the app's `migrations/` folder (one numbered file, such as `0002_workflow.sql`), so there is one migration history, and the crate's tests run against that same folder.
- **The app owns** its kinds (one row each in `workflow_kinds`: video, segment, asset, publication, equipment, shoot\_need), the workflows it starts with, and its own tables.
- **Each kind keeps its own table, on a shared base.** Videos, segments, assets, publications and gear stay separate tables with their own columns. Every one of them starts with the same base columns and keys: `pkid`, `workflow_id`, `workflow_kind` (fixed to its kind), `state_id` and `archived_at`, plus the two composite keys that tie the workflow to its kind and the state to its workflow. `workflow_attach('videos', 'video')` checks that base, refuses a table that lacks any of it, and adds the step trigger. The app's migration attaches each tracked table with one line, so none can drift from the base or skip the checks.
- **One table per overall type, filtered by subtype.** Workflows stay grouped by overall type: every shoot-need workflow (Standard, Food, Rental, Permit, and any added later, such as Catered) lives in the one shared `workflows` table under the kind `shoot_need`, and every need lives in the one `shoot_needs` table. The crate's `workflow_subtypes` lists a kind's subtypes (the need types), and `workflow_subtype_usage` tags each workflow version with the subtypes it serves. A tracked table whose kind has subtypes adds a `workflow_subtype` column and one composite key to `workflow_subtype_usage`, which `workflow_attach` insists on, so a food need on a workflow not tagged for food is refused. `offered(kind, Some("food"))` lists only the workflows for food. Videos, gear and the other kinds have no subtypes and are unchanged; no subtype ever gets a table of its own. Tags freeze with the version, like its states.

```sql
-- Example: a new kind of tracked thing. It keeps its own table and its own columns on top of the base.
INSERT INTO workflow_kinds (code, label, sort_order) VALUES ('thumbnail', 'Thumbnail', 60);
CREATE TABLE thumbnails (
    pkid          UUID PRIMARY KEY DEFAULT gen_random_uuid(),       -- base
    workflow_id   UUID NOT NULL REFERENCES workflows(pkid),         -- base
    workflow_kind TEXT NOT NULL DEFAULT 'thumbnail' CHECK (workflow_kind = 'thumbnail'),  -- base
    state_id      UUID NOT NULL REFERENCES workflow_states(pkid),   -- base
    archived_at   TIMESTAMPTZ,                                      -- base
    video_id      UUID NOT NULL REFERENCES videos(pkid),            -- its own
    image_url     TEXT,                                             -- its own
    FOREIGN KEY (workflow_id, workflow_kind) REFERENCES workflows (pkid, kind),                 -- base
    FOREIGN KEY (workflow_id, state_id) REFERENCES workflow_state_usage (workflow_id, state_id)  -- base
);
SELECT workflow_attach('thumbnails', 'thumbnail');
```

- **One API for every kind.** The app calls the same functions whatever it is moving. Every function takes the app's open transaction, so access checks and the audit settings stay in the app.

```rust
// crates/workflow/src/lib.rs (sketch)
pub struct Kind(pub &'static str);                 // Kind("video"), Kind("equipment")
pub struct At { pub workflow_id: Uuid, pub state_id: Uuid }   // where an item is now
pub struct Step { pub to_state_id: Uuid, pub code: String, pub label: String }  // one button

pub async fn offered(db: &mut PgConnection, kind: &Kind, subtype: Option<&str>)
    -> Result<Vec<WorkflowVersion>, Error>;                    // default first; only those tagged for the subtype
pub async fn subtypes(db: &mut PgConnection, kind: &Kind) -> Result<Vec<Subtype>, Error>;      // e.g. the need types
pub async fn check_subtype(db: &mut PgConnection, workflow_id: Uuid, subtype: &str) -> Result<(), Error>;
pub async fn tag(db: &mut PgConnection, workflow_id: Uuid, subtype: &str) -> Result<(), Error>; // drafts only
pub async fn start(db: &mut PgConnection, kind: &Kind, workflow_id: Option<Uuid>) -> Result<At, Error>;
pub async fn steps_from(db: &mut PgConnection, at: &At) -> Result<Vec<Step>, Error>;
pub async fn check_step(db: &mut PgConnection, at: &At, to_state_id: Uuid) -> Result<(), Error>;
pub async fn stages(db: &mut PgConnection, workflow_id: Uuid) -> Result<Vec<Stage>, Error>;     // with deadlines
pub async fn new_version(db: &mut PgConnection, from: Uuid) -> Result<Uuid, Error>;             // copy to a draft, subtype tags too
pub async fn publish(db: &mut PgConnection, workflow_id: Uuid) -> Result<(), Error>;

// The app's side: each tracked row type names its kind once.
pub trait Tracked { const KIND: Kind; }
```

- **The app still writes its own rows.** The crate never names an app table, so every query stays a checked `sqlx::query!`. To move a video, the app asks `steps_from` for the buttons, calls `check_step` for a friendly error, then runs its own UPDATE on `videos` in the same transaction; the trigger has the last word. `workflow::Error` converts into `AppError`. The admin pages for building, copying and publishing versions sit behind the company-wide Workflows screen.
- **Dated tasks stay dated; shoot needs get stages.** Milestones and appointments are done (or not) at a moment, with times the database checks against each other, so they keep their timestamps rather than a workflow. Shoot needs are the sixth kind the crate tracks, because food, rentals and permits have real stages (ordered, booked, picked up, returned) (Q48). A stage's `due_before` counts back from whatever the item is due by: a video's finish, or a shoot need's time. A negative value falls after it, such as returning a rental a day after the shoot.

```toml
# Cargo.toml at the repo root
[workspace]
members = [".", "crates/workflow"]

[dependencies]
workflow = { path = "crates/workflow" }
```

## Proposed Postgres schema

Seventy-seven tables: forty-nine for content (eleven of them templates) with `calendars` at the top and `videos` at the centre, nine for access, sixteen small lookup and workflow tables, two for saved list views, and one append-only audit log. No table names a company: each company has its own installation and database, and its name and home time zone are settings. The calendar is drawn from one stored plan date, `videos.release_local`: go-live times count forward from it, the finish is worked out from it in `planned_videos`, and milestones, asset needs and stage deadlines count back from the finish, all worked out by the `calendar_entries` view.

**Design rule: the database must not be able to hold data that makes no sense.** Wherever possible the structure itself rules a bad state out: required links instead of optional ones, separate tables instead of a column that means "one of two things", composite foreign keys so related rows must share a calendar or company, and CHECK, UNIQUE and exclusion constraints for everything else. A trigger is used only when a rule truly cannot be written that way; today that is the audit log, the no-delete guard, the check that a state change follows its workflow, the freeze that stops a published workflow version from changing, the check that only Ready gear is packed, and the check that a video's releases are in hand before it is uploaded or published. App code and screens may get more complex to keep admins' lives easy, but they never replace a database rule. They only add friendly checks in front of it.

&#91;embedded content: tables and links · 7 tables\]

A publication joins a video to a channel, so one video can go out on YouTube and Facebook with its own title and date on each.

### Ownership, access and safety rules

- **Nothing with history is deleted.** Every table blocks `DELETE` twice: the app's database login lacks the right, and a trigger refuses it anyway. Only a database owner who deliberately switches the trigger off can remove a row. Because creating a row is itself logged, every row has audit history from its first moment, so "no deletes at all" is the same rule as "no deletes once audited", and simpler to build.
- **Archive instead.** People-facing tables have one `archived_at` column; who archived a row, like who created or changed it, is only in the audit log. Archiving is one click for anyone with delete on that screen, is logged, and can be undone. Archived rows vanish from normal pages; the audit view still shows them. Archiving never cascades: an archived video's segments and milestones stay as they were, simply unreachable from normal pages, and the assets it used stay in the calendar's asset library for other videos.
- **A user is one stretch of employment.** Users have `started_at` and an optional `ended_at`, both full timestamps. Someone who leaves and comes back gets a new user; the same login name may be reused because the two periods cannot overlap.
- **Roles are dated too.** Admin and auditor assignments, group memberships and grants each have `starts_at` and an optional `ends_at`. Dates can be edited, every edit is logged, and exclusion constraints refuse any change that would make two periods for the same thing overlap. No assignment or membership can start before the user's start date or end after their end date, and the database itself refuses it, so a coding mistake cannot open that hole. Each dated row carries a copy of the user's employment range; a composite foreign key with ON UPDATE CASCADE keeps the copy equal to the user's real dates, and a CHECK keeps the row's period inside it. Shortening a user's end date is refused while any of their roles still runs later, so the app ends those roles first in the same transaction. As a second guard, access is still intersected with the employment dates.
- **Native constraints, not triggers.** Every foreign key references its parent's `pkid`. Where two parents must agree, such as a publication's video and channel being on the same calendar, the child also carries the shared column and a composite foreign key enforces it against a `UNIQUE (pkid, calendar_id)` on the parent. Triggers are kept only for the six rules named in the design rule above, which constraints cannot express.
- The access tree is: calendar, then series, then videos (every video is in a series), then segments, assets and milestones. Channels also sit under the calendar, and a publication joins a video to one of them. Each channel sits in exactly one calendar (guess, Q18).
- A video publishes to every channel on its calendar by default: creating it adds a draft publication for each channel. Leaving a channel out is normal and is recorded by setting that publication to `skipped`, with an optional reason.
- A grant gives a group a role across the whole company (`company_grants`), on a whole calendar (`calendar_grants`) or on one channel (`channel_grants`). They are separate tables, so no grant can be unclear about what it covers, and who manages a channel can change without touching the calendar's grants. A channel-only grant covers that channel and its publications (guess, Q12).
- `effective_access` lists, for each screen a user can use, where they can use it, what they may do there, and the period it is valid (`valid`). The question asked is always: may this user do this, on this screen, here, right now?
- **What and where are separate.** A role says *what*: which screens, and on each one view, insert, modify or delete. A grant says *where* and *when*: it gives a group a role across the whole company, on one calendar, or on one channel, from a start date to an optional end date. So a Thumbnail designer granted on the Main brand calendar can add and change assets there, and sees nothing on other calendars. Company-wide screens (Equipment, Kits, Crews, Rooms and studios, Vendors, Talent, Workflows) belong to no calendar, so only a company-wide grant reaches them; the same role granted on a calendar simply doesn't open them. Managing users, calendars, channels, groups, roles and grants is not a screen: only admins do it.
- When a person holds several roles, through one group or several, their permissions add up; there is no explicit deny (guess, Q11).
- Admins can do everything on every screen, and they alone manage users, calendars, channels, groups, roles and grants. **Auditors** are a separate job, and nobody holds both at once: an auditor views every calendar screen and its history on the calendars listed for them (`auditor_calendars`), and changes nothing. A role with the History screen also lets someone see one calendar's history. Building and publishing workflows needs insert or modify on the Workflows screen, and looking after gear, kits, crews, rooms and vendors needs those screens, each through a company-wide role such as Gear manager (Q19, Q34, Q36).
- Postgres 15 or later is needed; the cloud test setup has 16. `btree_gist` provides the no-overlap constraints.
- States and kinds are lookup tables; the Rust code refers to them by their stable code (loaded once at startup), never by a pkid. There are no Postgres enums. Every primary key is a column named pkid holding a meaningless id generated by the database (a UUID from `gen_random_uuid()`, or an identity number for the audit log), never built from table data. Duplicate records are stopped by UNIQUE and no-overlap constraints instead. This matches the existing `users` table.

&#91;embedded content: how access is granted · user, group, role, channel\]

The role is the only place screen permissions live, so changing what designers may do is one edit, not one per channel or group.

### Draft SQL

This was a sketch for review, not a migration. The schema that was built from it is in `migrations/`, which has changed since (see [Since this design](#since-this-design)).

```sql
-- Conventions
--  * Every primary key is named pkid and generated by the database: pkid UUID DEFAULT gen_random_uuid().
--    (Lower case on purpose: Postgres folds unquoted PKID to pkid anyway, and this avoids quoting.)
--  * Every foreign key column is named <parent>_id and REFERENCES the parent's pkid.
--  * Where two parents must agree (same calendar, same video), the child also
--    carries that shared column and a composite foreign key enforces it, e.g.
--      FOREIGN KEY (channel_id, calendar_id) REFERENCES channels (pkid, calendar_id)
--    backed by UNIQUE (pkid, calendar_id) on the parent. Native constraints only.
--  * Rule one: the schema must not be able to store a state that makes no sense. Use the
--    structure first (required links, split tables instead of optional parents, composite
--    keys), then CHECK / UNIQUE / EXCLUDE. A trigger only when nothing else can express the
--    rule; today that is the audit log, the no-delete guard, the workflow-step check, the
--    freeze on published workflow versions and the ready-gear check when packing.
--  * One database per company. Nothing here names a company: everyone in this database
--    works for the same one, and a second company gets its own instance and database.
--    The company's name and home time zone are instance settings, not rows.
--  * Every date and time is TIMESTAMPTZ (stored as UTC) and shown in the viewer's own time
--    zone; there are no DATE columns. The one exception is a video's release: a clock time on
--    its primary channel (TIMESTAMP), turned into UTC with that channel's zone. Periods are
--    half-open [start, end): end is the first moment the thing no longer applies, and NULL
--    means open-ended.
--  * Each video stores one plan date: its release on its series' primary channel (release_local,
--    T-0). Follower channels go live a set time after it; the finish (when it must be done,
--    uploaded ahead of each channel's release) and every T-minus are worked out from it in
--    planned_videos, so moving release_local moves everything and nothing falls out of step.
--  * States and kinds live in small lookup tables; rows store the lookup's pkid.
--  * Who created, changed or archived a row is in the audit log, not repeated in the row.
--  * Long free text (notes, description, brief, menu) is Markdown, stored exactly as typed and
--    turned into safe HTML only when a page is drawn. Checklists ('- [ ] buy rice') work in it.
--  * Duplicates are stopped by UNIQUE and no-overlap constraints, never by the key itself.

CREATE EXTENSION IF NOT EXISTS btree_gist;   -- lets one constraint mix '=' with time-range overlap

-- ===== Workflow crate =====
-- Everything from here to the app's workflow seeds, plus the workflow-step and frozen-version
-- triggers, belongs to the workflow crate (crates/workflow). It knows nothing about videos or
-- gear: the app registers each kind of tracked thing as a row in workflow_kinds, and every
-- tracked table starts from the same base columns and keys (see workflow_attach below).
-- Lookup tables: each holds a stable code the app refers to, the label people see, an order,
-- and is_active. An inactive value stays valid on rows that already use it but is no longer
-- offered for new choices; the app enforces that, since a foreign key cannot look at is_active.

-- The kinds of thing that follow a workflow. Tracked rows and workflows point at the code, not
-- the pkid, so a table can fix its kind with a plain CHECK (workflow_kind = 'video').
CREATE TABLE workflow_kinds (
    pkid       UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code       TEXT NOT NULL UNIQUE,       -- 'video', 'segment', 'asset', 'publication', 'equipment'
    label      TEXT NOT NULL,
    sort_order INT  NOT NULL,
    is_active  BOOLEAN NOT NULL DEFAULT TRUE
);
INSERT INTO workflow_kinds (code, label, sort_order) VALUES
    ('video', 'Video', 10), ('segment', 'Segment', 20), ('asset', 'Asset', 30),
    ('publication', 'Publication', 40), ('equipment', 'Gear', 50), ('shoot_need', 'Shoot need', 60);

-- One shared set of workflow states, reused by videos, segments, assets and publications.
CREATE TABLE workflow_states (
    pkid       UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code       TEXT NOT NULL UNIQUE,       -- 'pitch', 'in_review', 'published', ...
    label      TEXT NOT NULL,
    sort_order INT  NOT NULL,
    is_active  BOOLEAN NOT NULL DEFAULT TRUE
);

-- Workflows are versioned and chosen from a list. Each row is one version of one named workflow
-- for one type ('Long-form' v3 for videos). A draft (published_at NULL) can be edited; once
-- published it is frozen, and a change means a new version. Items keep the version they use.
CREATE TABLE workflows (
    pkid         UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    kind         TEXT NOT NULL REFERENCES workflow_kinds(code),
    name         TEXT NOT NULL,             -- 'Standard', 'Short', 'Live stream'
    version      INT  NOT NULL CHECK (version > 0),
    description  TEXT,
    published_at TIMESTAMPTZ,               -- NULL = draft; set = frozen and offered in the list
    is_default   BOOLEAN NOT NULL DEFAULT FALSE,   -- offered first for its type
    created_at   TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    archived_at  TIMESTAMPTZ,               -- no longer offered; items already on it keep it
    UNIQUE (kind, name, version),
    UNIQUE (pkid, kind),                    -- lets a video insist on a video workflow
    CHECK (NOT is_default OR published_at IS NOT NULL)
);
CREATE UNIQUE INDEX ON workflows (kind) WHERE is_default AND archived_at IS NULL;

-- The states one workflow version uses, in what order, under what name, and by when.
CREATE TABLE workflow_state_usage (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    workflow_id UUID NOT NULL REFERENCES workflows(pkid),
    state_id    UUID NOT NULL REFERENCES workflow_states(pkid),
    label       TEXT,                     -- NULL = the state's own label; e.g. 'Skipped' for publications
    sort_order  INT  NOT NULL,
    is_initial  BOOLEAN NOT NULL DEFAULT FALSE,   -- where a new item starts
    due_before  INTERVAL,                 -- T-minus: leave this state this long before the item is
                                          -- due (a video's finish, a shoot need's time); negative =
                                          -- after it ('return the rental a day later'); NULL = no deadline
    UNIQUE (workflow_id, state_id),       -- target for the items' and steps' foreign keys
    UNIQUE (workflow_id, sort_order)
);
CREATE UNIQUE INDEX ON workflow_state_usage (workflow_id) WHERE is_initial;  -- one start each

-- Each row is one allowed step in one workflow version. Both ends must be states that version
-- uses (composite keys); a step back, such as Review to Post-production, is just another row.
-- The trigger near the end refuses any other change.
CREATE TABLE workflow_transitions (
    pkid          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    workflow_id   UUID NOT NULL REFERENCES workflows(pkid),
    from_state_id UUID NOT NULL,
    to_state_id   UUID NOT NULL,
    label         TEXT,                     -- button text, e.g. 'Send back to edit'
    sort_order    INT  NOT NULL,
    CHECK (from_state_id <> to_state_id),
    UNIQUE (workflow_id, from_state_id, to_state_id),
    FOREIGN KEY (workflow_id, from_state_id) REFERENCES workflow_state_usage (workflow_id, state_id),
    FOREIGN KEY (workflow_id, to_state_id)   REFERENCES workflow_state_usage (workflow_id, state_id)
);

-- ===== The app's workflows =====
-- Seeded by the app's migration, not the crate: the states, workflows and steps videos,
-- segments, assets, publications and gear start with.
INSERT INTO workflow_states (code, label, sort_order) VALUES
    ('pitch', 'Pitch', 10),               ('planned', 'Planned', 20),
    ('pre_production', 'Pre-production', 30), ('production', 'Production', 40),
    ('post_production', 'Post-production', 50), ('in_progress', 'In progress', 60),
    ('in_review', 'In review', 70),       ('ready', 'Ready', 80),
    ('approved', 'Approved', 90),         ('scheduled', 'Scheduled', 100),
    ('published', 'Published', 110),      ('not_needed', 'Not needed', 120),
    ('removed', 'Removed', 130),
    ('in_use', 'Out on a job', 140),      ('needs_cleaning', 'Needs cleaning', 150),
    ('needs_restock', 'Needs restocking', 160), ('damaged', 'Damaged', 170),
    ('in_repair', 'Out for repair', 180), ('missing', 'Missing', 190),
    ('arranged', 'Arranged', 200),        ('returned', 'Returned', 210);

-- Version 1 of a 'Standard' workflow for each type, and a 'Short' one for videos with tighter
-- deadlines. Created as drafts, filled in, then published.
INSERT INTO workflows (kind, name, version) VALUES
    ('video', 'Standard', 1), ('video', 'Short', 1), ('segment', 'Standard', 1),
    ('asset', 'Standard', 1), ('publication', 'Standard', 1), ('equipment', 'Standard', 1);

INSERT INTO workflow_state_usage (workflow_id, state_id, label, sort_order, is_initial)
SELECT w.pkid, s.pkid, u.label, u.sort_order, u.is_initial
  FROM (VALUES
    ('pitch',           'video',       NULL,        10, TRUE),
    ('pre_production',  'video',       NULL,        20, FALSE),
    ('production',      'video',       NULL,        30, FALSE),
    ('post_production', 'video',       NULL,        40, FALSE),
    ('in_review',       'video',       'Review',    50, FALSE),
    ('ready',           'video',       NULL,        60, FALSE),
    ('published',       'video',       NULL,        70, FALSE),
    ('not_needed',      'video',       'Dropped',   80, FALSE),
    ('planned',         'segment',     NULL,        10, TRUE),
    ('pre_production',  'segment',     'Scripted',  20, FALSE),
    ('production',      'segment',     'Recorded',  30, FALSE),
    ('post_production', 'segment',     'Edited',    40, FALSE),
    ('approved',        'segment',     'Final',     50, FALSE),
    ('not_needed',      'segment',     'Cut',       60, FALSE),
    ('planned',         'asset',       'Needed',    10, TRUE),
    ('in_progress',     'asset',       NULL,        20, FALSE),
    ('ready',           'asset',       NULL,        30, FALSE),
    ('approved',        'asset',       NULL,        40, FALSE),
    ('not_needed',      'asset',       NULL,        50, FALSE),
    ('planned',         'publication', 'Draft',     10, TRUE),
    ('scheduled',       'publication', NULL,        20, FALSE),
    ('published',       'publication', 'Live',      30, FALSE),
    ('not_needed',      'publication', 'Skipped',   40, FALSE),
    ('removed',         'publication', NULL,        50, FALSE),
    ('ready',           'equipment',   NULL,        10, TRUE),
    ('in_use',          'equipment',   NULL,        20, FALSE),
    ('needs_cleaning',  'equipment',   NULL,        30, FALSE),
    ('needs_restock',   'equipment',   NULL,        40, FALSE),
    ('damaged',         'equipment',   NULL,        50, FALSE),
    ('in_repair',       'equipment',   NULL,        60, FALSE),
    ('missing',         'equipment',   NULL,        70, FALSE)
  ) AS u(code, kind, label, sort_order, is_initial)
  JOIN workflow_states s ON s.code = u.code
  JOIN workflows w ON w.kind = u.kind AND w.name = 'Standard';

-- First guess at the allowed steps; admins change them by publishing a new version.
INSERT INTO workflow_transitions (workflow_id, from_state_id, to_state_id, label, sort_order)
SELECT w.pkid, f.pkid, d.pkid, t.label, t.sort_order
  FROM (VALUES
    ('video', 'pitch', 'pre_production', 'Green-light', 10),
    ('video', 'pitch', 'not_needed', 'Drop', 20),
    ('video', 'pre_production', 'production', NULL, 30),
    ('video', 'pre_production', 'not_needed', 'Drop', 40),
    ('video', 'production', 'post_production', NULL, 50),
    ('video', 'post_production', 'in_review', 'Send for review', 60),
    ('video', 'in_review', 'post_production', 'Send back to edit', 70),
    ('video', 'in_review', 'ready', 'Approve', 80),
    ('video', 'ready', 'published', NULL, 90),
    ('segment', 'planned', 'pre_production', NULL, 10),
    ('segment', 'pre_production', 'production', NULL, 20),
    ('segment', 'production', 'post_production', NULL, 30),
    ('segment', 'post_production', 'approved', NULL, 40),
    ('segment', 'approved', 'post_production', 'Re-edit', 50),
    ('segment', 'planned', 'not_needed', 'Cut', 60),
    ('segment', 'pre_production', 'not_needed', 'Cut', 70),
    ('segment', 'production', 'not_needed', 'Cut', 80),
    ('segment', 'post_production', 'not_needed', 'Cut', 90),
    ('asset', 'planned', 'in_progress', NULL, 10),
    ('asset', 'planned', 'ready', 'Already have it', 20),
    ('asset', 'in_progress', 'ready', NULL, 30),
    ('asset', 'ready', 'approved', 'Approve', 40),
    ('asset', 'ready', 'in_progress', 'Needs changes', 50),
    ('asset', 'planned', 'not_needed', NULL, 60),
    ('asset', 'in_progress', 'not_needed', NULL, 70),
    ('publication', 'planned', 'scheduled', 'Uploaded', 10),   -- uploaded and set to go live
    ('publication', 'scheduled', 'planned', 'Unschedule', 20),
    ('publication', 'scheduled', 'published', 'Went live', 30),
    ('publication', 'published', 'removed', 'Taken down', 40),
    ('publication', 'planned', 'not_needed', 'Skip', 50),
    ('publication', 'not_needed', 'planned', 'Un-skip', 60),
    ('equipment', 'ready', 'in_use', 'Check out', 10),
    ('equipment', 'in_use', 'ready', 'Back, all good', 20),
    ('equipment', 'in_use', 'needs_cleaning', 'Back, needs cleaning', 30),
    ('equipment', 'in_use', 'needs_restock', 'Back, needs restocking', 40),
    ('equipment', 'needs_cleaning', 'needs_restock', 'Cleaned', 50),
    ('equipment', 'needs_cleaning', 'ready', 'Cleaned, ready', 60),
    ('equipment', 'needs_restock', 'ready', 'Restocked', 70),
    ('equipment', 'ready', 'damaged', 'Report damage', 80),
    ('equipment', 'in_use', 'damaged', 'Report damage', 90),
    ('equipment', 'needs_cleaning', 'damaged', 'Report damage', 100),
    ('equipment', 'needs_restock', 'damaged', 'Report damage', 110),
    ('equipment', 'damaged', 'in_repair', 'Send for repair', 120),
    ('equipment', 'damaged', 'ready', 'Fine after all', 130),
    ('equipment', 'in_repair', 'ready', 'Back from repair', 140),
    ('equipment', 'in_use', 'missing', 'Not returned', 150),
    ('equipment', 'missing', 'ready', 'Found', 160),
    ('equipment', 'missing', 'damaged', 'Found damaged', 170)
  ) AS t(kind, from_code, to_code, label, sort_order)
  JOIN workflow_states f ON f.code = t.from_code
  JOIN workflow_states d ON d.code = t.to_code
  JOIN workflows w ON w.kind = t.kind AND w.name = 'Standard';

-- 'Short' starts as a copy of the standard video workflow.
INSERT INTO workflow_state_usage (workflow_id, state_id, label, sort_order, is_initial)
SELECT sh.pkid, u.state_id, u.label, u.sort_order, u.is_initial
  FROM workflow_state_usage u
  JOIN workflows st ON st.pkid = u.workflow_id AND st.kind = 'video' AND st.name = 'Standard'
  JOIN workflows sh ON sh.kind = 'video' AND sh.name = 'Short';
INSERT INTO workflow_transitions (workflow_id, from_state_id, to_state_id, label, sort_order)
SELECT sh.pkid, t.from_state_id, t.to_state_id, t.label, t.sort_order
  FROM workflow_transitions t
  JOIN workflows st ON st.pkid = t.workflow_id AND st.kind = 'video' AND st.name = 'Standard'
  JOIN workflows sh ON sh.kind = 'video' AND sh.name = 'Short';

-- First guess at each video stage's deadline, counted back from the finish (all guesses).
UPDATE workflow_state_usage u SET due_before = d.before::interval
  FROM (VALUES ('Standard', 'pitch', '28 days'), ('Standard', 'pre_production', '14 days'),
               ('Standard', 'production', '7 days'), ('Standard', 'post_production', '3 days'),
               ('Standard', 'in_review', '1 day'), ('Standard', 'ready', '0'),
               ('Short', 'pitch', '7 days'), ('Short', 'pre_production', '4 days'),
               ('Short', 'production', '3 days'), ('Short', 'post_production', '1 day'),
               ('Short', 'in_review', '12 hours'), ('Short', 'ready', '0')
       ) AS d(workflow, code, before)
  JOIN workflow_states s ON s.code = d.code
  JOIN workflows w ON w.kind = 'video' AND w.name = d.workflow
 WHERE u.state_id = s.pkid AND u.workflow_id = w.pkid;

UPDATE workflows SET published_at = NOW(), is_default = (name = 'Standard');

-- ===== App lookup tables =====
CREATE TABLE platforms (
    pkid UUID PRIMARY KEY DEFAULT gen_random_uuid(), code TEXT NOT NULL UNIQUE,
    label TEXT NOT NULL, sort_order INT NOT NULL, is_active BOOLEAN NOT NULL DEFAULT TRUE);
CREATE TABLE video_formats (
    pkid UUID PRIMARY KEY DEFAULT gen_random_uuid(), code TEXT NOT NULL UNIQUE,
    label TEXT NOT NULL, sort_order INT NOT NULL, is_active BOOLEAN NOT NULL DEFAULT TRUE);
CREATE TABLE segment_kinds (
    pkid UUID PRIMARY KEY DEFAULT gen_random_uuid(), code TEXT NOT NULL UNIQUE,
    label TEXT NOT NULL, sort_order INT NOT NULL, is_active BOOLEAN NOT NULL DEFAULT TRUE);
CREATE TABLE asset_kinds (
    pkid UUID PRIMARY KEY DEFAULT gen_random_uuid(), code TEXT NOT NULL UNIQUE,
    label TEXT NOT NULL, sort_order INT NOT NULL, is_active BOOLEAN NOT NULL DEFAULT TRUE);
CREATE TABLE visibilities (
    pkid UUID PRIMARY KEY DEFAULT gen_random_uuid(), code TEXT NOT NULL UNIQUE,
    label TEXT NOT NULL, sort_order INT NOT NULL, is_active BOOLEAN NOT NULL DEFAULT TRUE);

INSERT INTO platforms (code, label, sort_order) VALUES
    ('youtube', 'YouTube', 10), ('facebook', 'Facebook', 20), ('other', 'Other', 90);
INSERT INTO video_formats (code, label, sort_order) VALUES
    ('long_form', 'Long-form', 10), ('short', 'Short / Reel', 20), ('live', 'Live stream', 30);
INSERT INTO segment_kinds (code, label, sort_order) VALUES
    ('cold_open', 'Cold open', 10), ('intro', 'Intro', 20), ('main', 'Main', 30),
    ('sponsor', 'Sponsor read', 40), ('cta', 'Call to action', 50), ('outro', 'Outro', 60),
    ('end_screen', 'End screen', 70), ('other', 'Other', 90);
INSERT INTO asset_kinds (code, label, sort_order) VALUES
    ('a_roll', 'A-roll', 10), ('b_roll', 'B-roll', 20), ('stock', 'Stock footage', 30),
    ('graphic', 'Graphic', 40), ('photo', 'Photo', 45), ('lower_third', 'Lower third', 50), ('music', 'Music', 60),
    ('sfx', 'Sound effects', 70), ('voiceover', 'Voice-over', 80), ('thumbnail', 'Thumbnail', 90),
    ('captions', 'Captions', 100), ('other', 'Other', 190);
INSERT INTO visibilities (code, label, sort_order) VALUES
    ('public', 'Public', 10), ('unlisted', 'Unlisted', 20), ('private', 'Private', 30);

-- Time zones people can pick, so a user can never hold a misspelt or unknown zone.
-- code is the IANA name Postgres and Rust both understand, e.g. 'America/Toronto'.
CREATE TABLE time_zones (
    pkid      UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code      TEXT NOT NULL UNIQUE,
    is_active BOOLEAN NOT NULL DEFAULT TRUE
);
INSERT INTO time_zones (code) SELECT name FROM pg_timezone_names;

-- ===== People =====
-- A user is one person's period with the company. Leaving sets ended_at (when access stops);
-- coming back later means a new user. A login name may be reused, but periods never overlap.
-- Only admins create users; there is no sign-up. See 'Accounts and sign-in' for each column.
ALTER TABLE users RENAME COLUMN id TO pkid;   -- existing table from 0001; app code updated to match
ALTER TABLE users
    ADD COLUMN login_name           TEXT,           -- assigned by an admin; filled, then set NOT NULL
    ADD COLUMN display_name         TEXT NOT NULL DEFAULT '',
    ADD COLUMN time_zone_id         UUID NOT NULL   -- times on screen are shown in this zone
        REFERENCES time_zones(pkid),                -- (0001 holds only test users; clear them first)
    ALTER COLUMN email              DROP NOT NULL,  -- notifications only; duplicates allowed
    ALTER COLUMN password_hash      DROP NOT NULL,  -- one per user: Argon2id PHC string, salt inside
    ADD COLUMN can_login            BOOLEAN NOT NULL DEFAULT TRUE,   -- FALSE = not a login account
    ADD COLUMN must_change_password BOOLEAN NOT NULL DEFAULT TRUE,
    ADD COLUMN password_changed_at  TIMESTAMPTZ,
    ADD COLUMN locked_at            TIMESTAMPTZ,    -- locked by an admin; stays until cleared
    ADD COLUMN locked_reason        TEXT,           -- who locked it is in the audit log
    ADD COLUMN failed_logins        INT NOT NULL DEFAULT 0,
    ADD COLUMN locked_until         TIMESTAMPTZ,    -- automatic lockout; clears itself
    ADD COLUMN last_login_at        TIMESTAMPTZ,
    ADD COLUMN totp_secret_enc      BYTEA,          -- two-factor secret, encrypted outside the DB
    ADD COLUMN totp_confirmed_at    TIMESTAMPTZ,    -- set once a first code checks out; then it is asked
    ADD COLUMN started_at           TIMESTAMPTZ NOT NULL DEFAULT now(),
    ADD COLUMN ended_at             TIMESTAMPTZ,    -- NULL = still with the company
    ADD COLUMN employment           TSTZRANGE       -- computed; copied into every dated row below
        GENERATED ALWAYS AS (tstzrange(started_at, ended_at, '[)')) STORED,
    ADD CONSTRAINT users_no_password_unless_login CHECK (can_login OR password_hash IS NULL),
    ADD CONSTRAINT users_totp_needs_secret CHECK (totp_confirmed_at IS NULL OR totp_secret_enc IS NOT NULL),
    -- Only a salted Argon2id hash fits: $argon2id$v=19$m=..,t=..,p=..$<salt>$<hash>, with the
    -- salt (16 random bytes, new each time the password is set) and the hash in base64. Argon2id
    -- is a deliberately slow, memory-hard one-way password hash; the cost must be at least the
    -- OWASP minimum (19 MiB of memory, 2 passes), which is what password-auth uses by default.
    -- A plain password, a fast hash (MD5, SHA), an unsalted or a cheap hash is refused.
    ADD CONSTRAINT users_password_is_salted_argon2id CHECK (password_hash IS NULL OR (password_hash
        ~ '^\$argon2id\$v=19\$m=[0-9]{1,8},t=[0-9]{1,3},p=[0-9]{1,3}\$[A-Za-z0-9+/]{22,}\$[A-Za-z0-9+/]{43,}$'
        AND substring(password_hash FROM ',t=([0-9]+),')::int >= 2
        AND substring(password_hash FROM '\$m=([0-9]+),')::int >= 19456)),
    ADD CONSTRAINT users_dates_ok CHECK (ended_at IS NULL OR ended_at > started_at),
    ADD CONSTRAINT users_pkid_employment UNIQUE (pkid, employment),  -- target for 'inside employment' keys
    DROP CONSTRAINT users_email_key,
    ADD CONSTRAINT users_login_no_overlap EXCLUDE USING gist
        (lower(login_name) WITH =, tstzrange(started_at, ended_at, '[)') WITH &&);
DROP INDEX idx_users_email;                           -- email is no longer how people sign in

-- Inside employment, enforced by the database (no trigger):
--  * each dated row carries a copy of the person's employment range;
--  * a composite key forces that copy to equal users.employment, and ON UPDATE CASCADE
--    pushes any change to the person's dates down into the copy;
--  * a CHECK requires the row's own period to sit inside the copy.
-- So a role can never start before or run past employment. Shortening a person's end
-- date while a role still runs later is refused as a whole; the app ends those roles
-- first, in the same transaction. The access view also intersects every period with
-- employment, as a second guard.
-- Admin and auditor are separate jobs: one person holds at most one of them at a time. An
-- auditor sees only the calendars listed for them (auditor_calendars).
CREATE TABLE system_roles (                   -- dated: admin (everything) or auditor (views, never changes)
    pkid       UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id    UUID NOT NULL REFERENCES users(pkid),
    role       TEXT NOT NULL CHECK (role IN ('admin', 'auditor')),
    starts_at  TIMESTAMPTZ NOT NULL,
    ends_at    TIMESTAMPTZ,                 -- NULL = open-ended
    employment TSTZRANGE NOT NULL,          -- copy of the person's employment
    CHECK (ends_at IS NULL OR ends_at > starts_at),
    FOREIGN KEY (user_id, employment) REFERENCES users (pkid, employment) ON UPDATE CASCADE,
    CHECK (employment @> tstzrange(starts_at, ends_at, '[)')),  -- inside employment
    UNIQUE (pkid, role),                    -- lets auditor_calendars insist on an auditor
    EXCLUDE USING gist (user_id WITH =,      -- never admin and auditor at once, nor twice
                        tstzrange(starts_at, ends_at, '[)') WITH &&)
);

CREATE TABLE groups (
    pkid         UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name         TEXT NOT NULL,
    archived_at  TIMESTAMPTZ
);
CREATE UNIQUE INDEX ON groups (lower(name)) WHERE archived_at IS NULL;

CREATE TABLE group_members (                  -- dated: who was in which group, when
    pkid         UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    group_id     UUID NOT NULL REFERENCES groups(pkid),
    user_id      UUID NOT NULL REFERENCES users(pkid),
    starts_at    TIMESTAMPTZ NOT NULL,
    ends_at      TIMESTAMPTZ,
    employment   TSTZRANGE NOT NULL,        -- copy of the person's employment
    CHECK (ends_at IS NULL OR ends_at > starts_at),
    FOREIGN KEY (user_id, employment) REFERENCES users (pkid, employment) ON UPDATE CASCADE,
    CHECK (employment @> tstzrange(starts_at, ends_at, '[)')),  -- inside employment
    EXCLUDE USING gist (group_id WITH =, user_id WITH =,
                        tstzrange(starts_at, ends_at, '[)') WITH &&)
);

-- Access is per screen. A screen is one area of the app, such as Videos or Equipment. Most
-- screens show one calendar's work; company-wide ones (gear, crews, rooms, workflows) belong to
-- no calendar, so only a company-wide role reaches them. Managing users, calendars, channels,
-- roles and grants is not a screen here: it stays with admins.
CREATE TABLE screens (
    pkid            UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code            TEXT NOT NULL UNIQUE,   -- the app checks access by this code
    label           TEXT NOT NULL,
    sort_order      INT  NOT NULL,
    is_active       BOOLEAN NOT NULL DEFAULT TRUE,
    is_company_wide BOOLEAN NOT NULL DEFAULT FALSE
);
INSERT INTO screens (code, label, sort_order, is_company_wide) VALUES
    ('series', 'Series', 10, FALSE),            ('videos', 'Videos', 20, FALSE),
    ('segments', 'Rundown', 30, FALSE),         ('assets', 'Assets', 40, FALSE),
    ('publications', 'Publishing', 50, FALSE),  ('milestones', 'Milestones', 60, FALSE),
    ('appointments', 'Appointments', 70, FALSE), ('shoot_needs', 'Shoot needs', 75, FALSE),
    ('packages', 'Packing', 80, FALSE),
    ('templates', 'Templates', 90, FALSE),      ('audit_log', 'History', 100, FALSE),
    ('equipment', 'Equipment', 110, TRUE),      ('kits', 'Kits', 120, TRUE),
    ('crews', 'Crews', 130, TRUE),              ('resources', 'Rooms and studios', 140, TRUE),
    ('releases', 'Releases', 95, FALSE),
    ('vendors', 'Vendors', 145, TRUE),         ('talent', 'Talent', 147, TRUE),
    ('workflows', 'Workflows', 150, TRUE);

CREATE TABLE roles (
    pkid         UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name         TEXT NOT NULL,             -- 'Editor', 'Viewer', 'Thumbnail designer', 'Gear manager'
    archived_at  TIMESTAMPTZ
);
CREATE UNIQUE INDEX ON roles (lower(name)) WHERE archived_at IS NULL;

-- One row per screen the role can use. Having the row is the view permission, so a role can
-- never insert, modify or delete on a screen it cannot see. 'Delete' archives and restores:
-- nothing is ever deleted. Taking a screen away from a role archives its row.
CREATE TABLE role_permissions (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    role_id     UUID NOT NULL REFERENCES roles(pkid),
    screen_id   UUID NOT NULL REFERENCES screens(pkid),
    can_insert  BOOLEAN NOT NULL DEFAULT FALSE,
    can_modify  BOOLEAN NOT NULL DEFAULT FALSE,
    can_delete  BOOLEAN NOT NULL DEFAULT FALSE,
    archived_at TIMESTAMPTZ
);
CREATE UNIQUE INDEX ON role_permissions (role_id, screen_id) WHERE archived_at IS NULL;

-- A group can hold several roles at once, each where it applies: across the whole company,
-- on one calendar, or on one channel, and a person can be in several groups. What they can do
-- is everything their current roles allow added together; nothing takes access away. The same
-- role twice in the same place at overlapping times is refused.
CREATE TABLE company_grants (                 -- dated: a group holds a role everywhere
    pkid         UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    group_id     UUID NOT NULL REFERENCES groups(pkid),
    role_id      UUID NOT NULL REFERENCES roles(pkid),
    starts_at    TIMESTAMPTZ NOT NULL,
    ends_at      TIMESTAMPTZ,
    CHECK (ends_at IS NULL OR ends_at > starts_at),
    EXCLUDE USING gist (group_id WITH =, role_id WITH =,
                        tstzrange(starts_at, ends_at, '[)') WITH &&)
);

-- ===== Content: calendar at the top =====
-- Rows with a workflow state all start from the workflow crate's base layout (pkid, workflow_id,
-- a fixed workflow_kind, state_id, archived_at) and add their own columns. One composite key
-- means a video can only follow a video workflow; another, only hold a state its workflow uses.
-- workflow_attach checks the base.
-- archived_at hides a row from normal pages. It never cascades: archiving a video leaves its
-- segments, milestones and publications as they are, just unreachable from normal pages.
CREATE TABLE calendars (
    pkid         UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name         TEXT NOT NULL,            -- e.g. 'Main brand', 'Client: Acme'
    description  TEXT,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    archived_at  TIMESTAMPTZ
);
CREATE UNIQUE INDEX ON calendars (lower(name)) WHERE archived_at IS NULL;

CREATE TABLE channels (
    pkid         UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id  UUID NOT NULL REFERENCES calendars(pkid),
    name         TEXT NOT NULL,
    platform_id  UUID NOT NULL REFERENCES platforms(pkid),
    url          TEXT,
    upload_lead  INTERVAL NOT NULL DEFAULT INTERVAL '0'      -- must be uploaded this long before
                 CHECK (upload_lead >= INTERVAL '0'),        -- it goes live here ('2 days')
    -- A channel is a primary (series release on it) or a follower of one primary on the same
    -- calendar: it gets every video of that primary's series, a fixed delay after the release.
    follows_channel_id UUID,                -- NULL = a primary channel
    follow_delay INTERVAL CHECK (follow_delay >= INTERVAL '0'),  -- '1 day'; '0' = same moment
    primary_channel_id UUID NOT NULL GENERATED ALWAYS AS (COALESCE(follows_channel_id, pkid)) STORED,
    is_primary   BOOLEAN NOT NULL GENERATED ALWAYS AS (follows_channel_id IS NULL) STORED,
    primary_only BOOLEAN NOT NULL DEFAULT TRUE CHECK (primary_only),  -- the FK below targets primaries
    created_at   TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    archived_at  TIMESTAMPTZ,
    CHECK ((follows_channel_id IS NULL) = (follow_delay IS NULL)),  -- a follower has a delay
    UNIQUE (pkid, calendar_id),
    UNIQUE (pkid, calendar_id, is_primary),   -- target: "a primary channel on this calendar"
    UNIQUE (pkid, primary_channel_id),        -- target: "a channel in this primary's group"
    -- Followers follow a primary only, so there are no chains, and a primary with followers
    -- cannot itself become a follower.
    FOREIGN KEY (follows_channel_id, calendar_id, primary_only)
        REFERENCES channels (pkid, calendar_id, is_primary)
);
CREATE UNIQUE INDEX ON channels (calendar_id, lower(name)) WHERE archived_at IS NULL;  -- no twin channels

-- Separate grant tables, so no row has an optional target: a grant is company-wide (above),
-- on a whole calendar, or on one channel, never 'maybe a channel'. Who manages a channel can
-- change without touching the calendar's grants.
CREATE TABLE calendar_grants (                -- dated: a group holds a role on a whole calendar
    pkid         UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id  UUID NOT NULL REFERENCES calendars(pkid),
    group_id     UUID NOT NULL REFERENCES groups(pkid),
    role_id      UUID NOT NULL REFERENCES roles(pkid),
    starts_at    TIMESTAMPTZ NOT NULL,
    ends_at      TIMESTAMPTZ,
    CHECK (ends_at IS NULL OR ends_at > starts_at),
    EXCLUDE USING gist (group_id WITH =, role_id WITH =, calendar_id WITH =,
                        tstzrange(starts_at, ends_at, '[)') WITH &&)
);

CREATE TABLE channel_grants (                 -- dated: a group holds a role on one channel
    pkid         UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id  UUID NOT NULL REFERENCES calendars(pkid),
    channel_id   UUID NOT NULL REFERENCES channels(pkid),
    group_id     UUID NOT NULL REFERENCES groups(pkid),
    role_id      UUID NOT NULL REFERENCES roles(pkid),
    starts_at    TIMESTAMPTZ NOT NULL,
    ends_at      TIMESTAMPTZ,
    CHECK (ends_at IS NULL OR ends_at > starts_at),
    FOREIGN KEY (channel_id, calendar_id)   REFERENCES channels  (pkid, calendar_id),   -- channel on that calendar
    EXCLUDE USING gist (group_id WITH =, role_id WITH =, channel_id WITH =,
                        tstzrange(starts_at, ends_at, '[)') WITH &&)
);

CREATE TABLE series (
    pkid         UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id  UUID NOT NULL REFERENCES calendars(pkid),
    title        TEXT NOT NULL,
    description  TEXT,
    primary_channel_id UUID NOT NULL,       -- releases go out here; its follower channels go
                                            -- out on their delays
    time_zone_id UUID NOT NULL REFERENCES time_zones(pkid),  -- the series' clock: releases,
                                            -- delays, leads, deadlines and cadences count on it
    starts_at    TIMESTAMPTZ NOT NULL,      -- cadences count from here ('every other week')
    ends_at      TIMESTAMPTZ,               -- and stop here; none: open-ended
    CHECK (ends_at IS NULL OR ends_at > starts_at),
    primary_only BOOLEAN NOT NULL DEFAULT TRUE CHECK (primary_only),
    created_at   TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    archived_at  TIMESTAMPTZ,
    UNIQUE (pkid, calendar_id),
    UNIQUE (pkid, calendar_id, primary_channel_id),  -- target for videos' copy
    FOREIGN KEY (primary_channel_id, calendar_id, primary_only)
        REFERENCES channels (pkid, calendar_id, is_primary)       -- a primary channel only
);
CREATE UNIQUE INDEX ON series (calendar_id, lower(title)) WHERE archived_at IS NULL;   -- no twin series

-- A release rule of a series, read from English on the screen, and the video template its
-- slots start from. Stored as an iCalendar RRULE's parts: a frequency, an interval (every 2
-- weeks), weekdays, places in the month (the first and third, -1 the last; each place goes with
-- each weekday) or days of the month (-1 the last day), and one clock time on the series'
-- clock. A month without a named day (the 31st, a fifth Wednesday) has no release that month.
-- Every 2 weeks or months counts from the series' start. A rule is never edited: changing one
-- archives it and adds a new one, so slots already laid out never move. When two rules land on
-- the same clock time it is one slot, from the narrower rule (monthly over weekly over daily).
CREATE TABLE cadences (
    pkid              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id       UUID NOT NULL REFERENCES calendars(pkid),
    series_id         UUID NOT NULL,
    video_template_id UUID NOT NULL,
    rule_text         TEXT NOT NULL,                 -- as typed
    frequency         TEXT NOT NULL REFERENCES cadence_frequencies(code), -- daily/weekly/monthly
    every             INT NOT NULL DEFAULT 1 CHECK (every BETWEEN 1 AND 366),
    weekdays          INT[] NOT NULL DEFAULT '{}',   -- ISO 1 (Monday) to 7, no repeats
    places            INT[] NOT NULL DEFAULT '{}',   -- 1 to 5 or -1, no repeats
    month_days        INT[] NOT NULL DEFAULT '{}',   -- 1 to 31 or -1, no repeats
    release_time      INTERVAL NOT NULL CHECK (release_time >= INTERVAL '0'
                                               AND release_time < INTERVAL '24 hours'),
    created_at        TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    archived_at       TIMESTAMPTZ,
    CHECK (<daily names no days; weekly names weekdays only; monthly names weekdays with
            places, or days of the month>),
    FOREIGN KEY (series_id, calendar_id) REFERENCES series (pkid, calendar_id),
    FOREIGN KEY (video_template_id, calendar_id) REFERENCES video_templates (pkid, calendar_id)
);

CREATE TABLE videos (
    pkid              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id       UUID NOT NULL REFERENCES calendars(pkid),  -- decides access; always the
                      -- series' calendar (key below), kept here so segments, assets and
                      -- publications can check 'same calendar' with one composite key
    series_id         UUID NOT NULL REFERENCES series(pkid),  -- every video is in a series;
                                        -- loose videos go in e.g. a 'One-offs' series
    episode_number    INT,
    working_title     TEXT NOT NULL,
    format_id         UUID NOT NULL REFERENCES video_formats(pkid),
    workflow_id       UUID NOT NULL REFERENCES workflows(pkid),  -- picked from the list
    workflow_kind     TEXT NOT NULL DEFAULT 'video' CHECK (workflow_kind = 'video'),
    state_id          UUID NOT NULL REFERENCES workflow_states(pkid),
    brief             TEXT,                -- the pitch; a pitch is a video in the 'Pitch' state
    script            TEXT,
    release_local     TIMESTAMP NOT NULL,  -- T-0: the clock time it goes live on the series'
                                         -- primary channel, in that channel's zone, so 10:00 stays 10:00
                                         -- across daylight saving. For a pitch, when it would.
    created_at        TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at        TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    archived_at       TIMESTAMPTZ,
    UNIQUE (pkid, calendar_id),
    primary_channel_id UUID NOT NULL,      -- copy of the series' primary channel
    FOREIGN KEY (series_id, calendar_id, primary_channel_id)     -- series on same calendar
        REFERENCES series (pkid, calendar_id, primary_channel_id) ON UPDATE CASCADE,
    UNIQUE (pkid, calendar_id, primary_channel_id),  -- target for publications' copy
    FOREIGN KEY (workflow_id, workflow_kind) REFERENCES workflows (pkid, kind),
    FOREIGN KEY (workflow_id, state_id)      REFERENCES workflow_state_usage (workflow_id, state_id)
);
CREATE UNIQUE INDEX ON videos (series_id, episode_number)
    WHERE archived_at IS NULL AND episode_number IS NOT NULL;  -- no two episode 5s in a series

CREATE TABLE segments (
    pkid            UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id     UUID NOT NULL REFERENCES calendars(pkid),  -- always the video's (key below)
    video_id        UUID NOT NULL REFERENCES videos(pkid),
    position        INT  NOT NULL,         -- order in the rundown
    kind_id         UUID NOT NULL REFERENCES segment_kinds(pkid),
    title           TEXT NOT NULL,
    script          TEXT,
    planned_seconds INT CHECK (planned_seconds >= 0),
    project_url     TEXT,                  -- link to its editor project, e.g. a .kdenlive file
    workflow_id     UUID NOT NULL REFERENCES workflows(pkid),  -- picked from the list
    workflow_kind   TEXT NOT NULL DEFAULT 'segment' CHECK (workflow_kind = 'segment'),
    state_id        UUID NOT NULL REFERENCES workflow_states(pkid),
    archived_at     TIMESTAMPTZ,
    UNIQUE (pkid, calendar_id),
    FOREIGN KEY (video_id, calendar_id) REFERENCES videos (pkid, calendar_id),
    FOREIGN KEY (workflow_id, workflow_kind) REFERENCES workflows (pkid, kind),
    FOREIGN KEY (workflow_id, state_id)      REFERENCES workflow_state_usage (workflow_id, state_id),
    -- positions are unique among live segments only; deferred so a reorder can swap rows
    EXCLUDE (video_id WITH =, position WITH =) WHERE (archived_at IS NULL)
        DEFERRABLE INITIALLY DEFERRED
);

-- Built in stage 5 (migrations/0008_assets_publishing.sql is the source of truth for assets,
-- their uses, publications and clearances). One change from this draft: a publication's
-- primary_channel_id is NULL once it is archived, so a video can move to another primary's
-- series (its Draft and Skipped rows are archived, Drafts added in the new group) until it is
-- uploaded or live somewhere.
-- Assets belong to the calendar, not to one video, so the same intro music or logo can be
-- used by many videos. Their state and rights describe the asset itself.
CREATE TABLE assets (
    pkid               UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id        UUID NOT NULL REFERENCES calendars(pkid),
    kind_id            UUID NOT NULL REFERENCES asset_kinds(pkid),
    name               TEXT NOT NULL,
    workflow_id        UUID NOT NULL REFERENCES workflows(pkid),  -- picked from the list
    workflow_kind      TEXT NOT NULL DEFAULT 'asset' CHECK (workflow_kind = 'asset'),
    state_id           UUID NOT NULL REFERENCES workflow_states(pkid),
    location           TEXT,               -- URL or file path; the app stores no files (Q6)
                                           -- no due date here: each use says when it is needed
    notes              TEXT,
    license_source     TEXT,               -- rights, guess (Q5)
    license_terms      TEXT,
    license_expires_at TIMESTAMPTZ,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    archived_at        TIMESTAMPTZ,
    UNIQUE (pkid, calendar_id),
    FOREIGN KEY (workflow_id, workflow_kind) REFERENCES workflows (pkid, kind),
    FOREIGN KEY (workflow_id, state_id)      REFERENCES workflow_state_usage (workflow_id, state_id)
);

-- Where an asset is used. Videos and segments pull assets in; neither is the asset's parent.
-- Two link tables, so no link has an optional segment: an asset is used either by the whole
-- video (thumbnail, captions) or by one segment (a B-roll clip, a music bed).
CREATE TABLE video_assets (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id UUID NOT NULL REFERENCES calendars(pkid),
    video_id    UUID NOT NULL REFERENCES videos(pkid),
    asset_id    UUID NOT NULL REFERENCES assets(pkid),
    notes       TEXT,                     -- e.g. 'YouTube thumbnail only'
    needed_before INTERVAL NOT NULL DEFAULT INTERVAL '0' CHECK (needed_before >= INTERVAL '0'),
                                          -- T-minus: needed this long before the video's finish
    archived_at TIMESTAMPTZ,              -- un-linking an asset from a video
    FOREIGN KEY (video_id, calendar_id) REFERENCES videos (pkid, calendar_id),     -- video and asset
    FOREIGN KEY (asset_id, calendar_id) REFERENCES assets (pkid, calendar_id)      -- share a calendar
);
CREATE UNIQUE INDEX ON video_assets (video_id, asset_id) WHERE archived_at IS NULL;      -- no double links

CREATE TABLE segment_assets (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id UUID NOT NULL REFERENCES calendars(pkid),
    segment_id  UUID NOT NULL REFERENCES segments(pkid),
    asset_id    UUID NOT NULL REFERENCES assets(pkid),
    notes       TEXT,                     -- e.g. 'only the first 10 seconds'
    needed_before INTERVAL NOT NULL DEFAULT INTERVAL '0' CHECK (needed_before >= INTERVAL '0'),
    archived_at TIMESTAMPTZ,
    FOREIGN KEY (segment_id, calendar_id) REFERENCES segments (pkid, calendar_id), -- segment and asset
    FOREIGN KEY (asset_id, calendar_id)   REFERENCES assets (pkid, calendar_id)    -- share a calendar
);
CREATE UNIQUE INDEX ON segment_assets (segment_id, asset_id) WHERE archived_at IS NULL;  -- no double links

-- One row per (video, channel). When a video is created, the app adds a 'Draft' row for
-- every channel on its calendar; leaving a channel out means moving that row to 'Skipped'.
CREATE TABLE publications (
    pkid          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id   UUID NOT NULL REFERENCES calendars(pkid),
    video_id      UUID NOT NULL REFERENCES videos(pkid),
    channel_id    UUID NOT NULL REFERENCES channels(pkid),
    workflow_id   UUID NOT NULL REFERENCES workflows(pkid),  -- picked from the list
    workflow_kind TEXT NOT NULL DEFAULT 'publication' CHECK (workflow_kind = 'publication'),
    state_id      UUID NOT NULL REFERENCES workflow_states(pkid),
    skip_reason   TEXT,                    -- optional note when skipped
    visibility_id UUID NOT NULL REFERENCES visibilities(pkid),
    is_premiere   BOOLEAN NOT NULL DEFAULT FALSE,
    title         TEXT,                    -- NULL = use the video's title
    description   TEXT,
    tags          TEXT[] NOT NULL DEFAULT '{}',
    published_at  TIMESTAMPTZ,             -- what actually happened; fixed once set
    platform_url  TEXT,
    primary_channel_id UUID NOT NULL,       -- copy of the video's primary channel
    archived_at   TIMESTAMPTZ,
    UNIQUE (video_id, channel_id),          -- one publication per video per channel
    FOREIGN KEY (video_id, calendar_id, primary_channel_id)        -- channel and video share a
        REFERENCES videos (pkid, calendar_id, primary_channel_id) ON UPDATE CASCADE,  -- calendar,
    FOREIGN KEY (channel_id, calendar_id) REFERENCES channels (pkid, calendar_id),
    FOREIGN KEY (channel_id, primary_channel_id)   -- and the channel is the primary or one of its
        REFERENCES channels (pkid, primary_channel_id),                          -- followers
    FOREIGN KEY (workflow_id, workflow_kind) REFERENCES workflows (pkid, kind),
    FOREIGN KEY (workflow_id, state_id)      REFERENCES workflow_state_usage (workflow_id, state_id)
);

CREATE TABLE milestones (
    pkid         UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    video_id     UUID NOT NULL REFERENCES videos(pkid),
    name         TEXT NOT NULL,            -- 'Shoot day', 'Picture lock', ...
    before_finish INTERVAL NOT NULL CHECK (before_finish >= INTERVAL '0'),  -- T-minus; due moment
                                           -- = the video's finish - before_finish (see planned_videos)
    done_at      TIMESTAMPTZ,              -- what actually happened; fixed once set
    archived_at  TIMESTAMPTZ
);
CREATE UNIQUE INDEX ON milestones (video_id, lower(name)) WHERE archived_at IS NULL;

-- Appointments are pinned to real times (a shoot booked with a guest, a studio slot) and do not
-- move when the release does. A separate table from milestones, so neither has a column that
-- only sometimes applies. Each still has a T-minus: it must be over by the finish - needed_before
-- (a shoot needed 10 days before finish, so editing has time). schedule_problems flags any that
-- end later than that, for example after the finish date moves earlier.
CREATE TABLE appointments (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    video_id    UUID NOT NULL REFERENCES videos(pkid),
    name        TEXT NOT NULL,             -- 'Shoot with guest', 'Studio B'
    starts_at   TIMESTAMPTZ NOT NULL,
    ends_at     TIMESTAMPTZ NOT NULL,
    location    TEXT,                      -- free text; a location can host several shoots at once
    needed_before INTERVAL NOT NULL DEFAULT INTERVAL '0' CHECK (needed_before >= INTERVAL '0'),
                                           -- T-minus: must end by the video's finish - needed_before
    done_at     TIMESTAMPTZ,
    archived_at TIMESTAMPTZ,
    period      TSTZRANGE GENERATED ALWAYS AS (tstzrange(starts_at, ends_at, '[)')) STORED,
    is_live     BOOLEAN   GENERATED ALWAYS AS (archived_at IS NULL) STORED,
    CHECK (ends_at > starts_at),
    UNIQUE (pkid, period, is_live)         -- copied onto each booking below
);

-- Rooms and studios that can only be in one time slot at a time. People are booked below as
-- users, and gear as serial-numbered equipment packed into packages. A location is not a
-- resource: it can host several shoots at once. Company-wide, because a studio can serve
-- several calendars.
CREATE TABLE resources (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name        TEXT NOT NULL,             -- 'Studio 2', 'Edit suite'
    notes       TEXT,
    archived_at TIMESTAMPTZ
);
CREATE UNIQUE INDEX ON resources (lower(name)) WHERE archived_at IS NULL;

-- Which resources an appointment books. Each booking carries a copy of its appointment's time
-- and live flag (kept equal by the composite key, ON UPDATE CASCADE), so one exclusion constraint
-- refuses any resource booked twice at overlapping times: moving or reviving an appointment into
-- a clash is refused too. Archiving the appointment or the booking frees the resource.
CREATE TABLE appointment_resources (
    pkid             UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    appointment_id   UUID NOT NULL REFERENCES appointments(pkid),
    resource_id      UUID NOT NULL REFERENCES resources(pkid),
    period           TSTZRANGE NOT NULL,
    appointment_live BOOLEAN NOT NULL,
    archived_at      TIMESTAMPTZ,
    FOREIGN KEY (appointment_id, period, appointment_live)
        REFERENCES appointments (pkid, period, is_live) ON UPDATE CASCADE,
    EXCLUDE USING gist (resource_id WITH =, period WITH &&)
        WHERE (appointment_live AND archived_at IS NULL)     -- one time slot at a time
);
CREATE UNIQUE INDEX ON appointment_resources (appointment_id, resource_id) WHERE archived_at IS NULL;

-- A crew is a named team of users ('Crew A'), company-wide. Membership is dated and sits inside
-- each person's employment, like group membership. A crew is a shortcut for booking: booking
-- 'Crew A' books each of its members at that moment, so a person in two crews still can't be
-- in two overlapping time slots.
CREATE TABLE crews (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name        TEXT NOT NULL,
    archived_at TIMESTAMPTZ
);
CREATE UNIQUE INDEX ON crews (lower(name)) WHERE archived_at IS NULL;

CREATE TABLE crew_members (                    -- dated: who was on which crew, when
    pkid         UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    crew_id      UUID NOT NULL REFERENCES crews(pkid),
    user_id      UUID NOT NULL REFERENCES users(pkid),
    starts_at    TIMESTAMPTZ NOT NULL,
    ends_at      TIMESTAMPTZ,
    is_lead      BOOLEAN NOT NULL DEFAULT FALSE,  -- a lead sees every booking of the crew's members
    employment   TSTZRANGE NOT NULL,        -- copy of the person's employment
    CHECK (ends_at IS NULL OR ends_at > starts_at),
    FOREIGN KEY (user_id, employment) REFERENCES users (pkid, employment) ON UPDATE CASCADE,
    CHECK (employment @> tstzrange(starts_at, ends_at, '[)')),  -- inside employment
    EXCLUDE USING gist (crew_id WITH =, user_id WITH =,
                        tstzrange(starts_at, ends_at, '[)') WITH &&)
);

-- Which people an appointment books. Like appointment_resources, each row copies the
-- appointment's time and live flag, so one exclusion constraint refuses a person in two
-- overlapping time slots, whichever crews they came through. It also copies the person's
-- employment, so nobody can be booked outside their employment, and moving the appointment or
-- shortening the employment past a booking is refused. People see their own bookings from here.
CREATE TABLE appointment_people (
    pkid             UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    appointment_id   UUID NOT NULL REFERENCES appointments(pkid),
    user_id          UUID NOT NULL REFERENCES users(pkid),
    period           TSTZRANGE NOT NULL,
    appointment_live BOOLEAN NOT NULL,
    employment       TSTZRANGE NOT NULL,    -- copy of the person's employment
    archived_at      TIMESTAMPTZ,
    FOREIGN KEY (appointment_id, period, appointment_live)
        REFERENCES appointments (pkid, period, is_live) ON UPDATE CASCADE,
    FOREIGN KEY (user_id, employment) REFERENCES users (pkid, employment) ON UPDATE CASCADE,
    CHECK (employment @> period),          -- booked only while employed
    EXCLUDE USING gist (user_id WITH =, period WITH &&)
        WHERE (appointment_live AND archived_at IS NULL)     -- one time slot at a time
);
CREATE UNIQUE INDEX ON appointment_people (appointment_id, user_id) WHERE archived_at IS NULL;

-- ===== Equipment =====
-- Gear is tracked piece by piece, because there may be several of the same thing and each one
-- wears out or breaks on its own. A model is the kind of thing ('Sony FX3', 'Rode NTG5'); an item
-- is one piece of it. Each item gets an asset tag number from the database, printed on a label
-- and stuck on the gear, so nobody has to hunt for the maker's serial. Company-wide, like crews.
-- Every model has a kind, and the kind's rank says what can hold what: a lower rank holds a
-- higher one (a crate holds a case, a case holds a camera, a camera holds its battery). Ranks
-- leave gaps so a new kind ('Pouch', 25) fits between. Consumables carry no asset tag.
CREATE TABLE equipment_kinds (
    pkid       UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code       TEXT NOT NULL UNIQUE,
    label      TEXT NOT NULL,
    sort_order INT  NOT NULL,
    is_active  BOOLEAN NOT NULL DEFAULT TRUE,
    nest_rank  SMALLINT NOT NULL,
    is_tagged  BOOLEAN  NOT NULL,           -- false = counted, never tracked piece by piece
    UNIQUE (pkid, nest_rank, is_tagged)     -- copied onto each model below
);
INSERT INTO equipment_kinds (code, label, sort_order, nest_rank, is_tagged) VALUES
    ('crate', 'Crate', 10, 10, TRUE),            ('case', 'Case or bag', 20, 20, TRUE),
    ('gear', 'Gear', 30, 30, TRUE),              ('accessory', 'Accessory', 40, 40, TRUE),
    ('consumable', 'Consumable', 50, 90, FALSE);  -- batteries, tape, gels

CREATE TABLE equipment_models (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name        TEXT NOT NULL,
    kind_id     UUID NOT NULL,
    nest_rank   SMALLINT NOT NULL,          -- copy of the kind's
    is_tagged   BOOLEAN  NOT NULL,          -- copy of the kind's
    notes       TEXT,
    archived_at TIMESTAMPTZ,
    FOREIGN KEY (kind_id, nest_rank, is_tagged)
        REFERENCES equipment_kinds (pkid, nest_rank, is_tagged) ON UPDATE CASCADE,
    UNIQUE (pkid, nest_rank, is_tagged),
    UNIQUE (pkid, is_tagged)
);
CREATE UNIQUE INDEX ON equipment_models (lower(name)) WHERE archived_at IS NULL;

-- Where gear is kept between jobs: a room, shelf, cage or bin ('Gear room, shelf B3').
CREATE TABLE storage_locations (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name        TEXT NOT NULL,
    notes       TEXT,                       -- 'top shelf, left of the door'
    archived_at TIMESTAMPTZ
);
CREATE UNIQUE INDEX ON storage_locations (lower(name)) WHERE archived_at IS NULL;

CREATE TABLE equipment_items (
    pkid          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    model_id      UUID NOT NULL REFERENCES equipment_models(pkid),
    nest_rank     SMALLINT NOT NULL,        -- copy of the model's
    is_tagged     BOOLEAN NOT NULL DEFAULT TRUE CHECK (is_tagged),  -- consumables have no items
    asset_tag     BIGINT NOT NULL GENERATED ALWAYS AS IDENTITY UNIQUE,  -- on the label; never reused
    serial_number TEXT,                     -- the maker's serial, if known
    nickname      TEXT,                     -- 'Camera B'
    workflow_id   UUID NOT NULL REFERENCES workflows(pkid),
    workflow_kind TEXT NOT NULL DEFAULT 'equipment' CHECK (workflow_kind = 'equipment'),
    state_id      UUID NOT NULL REFERENCES workflow_states(pkid),  -- Ready, Out on a job,
                                            -- Needs cleaning, Needs restocking, Damaged, Out for repair
    storage_location_id UUID REFERENCES storage_locations(pkid),  -- its home between jobs;
                                            -- NULL = it lives in whatever holds it (a lens in its
                                            -- camera bag), so it is kept where that is kept
    acquired_at   TIMESTAMPTZ,
    archived_at   TIMESTAMPTZ,              -- retired, sold or written off
    FOREIGN KEY (workflow_id, workflow_kind) REFERENCES workflows (pkid, kind),
    FOREIGN KEY (workflow_id, state_id)      REFERENCES workflow_state_usage (workflow_id, state_id),
    FOREIGN KEY (model_id, nest_rank, is_tagged)
        REFERENCES equipment_models (pkid, nest_rank, is_tagged) ON UPDATE CASCADE,
    UNIQUE (pkid, nest_rank)                -- copied onto equipment_contents below
);
CREATE UNIQUE INDEX ON equipment_items (model_id, lower(serial_number));  -- even once retired

-- What is inside or attached to what, and since when: a battery on a camera, the camera in its
-- case, the case in a crate. A piece is in one place at a time. Each row carries both ranks and
-- the holder must rank lower, so ranks only go up along a chain and nothing can end up inside
-- itself, however deep. Changing a model's kind is refused if it would break that.
CREATE TABLE equipment_contents (
    pkid           UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    item_id        UUID NOT NULL,
    item_rank      SMALLINT NOT NULL,
    container_id   UUID NOT NULL,
    container_rank SMALLINT NOT NULL,
    added_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    removed_at     TIMESTAMPTZ,
    FOREIGN KEY (item_id, item_rank) REFERENCES equipment_items (pkid, nest_rank) ON UPDATE CASCADE,
    FOREIGN KEY (container_id, container_rank)
        REFERENCES equipment_items (pkid, nest_rank) ON UPDATE CASCADE,
    CHECK (container_rank < item_rank),     -- so no loops
    CHECK (removed_at IS NULL OR removed_at > added_at),
    EXCLUDE USING gist (item_id WITH =, tstzrange(added_at, removed_at, '[)') WITH &&)  -- one place at a time
);

-- Wear and damage reports. Where an item has been is its packing history (package_items);
-- this records what was found. An open issue shows on the problems report while the item is
-- packed for an appointment still to come.
CREATE TABLE equipment_issues (
    pkid          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    item_id       UUID NOT NULL REFERENCES equipment_items(pkid),
    reported_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    description   TEXT NOT NULL,            -- 'cracked hot shoe', 'battery holds 40%'
    resolved_at   TIMESTAMPTZ,
    archived_at   TIMESTAMPTZ,
    CHECK (resolved_at IS NULL OR resolved_at >= reported_at)
);

-- A package template is a kit list for a kind of job ('Interview kit', 'Run-and-gun'): models
-- and how many, never serial numbers. The same gear can be packed by many templates.
CREATE TABLE package_templates (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name        TEXT NOT NULL,
    notes       TEXT,
    archived_at TIMESTAMPTZ
);
CREATE UNIQUE INDEX ON package_templates (lower(name)) WHERE archived_at IS NULL;

CREATE TABLE package_template_items (
    pkid                UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    package_template_id UUID NOT NULL REFERENCES package_templates(pkid),
    model_id            UUID NOT NULL REFERENCES equipment_models(pkid),
    quantity            INT  NOT NULL CHECK (quantity > 0),
    archived_at         TIMESTAMPTZ
);
CREATE UNIQUE INDEX ON package_template_items (package_template_id, model_id) WHERE archived_at IS NULL;

-- A package is one crate packed for one appointment. 'Pack from template' copies the template's
-- list into package_needs (editable afterwards; nothing links back), then real items are packed
-- into package_items. Like a booking, a package carries a copy of its appointment's time and
-- live flag; its own is_live also goes false when the package is archived, and that flows on to
-- its items, so archiving a package or its appointment unpacks the gear.
CREATE TABLE packages (
    pkid             UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    appointment_id   UUID NOT NULL REFERENCES appointments(pkid),
    name             TEXT NOT NULL,         -- 'Crate 1: camera'
    period           TSTZRANGE NOT NULL,
    appointment_live BOOLEAN NOT NULL,
    archived_at      TIMESTAMPTZ,
    is_live          BOOLEAN GENERATED ALWAYS AS (appointment_live AND archived_at IS NULL) STORED,
    FOREIGN KEY (appointment_id, period, appointment_live)
        REFERENCES appointments (pkid, period, is_live) ON UPDATE CASCADE,
    UNIQUE (pkid, period, is_live)          -- copied onto each packed item below
);
CREATE UNIQUE INDEX ON packages (appointment_id, lower(name)) WHERE archived_at IS NULL;

CREATE TABLE package_needs (                    -- what the crate should hold, by model
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    package_id  UUID NOT NULL REFERENCES packages(pkid),
    model_id    UUID NOT NULL REFERENCES equipment_models(pkid),
    quantity    INT  NOT NULL CHECK (quantity > 0),
    archived_at TIMESTAMPTZ
);
CREATE UNIQUE INDEX ON package_needs (package_id, model_id) WHERE archived_at IS NULL;

-- The serial-numbered pieces actually in the crate. One exclusion constraint refuses a piece in
-- two packages at overlapping times, whichever appointments they are for; moving an appointment
-- or reviving a package into a clash is refused too. Packing a case packs everything in it as
-- rows of their own, so each piece is still booked, checked and missed one by one; scanning the
-- case out or in covers its contents in one go.
CREATE TABLE package_items (
    pkid         UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    package_id   UUID NOT NULL REFERENCES packages(pkid),
    item_id      UUID NOT NULL REFERENCES equipment_items(pkid),
    period       TSTZRANGE NOT NULL,
    package_live BOOLEAN NOT NULL,
    packed_at    TIMESTAMPTZ,               -- ticked on the checklist as it goes in the crate
    checked_out_at TIMESTAMPTZ,             -- scanned out when the crate leaves for the shoot
    checked_in_at  TIMESTAMPTZ,             -- scanned back in after it; who did each is in the
                                            -- audit log. Not back = 'Missing' and on the report
    archived_at  TIMESTAMPTZ,
    CHECK (checked_out_at IS NULL OR packed_at IS NOT NULL),      -- packed before it leaves
    CHECK (checked_in_at IS NULL OR checked_in_at >= checked_out_at), -- in only after out
    CHECK (checked_in_at IS NULL OR checked_out_at IS NOT NULL),
    FOREIGN KEY (package_id, period, package_live)
        REFERENCES packages (pkid, period, is_live) ON UPDATE CASCADE,
    EXCLUDE USING gist (item_id WITH =, period WITH &&)
        WHERE (package_live AND archived_at IS NULL)         -- one time slot at a time
);
CREATE UNIQUE INDEX ON package_items (package_id, item_id) WHERE archived_at IS NULL;


```

The schema continues: kits, auditors, shoot needs, saved list views, templates, the no-delete guard, workflow triggers, views and indexes.

```sql
-- Consumables are counted lines on the checklist ('AA battery: 4'), ticked as they go in. They
-- are used up, so they are not checked back in; the crate goes to Needs restocking instead.
CREATE TABLE package_supplies (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    package_id  UUID NOT NULL REFERENCES packages(pkid),
    model_id    UUID NOT NULL,
    is_tagged   BOOLEAN NOT NULL DEFAULT FALSE CHECK (NOT is_tagged),  -- consumables only
    quantity    INT  NOT NULL CHECK (quantity > 0),                    -- how many went in
    packed_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at TIMESTAMPTZ,
    FOREIGN KEY (model_id, is_tagged) REFERENCES equipment_models (pkid, is_tagged) ON UPDATE CASCADE
);
CREATE UNIQUE INDEX ON package_supplies (package_id, model_id) WHERE archived_at IS NULL;

-- The kits a video will need ('Interview kit'), usually copied from its video template. When
-- the video gets an appointment, its packages are packed from these.
CREATE TABLE video_kits (
    pkid                UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    video_id            UUID NOT NULL REFERENCES videos(pkid),
    package_template_id UUID NOT NULL REFERENCES package_templates(pkid),
    archived_at         TIMESTAMPTZ
);
CREATE UNIQUE INDEX ON video_kits (video_id, package_template_id) WHERE archived_at IS NULL;

-- A kit is a real, persistent crate ('Interview kit A') that keeps its gear between jobs. It
-- names the kit list it should hold. The crate is itself a tagged item, and what lives in it is
-- whatever equipment_contents puts inside it (and inside its cases) right now.
CREATE TABLE kits (
    pkid                UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name                TEXT NOT NULL,
    container_id        UUID NOT NULL REFERENCES equipment_items(pkid),  -- the crate
    package_template_id UUID NOT NULL REFERENCES package_templates(pkid),  -- what it should hold
    notes               TEXT,
    archived_at         TIMESTAMPTZ
);
CREATE UNIQUE INDEX ON kits (lower(name)) WHERE archived_at IS NULL;
CREATE UNIQUE INDEX ON kits (container_id) WHERE archived_at IS NULL;   -- one kit per crate

-- Booking a kit makes a package for the appointment from it: its kit list becomes the package's
-- needs and the crate and everything in it now are packed (all must be Ready, see the trigger).
-- This row says which kit a package came from, so the kit's booking history can be shown.
CREATE TABLE kit_bookings (
    pkid       UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    package_id UUID NOT NULL UNIQUE REFERENCES packages(pkid),   -- a package is one kit at most
    kit_id     UUID NOT NULL REFERENCES kits(pkid)
);

-- ===== Auditors: which calendars each one sees =====
-- An auditor views every calendar screen and that calendar's history on the calendars listed
-- here, and nothing else on other calendars. The key to system_roles (pkid, role) means only an
-- auditor assignment can hold rows; access is the overlap of this row, the assignment and
-- employment, as for grants.
CREATE TABLE auditor_calendars (
    pkid           UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    system_role_id UUID NOT NULL,
    role           TEXT NOT NULL DEFAULT 'auditor' CHECK (role = 'auditor'),
    calendar_id    UUID NOT NULL REFERENCES calendars(pkid),
    starts_at      TIMESTAMPTZ NOT NULL,
    ends_at        TIMESTAMPTZ,
    CHECK (ends_at IS NULL OR ends_at > starts_at),
    FOREIGN KEY (system_role_id, role) REFERENCES system_roles (pkid, role),
    EXCLUDE USING gist (system_role_id WITH =, calendar_id WITH =,
                        tstzrange(starts_at, ends_at, '[)') WITH &&)
);

-- ===== Workflow crate: subtypes =====
-- A kind can be split into subtypes (shoot needs: food, rented gear, a permit), and each subtype
-- is offered only the workflows tagged for it. One workflow can serve several subtypes (Standard
-- covers a location, a guest, the call sheet), and a subtype can have several workflows (catered
-- or cooked food). A tracked table with subtypes adds a workflow_subtype column and one more key,
-- so each row runs only on a workflow version tagged for its subtype; workflow_attach checks it.
CREATE TABLE workflow_subtypes (
    pkid       UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    kind       TEXT NOT NULL REFERENCES workflow_kinds(code),
    code       TEXT NOT NULL,               -- 'food', 'rental', 'permit'
    label      TEXT NOT NULL,
    sort_order INT  NOT NULL,
    is_active  BOOLEAN NOT NULL DEFAULT TRUE,
    UNIQUE (kind, code)
);
CREATE TABLE workflow_subtype_usage (       -- which subtypes one workflow version serves
    pkid          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    workflow_id   UUID NOT NULL,
    workflow_kind TEXT NOT NULL,
    subtype       TEXT NOT NULL,
    FOREIGN KEY (workflow_id, workflow_kind) REFERENCES workflows (pkid, kind),
    FOREIGN KEY (workflow_kind, subtype) REFERENCES workflow_subtypes (kind, code),
    UNIQUE (workflow_id, subtype)           -- target for the tracked rows' foreign key
);

-- ===== Shoot needs =====
-- Everything a shoot needs that someone has to arrange: food (cooked or catered), rented gear, an
-- outside location, a permit, a guest, transport, hair and makeup, the call sheet. One table for
-- all of them, as rows under the appointment. Each need follows a workflow (Standard, Food or
-- Rental) whose stages carry T-minus deadlines counted back from when the need is due: the
-- shoot's start plus needed_offset ('4 hours' = lunch, '0' = call time). Moving the shoot moves
-- every deadline. What is needed goes in details as Markdown: a menu with a shopping checklist,
-- what the permit covers. Like bookings, each need copies its appointment's time, so a need can
-- never be due after the shoot is over. Rooms the company owns are still booked as resources.

-- The app's shoot-need workflows: Standard for most things (a location, a guest), plus Food,
-- Rental and Permit. Deadlines count back from when the need is due (the shoot's start plus its offset).
INSERT INTO workflows (kind, name, version, published_at, is_default) VALUES
    ('shoot_need', 'Standard', 1, NOW(), TRUE), ('shoot_need', 'Food', 1, NOW(), FALSE),
    ('shoot_need', 'Rental', 1, NOW(), FALSE), ('shoot_need', 'Permit', 1, NOW(), FALSE);
INSERT INTO workflow_state_usage (workflow_id, state_id, label, sort_order, is_initial, due_before)
SELECT w.pkid, s.pkid, u.label, u.sort_order, u.is_initial, u.before::interval
  FROM (VALUES
    ('Standard', 'planned',    'Needed',         10, TRUE,  '3 days'),
    ('Standard', 'arranged',   'Requested',      20, FALSE, '1 day'),
    ('Standard', 'ready',      'Confirmed',      30, FALSE, NULL),
    ('Standard', 'not_needed', 'Cancelled',      40, FALSE, NULL),
    ('Food',     'planned',    'Needed',         10, TRUE,  '2 days'),
    ('Food',     'arranged',   'Ordered or shopping', 20, FALSE, '30 minutes'),
    ('Food',     'ready',      'Ready',          30, FALSE, NULL),
    ('Food',     'not_needed', 'Cancelled',      40, FALSE, NULL),
    ('Rental',   'planned',    'Needed',         10, TRUE,  '7 days'),
    ('Rental',   'arranged',   'Booked',         20, FALSE, '1 day'),
    ('Rental',   'in_use',     'Picked up',      30, FALSE, '-1 day'),
    ('Rental',   'returned',   'Returned',       40, FALSE, NULL),
    ('Rental',   'not_needed', 'Cancelled',      50, FALSE, NULL),
    ('Permit',   'planned',    'Needed',         10, TRUE,  '21 days'),
    ('Permit',   'arranged',   'Applied',        20, FALSE, '7 days'),
    ('Permit',   'approved',   'Approved',       30, FALSE, '1 day'),
    ('Permit',   'ready',      'In hand',        40, FALSE, NULL),
    ('Permit',   'not_needed', 'Cancelled',      50, FALSE, NULL)
  ) AS u(workflow, code, label, sort_order, is_initial, before)
  JOIN workflow_states s ON s.code = u.code
  JOIN workflows w ON w.kind = 'shoot_need' AND w.name = u.workflow;
INSERT INTO workflow_transitions (workflow_id, from_state_id, to_state_id, label, sort_order)
SELECT w.pkid, f.pkid, d.pkid, t.label, t.sort_order
  FROM (VALUES
    ('Standard', 'planned', 'arranged', 'Requested', 10), ('Standard', 'arranged', 'ready', 'Confirmed', 20),
    ('Standard', 'planned', 'ready', 'Confirmed', 30),    ('Standard', 'planned', 'not_needed', 'Cancel', 40),
    ('Standard', 'arranged', 'not_needed', 'Cancel', 50),
    ('Food', 'planned', 'arranged', 'Ordered or shopping', 10), ('Food', 'arranged', 'ready', 'Ready', 20),
    ('Food', 'planned', 'not_needed', 'Cancel', 30),      ('Food', 'arranged', 'not_needed', 'Cancel', 40),
    ('Rental', 'planned', 'arranged', 'Booked', 10),      ('Rental', 'arranged', 'in_use', 'Picked up', 20),
    ('Rental', 'in_use', 'returned', 'Returned', 30),     ('Rental', 'planned', 'not_needed', 'Cancel', 40),
    ('Rental', 'arranged', 'not_needed', 'Cancel', 50),
    ('Permit', 'planned', 'arranged', 'Applied', 10),     ('Permit', 'arranged', 'approved', 'Approved', 20),
    ('Permit', 'approved', 'ready', 'In hand', 30),       ('Permit', 'planned', 'not_needed', 'Cancel', 40),
    ('Permit', 'arranged', 'not_needed', 'Refused or withdrawn', 50),
    ('Permit', 'approved', 'not_needed', 'Cancel', 60)
  ) AS t(workflow, from_code, to_code, label, sort_order)
  JOIN workflow_states f ON f.code = t.from_code
  JOIN workflow_states d ON d.code = t.to_code
  JOIN workflows w ON w.kind = 'shoot_need' AND w.name = t.workflow;

-- The need types are subtypes of 'shoot_need', and each workflow is tagged with the types it serves.
INSERT INTO workflow_subtypes (kind, code, label, sort_order) VALUES
    ('shoot_need', 'food', 'Food', 10),          ('shoot_need', 'rental', 'Rented gear', 20),
    ('shoot_need', 'location', 'Location', 30),  ('shoot_need', 'permit', 'Permit', 40),
    ('shoot_need', 'transport', 'Transport and parking', 70),
    ('shoot_need', 'hmu', 'Hair, makeup and wardrobe', 80),
    ('shoot_need', 'props', 'Props and set dressing', 90),
    ('shoot_need', 'call_sheet', 'Call sheet', 100), ('shoot_need', 'other', 'Other', 900);
INSERT INTO workflow_subtype_usage (workflow_id, workflow_kind, subtype)
SELECT w.pkid, w.kind, t.subtype
  FROM (VALUES ('Food', 'food'), ('Rental', 'rental'), ('Permit', 'permit'),
               ('Standard', 'location'),
               ('Standard', 'transport'), ('Standard', 'hmu'), ('Standard', 'props'),
               ('Standard', 'call_sheet'), ('Standard', 'other')) AS t(workflow, subtype)
  JOIN workflows w ON w.kind = 'shoot_need' AND w.name = t.workflow;

-- Vendors: caterers, rental houses, city offices. Company-wide, so the same caterer serves
-- every calendar. Typing a new name on a shoot need adds it here.
CREATE TABLE vendors (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name        TEXT NOT NULL,
    contact     TEXT,                       -- Markdown: people, phone, email, account number
    archived_at TIMESTAMPTZ
);
CREATE UNIQUE INDEX ON vendors (lower(name)) WHERE archived_at IS NULL;

CREATE TABLE shoot_needs (
    pkid             UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    workflow_id      UUID NOT NULL REFERENCES workflows(pkid),
    workflow_kind    TEXT NOT NULL DEFAULT 'shoot_need' CHECK (workflow_kind = 'shoot_need'),
    state_id         UUID NOT NULL REFERENCES workflow_states(pkid),
    archived_at      TIMESTAMPTZ,           -- added by mistake; a real cancel is a workflow step
    appointment_id   UUID NOT NULL REFERENCES appointments(pkid),
    period           TSTZRANGE NOT NULL,    -- copy of the appointment's time
    appointment_live BOOLEAN NOT NULL,
    workflow_subtype TEXT NOT NULL,         -- the need type: 'food', 'rental', 'permit'
    name             TEXT NOT NULL,         -- 'Crew lunch for 8', 'City film permit', 'Two more lights'
    details          TEXT,                  -- Markdown: what is needed; checklists welcome
    vendor_id        UUID REFERENCES vendors(pkid),  -- NULL = in-house, nobody outside
    reference        TEXT,                  -- order, booking or permit number
    needed_offset    INTERVAL NOT NULL DEFAULT INTERVAL '0',  -- due at the shoot's start plus this
    FOREIGN KEY (workflow_id, workflow_kind) REFERENCES workflows (pkid, kind),
    FOREIGN KEY (workflow_id, state_id) REFERENCES workflow_state_usage (workflow_id, state_id),
    FOREIGN KEY (workflow_id, workflow_subtype)                   -- only a workflow tagged for its type
        REFERENCES workflow_subtype_usage (workflow_id, subtype),
    FOREIGN KEY (appointment_id, period, appointment_live)
        REFERENCES appointments (pkid, period, is_live) ON UPDATE CASCADE,
    CHECK (lower(period) + needed_offset < upper(period)),       -- due before the shoot ends
    UNIQUE (pkid, workflow_subtype)         -- lets rented items insist on a rental
);
CREATE UNIQUE INDEX ON shoot_needs (appointment_id, lower(name)) WHERE archived_at IS NULL;

-- Rented gear: each rented piece is entered as an equipment item and gets an asset tag sticker,
-- so it is packed, checked out and checked back in like the company's own gear. This row says
-- which rental need it came in on; returning the hire archives these rows and the items.
CREATE TABLE rental_items (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    need_id     UUID NOT NULL,
    need_type   TEXT NOT NULL DEFAULT 'rental' CHECK (need_type = 'rental'),
    item_id     UUID NOT NULL REFERENCES equipment_items(pkid),
    archived_at TIMESTAMPTZ,
    FOREIGN KEY (need_id, need_type) REFERENCES shoot_needs (pkid, workflow_subtype)
);
CREATE UNIQUE INDEX ON rental_items (item_id) WHERE archived_at IS NULL;  -- one hire per piece

-- ===== Talent and releases =====
-- Talent are the outside people who appear on camera: actors, models, guests, extras. They are
-- not users and sign in to nothing. Their contact details are personal data, so the list has
-- its own company-wide Talent screen and only roles given that screen see it.
CREATE TABLE talent (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name        TEXT NOT NULL,              -- two people can share a name, so no UNIQUE
    contact     TEXT,                       -- Markdown: phone, email, agent, address
    notes       TEXT,
    archived_at TIMESTAMPTZ
);

-- Who is booked on a shoot, and in what part ('Host', 'Guest', 'Extra').
CREATE TABLE appointment_talent (
    pkid           UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    appointment_id UUID NOT NULL REFERENCES appointments(pkid),
    talent_id      UUID NOT NULL REFERENCES talent(pkid),
    part           TEXT,
    archived_at    TIMESTAMPTZ
);
CREATE UNIQUE INDEX ON appointment_talent (appointment_id, talent_id) WHERE archived_at IS NULL;

-- A person's signed release. It belongs to the person and covers every shoot and video until
-- it expires; a renewed one is simply filed beside it. A row exists only once it is signed, so
-- it always has a signed copy (a file on the NAS, a link, or both) and a date.
CREATE TABLE talent_releases (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    talent_id   UUID NOT NULL REFERENCES talent(pkid),
    covers      TEXT NOT NULL,              -- Markdown: what was agreed (media, territory, term)
    file_url    TEXT,                       -- a link to the signed release
    file_path   TEXT,                       -- or its file on the NAS, in the person's folder
    signed_at   TIMESTAMPTZ NOT NULL,
    expires_at  TIMESTAMPTZ,                -- NULL = never
    archived_at TIMESTAMPTZ,
    CHECK (num_nonnulls(file_url, file_path) >= 1),
    CHECK (expires_at IS NULL OR expires_at > signed_at)
);

-- Places the company shoots but doesn't own, and what their owners signed. A shoot names its
-- location; so can a piece of footage.
CREATE TABLE locations (
    pkid UUID PRIMARY KEY DEFAULT gen_random_uuid(), name TEXT NOT NULL, address TEXT,
    contact TEXT, notes TEXT, folder_path TEXT UNIQUE, archived_at TIMESTAMPTZ,
    needs_no_release BOOLEAN NOT NULL DEFAULT FALSE,  -- such as one it owns: nothing waits for it
    no_release_reason TEXT NOT NULL DEFAULT '',       -- why
    CHECK (needs_no_release OR no_release_reason = ''));
CREATE TABLE location_releases (            -- shaped like talent_releases, plus who signed
    pkid UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    location_id UUID NOT NULL REFERENCES locations(pkid), holder TEXT NOT NULL,
    covers TEXT NOT NULL, file_url TEXT, file_path TEXT, signed_at TIMESTAMPTZ NOT NULL,
    expires_at TIMESTAMPTZ, archived_at TIMESTAMPTZ,
    CHECK (num_nonnulls(file_url, file_path) >= 1),
    CHECK (expires_at IS NULL OR expires_at > signed_at)
);

-- Where footage came from (assets whose kind is_footage): the shoot (appointment_id, on the
-- same calendar), the place (location_id), people named by hand (asset_talent), or
-- needs_no_release, which rules out a shoot or place. The video_releases view joins these
-- through every video that uses the footage.
CREATE TABLE asset_talent (
    pkid UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    asset_id UUID NOT NULL REFERENCES assets(pkid),
    talent_id UUID NOT NULL REFERENCES talent(pkid), archived_at TIMESTAMPTZ);
CREATE UNIQUE INDEX ON asset_talent (asset_id, talent_id) WHERE archived_at IS NULL;

-- Clearances a video needs for what it shows or uses: a location release from a property
-- owner, or permission from a rights holder for content (a passage read from a book, a clip).
-- Each need is a deliverable of the video, met once its signed clearance is filed.
CREATE TABLE clearance_kinds (
    pkid UUID PRIMARY KEY DEFAULT gen_random_uuid(), code TEXT NOT NULL UNIQUE,
    label TEXT NOT NULL, sort_order INT NOT NULL, is_active BOOLEAN NOT NULL DEFAULT TRUE);
INSERT INTO clearance_kinds (code, label, sort_order) VALUES
    ('location', 'Location release', 10), ('content', 'Content clearance', 20);
CREATE TABLE clearance_needs (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id UUID NOT NULL REFERENCES calendars(pkid),
    video_id    UUID NOT NULL,
    kind_id     UUID NOT NULL REFERENCES clearance_kinds(pkid),
    name        TEXT NOT NULL,              -- 'Reading from chapter 1 of the book', 'Cafe on King St'
    archived_at TIMESTAMPTZ,
    FOREIGN KEY (video_id, calendar_id) REFERENCES videos (pkid, calendar_id)
);
CREATE TABLE clearances (                   -- the signed clearance for one need
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    need_id     UUID NOT NULL REFERENCES clearance_needs(pkid),
    holder      TEXT NOT NULL,              -- who granted it: owner, publisher, estate
    covers      TEXT NOT NULL,              -- Markdown: what may be used, where and how long
    file_url    TEXT NOT NULL,
    signed_at   TIMESTAMPTZ NOT NULL,
    expires_at  TIMESTAMPTZ,
    archived_at TIMESTAMPTZ,
    CHECK (expires_at IS NULL OR expires_at > signed_at)
);
CREATE UNIQUE INDEX ON clearances (need_id) WHERE archived_at IS NULL;

-- ===== Saved list views =====
-- Each list screen has a fixed set of columns, defined once in its Rust CRUD trait. A person can
-- save views of a list for themselves: which of those columns show and in what order (the rest
-- are hidden), the sort, and the filters. Nobody can add a column. Column keys are checked against
-- the trait's list in Rust, since the set lives in code; a key the code no longer has is skipped.
-- A view is personal (owner_user_id set, seen only by its owner) or shared (NULL: the company's,
-- offered to everyone who can open the screen, kept by admins). Neither ever widens access: a
-- list shows only what the viewer's grants allow. Which view opens first: the person's own
-- default, else the shared default, else the screen's built-in columns.
-- Built in stage 2 (migrations/0005_lists.sql is the source of truth). A view names a list,
-- not a screen: admin lists (users, groups, roles, grants) belong to no screen, so `lists`
-- holds every list's code and list_views.list_code points at it.
CREATE TABLE lists (
    pkid      UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code      TEXT NOT NULL UNIQUE,              -- 'users', 'audit_events', later 'videos'
    label     TEXT NOT NULL,
    is_active BOOLEAN NOT NULL DEFAULT TRUE
);
CREATE TABLE list_views (
    pkid          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    owner_user_id UUID REFERENCES users(pkid),   -- NULL = shared with everyone
    list_code     TEXT NOT NULL REFERENCES lists(code),
    name          TEXT NOT NULL,                 -- 'My shoots this month'
    is_default    BOOLEAN NOT NULL DEFAULT FALSE,
    columns       TEXT[] NOT NULL,               -- shown columns, in order; the rest are hidden
    sort_keys     TEXT[] NOT NULL DEFAULT '{}',
    sort_desc     BOOLEAN[] NOT NULL DEFAULT '{}',
    archived_at   TIMESTAMPTZ,
    -- 1-60 distinct, well-formed column keys; at most 5 sorts with one flag each;
    -- an archived view is never a default.
);
-- One live name per owner and list, and one default per owner and list; shared views count as
-- one owner (UNIQUE ... NULLS NOT DISTINCT, Postgres 15+).
CREATE TABLE list_view_filters (
    pkid        UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    view_id     UUID NOT NULL REFERENCES list_views(pkid),
    position    INT NOT NULL,                    -- order on the page, unique among live rows
    column_key  TEXT NOT NULL,
    op          TEXT NOT NULL,                   -- eq ne lt le gt ge contains starts_with in
                                                 -- between within_last within_next is_empty not_empty
    vals        TEXT[] NOT NULL DEFAULT '{}',    -- count fits the op; times UTC RFC 3339; days
    archived_at TIMESTAMPTZ
);

-- ===== Templates =====
-- A template is a starting point, not real work: it has no workflow state, no publications and
-- no dates, only offsets, so it can never be scheduled or published by mistake. Separate tables
-- keep it that way. 'Save as template' copies a video's rundown, asset links, milestones and
-- publication settings in here; 'New video from template' copies them back out into a fresh
-- video. Nothing links the two afterwards (the audit log records which template was used).
CREATE TABLE video_templates (
    pkid         UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id  UUID NOT NULL REFERENCES calendars(pkid),
    name         TEXT NOT NULL,              -- 'Weekly episode', 'Product review short'
    format_id    UUID NOT NULL REFERENCES video_formats(pkid),
    workflow_id  UUID NOT NULL REFERENCES workflows(pkid),   -- e.g. 'Short' for a Shorts template
    workflow_kind TEXT NOT NULL DEFAULT 'video' CHECK (workflow_kind = 'video'),
    brief        TEXT,
    script       TEXT,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    archived_at  TIMESTAMPTZ,
    UNIQUE (pkid, calendar_id),
    FOREIGN KEY (workflow_id, workflow_kind) REFERENCES workflows (pkid, kind)
);
CREATE UNIQUE INDEX ON video_templates (calendar_id, lower(name)) WHERE archived_at IS NULL;

-- A segment template stands on its own in the calendar's segment library ('Standard intro',
-- 'Sponsor read'), so it can be dropped into any video or used in any video template's rundown.
CREATE TABLE segment_templates (
    pkid            UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id     UUID NOT NULL REFERENCES calendars(pkid),
    name            TEXT NOT NULL,
    kind_id         UUID NOT NULL REFERENCES segment_kinds(pkid),
    title           TEXT NOT NULL,           -- copied into the new segment
    script          TEXT,
    planned_seconds INT CHECK (planned_seconds >= 0),
    project_url     TEXT,                    -- link to its editor project, copied too
    archived_at     TIMESTAMPTZ,
    UNIQUE (pkid, calendar_id)
);
CREATE UNIQUE INDEX ON segment_templates (calendar_id, lower(name)) WHERE archived_at IS NULL;

-- A video template's rundown: library segments in order.
CREATE TABLE video_template_segments (
    pkid                UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id         UUID NOT NULL REFERENCES calendars(pkid),
    video_template_id   UUID NOT NULL REFERENCES video_templates(pkid),
    segment_template_id UUID NOT NULL REFERENCES segment_templates(pkid),
    position            INT  NOT NULL,
    archived_at         TIMESTAMPTZ,
    FOREIGN KEY (video_template_id, calendar_id)   REFERENCES video_templates (pkid, calendar_id),
    FOREIGN KEY (segment_template_id, calendar_id) REFERENCES segment_templates (pkid, calendar_id),
    EXCLUDE (video_template_id WITH =, position WITH =) WHERE (archived_at IS NULL)
        DEFERRABLE INITIALLY DEFERRED
);

CREATE TABLE video_template_assets (            -- assets the whole video always uses
    pkid              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id       UUID NOT NULL REFERENCES calendars(pkid),
    video_template_id UUID NOT NULL REFERENCES video_templates(pkid),
    asset_id          UUID NOT NULL REFERENCES assets(pkid),
    notes             TEXT,
    needed_before     INTERVAL NOT NULL DEFAULT INTERVAL '0' CHECK (needed_before >= INTERVAL '0'),
    archived_at       TIMESTAMPTZ,
    FOREIGN KEY (video_template_id, calendar_id) REFERENCES video_templates (pkid, calendar_id),
    FOREIGN KEY (asset_id, calendar_id)          REFERENCES assets (pkid, calendar_id)
);
CREATE UNIQUE INDEX ON video_template_assets (video_template_id, asset_id) WHERE archived_at IS NULL;

CREATE TABLE segment_template_assets (          -- e.g. the standard intro always uses the intro music
    pkid                UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id         UUID NOT NULL REFERENCES calendars(pkid),
    segment_template_id UUID NOT NULL REFERENCES segment_templates(pkid),
    asset_id            UUID NOT NULL REFERENCES assets(pkid),
    notes               TEXT,
    needed_before       INTERVAL NOT NULL DEFAULT INTERVAL '0' CHECK (needed_before >= INTERVAL '0'),
    archived_at         TIMESTAMPTZ,
    FOREIGN KEY (segment_template_id, calendar_id) REFERENCES segment_templates (pkid, calendar_id),
    FOREIGN KEY (asset_id, calendar_id)            REFERENCES assets (pkid, calendar_id)
);
CREATE UNIQUE INDEX ON segment_template_assets (segment_template_id, asset_id) WHERE archived_at IS NULL;

-- Milestones are T-minus offsets, exactly as on real videos: 'Thumbnail ready, 2 days 4 hours
-- before finish'.
CREATE TABLE milestone_templates (
    pkid              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    video_template_id UUID NOT NULL REFERENCES video_templates(pkid),
    name              TEXT NOT NULL,
    before_finish     INTERVAL NOT NULL CHECK (before_finish >= INTERVAL '0'),
    archived_at       TIMESTAMPTZ
);
CREATE UNIQUE INDEX ON milestone_templates (video_template_id, lower(name)) WHERE archived_at IS NULL;

-- Kits a video template brings along, copied into video_kits for each new video.
CREATE TABLE video_template_kits (
    pkid                UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    video_template_id   UUID NOT NULL REFERENCES video_templates(pkid),
    package_template_id UUID NOT NULL REFERENCES package_templates(pkid),
    archived_at         TIMESTAMPTZ
);
CREATE UNIQUE INDEX ON video_template_kits (video_template_id, package_template_id)
    WHERE archived_at IS NULL;

-- Publishing defaults: one row per channel the new video should go to, with its go-live offset,
-- visibility and text. A channel with no row starts as 'Skipped' on the new video.
CREATE TABLE publication_templates (
    pkid              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id       UUID NOT NULL REFERENCES calendars(pkid),
    video_template_id UUID NOT NULL REFERENCES video_templates(pkid),
    channel_id        UUID NOT NULL REFERENCES channels(pkid),
    visibility_id     UUID NOT NULL REFERENCES visibilities(pkid),
    is_premiere       BOOLEAN NOT NULL DEFAULT FALSE,
    title             TEXT,                  -- NULL = use the video's title
    description       TEXT,                  -- e.g. the standard links-and-credits footer
    tags              TEXT[] NOT NULL DEFAULT '{}',
    archived_at       TIMESTAMPTZ,
    FOREIGN KEY (video_template_id, calendar_id) REFERENCES video_templates (pkid, calendar_id),
    FOREIGN KEY (channel_id, calendar_id)        REFERENCES channels (pkid, calendar_id)
);
CREATE UNIQUE INDEX ON publication_templates (video_template_id, channel_id) WHERE archived_at IS NULL;

-- A series template starts a new series (a new show or season) with its description, how many
-- slots to create, and the video template its episodes start from. The wizard asks for the
-- cadences; this template fills in any cadence given without one.
CREATE TABLE series_templates (
    pkid              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    calendar_id       UUID NOT NULL REFERENCES calendars(pkid),
    name              TEXT NOT NULL,
    description       TEXT,
    video_template_id UUID NOT NULL REFERENCES video_templates(pkid),
    default_slots     INT CHECK (default_slots BETWEEN 1 AND 500),  -- e.g. 10, 20 or 30 episodes
    archived_at       TIMESTAMPTZ,
    FOREIGN KEY (video_template_id, calendar_id) REFERENCES video_templates (pkid, calendar_id)
);
CREATE UNIQUE INDEX ON series_templates (calendar_id, lower(name)) WHERE archived_at IS NULL;

-- ===== No deletes, anywhere =====
-- A grant alone cannot stop a table owner, so this is one of the few places a trigger is used.
-- The app's database login has no DELETE right on any of these tables, and this trigger
-- refuses a delete even from a login that has one. Only a database owner deliberately
-- disabling the trigger (for example, a legal erasure request) can remove a row.
CREATE FUNCTION forbid_delete() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'rows in % cannot be deleted; archive, end-date or deactivate them instead', TG_TABLE_NAME;
END $$;

DO $$
DECLARE t TEXT;
BEGIN
    FOREACH t IN ARRAY ARRAY['users', 'system_roles', 'screens', 'groups', 'group_members',
                             'roles', 'role_permissions', 'company_grants',
                             'workflow_kinds', 'workflow_states', 'workflow_state_usage',
                             'platforms',
                             'video_formats', 'segment_kinds', 'asset_kinds', 'visibilities',
                             'time_zones',
                             'calendars', 'channels', 'calendar_grants', 'channel_grants',
                             'series', 'videos', 'segments', 'assets', 'video_assets',
                             'segment_assets', 'publications', 'milestones',
                             'cadences', 'appointments', 'resources',
                             'appointment_resources', 'crews', 'crew_members', 'appointment_people',
                             'equipment_kinds', 'equipment_models', 'equipment_items', 'equipment_issues',
                             'equipment_contents', 'package_supplies', 'storage_locations',
                             'workflow_subtypes', 'workflow_subtype_usage', 'shoot_needs', 'rental_items',
                             'list_views', 'list_view_filters', 'auditor_calendars', 'vendors',
                             'talent', 'appointment_talent', 'talent_releases',
                             'clearance_kinds', 'clearance_needs', 'clearances',
                             'package_templates', 'package_template_items', 'packages',
                             'package_needs', 'package_items', 'video_kits', 'video_template_kits',
                             'kits', 'kit_bookings',
                             'workflows', 'workflow_transitions', 'video_templates', 'segment_templates',
                             'video_template_segments', 'video_template_assets',
                             'segment_template_assets', 'milestone_templates',
                             'publication_templates', 'series_templates'] LOOP
        EXECUTE format('CREATE TRIGGER no_delete BEFORE DELETE ON %I
                        FOR EACH ROW EXECUTE FUNCTION forbid_delete()', t);
    END LOOP;
END $$;

-- ===== Workflow steps follow the table =====
-- A foreign key cannot compare a row's old and new values, so this is the third trigger.
-- A new item must use a published, current workflow and start in its first state; a state change
-- must be a step listed in that workflow version; moving an item to another workflow or version
-- keeps its state (the composite key already makes sure that state exists there).
CREATE FUNCTION check_workflow_step() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'INSERT' THEN
        IF NOT EXISTS (SELECT 1 FROM workflows w
                         JOIN workflow_state_usage u ON u.workflow_id = w.pkid
                        WHERE w.pkid = NEW.workflow_id AND w.published_at IS NOT NULL
                          AND w.archived_at IS NULL AND u.state_id = NEW.state_id AND u.is_initial) THEN
            RAISE EXCEPTION 'a new row in % must use a published workflow and start in its first state',
                TG_TABLE_NAME;
        END IF;
    ELSIF NEW.workflow_id IS DISTINCT FROM OLD.workflow_id THEN
        IF NEW.state_id IS DISTINCT FROM OLD.state_id
           OR NOT EXISTS (SELECT 1 FROM workflows WHERE pkid = NEW.workflow_id
                             AND published_at IS NOT NULL AND archived_at IS NULL) THEN
            RAISE EXCEPTION 'a row in % can only move to a published workflow, keeping its state',
                TG_TABLE_NAME;
        END IF;
    ELSIF NEW.state_id IS DISTINCT FROM OLD.state_id THEN
        IF NOT EXISTS (SELECT 1 FROM workflow_transitions
                        WHERE workflow_id = NEW.workflow_id AND from_state_id = OLD.state_id
                          AND to_state_id = NEW.state_id) THEN
            RAISE EXCEPTION 'that row in % cannot move from its current state to the one asked for',
                TG_TABLE_NAME;
        END IF;
    END IF;
    RETURN NEW;
END $$;

-- Putting a table under workflow control. Each kind keeps its own table with its own extra
-- columns, but every one starts from the same base layout:
--     pkid          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
--     workflow_id   UUID NOT NULL REFERENCES workflows(pkid),
--     workflow_kind TEXT NOT NULL DEFAULT '<kind>' CHECK (workflow_kind = '<kind>'),
--     state_id      UUID NOT NULL REFERENCES workflow_states(pkid),
--     archived_at   TIMESTAMPTZ,
--     FOREIGN KEY (workflow_id, workflow_kind) REFERENCES workflows (pkid, kind),
--     FOREIGN KEY (workflow_id, state_id) REFERENCES workflow_state_usage (workflow_id, state_id)
-- A kind with subtypes also needs workflow_subtype TEXT NOT NULL and FOREIGN KEY (workflow_id,
-- workflow_subtype) REFERENCES workflow_subtype_usage (workflow_id, subtype).
-- workflow_attach refuses a table that lacks any of it, then adds the step trigger, so every
-- tracked table shares the same base and none can skip the checks.
CREATE FUNCTION workflow_attach(tbl regclass, kind TEXT) RETURNS void LANGUAGE plpgsql AS $$
DECLARE defs TEXT[];
BEGIN
    SELECT array_agg(pg_get_constraintdef(oid)) INTO defs FROM pg_constraint WHERE conrelid = tbl;
    IF (SELECT count(*) FROM pg_attribute
         WHERE attrelid = tbl AND NOT attisdropped
           AND (attname, atttypid, attnotnull) IN (('pkid', 'uuid'::regtype, TRUE),
                                                   ('workflow_id', 'uuid'::regtype, TRUE),
                                                   ('workflow_kind', 'text'::regtype, TRUE),
                                                   ('state_id', 'uuid'::regtype, TRUE),
                                                   ('archived_at', 'timestamptz'::regtype, FALSE))) <> 5
       OR NOT 'PRIMARY KEY (pkid)' = ANY (defs)
       OR NOT EXISTS (SELECT 1 FROM workflow_kinds WHERE code = kind)
       OR NOT format('CHECK ((workflow_kind = %L::text))', kind) = ANY (defs)
       OR NOT 'FOREIGN KEY (workflow_id, workflow_kind) REFERENCES workflows(pkid, kind)' = ANY (defs)
       OR NOT 'FOREIGN KEY (workflow_id, state_id) REFERENCES workflow_state_usage(workflow_id, state_id)'
              = ANY (defs) THEN
        RAISE EXCEPTION '% lacks the base workflow columns and keys for kind %', tbl, kind;
    END IF;
    IF EXISTS (SELECT 1 FROM workflow_subtypes s WHERE s.kind = workflow_attach.kind)
       AND (NOT EXISTS (SELECT 1 FROM pg_attribute WHERE attrelid = tbl AND attname = 'workflow_subtype'
                           AND atttypid = 'text'::regtype AND attnotnull AND NOT attisdropped)
            OR NOT 'FOREIGN KEY (workflow_id, workflow_subtype) REFERENCES workflow_subtype_usage(workflow_id, subtype)'
                   = ANY (defs)) THEN
        RAISE EXCEPTION '% lacks workflow_subtype and its key; kind % has subtypes', tbl, kind;
    END IF;
    EXECUTE format('CREATE TRIGGER workflow_step BEFORE INSERT OR UPDATE OF workflow_id, state_id ON %s
                    FOR EACH ROW EXECUTE FUNCTION check_workflow_step()', tbl);
END $$;

-- The app's own migration attaches its tracked tables, one line each.
SELECT workflow_attach('videos', 'video');
SELECT workflow_attach('segments', 'segment');
SELECT workflow_attach('assets', 'asset');
SELECT workflow_attach('publications', 'publication');
SELECT workflow_attach('equipment_items', 'equipment');
SELECT workflow_attach('shoot_needs', 'shoot_need');

-- ===== Published workflow versions are frozen =====
-- The fourth trigger: no constraint can say 'this row may change only while its parent is a draft'.
-- A published version keeps its states, steps, deadlines and subtypes for good; only is_default,
-- description and archived_at may still change. To change a workflow, copy it into version n + 1.
CREATE FUNCTION freeze_published_workflow() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_TABLE_NAME = 'workflows' THEN
        IF OLD.published_at IS NOT NULL
           AND (NEW.kind, NEW.name, NEW.version, NEW.published_at)
               IS DISTINCT FROM (OLD.kind, OLD.name, OLD.version, OLD.published_at) THEN
            RAISE EXCEPTION 'workflow % version % is published; make a new version instead',
                OLD.name, OLD.version;
        END IF;
    ELSIF EXISTS (SELECT 1 FROM workflows WHERE published_at IS NOT NULL
                     AND (pkid = NEW.workflow_id OR (TG_OP = 'UPDATE' AND pkid = OLD.workflow_id))) THEN
        RAISE EXCEPTION 'that workflow version is published; make a new version instead';
    END IF;
    RETURN NEW;
END $$;

CREATE TRIGGER frozen BEFORE UPDATE ON workflows
    FOR EACH ROW EXECUTE FUNCTION freeze_published_workflow();
CREATE TRIGGER frozen BEFORE INSERT OR UPDATE ON workflow_state_usage
    FOR EACH ROW EXECUTE FUNCTION freeze_published_workflow();
CREATE TRIGGER frozen BEFORE INSERT OR UPDATE ON workflow_transitions
    FOR EACH ROW EXECUTE FUNCTION freeze_published_workflow();
CREATE TRIGGER frozen BEFORE INSERT OR UPDATE ON workflow_subtype_usage
    FOR EACH ROW EXECUTE FUNCTION freeze_published_workflow();

-- ===== Only Ready gear can be packed =====
-- The fifth trigger: whether an item may be packed depends on its state at that moment, which
-- no key can check. Packing (or un-archiving a packed row) needs the item in 'ready'. Gear that
-- breaks after it was packed stays packed and shows on the problems report instead.
CREATE FUNCTION check_gear_ready() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.archived_at IS NULL AND (TG_OP = 'INSERT' OR OLD.archived_at IS NOT NULL)
       AND NOT EXISTS (SELECT 1 FROM equipment_items i JOIN workflow_states ws ON ws.pkid = i.state_id
                        WHERE i.pkid = NEW.item_id AND ws.code = 'ready' AND i.archived_at IS NULL) THEN
        RAISE EXCEPTION 'only gear in the Ready state can be packed';
    END IF;
    RETURN NEW;
END $$;

CREATE TRIGGER gear_ready BEFORE INSERT OR UPDATE OF archived_at ON package_items
    FOR EACH ROW EXECUTE FUNCTION check_gear_ready();

-- ===== Each channel's times, and a video's finish, worked out from its release =====
-- A channel goes live at the release plus its follow delay (none for the primary), and the
-- video must be uploaded there its upload lead before that. Both are counted on the series'
-- clock, then turned into UTC with its zone, so a day keeps the clock time across
-- daylight saving and no follower ever goes live before its primary. Nothing here is stored.
CREATE VIEW publication_times AS
SELECT p.pkid AS publication_id, p.video_id, p.calendar_id, p.channel_id, ch.name AS channel,
       p.state_id, p.archived_at,
       (v.release_local + COALESCE(ch.follow_delay, INTERVAL '0')) AT TIME ZONE tz.code AS go_live_at,
       (v.release_local + COALESCE(ch.follow_delay, INTERVAL '0') - ch.upload_lead)
           AT TIME ZONE tz.code AS upload_by
  FROM publications p
  JOIN videos v      ON v.pkid = p.video_id
  JOIN channels ch   ON ch.pkid = p.channel_id
  JOIN series s      ON s.pkid = v.series_id
  JOIN time_zones tz ON tz.pkid = s.time_zone_id;

-- A video is finished when it is uploaded on every channel it goes to: the earliest upload time
-- over the publications not skipped or removed. With none, it is the release itself. Every
-- T-minus counts back from it. release_at is the release in UTC, from the series' zone.
CREATE VIEW planned_videos AS
SELECT v.*, r.release_at,
       COALESCE((SELECT min(pt.upload_by)
                   FROM publication_times pt
                   JOIN workflow_states ws ON ws.pkid = pt.state_id
                  WHERE pt.video_id = v.pkid AND pt.archived_at IS NULL
                    AND ws.code NOT IN ('not_needed', 'removed')),
                r.release_at) AS finish_at
  FROM videos v
  JOIN series s      ON s.pkid = v.series_id
  JOIN time_zones tz ON tz.pkid = s.time_zone_id
 CROSS JOIN LATERAL (SELECT v.release_local AT TIME ZONE tz.code AS release_at) r;

-- ===== Calendar dates, worked out from each video's release =====
-- The only stored plan date is videos.release_local; everything else is computed here, so it
-- always agrees with it. Done and published moments are facts and win when present.
CREATE VIEW calendar_entries AS
SELECT v.calendar_id, v.pkid AS video_id, 'finish'::text AS kind, NULL::uuid AS item_id,
       v.working_title AS label, v.finish_at AS due_at, NULL::timestamptz AS done_at
  FROM planned_videos v
 WHERE v.archived_at IS NULL
UNION ALL
SELECT v.calendar_id, v.pkid, 'milestone', m.pkid, m.name,
       v.finish_at - m.before_finish, m.done_at
  FROM milestones m JOIN planned_videos v ON v.pkid = m.video_id
 WHERE m.archived_at IS NULL AND v.archived_at IS NULL
UNION ALL
SELECT pt.calendar_id, pt.video_id, 'go_live', pt.publication_id, pt.channel, pt.go_live_at,
       p.published_at
  FROM publication_times pt
  JOIN publications p ON p.pkid = pt.publication_id
  JOIN videos v       ON v.pkid = pt.video_id
  JOIN workflow_states ws ON ws.pkid = pt.state_id
 WHERE pt.archived_at IS NULL AND v.archived_at IS NULL AND ws.code NOT IN ('not_needed', 'removed')
UNION ALL
-- Upload deadlines: each channel's go-live minus its upload lead.
SELECT pt.calendar_id, pt.video_id, 'upload', pt.publication_id, pt.channel, pt.upload_by,
       NULL::timestamptz
  FROM publication_times pt
  JOIN videos v       ON v.pkid = pt.video_id
  JOIN workflow_states ws ON ws.pkid = pt.state_id
 WHERE pt.archived_at IS NULL AND v.archived_at IS NULL AND ws.code NOT IN ('not_needed', 'removed')
UNION ALL
-- Stage deadlines: the current stage and every later one that has a T-minus.
SELECT v.calendar_id, v.pkid, 'stage', nxt.pkid, COALESCE(nxt.label, ws.label),
       v.finish_at - nxt.due_before, NULL::timestamptz
  FROM planned_videos v
  JOIN workflow_state_usage cur ON cur.workflow_id = v.workflow_id AND cur.state_id = v.state_id
  JOIN workflow_state_usage nxt ON nxt.workflow_id = v.workflow_id AND nxt.sort_order >= cur.sort_order
                               AND nxt.due_before IS NOT NULL
  JOIN workflow_states ws ON ws.pkid = nxt.state_id
 WHERE v.archived_at IS NULL
UNION ALL
SELECT v.calendar_id, a.video_id, 'appointment', a.pkid, a.name, a.starts_at, a.done_at
  FROM appointments a JOIN planned_videos v ON v.pkid = a.video_id
 WHERE a.archived_at IS NULL AND v.archived_at IS NULL
UNION ALL
-- Shoot needs: each need's current stage and every later one with a T-minus, counted back
-- from when the need is due.
SELECT v.calendar_id, a.video_id, 'shoot_need', n.pkid,
       n.name || ': ' || COALESCE(nxt.label, ws.label), a.starts_at + n.needed_offset - nxt.due_before,
       NULL::timestamptz
  FROM shoot_needs n
  JOIN appointments a ON a.pkid = n.appointment_id
  JOIN planned_videos v       ON v.pkid = a.video_id
  JOIN workflow_state_usage cur ON cur.workflow_id = n.workflow_id AND cur.state_id = n.state_id
  JOIN workflow_state_usage nxt ON nxt.workflow_id = n.workflow_id AND nxt.sort_order >= cur.sort_order
                               AND nxt.due_before IS NOT NULL
  JOIN workflow_states ws ON ws.pkid = nxt.state_id
 WHERE n.archived_at IS NULL AND a.archived_at IS NULL AND v.archived_at IS NULL;

-- ===== Releases a video needs, and whether each is in hand =====
-- A video needs a talent release from everyone booked on its shoots (due when the shoot
-- starts) and every clearance listed for it (due at its finish). status: 'missing' (nothing
-- signed), 'expired', 'ok', or 'not_needed' (a place marked as needing no release).
CREATE VIEW video_releases AS
SELECT v.calendar_id, v.pkid AS video_id, 'talent'::text AS kind, b.pkid AS need_id,
       t.name AS label, a.starts_at AS due_at, r.pkid AS release_id, r.expires_at,
       CASE WHEN r.pkid IS NULL THEN 'missing'
            WHEN r.expires_at <= now() THEN 'expired' ELSE 'ok' END AS status
  FROM appointment_talent b
  JOIN appointments a ON a.pkid = b.appointment_id AND a.archived_at IS NULL
  JOIN planned_videos v ON v.pkid = a.video_id AND v.archived_at IS NULL
  JOIN talent t ON t.pkid = b.talent_id
  LEFT JOIN talent_releases r ON r.booking_id = b.pkid AND r.archived_at IS NULL
 WHERE b.archived_at IS NULL
UNION ALL
SELECT n.calendar_id, n.video_id, k.code, n.pkid, n.name, v.finish_at, c.pkid, c.expires_at,
       CASE WHEN c.pkid IS NULL THEN 'missing'
            WHEN c.expires_at <= now() THEN 'expired' ELSE 'ok' END
  FROM clearance_needs n
  JOIN clearance_kinds k ON k.pkid = n.kind_id
  JOIN planned_videos v ON v.pkid = n.video_id AND v.archived_at IS NULL
  LEFT JOIN clearances c ON c.need_id = n.pkid AND c.archived_at IS NULL
 WHERE n.archived_at IS NULL;

-- A video cannot be uploaded (Scheduled) or published while a release it needs is missing or
-- expired. The rule spans several tables, so only a trigger can hold it.
CREATE FUNCTION check_releases() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF (TG_OP = 'INSERT' OR OLD.state_id IS DISTINCT FROM NEW.state_id)
       AND EXISTS (SELECT 1 FROM workflow_states ws
                    WHERE ws.pkid = NEW.state_id AND ws.code IN ('scheduled', 'published'))
       AND EXISTS (SELECT 1 FROM video_releases r
                    WHERE r.video_id = NEW.video_id AND r.status NOT IN ('ok', 'not_needed')) THEN
        RAISE EXCEPTION 'a release this video needs is missing or expired';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER releases_in_hand BEFORE INSERT OR UPDATE OF state_id ON publications
    FOR EACH ROW EXECUTE FUNCTION check_releases();

-- ===== Schedule problems: the conflicts report =====
-- Things a person should look at: a pinned appointment that ends later than its T-minus allows
-- (needed_before, so it also catches one left after the finish), an overdue milestone, a video
-- still in a stage whose deadline has passed, and an asset that is not ready by the time a video
-- needs it. For appointments still to come: a package holding fewer of a model than it needs,
-- packed gear with an open wear or damage report, and packed gear that is no longer Ready
-- (damaged, out for repair, waiting to be cleaned or restocked). Once a shoot has started, gear
-- not yet checked out; once it has ended, gear checked out but not checked back in. A shoot need
-- (food, rented gear, a permit) still in a stage whose T-minus has passed. A person,
-- room or piece of gear booked twice cannot happen (see the exclusion constraints), so it
-- never shows here.
-- A row is a problem once its moment has passed (or, for a late appointment, as soon as it is
-- booked); before that it is a warning. Due dates show up 3 days ahead (guess). The report
-- sorts problems first, then by time: ORDER BY severity = 'problem' DESC, at.
CREATE VIEW schedule_problems AS
SELECT x.*, CASE WHEN x.problem = 'appointment_too_late' OR x.at <= now()
                 THEN 'problem' ELSE 'warning' END AS severity
  FROM (
SELECT v.calendar_id, v.pkid AS video_id, 'appointment_too_late'::text AS problem,
       a.pkid AS item_id, a.name AS label, v.finish_at - a.needed_before AS at
  FROM appointments a JOIN planned_videos v ON v.pkid = a.video_id
 WHERE a.archived_at IS NULL AND v.archived_at IS NULL AND a.done_at IS NULL
   AND a.ends_at > v.finish_at - a.needed_before          -- misses its T-minus
UNION ALL
SELECT e.calendar_id, e.video_id, 'milestone_due', e.item_id, e.label, e.due_at
  FROM calendar_entries e
 WHERE e.kind = 'milestone' AND e.done_at IS NULL AND e.due_at < now() + INTERVAL '3 days'
UNION ALL
SELECT v.calendar_id, v.pkid, 'stage_due', cur.pkid, COALESCE(cur.label, ws.label),
       v.finish_at - cur.due_before
  FROM planned_videos v
  JOIN workflow_state_usage cur ON cur.workflow_id = v.workflow_id AND cur.state_id = v.state_id
  JOIN workflow_states ws ON ws.pkid = cur.state_id
 WHERE v.archived_at IS NULL AND v.finish_at - cur.due_before < now() + INTERVAL '3 days'
UNION ALL
SELECT v.calendar_id, v.pkid, 'asset_due', a.pkid, a.name, v.finish_at - u.needed_before
  FROM (SELECT video_id, asset_id, needed_before FROM video_assets WHERE archived_at IS NULL
        UNION ALL
        SELECT s.video_id, sa.asset_id, sa.needed_before
          FROM segment_assets sa JOIN segments s ON s.pkid = sa.segment_id
         WHERE sa.archived_at IS NULL AND s.archived_at IS NULL) u
  JOIN planned_videos v ON v.pkid = u.video_id
  JOIN assets a ON a.pkid = u.asset_id
  JOIN workflow_states ws ON ws.pkid = a.state_id
 WHERE v.archived_at IS NULL AND a.archived_at IS NULL
   AND ws.code NOT IN ('ready', 'approved', 'not_needed')
   AND v.finish_at - u.needed_before < now() + INTERVAL '3 days'
UNION ALL
SELECT v.calendar_id, v.pkid, 'package_short', pn.pkid,
       p.name || ': ' || m.name || ' ' || got.n || ' of ' || pn.quantity, a.starts_at
  FROM package_needs pn
  JOIN packages p          ON p.pkid = pn.package_id AND p.archived_at IS NULL
  JOIN appointments a      ON a.pkid = p.appointment_id AND a.archived_at IS NULL
  JOIN planned_videos v            ON v.pkid = a.video_id AND v.archived_at IS NULL
  JOIN equipment_models m  ON m.pkid = pn.model_id
  CROSS JOIN LATERAL (SELECT CASE WHEN m.is_tagged             -- pieces packed, or count ticked
           THEN (SELECT count(*) FROM package_items pi JOIN equipment_items i ON i.pkid = pi.item_id
                  WHERE pi.package_id = p.pkid AND pi.archived_at IS NULL AND i.model_id = m.pkid)
           ELSE (SELECT COALESCE(sum(s.quantity), 0) FROM package_supplies s
                  WHERE s.package_id = p.pkid AND s.archived_at IS NULL AND s.model_id = m.pkid)
           END::int AS n) got
 WHERE pn.archived_at IS NULL AND a.ends_at > now() AND got.n < pn.quantity
UNION ALL
SELECT DISTINCT v.calendar_id, v.pkid, 'gear_has_issue', i.pkid,
       m.name || ' #' || i.asset_tag || ': ' || ei.description, a.starts_at
  FROM equipment_issues ei
  JOIN equipment_items i  ON i.pkid = ei.item_id
  JOIN equipment_models m ON m.pkid = i.model_id
  JOIN package_items pi   ON pi.item_id = i.pkid AND pi.archived_at IS NULL
  JOIN packages p         ON p.pkid = pi.package_id AND p.archived_at IS NULL
  JOIN appointments a     ON a.pkid = p.appointment_id AND a.archived_at IS NULL
  JOIN planned_videos v           ON v.pkid = a.video_id AND v.archived_at IS NULL
 WHERE ei.resolved_at IS NULL AND ei.archived_at IS NULL AND a.ends_at > now()
UNION ALL
SELECT v.calendar_id, v.pkid, 'gear_not_ready', i.pkid,
       m.name || ' #' || i.asset_tag || ': ' || ws.label, a.starts_at
  FROM package_items pi
  JOIN equipment_items i  ON i.pkid = pi.item_id
  JOIN equipment_models m ON m.pkid = i.model_id
  JOIN workflow_states ws ON ws.pkid = i.state_id
  JOIN packages p         ON p.pkid = pi.package_id AND p.archived_at IS NULL
  JOIN appointments a     ON a.pkid = p.appointment_id AND a.archived_at IS NULL
  JOIN planned_videos v           ON v.pkid = a.video_id AND v.archived_at IS NULL
 WHERE pi.archived_at IS NULL AND a.starts_at > now() AND ws.code NOT IN ('ready', 'in_use')
UNION ALL
SELECT v.calendar_id, v.pkid,
       CASE WHEN pi.checked_out_at IS NULL THEN 'gear_not_checked_out' ELSE 'gear_not_returned' END,
       i.pkid, m.name || ' #' || i.asset_tag || ': ' || a.name,
       CASE WHEN pi.checked_out_at IS NULL THEN a.starts_at ELSE a.ends_at END
  FROM package_items pi
  JOIN equipment_items i  ON i.pkid = pi.item_id
  JOIN equipment_models m ON m.pkid = i.model_id
  JOIN packages p         ON p.pkid = pi.package_id AND p.archived_at IS NULL
  JOIN appointments a     ON a.pkid = p.appointment_id AND a.archived_at IS NULL
  JOIN planned_videos v           ON v.pkid = a.video_id AND v.archived_at IS NULL
 WHERE pi.archived_at IS NULL AND pi.checked_in_at IS NULL
   AND ((pi.checked_out_at IS NULL AND a.starts_at <= now() AND a.done_at IS NULL)
     OR (pi.checked_out_at IS NOT NULL AND a.ends_at < now()))
UNION ALL
SELECT pt.calendar_id, pt.video_id, 'upload_due', pt.publication_id,
       pt.channel || ': not uploaded yet', pt.upload_by
  FROM publication_times pt
  JOIN videos v ON v.pkid = pt.video_id AND v.archived_at IS NULL
  JOIN workflow_states ws ON ws.pkid = pt.state_id
 WHERE pt.archived_at IS NULL AND ws.code = 'planned'        -- still a draft: not uploaded
   AND pt.upload_by < now() + INTERVAL '3 days'
UNION ALL
SELECT v.calendar_id, v.pkid, 'need_due', n.pkid, n.name || ': ' || COALESCE(cur.label, ws.label),
       a.starts_at + n.needed_offset - cur.due_before
  FROM shoot_needs n
  JOIN appointments a ON a.pkid = n.appointment_id AND a.archived_at IS NULL
  JOIN planned_videos v       ON v.pkid = a.video_id AND v.archived_at IS NULL
  JOIN workflow_state_usage cur ON cur.workflow_id = n.workflow_id AND cur.state_id = n.state_id
  JOIN workflow_states ws ON ws.pkid = cur.state_id
 WHERE n.archived_at IS NULL
   AND a.starts_at + n.needed_offset - cur.due_before < now() + INTERVAL '3 days'
UNION ALL
SELECT r.calendar_id, r.video_id, 'release_missing', r.need_id, r.label || ': no signed release',
       r.due_at
  FROM video_releases r
 WHERE r.status = 'missing' AND r.due_at < now() + INTERVAL '3 days'
UNION ALL
SELECT r.calendar_id, r.video_id, 'release_expiring', r.need_id, r.label || ': release expires',
       r.expires_at
  FROM video_releases r
 WHERE r.expires_at < now() + INTERVAL '30 days'
) x;

-- ===== Effective access, with the days each row is valid =====
-- One row per screen a person can use, where, what they may do there, and when (valid = the
-- overlap of their employment, their group membership and the grant). calendar_id NULL =
-- everywhere; channel_id NULL = the whole calendar. Several rows can cover the same screen and
-- place: a permission holds if any of them gives it. Archived groups, roles, screen rows,
-- calendars and channels give nothing.
CREATE VIEW effective_access AS
SELECT sr.user_id, NULL::uuid AS calendar_id, NULL::uuid AS channel_id, s.code AS screen,
       TRUE AS can_insert, TRUE AS can_modify, TRUE AS can_delete,
       tstzrange(sr.starts_at, sr.ends_at, '[)') * u.employment AS valid
  FROM system_roles sr
  JOIN users u              ON u.pkid = sr.user_id
  CROSS JOIN screens s                                -- admins: every screen, everywhere
 WHERE sr.role = 'admin'
UNION ALL
SELECT sr.user_id, ac.calendar_id, NULL, s.code, FALSE, FALSE, FALSE,
       tstzrange(ac.starts_at, ac.ends_at, '[)') * tstzrange(sr.starts_at, sr.ends_at, '[)')
         * u.employment
  FROM auditor_calendars ac                           -- auditors: view only, on their calendars
  JOIN system_roles sr      ON sr.pkid = ac.system_role_id
  JOIN calendars cal        ON cal.pkid = ac.calendar_id AND cal.archived_at IS NULL
  JOIN users u              ON u.pkid = sr.user_id
  JOIN screens s            ON NOT s.is_company_wide
UNION ALL
SELECT gm.user_id, NULL, NULL, s.code, rp.can_insert, rp.can_modify, rp.can_delete,
       tstzrange(gm.starts_at, gm.ends_at, '[)') * tstzrange(g.starts_at, g.ends_at, '[)')
         * u.employment
  FROM company_grants g
  JOIN groups gr            ON gr.pkid = g.group_id     AND gr.archived_at IS NULL
  JOIN group_members gm     ON gm.group_id = g.group_id
  JOIN roles r              ON r.pkid = g.role_id       AND r.archived_at IS NULL
  JOIN users u              ON u.pkid = gm.user_id
  JOIN role_permissions rp  ON rp.role_id = g.role_id   AND rp.archived_at IS NULL
  JOIN screens s            ON s.pkid = rp.screen_id
UNION ALL
SELECT gm.user_id, g.calendar_id, NULL, s.code, rp.can_insert, rp.can_modify, rp.can_delete,
       tstzrange(gm.starts_at, gm.ends_at, '[)') * tstzrange(g.starts_at, g.ends_at, '[)')
         * u.employment
  FROM calendar_grants g
  JOIN groups gr            ON gr.pkid = g.group_id     AND gr.archived_at IS NULL
  JOIN group_members gm     ON gm.group_id = g.group_id
  JOIN roles r              ON r.pkid = g.role_id       AND r.archived_at IS NULL
  JOIN calendars cal        ON cal.pkid = g.calendar_id AND cal.archived_at IS NULL
  JOIN users u              ON u.pkid = gm.user_id
  JOIN role_permissions rp  ON rp.role_id = g.role_id   AND rp.archived_at IS NULL
  JOIN screens s            ON s.pkid = rp.screen_id    AND NOT s.is_company_wide
UNION ALL
SELECT gm.user_id, g.calendar_id, g.channel_id, s.code, rp.can_insert, rp.can_modify, rp.can_delete,
       tstzrange(gm.starts_at, gm.ends_at, '[)') * tstzrange(g.starts_at, g.ends_at, '[)')
         * u.employment
  FROM channel_grants g
  JOIN groups gr            ON gr.pkid = g.group_id     AND gr.archived_at IS NULL
  JOIN group_members gm     ON gm.group_id = g.group_id
  JOIN roles r              ON r.pkid = g.role_id       AND r.archived_at IS NULL
  JOIN calendars cal        ON cal.pkid = g.calendar_id AND cal.archived_at IS NULL
  JOIN channels ch          ON ch.pkid = g.channel_id   AND ch.archived_at IS NULL
  JOIN users u              ON u.pkid = gm.user_id
  JOIN role_permissions rp  ON rp.role_id = g.role_id   AND rp.archived_at IS NULL
  JOIN screens s            ON s.pkid = rp.screen_id    AND NOT s.is_company_wide;

-- Lookups: every foreign key column is indexed (Postgres does not do this by itself);
-- normal pages only read live rows, so most indexes skip archived ones. The lookup tables
-- are a few rows each, so their own foreign keys need no index.
CREATE INDEX ON system_roles      (user_id);
CREATE INDEX ON group_members     (user_id);
CREATE INDEX ON company_grants    (group_id);
CREATE INDEX ON calendar_grants   (group_id);
CREATE INDEX ON calendar_grants   (calendar_id);
CREATE INDEX ON channel_grants    (group_id);
CREATE INDEX ON channel_grants    (channel_id);
CREATE INDEX ON videos            (calendar_id, state_id)     WHERE archived_at IS NULL;
CREATE INDEX ON videos            (calendar_id, release_local) WHERE archived_at IS NULL;
CREATE INDEX ON segments          (video_id)                  WHERE archived_at IS NULL;
CREATE INDEX ON assets            (calendar_id, state_id)     WHERE archived_at IS NULL;
CREATE INDEX ON video_assets      (asset_id);                 -- 'what uses this asset?'
CREATE INDEX ON segment_assets    (asset_id);
CREATE INDEX ON publications      (channel_id, state_id)      WHERE archived_at IS NULL;
CREATE INDEX ON publications      (video_id);
CREATE INDEX ON milestones        (video_id)                  WHERE archived_at IS NULL;
CREATE INDEX ON appointments      (video_id)                  WHERE archived_at IS NULL;
CREATE INDEX ON appointment_resources (resource_id);
CREATE INDEX ON crew_members (user_id);
CREATE INDEX ON package_items (item_id);
CREATE INDEX ON equipment_contents (container_id);
CREATE INDEX ON equipment_items (storage_location_id);
CREATE INDEX ON rental_items (need_id);
CREATE INDEX ON auditor_calendars (system_role_id);
CREATE INDEX ON channels (follows_channel_id) WHERE follows_channel_id IS NOT NULL;
CREATE INDEX ON shoot_needs (vendor_id) WHERE vendor_id IS NOT NULL;
CREATE INDEX ON appointment_talent (talent_id);
CREATE INDEX ON clearance_needs (video_id);
```

A typical read, listing the videos the logged-in user may see on the calendar:

```sql
SELECT v.pkid, v.working_title, v.state_id, v.finish_at
  FROM videos v
 WHERE v.calendar_id = $1
   AND v.archived_at IS NULL                     -- normal pages skip archived rows
   AND EXISTS (SELECT 1 FROM effective_access ea
                WHERE ea.user_id = $2            -- from AuthSession, never from the request
                  AND ea.valid @> now()          -- right now
                  AND (ea.calendar_id IS NULL    -- a company-wide role, or one on this
                       OR (ea.calendar_id = v.calendar_id AND ea.channel_id IS NULL))  -- calendar
                  AND ea.screen = 'videos');     -- having the row is view; editing adds can_modify
```

### Report: what uses this asset?

Because videos share assets, the asset page has a **Where used** report. It lists every video, and the segment if one is named, that uses the asset, with the video's stage and when the asset is needed for it. Archived uses are hidden unless the viewer ticks "include archived", which is how someone can check whether a logo or a licensed track is still in use before replacing it or letting the licence lapse. The index on `video_assets (asset_id)` makes this a quick lookup, and the same calendar access check as every other page applies.

```sql
SELECT v.pkid AS video_id, v.working_title, NULL AS segment, va.notes,
       v.finish_at - va.needed_before AS needed_by,
       (va.archived_at IS NOT NULL OR v.archived_at IS NOT NULL) AS archived
  FROM video_assets va
  JOIN planned_videos v ON v.pkid = va.video_id
 WHERE va.asset_id = $1
   AND va.calendar_id = ANY($2)          -- calendars the user may read videos in, right now
   AND ($3 OR (va.archived_at IS NULL AND v.archived_at IS NULL))   -- $3 = include archived
UNION ALL
SELECT v.pkid, v.working_title, s.title, sa.notes,
       v.finish_at - sa.needed_before,
       (sa.archived_at IS NOT NULL OR s.archived_at IS NOT NULL OR v.archived_at IS NOT NULL)
  FROM segment_assets sa
  JOIN segments s ON s.pkid = sa.segment_id
  JOIN planned_videos v   ON v.pkid = s.video_id
 WHERE sa.asset_id = $1
   AND sa.calendar_id = ANY($2)
   AND ($3 OR (sa.archived_at IS NULL AND s.archived_at IS NULL AND v.archived_at IS NULL))
 ORDER BY needed_by, working_title;
```

### Planning around the release

Every video has one stored plan date, its **release** (`release_local`, T-0): the moment it goes live on its series' **primary channel**, kept as a local date and clock time on the series' clock (its time zone). UTC is worked out from it when needed, the way calendar apps store a recurring meeting, so a 10:00 release stays at 10:00 across daylight saving, and if a country changes its clock rules the release follows the new rules. It is the date the whole plan aims at. Each channel also has an **upload lead**, how long before going live the video must be uploaded there (YouTube 2 days, say), so the video's **finish** is the earliest upload deadline over the channels it goes to. The `planned_videos` view works it out; nothing else is stored, and everything on the calendar is counted from these two moments.

- **Milestones count back.** A milestone stores how long before finish it is due, such as "Script locked, 10 days before". Its date on screen is the finish date minus that.
- **Assets count back from each use.** A video or segment that uses an asset says how long before finish it needs it. An asset shared by several videos is needed by the earliest of those moments, which the Where used report shows.
- **Go-live counts forward.** Each follower channel has one delay after its primary's releases (channels.follow\_delay), the same for every episode of every series on that primary, so the primary goes out at the release and Facebook, say, a day later. No channel stores a date of its own, so a series stays in step across its channels with nothing to sync; to release one episode at another time, move its release. The delay is counted on the series' clock, so "a day later" keeps its clock time even across a clock change (23 or 25 hours); a follower aimed at another country can be an hour off its usual local time there for a few weeks a year. Channels have no time zone. A video can be published only on its primary and that primary's followers, and a follower cannot follow another follower.
- **Move the release and everything moves.** No other plan date is stored, so nothing can be left behind. The `calendar_entries` view works out the dates for the calendar, including each channel's upload deadline. Uploading is the finish line: a publication moves to Scheduled (the Uploaded step) once it is on the platform and set to go live, and one still in Draft by its channel's upload deadline shows on the problems report.
- **What happened stays put.** A milestone's done time and a publication's published time are facts and never move.
- **Even a pitch has a release date.** It means "if we make this, when would it go out", which also shows how soon a decision is needed.

**Stages have deadlines too.** Each video stage carries a T-minus, such as "Pre-production done 14 days before finish", so the calendar shows when every remaining step of a video is due and flags the ones running late. The deadlines belong to the workflow version, so a Short workflow can run on a tighter clock than long-form. The seed data holds first guesses for both, and changing them means publishing a new version, not a code change.

Fixed appointments, such as a shoot booked with a guest, are the exception: they stay pinned to their real time (see Appointments, crews and problems below).

### Series cadences and slots

A series owns its **time zone**, and runs from a **start** to an optional **end**. It can have one or more **cadences**: release rules typed in plain English, each with the video template its slots start from. "Every Monday at 10:00", "every other Friday at 6pm", "Tuesdays and Thursdays at 10:00", "the first and third Wednesday of the month at 18:00", "the 1st and 15th of every month at 8:30", "the last day of the month at 23:00" and "every 2 days at 19:15" all read. The app says each rule back in its own words ("The first and third Wednesday of every month at 18:00") so people can check it was read right, and refuses anything it can't place, saying what it understood, rather than guessing. A rule is stored as the parts of an iCalendar RRULE, never as text to re-read. Rules count on the series' clock, so 10:00 stays 10:00 when the clocks change, and "every other week" counts from the series' start.

Several cadences let one series vary: Mondays from the interview template and Fridays from the roundup template. When two rules land on the same clock time (every Monday, and the first Monday of the month) it is one slot, from the narrower rule, so the first Monday can be special.

How many episodes a series has is worked out from its cadences between its start and end (`series_planned_count`), never stored, so it can never disagree with the rules. An open-ended series has no count.

When you create a series, or later, the app lays out **slots**: with an end, every one up to it; otherwise the number you ask for. Each is an ordinary video: "Episode 1", "Episode 2" and so on, in its template's workflow's first stage, with its release at the next date the rules give, filled from its cadence's template. So it has a release date from the start, its stages and milestones count back from it, and it shows on the calendar at once.

After that the slots are just rows. Moving one episode's release moves only that episode and everything tied to it; the screen also offers "move this and every later episode" for when the whole run slips. Adding or retiring a cadence never rewrites existing slots; it only sets the dates of slots added later.

```sql
-- The clock times a rule gives from `from_local` up to `to_local`, counted from `anchor_local`.
CREATE FUNCTION cadence_dates(frequency TEXT, every INT, weekdays INT[], places INT[],
                              month_days INT[], release_time INTERVAL, anchor_local TIMESTAMP,
                              from_local TIMESTAMP, to_local TIMESTAMP) RETURNS SETOF TIMESTAMP ...;

-- Every slot a series' live cadences give from `from_local` (to its end, or 50 years), with the
-- template each starts from, in order. Callers that want the next N add LIMIT.
CREATE FUNCTION series_slots(series_id UUID, from_local TIMESTAMP, to_local TIMESTAMP)
RETURNS TABLE (release_local TIMESTAMP, video_template_id UUID, cadence_id UUID) ...;

-- How many episodes the cadences plan from the series' start to its end; NULL with no end.
CREATE FUNCTION series_planned_count(series_id UUID) RETURNS BIGINT ...;
```

New series are made with a wizard: pick a series template or start blank, name the series, pick its primary channel, time zone, start and optional end, give up to three cadences each with its template (the series template fills in any left empty), then review the rules as read and the laid-out dates and confirm. On confirm, one transaction creates the series, its cadences and every slot video, copying each slot's segments, asset links, milestones and publications from its template. That copy happens once, at creation; later edits to a template do not change the episodes, and more slots added later go through the same step.

### Appointments, crews and problems

Some things happen at a fixed time and must not move with the release: a shoot booked with a guest, a studio slot, an interview. These are **appointments**, kept apart from milestones. An appointment has a real start and end and stays put, while a milestone counts back from the finish.

- **Appointments still have a T-minus.** Each one says how long before the finish it must be over (`needed_before`), such as a shoot that must wrap 10 days before finish so editing has time. The appointment doesn't move, but its deadline does, so a release moved earlier can leave it too late.
- **Crews are made of people, and people are users.** A **crew** (Crew A) is a named team; membership is dated and stays inside each person's employment, like group membership. Booking a crew onto an appointment books each person on it at that moment, so everyone can see and report on their own appointments. A member marked as crew lead also sees every booking of the people on that crew.
- **Nobody can be in two time slots at once.** The database refuses any booking of a person whose time overlaps another of their bookings, even when they are on two crews. That covers moving an appointment into a clash and bringing back an archived one. A person also can't be booked outside their employment, so ending someone with bookings still ahead is refused until those bookings are archived.
- **Studios and rooms are resources,** booked the same way and with the same rule. Locations don't clash: a crew can work at several locations in a day, and a location can host several shoots, even at once. Crews and resources are company-wide, because they can work for several calendars.
- **Shoot needs count back from the shoot, not the finish.** Everything a shoot needs that someone has to arrange is one **shoot need** under its appointment: food, rented gear, an outside location, a permit, transport and parking, hair and makeup, props, the call sheet. Each has a need type (a workflow subtype, so a new one is a row), a name, Markdown details, the vendor if there is one (picked from the company's vendor list; typing a new name adds it), and an order, booking or permit number. It is due at the shoot's start plus an offset (`'4 hours'` for lunch, `'0'` for call time), and it can never be due after the shoot ends. Rooms the company owns are still booked as resources.
- **Each need runs a workflow with T-minus stages.** Standard (Needed, Requested, Confirmed) fits most needs, Food runs Needed, Ordered or shopping, Ready, Rental runs Needed, Booked, Picked up, Returned, and Permit runs Needed, Applied, Approved, In hand; any of them can be Cancelled. Every stage has its own deadline counted back from when the need is due: order food 2 days ahead and have it ready 30 minutes before, book a rental 7 days ahead, apply for a permit 3 weeks ahead and have it approved a week before, pick it up the day before, and return it a day after (a negative T-minus). Each need type is offered only the workflows tagged for it, and the database refuses any other, so a food need can only run on a workflow tagged for food. A type can have several workflows (catered or cooked food), and one workflow can serve several types; deadlines change by publishing a new version. Every remaining deadline shows on the calendar and moves with the shoot.
- **Rented gear is tracked like our own, and food is just another need.** Each rented piece is entered as an equipment item and gets an asset tag sticker, so it is packed, scanned out and scanned back in like company gear. A rented item can only hang off a need of the rental type, and returning the hire archives those items. Food is a need of the food type, cooked in-house (no vendor) or catered, with the menu, dietary notes and a shopping list with checkboxes in its details.
- **The problems report** (`schedule_problems`) lists what needs a person's attention: an appointment that ends later than its T-minus allows (including one now after the finish), an overdue milestone, a video still in a stage whose deadline has passed, and an asset that isn't ready when a video needs it. Each row points to its video, so someone can move the appointment, the finish date, or both. It also lists any shoot need still in a stage whose T-minus has passed, such as food not yet ordered or a rental not yet returned. It also lists a publication still in Draft by its channel's upload deadline, a release a video needs that is still missing (due when the shoot starts for talent, at the finish for a clearance), and a signed release that expires within 30 days (guess). Each row is a warning while its moment is up to 3 days ahead (guess) and a problem once it has passed; an appointment that ends too late is a problem as soon as it is booked. The report lists problems first, then warnings, each in time order, coloured by severity (Q37).

```sql
-- Book crew $2 onto appointment $1: everyone on the crew when the appointment starts.
-- The exclusion constraint refuses the whole insert if any member is already booked then.
INSERT INTO appointment_people (appointment_id, user_id, period, appointment_live, employment)
SELECT a.pkid, u.pkid, a.period, a.is_live, u.employment
  FROM appointments a
  JOIN crew_members cm ON cm.crew_id = $2
                      AND tstzrange(cm.starts_at, cm.ends_at, '[)') @> a.starts_at
  JOIN users u ON u.pkid = cm.user_id
 WHERE a.pkid = $1
ON CONFLICT (appointment_id, user_id) WHERE archived_at IS NULL DO NOTHING;
-- (skips only people already on this appointment; a clash elsewhere still fails the insert)
```

```sql
-- My appointments: the signed-in user's bookings from $2 on, in time order.
SELECT a.pkid, a.name, a.starts_at, a.ends_at, a.location, a.done_at
  FROM appointment_people ap
  JOIN appointments a ON a.pkid = ap.appointment_id
  JOIN videos v       ON v.pkid = a.video_id AND v.archived_at IS NULL
 WHERE ap.user_id = $1 AND ap.archived_at IS NULL AND a.archived_at IS NULL
   AND a.ends_at >= $2
 ORDER BY a.starts_at;
```

```sql
-- Crew lead's page: bookings of everyone on the crews user $1 leads right now, from $2 on.
SELECT DISTINCT u.display_name, a.pkid, a.name, a.starts_at, a.ends_at, a.location
  FROM crew_members lead
  JOIN crew_members cm       ON cm.crew_id = lead.crew_id
                            AND tstzrange(cm.starts_at, cm.ends_at, '[)') @> now()
  JOIN users u               ON u.pkid = cm.user_id
  JOIN appointment_people ap ON ap.user_id = cm.user_id AND ap.archived_at IS NULL
  JOIN appointments a        ON a.pkid = ap.appointment_id AND a.archived_at IS NULL
  JOIN videos v              ON v.pkid = a.video_id AND v.archived_at IS NULL
 WHERE lead.user_id = $1 AND lead.is_lead
   AND tstzrange(lead.starts_at, lead.ends_at, '[)') @> now()
   AND a.ends_at >= $2
 ORDER BY a.starts_at, u.display_name;
```

### Talent and releases

A video may only show people, places and work it has permission to show, so its releases are deliverables like its assets: it cannot go out until they are in hand.

- **Talent are not users.** Actors, models, guests and extras are kept once for the whole company in `talent`, with contact details in Markdown. Contact details are personal data, so the list sits behind its own company-wide Talent screen, and only roles given that screen see it.
- **A release belongs to the person or the place.** One signed talent release (`talent_releases`) covers every shoot and video that person is in until it expires, and a location release (`location_releases`) does the same for a place. A row exists only once it is signed, so it always has a signed copy (a file on the NAS, a link, or both) and a date, and an expiry, if any, must come after signing.
- **Footage carries its people and place.** Footage says where it came from: a shoot (whose booked people and location come with it), people and a place named by hand (`asset_talent`, `assets.location_id`), or that nothing in it needs a release. A video that uses it needs those releases too.
- **Clearances are listed on the video.** A content clearance (such as a passage read from a book) is a need on the video (`clearance_needs`), met by one signed clearance (`clearances`) with its holder, what it covers, the signed copy, the date signed and any expiry. A location can be listed by hand as well; the place's own release meets it.
- **One list of what a video needs.** The `video_releases` view works it out: everyone booked on the video's shoots or in footage it uses, every place it shoots or whose footage it uses, and its listed clearances, each missing, expired or ok, or not needed for a place marked as needing no release.
- **No release, no upload.** The database refuses to set a publication to Scheduled or Published while any of the video's releases is missing or expired. No constraint can look across those tables, so this is a trigger, the sixth named in the design rule.
- **The problems report warns ahead.** A missing release shows as a warning from 3 days before it is due (a shoot tomorrow with someone unsigned) and as a problem once due; a signed release shows as a warning from 30 days before it expires and a problem once expired (both guesses).

### Equipment and packages

Gear is tracked piece by piece, because there may be several of the same camera and each one wears out or breaks on its own.

- **Models and items.** A **model** is a kind of gear (Sony FX3); an **item** is one piece of it. The system gives every item its own asset tag number to print on a labeler and stick on the gear, so nobody has to find the maker's serial number (which can still be recorded, and can't repeat within a model). Tags are never reused, even after an item is retired. Each item can also have a storage location (Gear room, shelf B3), where it is kept between jobs. A piece that lives inside something else, such as a battery on its camera or a lens in its bag, can leave it empty: it is kept wherever its holder is kept, and the item page shows the whole path, such as Cage 2 > Crate A > Bag A.
- **Package templates are kit lists** for a kind of job, such as "Interview kit: 2 × Sony FX3, 1 × Rode NTG5". They name models, not serial numbers, so the same gear can be repacked into different packages for different kinds of work.
- **A package is one crate for one appointment.** Packing from a template copies its list into the package's needs, which can then be changed. A video template can bring its kits along, so a new video already lists the kits its shoots will need. Then real items are packed against it. The checklist lives on screen: ticking an item as it goes in the crate records when (and the audit log records who), so anyone can see how far packing has got. It also prints for the crate: each model, how many are needed, and the asset tags packed, with a box to tick.
- **Gear can't be in two places at once.** An item can't be in two packages whose appointments overlap in time. Moving an appointment into a clash or bringing back an archived package is refused too. Archiving a package or its appointment unpacks the gear.
- **History and damage.** Every package an item was in stays on record, so you can see where it went, and wear or damage is logged as an issue on the item. The problems report flags a package that is short of what it needs, and packed gear with an open issue, for appointments still to come.

* **Check out and check in.** Every packed item is scanned out by its asset tag when the crate leaves for the shoot and scanned back in afterwards; the database won't let an item be checked out before it is packed, or checked in before it was checked out, and the audit log records who did each. The problems report flags gear not yet checked out once a shoot has started, and gear checked out but not back once it has ended, naming the shoot, so nothing goes missing without a trace. An item that doesn't come back is moved to Missing. Scanning a crate or case covers everything in it, so check-in shows its contents ticked and the person unticks whatever isn't there.

- **Gear has a workflow.** Each item is Ready, Out on a job, Needs cleaning, Needs restocking (reusables replaced), Damaged, or Out for repair, and moves only along the allowed steps, just like videos. Damage is flagged by moving the item to Damaged and logging what happened as an issue; gear that doesn't come back from a shoot goes to Missing until it is found. The gear workflow is versioned and editable like the others.
- **Only Ready gear can be packed.** The database refuses to pack an item in any other state, so a kit can't be booked while any of its gear is damaged, dirty or out for repair. Gear that breaks after it was packed stays packed and shows on the problems report as not ready.
- **Kits are persistent.** A **kit** is a real crate, such as Interview kit A, that keeps its gear between jobs. It names the kit list it should hold. The crate is itself a tagged item, and the kit is whatever is inside it now, cases and all; moving gear to another crate is a repack with a history. Booking a kit for an appointment makes a package from it in one step: the kit list becomes the needs, and the crate with everything in it is packed.

* **Accessories and nesting.** Gear has all sorts of bits that go with it. Every model has a **kind**: crate, case or bag, gear, accessory, or consumable. Tagged pieces can sit inside or attach to another piece: a battery and lens on a camera, the camera in its bag, the bag in a crate. Each piece is in one place at a time, and the record is dated, so its history shows. Each kind has a rank, and a piece can only go into one of lower rank (a crate holds a case, a case holds a camera, a camera holds its battery). Ranks only go up along a chain, so the database can't record anything inside itself, however deep, without needing a trigger. Packing a case packs everything in it, each piece still booked, checked out and missed on its own; scanning the case covers them all at once.
* **Consumables are counted.** Batteries, tape and gels have no asset tag. They are lines on the kit list (4 × AA) that are ticked with how many went in. They are used up, so they are not checked back in; the crate goes to Needs restocking instead. The database refuses a tagged model as a consumable line, and refuses an asset tag on a consumable.

```sql
-- Pack from template: copy package template $2's kit list into new package $1.
INSERT INTO package_needs (package_id, model_id, quantity)
SELECT $1, model_id, quantity
  FROM package_template_items
 WHERE package_template_id = $2 AND archived_at IS NULL;
```

```sql
-- Crate checklist for package $1, on screen or printed: each needed model with how many, then
-- the asset tags packed against it and what each sits in, so a case's contents print under it.
-- Gear packed beyond the list shows with needed = 0. Consumables show the count ticked.
SELECT m.name AS model, COALESCE(n.quantity, 0) AS needed,
       i.asset_tag, i.nickname, inside.asset_tag AS inside_tag, pi.packed_at,
       pi.checked_out_at, pi.checked_in_at, s.quantity AS supplies_packed
  FROM (SELECT model_id, quantity FROM package_needs WHERE package_id = $1 AND archived_at IS NULL) n
  FULL JOIN (SELECT pi.*, i.model_id FROM package_items pi
               JOIN equipment_items i ON i.pkid = pi.item_id
              WHERE pi.package_id = $1 AND pi.archived_at IS NULL) pi ON pi.model_id = n.model_id
  JOIN equipment_models m ON m.pkid = COALESCE(n.model_id, pi.model_id)
  LEFT JOIN equipment_items i ON i.pkid = pi.item_id
  LEFT JOIN equipment_contents c ON c.item_id = i.pkid AND c.added_at <= now()
                                AND (c.removed_at IS NULL OR c.removed_at > now())
  LEFT JOIN equipment_items inside ON inside.pkid = c.container_id
  LEFT JOIN package_supplies s ON s.package_id = $1 AND s.model_id = m.pkid AND s.archived_at IS NULL
 ORDER BY m.name, i.asset_tag;
```

```sql
-- Book kit $2 onto new package $1, in one statement: record the booking, copy the kit list into
-- the package's needs, and pack the crate with everything inside it now, cases and all. If any
-- piece is not Ready, the trigger refuses the whole statement.
WITH RECURSIVE b AS (
    INSERT INTO kit_bookings (package_id, kit_id) VALUES ($1, $2) RETURNING package_id, kit_id
), n AS (
    INSERT INTO package_needs (package_id, model_id, quantity)
    SELECT b.package_id, ti.model_id, ti.quantity
      FROM b JOIN kits k ON k.pkid = b.kit_id
      JOIN package_template_items ti ON ti.package_template_id = k.package_template_id
                                    AND ti.archived_at IS NULL
), tree AS (
    SELECT k.container_id AS item_id FROM b JOIN kits k ON k.pkid = b.kit_id
    UNION ALL
    SELECT c.item_id FROM tree t
      JOIN equipment_contents c ON c.container_id = t.item_id AND c.added_at <= now()
                               AND (c.removed_at IS NULL OR c.removed_at > now())
)
INSERT INTO package_items (package_id, item_id, period, package_live)
SELECT p.pkid, t.item_id, p.period, p.is_live
  FROM b JOIN packages p ON p.pkid = b.package_id
 CROSS JOIN tree t;
```

```sql
-- Pack item $2 into package $1 with everything inside or attached to it now: a case brings its
-- gear, a camera brings its battery and lens.
WITH RECURSIVE tree AS (
    SELECT $2::uuid AS item_id
    UNION ALL
    SELECT c.item_id FROM tree t
      JOIN equipment_contents c ON c.container_id = t.item_id AND c.added_at <= now()
                               AND (c.removed_at IS NULL OR c.removed_at > now())
)
INSERT INTO package_items (package_id, item_id, period, package_live, packed_at)
SELECT p.pkid, t.item_id, p.period, p.is_live, now()
  FROM packages p CROSS JOIN tree t
 WHERE p.pkid = $1;
```

```sql
-- Scan case $2 back in for package $1: it and its contents are checked in in one go, except the
-- asset tags in $3 that the person unticked as not there. Those stay out and go on the report.
-- Checking out is the same statement with checked_out_at.
WITH RECURSIVE tree AS (
    SELECT $2::uuid AS item_id
    UNION ALL
    SELECT c.item_id FROM tree t
      JOIN equipment_contents c ON c.container_id = t.item_id AND c.added_at <= now()
                               AND (c.removed_at IS NULL OR c.removed_at > now())
)
UPDATE package_items pi SET checked_in_at = now()
  FROM tree t JOIN equipment_items i ON i.pkid = t.item_id
 WHERE pi.package_id = $1 AND pi.item_id = t.item_id AND pi.archived_at IS NULL
   AND pi.checked_out_at IS NOT NULL AND pi.checked_in_at IS NULL
   AND i.asset_tag <> ALL ($3::bigint[]);
```

```sql
-- Where has item $1 been? Its packing history, newest first, with each appointment and video.
SELECT a.starts_at, a.ends_at, a.name AS appointment, a.location, v.working_title,
       p.name AS package, pi.checked_out_at, pi.checked_in_at
  FROM package_items pi
  JOIN packages p     ON p.pkid = pi.package_id
  JOIN appointments a ON a.pkid = p.appointment_id
  JOIN videos v       ON v.pkid = a.video_id
 WHERE pi.item_id = $1
 ORDER BY a.starts_at DESC;
```

```sql
-- Where is item $1 kept? Its own storage location, or else that of the nearest thing holding
-- it now (a battery on a camera in a bag on shelf B3 is kept on shelf B3). The path shows what
-- it sits in, so the label reads 'Shelf B3 > Bag A > Camera B'.
WITH RECURSIVE up AS (
    SELECT i.pkid, i.storage_location_id, 0 AS depth, ARRAY[]::text[] AS path
      FROM equipment_items i WHERE i.pkid = $1
    UNION ALL
    SELECT h.pkid, h.storage_location_id, up.depth + 1,
           COALESCE(h.nickname, '#' || h.asset_tag) || up.path
      FROM up
      JOIN equipment_contents c ON c.item_id = up.pkid AND c.added_at <= now()
                               AND (c.removed_at IS NULL OR c.removed_at > now())
      JOIN equipment_items h ON h.pkid = c.container_id
     WHERE up.storage_location_id IS NULL
)
SELECT sl.name AS kept_at, array_to_string(up.path, ' > ') AS inside
  FROM up LEFT JOIN storage_locations sl ON sl.pkid = up.storage_location_id
 ORDER BY (up.storage_location_id IS NULL), up.depth
 LIMIT 1;
```

### Templates

Work is often made to the same pattern, so a calendar keeps **templates** for the things made most often: videos, segments, series and publishing settings.

- **Video templates** hold format, brief and script, a rundown of library segments, the assets the video always uses, milestones timed before finish and publishing defaults.
- **Segment templates** sit on their own in the calendar's segment library ("Standard intro", "Sponsor read"). You can drop one into any video, and video templates build their rundown from them. Each carries its script, running time and the assets it always uses.
- **Publishing defaults** are part of a video template: one row per channel the video should go to, its visibility, and standard title, description and tags. Channels left out start as Skipped.
- **Series templates** start a new show or season with its description and the video template its episodes start from.
- **Save as template.** From any video, the app copies its segments, asset links, milestones and publications into a new template. Dates are already offsets from the release, so nothing needs converting.
- **New video from template.** You give the new video a release date, and the app copies everything in, with every date counted from it.
- **No link afterwards.** Editing a template never changes videos already made from it. The audit log records which template a video started from.
- **Can't be published by mistake.** Templates live in their own tables with no workflow state or publications, so the database cannot schedule one.
- **Access.** Templates belong to a calendar and have their own Templates screen, so a role can let someone use templates without letting them edit them.

**Editor project files.** A segment, and a segment template, can carry a link to its editing project (`project_url`), such as a Kdenlive project (a .kdenlive file) kept next to the footage, and a new video made from a template copies the link. The file itself stays with the footage (Q28). The project the app uses is the video's own (`videos.project_path`): the starter project it makes, or one an editor points it at.

### Can this user do this, right now?

Every request answers one question before it acts: may the signed-in user do this (view, insert, modify or delete) on this screen, here, right now? If yes, the action runs and the triggers log it in the same transaction. If no, the app returns 403 (refusals are not logged for now, Q20).

1. On each request, check the user's employment (`started_at` to `ended_at`) covers the current moment. If not, end the session.
2. Load the user's current access once per request: `SELECT calendar_id, channel_id, screen, bool_or(can_insert), bool_or(can_modify), bool_or(can_delete) FROM effective_access WHERE user_id = $1 AND valid @> now() GROUP BY 1, 2, 3`. For a normal person that is tens of rows, found through the `user_id` indexes on `system_roles` and `group_members`.
3. Keep those rows in the request as a small map. Each `require_access(...)` check is then a lookup in memory, with no extra query.
4. List pages put the same rule in SQL (for example `calendar_id = ANY($readable_calendars)`), so rows a user cannot see are never loaded.
5. Nothing is cached between requests, so an ended role, membership or user stops working on the very next click.

Performance: my estimate is one extra indexed query of well under a millisecond per request at company scale (hundreds of users, dozens of calendars and groups). That is a guess to confirm with a load test. If it ever shows up in profiles, the next step is a per-user cache cleared whenever grants, memberships or roles change.

Composite foreign keys close the cross-parent gaps natively: a video or segment can only use an asset from its own calendar, a segment only belongs to a video on its calendar, a video only at a series on its calendar, a publication only at a channel on its video's calendar, and every dated role, membership and booking only inside the person's employment.

## Accounts and sign-in

Only admins create users; there is no sign-up page. People sign in with a login name an admin assigns, not their email. Emails are only for notifications, so two users may share one.

### Account attributes

| Attribute | Column | Meaning |
| --- | --- | --- |
| Login name | `login_name` | Assigned by an admin. Unique among users whose employment periods overlap. |
| Display name | `display_name` | The name shown in the app and the audit log. |
| Email | `email` | Optional, for notifications only. Duplicates allowed. |
| Password | `password_hash` | One per user: an Argon2id one-way hash in PHC format, carrying its own random 16-byte salt, new each time the password is set. The database accepts only that format. Empty until a password is set. |
| Login account | `can_login` | Off for people tracked in the app who never sign in, such as an outside voice-over artist. They can have no password. |
| Must change password | `must_change_password` | Forces a new password at next sign-in. On for every new user and after every admin reset. |
| Locked | `locked_at`, `locked_reason` | Set by an admin. Blocks sign-in until an admin clears it. |
| Temporary lockout | `failed_logins`, `locked_until` | After 5 wrong passwords in a row, sign-in is refused for 15 minutes; it clears itself, and an admin can clear it sooner (Q25). |
| Password changed | `password_changed_at` | When the password was last set. Passwords do not expire; they change only when the person chooses or an admin resets them. |
| Last sign-in | `last_login_at` | A convenience copy; the audit log is the real record. |
| Two-factor | `totp_secret_enc` | Authenticator-app secret, encrypted with a key kept outside the database; totp\_confirmed\_at is set once a first code checks out, and from then on sign-in asks for a code. Required for admins, who are sent to set it up at sign-in; anyone else can turn it on from their settings page (Q17). This is the only secret the server must be able to decrypt, because it needs it to check codes; it is not a password. |
| Employment | `started_at`, `ended_at` | One stretch with the company. For someone known to be leaving, an admin sets ended\_at ahead of time (for example 5:00 PM on their last day) and the account stops working by itself at that moment; nobody has to remember to lock it. |
| Time zone | `time_zone_id` | How every time is shown to this person. The admin who creates the user picks a starting zone (the form defaults to the instance's home zone), and the user can change it any time on their own settings page. Only real zones from the time\_zones list can be stored. |

### How sign-in decides

Sign-in succeeds only when all of these hold: the login name matches a user whose period covers the current moment, `can_login` is on, the account is not locked or in a lockout, and the password verifies against the hash, followed by a code from the authenticator app when two-factor is on. Every failure shows the same message ("Login name or password is wrong") and is logged with its real reason. A success resets `failed_logins`, issues a new session id and, if `must_change_password` is on, allows nothing but the change-password page.

### Passwords

- Hashed with Argon2id through the `password-auth` crate the repo already uses. Argon2id is a one-way password hash built to be slow and memory-hungry, so guessing is expensive even with stolen hashes; it is the first choice of OWASP, unlike fast hashes such as MD5 or SHA-256. We write no cryptography ourselves: password-auth is a thin wrapper from the RustCrypto project around its argon2 crate, which generates the salt from the operating system's secure random source, does the hashing, and checks passwords in constant time. The app only calls generate\_hash and verify\_password. If an SSL library is preferred, OpenSSL 3.2 and later also provides Argon2id through the openssl crate, and its output fits the same column and check (Q43). Each user has one hash, in users.password\_hash. Its salt is 16 random bytes, made fresh every time the password is set, so two people with the same password still get different hashes. The salt is stored inside the hash string itself ($argon2id$v=19$m=19456,t=2,p=1$\<salt>$\<hash>), which is the standard PHC format: there is no separate salt column to keep in step, and checking a password reads the salt back out of the string. The database refuses anything else in that column, such as a plain password, a fast or unsalted hash, another algorithm, or Argon2id set cheaper than 19 MiB of memory and 2 passes (the OWASP minimum, and the crate's default). Nothing reversible is ever stored, and passwords never appear in logs or the audit log.
- Decent passwords are enforced on every set or change, following NIST SP 800-63B: at least 12 characters and at most 128; any characters including spaces, so passphrases work; no forced mix of symbols and digits; refused if it appears in a list of known-breached passwords, contains the login name or display name, or scores below 3 of 4 on the zxcvbn strength check (guess on the thresholds). The form says which rule failed. Passwords never expire.
- An admin reset generates a random temporary password, shows it to the admin once, stores only its hash, turns on `must_change_password` and ends the user's open sessions.
- Self-service reset by email is left out for now, since emails are not unique (Q24).

### The first admin

The migration that creates the tables also creates one admin user, `admin`, with no password, so nobody can sign in yet. Running `media-calendar-manager bootstrap-admin` once on the server then sets a random one-time password, prints it to that terminal only, and forces a change at first sign-in. The command refuses to run once the admin has a password, and it writes an audit event.

```sql
-- In the migration: the first admin, who cannot sign in until bootstrap-admin runs
WITH u AS (INSERT INTO users (login_name, display_name, can_login, must_change_password, time_zone_id)
           SELECT 'admin', 'Administrator', TRUE, TRUE, pkid FROM time_zones WHERE code = 'UTC'
           RETURNING pkid, started_at, employment)
INSERT INTO system_roles (user_id, role, starts_at, employment)
SELECT pkid, 'admin', started_at, employment FROM u;
```

The existing register page and route would be removed. This assumes the current `users` table holds only test accounts.

To keep the company from locking itself out, the app refuses any change that would leave no current admin who can sign in: an end date, a lock, or the end of an admin assignment. Every other user can be end-dated or locked freely.

## Audit log

Every change to content or access, and every sign-in event, writes one row to `audit_events`, which nobody can edit or delete. Changes are captured by database triggers, so a handler that forgets to log cannot leave a gap; sign-in events are written by the app because they happen outside any table change.

### What gets logged

| Event | Written by | Details kept |
| --- | --- | --- |
| Create, update, delete on any content table | Trigger | Changed fields, old and new values |
| Changes to users, groups, roles, grants | Trigger | Who gained or lost what access |
| Login success and failure | App | Login name tried, IP, user agent; never the password |
| Logout and session expiry | App | Session reference (hashed) |
| Password change or reset, lock and unlock, user created or end-dated | App | Who did it and to whom |

### How it works

- Each request runs in a transaction that first sets `app.user_id`, `app.ip` and `app.request_id` with `set_config(..., true)`. The triggers read these, so every row names the person who made the change.
- The app's database login can only `INSERT` and `SELECT` on `audit_events`; a trigger also rejects `UPDATE` and `DELETE`. Migrations run under a separate owner login.
- Each row stores a hash of the previous row (`prev_hash`), so any later tampering breaks the chain and shows up in a check (guess: optional, cheap to add now).
- Admins read the whole log through an Activity page filtered by date, person or object. An auditor reads it for the calendars listed for them, plus the rows that belong to no calendar, such as sign-ins and changes to access, gear and workflows (Q54), but not the company-wide screens themselves. A role with the History screen shows one calendar's changes.
- Rows are kept for a set period, then archived (Q16). Exports are logged by the app too (\`export.csv\`, \`export.xlsx\`): the screen, the view's columns, filters and sort, and the row count.

```sql
CREATE TABLE audit_events (
    pkid          BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    occurred_at   TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    calendar_id   UUID REFERENCES calendars(pkid),   -- set for content changes; scopes calendar auditors
    actor_user_id UUID REFERENCES users(pkid),       -- NULL for a failed login on an unknown email
    action        TEXT NOT NULL,                   -- 'video.update', 'auth.login_failed', 'grant.create'
    object_type   TEXT,                            -- table name
    object_id     UUID,
    changes       JSONB,                           -- {field: [old, new]} for updates
    ip_address    INET,
    user_agent    TEXT,
    request_id    UUID,
    prev_hash     BYTEA,
    row_hash      BYTEA NOT NULL
);
CREATE INDEX ON audit_events (occurred_at DESC);
CREATE INDEX ON audit_events (calendar_id, occurred_at DESC);
CREATE INDEX ON audit_events (object_type, object_id);
CREATE INDEX ON audit_events (actor_user_id, occurred_at DESC);
```

## Security baseline

A company tool holding unreleased content and client work needs these from the first release. Items marked (guess) are my defaults; the rest are standard practice.

| Area | Practice | Status today |
| --- | --- | --- |
| Sign-up | No sign-up: only admins create users and assign login names | Built |
| Passwords | Argon2id one-way hashes with a per-user salt, never reversible; at least 12 characters, checked against known-breached passwords (guess) | Built: length, no names, and a zxcvbn strength score in place of a breached-password list |
| Two-factor | TOTP codes (authenticator app), required for admins; anyone else can turn it on (Q17) | Built (`0035_two_factor`): each code works once. A passkey (`0036_passkeys`) does as well, and signs in on its own |
| Brute force | Rate-limit login by IP and by account; slow down after 5 failures; same error text for a wrong login name and a wrong password | Built: 5 failures lock the account for 15 minutes, and 20 from one address in 15 minutes stop sign-in from there |
| Sessions | Secure, HttpOnly, SameSite=Lax cookies; new session id on login; 8-hour idle and 7-day absolute timeout (guess); log out all sessions on password change | 8-hour idle timeout built, and a new password ends other sessions; no absolute timeout |
| CSRF | A per-session token in every form and HTMX request, checked on every POST | Built |
| Transport | HTTPS only, HSTS header | Built: TLS in the app or a proxy in front, and HSTS whenever the browser is on HTTPS |
| Browser headers | Content-Security-Policy limited to self plus the pinned Pico, HTMX and Mermaid CDN files with integrity hashes; `frame-ancestors 'none'`; `Referrer-Policy: same-origin` | Built (`src/browser_headers.rs`); inline styles are allowed, scripts only from the two pinned URLs, plus the app's own passkey script on the sign-in and two-factor pages |
| Output | Askama auto-escaping left on; no raw HTML from users | Built |
| Access checks | Every query goes through `effective_access`; denied attempts get a 403, not logged for now (Q20) | Built |
| Leavers | Users are never deleted; leaving sets an end date, after which their sessions and access stop | Built |
| Database | App login has no DDL rights and cannot alter the audit log; backups encrypted | The no-delete and audit triggers are built; a separate migration login is not: the app migrates as its own role |
| Dependencies | `cargo audit` and `cargo deny` in CI | Not set up |

## Building the screens

Most screens are the same idea again and again: a list, a form to add or change a row, and an archive button. They should come from shared code, not be written by hand each time.

- **Look for a crate first.** At a first look, the Rust admin crates for axum (such as `axum-admin`, `adminx` and `rustango`) are young or bring their own data layer, sign-in or JavaScript, and none of them would run our rules for us: the access check against `effective_access`, the audit transaction that sets `app.user_id`, `app.ip` and `app.request_id`, CSRF on every POST, and archive instead of delete. Worth a closer look before we write our own, but probably not a fit.
- **Otherwise, one shared CRUD module.** A Rust trait describes a table once: its fields, labels, which lookup each foreign key picks from, its screen for access, and its `sqlx::query!` statements. Generic axum handlers then give list, view, new, edit and archive pages for any table that implements it, and shared Askama templates draw them with Pico.css, using HTMX for inline edits and for ticking checklist items. Every write goes through one helper that checks access, opens the audit transaction and handles CSRF, so no screen can skip those.
- **Lists can be arranged, and saved as named views.** Each list screen's columns are fixed in its trait; people can't add one, but they can hide columns, reorder them, sort by up to five of them, and filter (equals, contains, before or after, between, one of, empty or not, within the last or next so many days). They save that as a named view in `list_views` and `list_view_filters`. A **personal** view is theirs alone; a **shared** view (no owner) is offered to everyone who can open the screen, and only admins keep those. A list opens on the person's own default view, else the shared default, else the screen's built-in columns.
- **Filters and sorts can't inject SQL.** Every column in the trait carries its own fixed SQL expression and type. The list query is built with `sqlx::QueryBuilder` from those expressions only, after each saved key is checked against the trait's list; every filter value is parsed for the column's type and bound as a parameter. Unknown keys are skipped, not passed through. This is the one query that isn't a `sqlx::query!` macro, because its shape changes with the view; the access filter and `archived_at IS NULL` are added first and can't be removed by a view.
- **Export to CSV or Excel.** Any list can be downloaded as `.csv` (the `csv` crate) or `.xlsx` (`rust_xlsxwriter`), with exactly the columns, order, filters and sort on screen, and only the rows the person may see. Times are in the viewer's time zone (real dates in Excel), and Markdown fields go out as their text. A cell that starts with `=`, `+`, `-` or `@` gets a leading apostrophe so a spreadsheet won't run it as a formula. Exports need view access to the screen, stop at 50,000 rows, and are written to the audit log.
- **Hand-written screens only where the work is special,** such as the calendar, the series wizard, the packing checklist and the problems report.
- **Long text is Markdown.** Notes, descriptions, briefs and need details are stored exactly as typed and drawn as Markdown, with GitHub-style tables and checklists. One shared helper does it on the server: `pulldown-cmark` turns the text into HTML, with any raw HTML in the text shown as plain text, then `ammonia` strips anything unsafe (scripts, event attributes, `javascript:` links) as a second guard. Templates print that helper's output and nothing else unescaped. Ticking a checkbox on the page is a small HTMX form that posts the line number and the text's current version; the server flips `[ ]` to `[x]` on that line in the usual audit transaction, and refuses if someone changed the text meanwhile. Editing uses a plain `<textarea>` with a Preview button that posts to a preview page rendered through the same helper.
- **Mermaid diagrams are drawn in the browser.** A fenced block whose language is `mermaid` (a flowchart, a timeline, a Gantt chart of the shoot day) leaves the helper as `<pre class="mermaid">` holding the diagram text, HTML-escaped. Mermaid itself loads from a version-pinned jsDelivr URL with an integrity hash, like HTMX (`https://cdn.jsdelivr.net/npm/mermaid@11.x.y/dist/mermaid.min.js`, the exact 11.x fixed when we build it), and a page loads it only when its text has a diagram (Q51). Mermaid's defaults do the rest: it draws every `.mermaid` block when the page loads, at `securityLevel: 'strict'`, which escapes HTML in labels and turns off click handlers. So there is no init script and still no custom JavaScript. Preview is a normal page, so its diagrams draw on load too, and ticking a checkbox swaps only that list item. Mermaid puts a `<style>` inside each diagram, so pages with diagrams allow inline styles (never inline scripts) in their Content-Security-Policy. If the script is blocked, the diagram's text still shows.
- **SVG drawings are shown as pictures, never pasted into the page.** A fenced block whose language is `svg` holds a hand-written or pasted SVG. SVG can carry scripts, event handlers and links to outside files, so the helper never inlines it. It checks that the text parses as XML (`roxmltree`, no DTDs) with an `<svg>` root and is at most 256 KB, then shows it as `<img src="data:image/svg+xml;base64,…">`, with alt text from the SVG's `<title>` or "Drawing". Browsers never run scripts or fetch anything from an SVG drawn as an image. Text that fails the check shows as a plain code block. The helper adds the diagram and picture markup itself after `ammonia` has run, so nothing typed can reach the page with a class or a `data:` URL.

## Proposed CLAUDE.md changes

These were adopted. The rules in force are in [CLAUDE.md](../CLAUDE.md), which has changed since.

Rule 4 in the repo's CLAUDE.md says every query must filter by `user_id`. Shared ownership breaks that rule, so it needs replacing before any of this is built. Proposed wording:

```markdown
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
   `videos.release_local`: a TIMESTAMP clock time on the series' primary channel, turned into UTC
   with that channel's zone (`planned_videos`, `publication_times`).
   **No deletes:** Never write `DELETE` for app data. Hide things by setting `archived_at`
   (who did it is in the audit log); end people and their roles with an end date. Normal pages filter
   `archived_at IS NULL`; only the audit view shows archived rows.
6. **Audit:** Every write runs in a transaction that first sets `app.user_id`, `app.ip` and
   `app.request_id`, so the audit triggers can record who did it. Auth events (login,
   failed login, logout, password change) are logged by the app; refusals are not. Never update or delete `audit_events`.
7. **Security:** Every POST carries and checks a CSRF token. Never disable Askama escaping, except to print
   Markdown that the one shared `markdown()` helper has rendered and sanitized. That helper
   shows `svg` blocks only as an `<img>`, never inline, and the only scripts are HTMX and
   Mermaid (which draws `mermaid` blocks), both from pinned CDN URLs.
   List filters and sorts are built only from each CRUD trait's whitelisted column SQL, with
   every value bound; exports keep the viewer's access and are audit-logged.
   New CDN scripts or styles need a pinned version and an integrity hash. Passwords,
   temporary ones included, are only stored as Argon2id hashes and never logged.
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
```

I would put the access check in one helper (for example `require_access(&auth, Screen::Videos, Permission::Modify, calendar_id)` returning `AppError::Forbidden`), so handlers cannot each re-invent it.

## Notes for the user guide

These rules come from the data model and will surprise people unless the help pages and the screens explain them. Each line is written the way it should read in the user guide.

- **Every video lives in a series.** For a one-off video, put it in your calendar's "One-offs" series (or any catch-all series you create). Each new calendar starts with a "One-offs" series so there is always somewhere to put it. (guess: the app creates it automatically)
- **Nothing is deleted, only archived.** Archiving hides an item from normal pages. The History screen still shows it, and anyone who may archive on that screen can bring it back.
- **Archiving a video doesn't archive what's inside it.** Its segments, publications and milestones stay as they were, and they come back when the video is un-archived. The assets it used stay in the asset library for other videos.
- **Assets are shared.** An asset belongs to the calendar, not to one video. Before changing or replacing one, open its **Where used** report to see which videos use it.
- **Access dates sit inside employment.** A person's roles and group memberships can't start before their start date or run past their end date. To end someone's employment earlier, end their roles first. The screen will offer to do this for you.
- **People who return get a new account.** A returning employee gets a new user, and may get their old login name back. Their earlier history stays with their old user.
- **Times are shown in your own time zone.** Your admin sets a starting zone when creating your account; change it any time under your settings. Every date has a time too, so a due date can be 8:00 AM on the day something must be ready, and it appears in your own zone.

* **A pitch is just a video at its first stage.** Write the brief, give it a rough release date, and green-light it when it is approved; it keeps all its history. A turned-down pitch moves to Dropped.
* **Dates follow the release.** Set the release on the series' primary channel, in its local time; each follower channel goes live its own set delay later, set once on the channel. The finish is when the video must be uploaded for every channel (each channel's upload lead counts back from its go-live), and milestones, asset needs and stage deadlines count back from it. Change a video's release and all of them move with it. Done and published times never move.
* **Only allowed steps are offered.** The buttons on an item show the steps your company's workflow allows from where it is now. Whoever has the Workflows screen can change it.

- **Slots are real episodes.** Creating a series with 20 slots creates 20 videos with dates from its cadences. Move any of them when life happens; moving one doesn't move the others unless you choose "this and every later episode".
- **Every stage has a due time.** Each stage of a video is due a set time before its finish date, so the calendar can warn you early when a video is falling behind. The problems report shows a warning for anything due in the next 3 days and a problem for anything already late, problems first.

* **Appointments stay put.** A booked shoot or studio slot keeps its time when the release moves. Give it a T-minus (for example, wrap 10 days before finish); if it ends later than that, it shows on the problems report.
* **A crew can't be in two time slots at once.** Booking a person (directly or through a crew), a studio or a piece of gear that is already booked at an overlapping time is refused, even when the person is on two crews. Archive the other booking first, or pick another time. Two shoots at the same location are fine.
* **My appointments.** Everyone sees their own bookings, with time and place, on one page. Crew leads also see every booking of their crew.
* **Shoot needs.** Open a shoot and add what it needs: food, rented gear, a location, a permit, a guest, the call sheet. Pick the type (you are offered only the workflows for that type), write what is needed in the details (Markdown, checklists welcome), and say when it is due counted from the shoot's start, such as lunch 4 hours in. Step each need through its stages (for food: Needed, Ordered or shopping, Ready). Each stage's deadline shows on the calendar, and on the problems report if it slips. Moving the shoot moves them all.
* **Talent and releases.** Add the people who appear on camera to the Talent list once, with their contact details, and book them onto each shoot. Print their release from the shoot's page, have them sign it, and scan it into the paperwork inbox; it files itself and covers them until it expires. Places work the same way. List on the video any content clearance it needs, and file the signed copy when it arrives. The Releases screen shows what each video still lacks; a video cannot be scheduled or published until every release is in hand and none has expired.
* **Slates.** Hold the shoot's slate up in front of each camera at the start and after a card change. Its files are then matched to the shoot when they reach the NAS.
* **New files.** Copy or upload files into the right folder and they show on Found files within the hour, with a guess at what they are.
* **Reordering episodes.** Move a video to another slot on the series page. The dates and episode numbers stay with the slots, and the video's folder moves with it.
* **Rented gear.** Add a rental need with the rental house and its order number. When the gear arrives, tag each piece, pack it like your own, and step the need to Picked up. Step it to Returned when it goes back; its tagged pieces are archived with it.
* **Writing notes.** Every long text box (notes, descriptions, briefs, need details) takes Markdown: headings, bold, lists, links, tables and checklists (`- [ ] buy rice`). Tick a checklist item right on the page, or edit the text. For a diagram, write a fenced code block with the language `mermaid` (a flowchart, timeline or Gantt chart); for a drawing, paste SVG into a fenced block with the language `svg`. Both show as pictures, and Preview shows them before you save.
* **Lists your way.** On any list, hide or reorder columns, sort, and filter, then save it as a named view; pick it from the list's menu next time, or make it your default. Admins can save shared views everyone sees. **Download** gives the same list as CSV or Excel.
* **Ending someone with bookings ahead.** Archive or reassign their future bookings first; the database won't let a booking sit outside someone's employment.
* **Packing for a shoot.** Pick a package template, adjust the list, then pack items by their asset tags, ticking each one off on screen as it goes in (or print the checklist for the crate). New gear gets its asset tag when it is added; print the label and stick it on, and give it a storage location unless it lives inside a bag or case. Gear already packed for an overlapping appointment is refused; log any wear or damage on the item.
* **Check out, check in.** Scan each item's tag as the crate leaves for a shoot and again when it comes back. Anything not back shows on the problems report with the shoot it went to; mark it Missing until it turns up.
* **Gear states.** After a job, mark each item Back (all good), Needs cleaning or Needs restocking; report damage to move it to Damaged, then Out for repair. Only Ready gear can be packed.
* **Kits stay packed.** Book a whole kit to a shoot in one step, cases and all. If anything in it isn't Ready, swap it for a Ready item (a repack) or fix it first.
* **Cases, accessories, consumables.** Put batteries and lenses on their camera, the camera in its bag and the bag in its crate; then packing or scanning the outer one brings everything inside along. Tick consumables with how many went in, and restock the crate when it comes back.

- **Workflows have versions.** Pick a workflow from the list when you create a video; a template usually picks it for you. Changing a workflow makes a new version. Videos already under way stay on the version they started with unless someone with the Workflows screen moves them, and a move never changes their current stage.

## Build plan

All eight stages are built (finished 30 November 2026). The plan as it was: the design went in as PR 1, with no code, and the build came in eight stages, one pull request each, so every step is small enough to review and test on its own. Each stage brings its tables (one numbered migration), its screens and its tests, and leaves the app working. The order follows what depends on what: nothing in a stage needs a later one.

1. **Core: people, access and the audit log.** The changes to `users`, time zones, `system_roles`, groups, roles, screens and grants, the `effective_access` view, the audit triggers and `audit_events`, the no-delete guard, sign-in events and the admin lockout guard. The request transaction that sets `app.user_id`, `app.ip` and `app.request_id`, and the access check every handler calls. No admin screens yet: the first admin is created from the command line, and tests prove every rule.
2. **The CRUD toolkit, proven on admin screens.** The shared trait and handlers, the one write helper (access, audit transaction, CSRF), list screens with saved views, safe filters and sorting, CSV and Excel export, and the `markdown()` helper with checklists, Mermaid and SVG. It is proven by building the admin screens on it: users, groups, roles, grants, and the Activity page for the audit log.
3. **The workflow crate.** `crates/workflow` with its tables, subtypes, the step and frozen-version triggers, `workflow_attach`, the Rust API and the Workflows screen for building, copying and publishing versions. Tested on its own with a test kind, before any app table uses it.
4. **Calendars and videos.** Calendars, channels, series, videos, segments and milestones, with the video and segment workflows and their stage deadlines, the `calendar_entries` view and the calendar screen. The problems report starts here with the video rows (late stages, overdue milestones); later stages add their own rows to it.
5. **Assets and publishing.** Assets and their links to videos and segments, publications per channel with skip, go-live times and upload deadlines (until this stage a video's finish is its release), and their workflows. Clearances (location releases and content clearances) as deliverables of each video, the Releases screen, and the check that stops a publication being Scheduled or Published while a release the video needs is missing or expired. Before the stage is done, the release-time code has unit tests, run against a real Postgres with sqlx::test, for: a release on each side of a daylight saving change; a local time that does not exist (spring forward) and one that happens twice (fall back); follower delays, including a zero delay and a one-day delay across a clock change (23 or 25 hours); upload leads on the primary and its followers, and the finish when channels are skipped; a series' time zone or a channel's delay changing, and a zone whose clock rules change; and the refusals (a follower of a follower, a series on a follower, a publication outside its primary's group).
6. **Shoots.** Appointments, rooms and studios, crews and people with no double booking, My appointments, and shoot needs with their subtypes and T-minus stages (food, rentals, permits and the rest), with the vendor list. The Talent list (behind its own screen), talent booked on each shoot and their signed talent releases, which join the clearances in each video's releases and in the publish check.
7. **Gear.** Equipment kinds, models and items with asset tags, storage locations, kits and packing, check-out and check-in, damage and repair, and rented items on a rental need. Adds the gear rows to the problems report.
8. **Templates.** Video, segment, series and package templates, and the series wizard that creates a run of episodes from them. Its unit tests lay out slots across a daylight saving change and check each keeps its clock time.

Why this order: every screen needs the access check and the audit log, so they come first; every screen after stage 2 is built with the toolkit, so it comes next and is proven on screens that are simple but security-heavy. The workflow crate comes before any table that is attached to it. Templates come last because they copy from almost everything else.

## Since this design

What the migrations after the eight stages added. Each file's comments say why.

| Migration | What it added |
| --- | --- |
| `0012_files` | The file root; asset files and equipment thumbnails as paths inside it |
| `0013_series_zones_cadences` | The series owns the time zone; cadences typed in English, each with a template |
| `0014_list_view_layouts` | Saved views as a list, week or month |
| `0015_faster_release_times` | Faster release-time functions and views, with the same results |
| `0016_photo_asset_kind` | The Photo asset kind |
| `0017_folders` | A saved NAS folder on calendars, series, videos and appointments |
| `0018_video_projects`, `0019_one_mount` | A video's Kdenlive project; one NAS mount path for everyone |
| `0020_found_files` | Found files, and the folder rules that say what each file is |
| `0021_signed_forms`, `0022_forms_follow_footage` | Signed copies on the NAS, the Locations list, and releases that belong to the person or the place and follow the footage |
| `0023_project_sync` | A video's assets kept in step with its Kdenlive project, and the `project_warnings` view |
| `0024_camera_card_folders` | Skipping the folders on camera cards that hold no footage |
| `0025_standard_roles` | Fifteen standard roles and eleven starter groups ([roles.md](roles.md)) |
| `0026_slates`, `0027_footage_cameras` | Slate numbers, and which shoot and camera each found file came from |
| `0028_paperwork` | Printed release forms, cover sheets and scans filed by their label |
| `0029_segment_asset_order` | The order of a segment's assets |
| `0030_episode_slot_folders` | Fixed slot folders with the video's folder inside |
| `0031_release_form_wording` | The company's name and address, and the text each form was printed with |
| `0032_found_paperwork`, `0033_fix_found_file_slates_read_again_audit` | Signed forms found outside the paperwork inbox |
| `0034_google_calendar` | Google Calendar sync and its Calendar sync screen ([google-calendar.md](google-calendar.md)) |
| `0035_two_factor` | Two-factor sign-in: each code works once. An index that counts failed sign-ins by IP address |
| `0036_passkeys` | Passkeys: signing in with a fingerprint, face or PIN |

Three answers below have changed since. The app holds uploaded files on the NAS as well as links (Q6). Releases belong to the person or the place, not to one shoot (Q55). A video has one Kdenlive project of its own, besides the link a segment can carry (Q28).

## Open questions

Your answers decide the first migration. Where I had to pick, the draft uses the choice in brackets.

- [x] **Q1. One video, several channels?** Answered: yes. A video goes to every channel on its calendar by default, and skipping some is normal. Draft: \[Yes: one `publications` row per channel.\]
- [x] **Q2. Reusable assets?** Do intro music, logos or lower-third templates get reused across many videos, and should the app track them once? Answered: yes. Assets belong to the calendar's asset library and videos share them through video\_assets. The asset usage report shows where each one is used.
- [x] **Q3. Just you, or a team?** Answered: it is a company tool with groups, roles and per-screen access. Still open: should work be assigned to named people, and should approvals be recorded as sign-offs? \[Not yet; the audit log shows who changed the stage.\]. Yes, the person who moved the workflow forward is the approver in the logs. Maybe leave off who its assigned to for now, or add an assigned to but let other grab the work. Done: no assignee for now; whoever moves an item on is its approver in the log.
- [x] **Q4. Scenes and shots?** Do you plan at the level of individual shots (a shot list), or are segments enough? \[Segments are enough.\]
- [x] **Q5. How much rights tracking?** Is a source, terms and an expiry date on each asset enough, or do you need licences as their own records with documents? \[Three columns on `assets`.\] Just the data for now.
- [x] **Q6. Where do files live?** Should the app hold uploaded files, or only link to Drive, Dropbox or a local path? \[Links only.\]
- [x] **Q7. Sync with YouTube and Facebook?** Should the app later read or push schedules through the platforms' APIs, or is manual entry fine? \[Manual entry; `platform_url` is stored for later.\]
- [x] **Q8. Dependencies between milestones?** Do you need "B-roll shoot must finish before picture lock" rules, or just dated checkpoints? \[Dated checkpoints only.\]
- [x] **Q9. Do the seven stages match how you work?** States now live in a lookup table, so they can be renamed, added or switched off later without a code change; the shared-state map above is a first guess at the names. The allowed steps between them are a first guess too, and also live in a table.

Added after your notes on shared access, auditing and the calendar:

- [x] **Q10. Roles, or levels set per grant?** The draft uses reusable roles (Editor, Viewer, Thumbnail designer). The alternative is to set screen permissions directly on each grant: simpler tables, more clicking. Use the standard CRUD permissions per screen.
- [x] **Q11. Can a grant take access away?** \[No: permissions from all of a person's roles add up, and there is no deny.\]
- [x] **Q12. Cross-posting and access.** Should someone granted only the Facebook channel see the videos themselves (script, assets), or just the Facebook publications? \[Just the publications; video access comes from a calendar-wide grant.\]
- [x] **Q13. Grants below the channel?** Do you ever need to share a single series or video with someone, such as a client reviewing one episode? \[No: calendar and channel only.\]
- [x] **Q14. One company per installation?** Answered: yes. Each company gets its own installation and database, so a breach or bug cannot spill from one company into another.
- [x] **Q15. Who manages access?** \[Only admins create calendars, channels, groups, roles and grants.\]
- [x] **Q16. How long is the audit log kept?** \[Forever in the database for now; archiving after a set period can be added.\]
- [x] **Q17. Two-factor sign-in.** \[Required for admins, optional for everyone else.\] Should it be required for all? keep it to just the admins for now, but let a user turn it on and set it up. Done: admins are sent to set it up at sign-in, anyone else can turn it on from their settings (totp\_confirmed\_at).
- [x] **Q18. What is a calendar to you?** One per client, per brand, or per team? Can one channel appear on two calendars? \[An installation has several calendars, and each channel belongs to exactly one.\]

* [x] **Q19. How wide is the audit role?** \[Two options, both in the draft: an Auditor who reads everything and the whole log, and a role with `the History screen` for one calendar.\] Is the instance-wide one enough? Should an admin also be barred from being an auditor? I think admins and auditors should be separate. Control auditor permission to calendars given to them. Done: nobody is admin and auditor at once, and auditor\_calendars lists the calendars each auditor sees (see Q54).

- [x] **Q20. Log reads too?** Should viewing a page be logged, or only changes, sign-ins and refused attempts? \[Only changes, sign-ins and refusals; logging every view multiplies the log many times over.\] just changes for now. Done: changes and sign-ins are logged; refused attempts and page views are not.
- [x] **Q21. When does a date take effect?** \[Answered: every date has a time and is stored in UTC, shown in each user's own zone. A due date is a moment, such as 8:00 AM on a given day; an end date is the moment access stops.\]
- [x] **Q22. Returning employees.** Their new user starts clean. Should the app show a link to their earlier user, for example on the audit view? \[No link in v1.\]
- [x] **Q23. Archiving a parent.** Answered: archiving never cascades. An archived video's segments, publications and milestones stay as they are, unreachable from normal pages, and the assets it used stay in the library for other videos. Un-archiving the video brings everything back as it was.

* [x] **Q24. Forgotten passwords.** \[An admin resets them.\] Should people be able to reset their own by email later, given that emails can be shared? Leave it to the admin for now.
* [x] **Q25. Lockout rules.** \[5 wrong passwords in a row lock sign-in for 15 minutes; admins can unlock early.\] Different numbers, or a lock that only an admin can clear? Let it auto clear with admin able to unlock faster.

- [x] **Q26. Password expiry.** Answered: no expiry. Strong passwords are enforced instead (see Passwords).

* [x] **Q27. What else needs templates?** Answered: videos, segments, series and publishing defaults. All four are in the draft.

- [x] **Q28. Editor project files on segments.** Should a segment, and a segment template, hold its Kdenlive project (or another editor's) so a new video opens with its timeline ready? It could be a large text column, or a link to a file kept next to the footage. \[Noted only; segment tables unchanged.\] maybe a link. Done: a project\_url link on segments and segment templates.
- [x] **Q29. Fixed appointments.** Answered: appointments stay pinned but carry a T-minus, the problems report flags any that end later than it allows, and crews and other resources can never be in two overlapping time slots.
- [x] **Q30. One workflow, or several?** Answered: several. Workflows are named and versioned, and you pick one from a list. The seed data includes a Short workflow for videos.
- [x] **Q31. Should a series remember its template?** Answered: the new-series wizard creates the episodes from a template video at creation time, and nothing links them afterwards.

* [x] **Q32. Stage deadlines per format?** Answered by versioned workflows: deadlines belong to each workflow, so Shorts use a Short workflow with its own clock, and a video template names its workflow.
* [x] **Q33. Cadences that one interval can't say.** Answered: yes, and later widened (Frederick, 2026-11-30). A cadence is a rule typed in English, such as "the first and third Wednesday of the month", with its own template, and a series can have several.

- [x] **Q34. Who builds and publishes workflows?** Answered: a role with the Workflows screen, given company-wide; everyone else picks from the list.
- [x] **Q35. Workflows per calendar?** Answered: one list for the whole company.

* [x] **Q36. Who manages crews, rooms and equipment?** \[Admins, like the workflow list; it could become its own role.\] should be a rolee. Done: a company-wide role with the Equipment, Kits, Crews, Rooms and studios and Vendors screens, such as Gear manager.
* [x] **Q37. Warn ahead, and tell people?** The problems report shows what is already wrong. Should it also warn a few days ahead, and should it email the people involved? \[Report only, for now.\] certainly show warnings. Perhaps colourize. Sort by severity problems first. Done: warnings 3 days ahead (guess), problems first, coloured by severity.
* [x] **Q38. What can crew members see?** Answered: crew members see only their own bookings; a crew lead sees every booking of the people on the crews they lead. Anything more about the video still needs read access to it.
* [x] **Q39. Should video templates carry appointments and kit lists,** so a new episode comes with its shoot and package templates ready? Answered: video templates carry kits, copied to each new video. Shoots themselves aren't templated yet.
* [x] **Q40. Should gear with an open issue be blocked from packing?** Answered: gear has its own workflow (Ready, Out on a job, Needs cleaning, Needs restocking, Damaged, Out for repair), only Ready gear can be packed, and kits are persistent crates.
* [x] **Q41. Count consumables back in?** Should leftover batteries and tape be counted when a crate comes back, to track what was used? \[No, for now: restocking the crate covers it.\]
* [x] **Q42. Is the screen list right?** A first guess: Series, Videos, Rundown, Assets, Publishing, Milestones, Appointments, Shoot needs, Packing, Templates and History on each calendar, plus company-wide Equipment, Kits, Crews, Rooms and studios, and Workflows. Should any be split or merged? Adding one later is a new row, not a schema change.
* [x] **Q43. Which library hashes passwords?** RustCrypto's password-auth and argon2 crates (pure Rust, already in the repo, widely used) or OpenSSL 3.2+ through the openssl crate (a C library, needs OpenSSL installed on the server). Both are established; neither means writing our own. \[RustCrypto, since it is already in place.\]
* [x] **Q44. Should video templates carry shoot needs,** so a new episode's shoot comes with its usual permit, call sheet and crew lunch? \[Not yet: there is no shoot template; add one if the same needs repeat.\]
* [x] **Q45. Who owns a shoot need?** Should each need name a person, with a reminder before its next stage is due? \[Not yet: the Shoot needs screen, the calendar and the problems report cover it.\]
* [x] **Q46. Vendors as a list?** Rental houses and caterers are free text for now. A vendors table with contacts would help if the same ones repeat. \[Free text, guess.\]. Vendors as a table, maybe fill in free text. Done: a company-wide vendors list with its own screen; typing a new name on a need adds it.
* [x] **Q47. Costs?** Should shoot needs record a price, to total a shoot's budget? \[Not yet.\]
* [x] **Q48. Should shoot needs follow workflows?** Answered: yes. Food, rentals and the rest have real stages (ordered, booked, picked up, returned), so each need runs a workflow whose stages carry T-minus deadlines counted from the shoot. Milestones and appointments stay dated facts.
* [x] **Q49. Crate name and home.** `crates/workflow`, named `workflow`? \[Guess.\]
* [x] **Q50. Markdown extras?** Images in notes (uploaded, or links only), and a length limit on long text? \[Links only for now, no limit beyond Postgres's own. Mermaid diagrams and SVG drawings are in.\]
* [x] **Q51. Which Mermaid, and from where?** Keep Mermaid 11 in the repo and serve it from the app, rather than load it from a CDN? It is a few MB, loaded only on pages with a diagram. \[Kept in the repo, the latest 11.x when we build it, guess.\] use a versioned CDN link if possible. Done: Mermaid loads from a pinned jsDelivr URL with an integrity hash, like HTMX.
* [x] **Q52. Who keeps shared views?** Answered: admins only.
* [x] **Q53. Export limits?** Answered: an export stops at 50,000 rows, and exporting is part of view access, not a permission of its own.
* [x] **Q54. What does an auditor see outside their calendars?** Sign-ins and changes to access, gear, crews, vendors and workflows belong to no calendar. \[Answered: auditors read those history rows too, but not the company-wide screens themselves.\]
* [x] **Q55. Releases and clearances (critical, design before stage 5).** Every video needs proof it may show what is in it: model and location releases for the people and places on camera, and permission for content it uses, such as passages read from a book. The draft had only a Releases shoot need, which tracked getting a release signed for a shoot. \[Answered: approved by Frederick (2026-11-29), from his notes: (1) Talent: a company-wide list of the outside people who appear on camera (actors, models, guests, extras), not users and not employees, with contact details. Contact details are personal data, so they sit behind their own Talent screen, and only roles given that screen can see them. (2) Each shoot lists its talent: who is booked on that appointment, and for each one whether a release is signed yet. (3) A release is a signed record: a talent release from a person, a location release from a property owner, or a clearance from a rights holder (such as a book's publisher for a passage read aloud), with what it covers, the signed file, the date signed and any expiry. (4) Releases are deliverables of a video: the video lists the releases it needs, and these are generated from the talent on its shoots plus any clearance for content it uses. A video cannot be published while a release it needs is missing or expired, and the problems report warns before a shoot when someone booked has no release, and before an expiry. The Talent and Releases shoot needs are gone, replaced by this. Clearances and the publish check come in stage 5, with publishing; talent bookings and talent releases in stage 6, with shoots.\]
