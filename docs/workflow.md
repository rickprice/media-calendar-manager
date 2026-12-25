# Series to YouTube: end-to-end workflow

As of 24 December 2026 (the app up to PR 51).

## At a glance

The app plans, tracks and checks every step up to the finished file; rendering in Kdenlive and the upload to YouTube itself are done by hand, then recorded in the app.

1. **Set up once:** calendar, channels (primary and followers), the NAS file root, and the YouTube export presets on each editing computer.
2. **Create the series** with the wizard: primary channel, time zone, dates, and cadences written in English, each with a video template.
3. **Check the episodes** it lays out: each slot is a video with a rundown, assets, milestones and a Draft publication per channel, copied from its template.
4. **Plan and run shoots** as appointments, with talent booked, gear packed, a slate to hold up and release forms to sign.
5. **Upload footage** to the shoot from a phone or browser; variable frame rate phone video is made constant on the way in. Copy camera cards to the NAS by hand.
6. **Turn files into assets** on Found files (or let the hourly scan add them in folders set to add by themselves). Files that carry a shoot's slate say which shoot they are from.
7. **File signed releases** for talent, locations and content clearances. A printed form files itself once it is signed and scanned. Without them a publication can't be marked uploaded or live.
8. **Make the starter Kdenlive project** from the video page and edit on the NAS, with proxies.
9. **Let the Kdenlive sync** record which files the edit uses, hourly or on demand.
10. **Export** in Kdenlive with the YouTube preset, into the video's `exports/` folder (manual).
11. **Upload to YouTube by hand** before each channel's upload-by time, then press Uploaded, and Went live once it is public, on each publication (manual).

## 1. One-time setup

An admin does these once per company or calendar; editors install the presets once per computer.

| What | Where | Notes |
| --- | --- | --- |
| Calendar | Admin > Calendars | Gets a saved NAS folder, such as `main-brand`. |
| Primary channel | Admin > Channels | Leave **Follows** empty. Set **Upload lead**: how long before going live the file must be on the platform. |
| Follower channels | Admin > Channels | Set **Follows** to the primary and a **Delay after the primary** (0 = same moment). A follower can't have followers of its own. |
| Access | Admin > Groups, Roles, Grants | Grant screens company-wide or per calendar or channel. A channel grant opens only that channel's publications. Start from the standard roles and starter groups in [roles.md](roles.md): add people to the groups. |
| NAS file root | `FILE_ROOT` or Admin > Settings | One mount, the same path on the server and every editing computer. Mounted read-write, since the app writes folders, uploads and projects. |
| Folder rules | Admin > File folders | Which folder means which asset kind, and which folders add files by themselves. |
| NAS top folders | Made by the app | When the file root is saved, before each hourly scan, or with **Create missing folders** under Admin > Settings > Where things are, which also lists every inbox. |
| Release forms | Admin > Settings > Release forms | The company's name and address, printed as the Producer. The built-in wording is a starting point for Ontario, not legal advice; a lawyer's wording can replace it. |
| Paperwork inbox | The office scanner | Point "scan to folder" at `_company/paperwork/inbox/`. For receipts, contracts and the like, print a cover sheet under Admin > Paperwork folders. |
| Slate page | Admin > Settings | Optional: the address of field-label-tools' slate page, so slates can also play as timecode. |
| Google Calendar | Admin > Settings, Google calendars, What goes to Google | Optional: see [google-calendar.md](google-calendar.md). |
| Video templates | Video templates screen | At least one, since cadences need one. Holds the rundown, assets, milestones, kits and publishing defaults. |
| YouTube export presets | Each editing computer | Copy [`crates/kdenlive/export/youtube.xml`](../crates/kdenlive/export/youtube.xml) to `~/.local/share/kdenlive/export/` and restart Kdenlive. Adds "YouTube long-form" and "YouTube Shorts" under Custom in the Render dialog. |

Channels have no time zone of their own: the series owns the clock (section 10).

## 2. Create the series and its cadences

The series wizard (`/series/wizard`) creates the series, its cadences and every episode slot in one step, after showing you the dates to check.

1. Pick a series template, or start blank.
2. Name the series and choose its **primary channel**, **time zone**, **start** and optional **end**. The time zone is the series' clock: every release, delay and deadline counts on it.
3. Type up to three **cadences** in English, each with the video template its episodes start from. For example: "every Monday at 10:00", "every other Friday at 6pm", "the first and third Wednesday of the month at 18:00", "the last day of the month at 23:00". The app refuses a rule it can't place and says back how it read each one.
4. Review the slots: each date on the series' clock and in your own time zone, and which template it comes from.
5. Confirm. With an end date, every slot up to it is laid out (at most 500); without one, the number you ask for.

Later, on the series page:

- **Reorder the episodes** with **Earlier** and **Later**, or **Move an episode to another slot**. The slots keep their dates and episode numbers; only which video fills each one changes, and the videos between step one slot along. Only videos of the same format trade places, and one that is already out never moves. Booked shoots keep their dates, so check Problems afterwards.
- **Add a cadence** or **Retire** one. Episodes already laid out don't move; only slots added later follow the new rules.
- **Add the slots** after the last episode, up to the end or a number you give.
- The page shows how many episodes the cadences plan. That count is always worked out, never stored.
- When two cadences land on the same day, monthly beats weekly beats daily. "Every other" counts from the series' start.
- The series gets a saved NAS folder (`<calendar>/<series>`), editable on its form.

## 3. Episodes and videos

Every slot is an ordinary video, filled once from its cadence's template; after that the video and template are independent.

What each new video gets from its template:

- **Rundown:** the segments in order, with kinds and planned lengths.
- **Assets** the video and its segments use (shared library assets, or planned ones still "Needed").
- **Milestones and kits**, dated as offsets that count back from the video's finish.
- **A Draft publication** on the primary channel and each live follower, with the template's publishing defaults (title, description, tags, visibility). A channel the template leaves out starts Skipped.
- **A saved NAS folder:** the video's own folder inside its episode slot, `E012/advent-hope` (or `2026-12-24/christmas-eve` with no episode number). Slot folders never change. Reordering the video into another slot moves its folder, whole, into that slot (`E014/advent-hope`), and every saved path inside it follows. Nothing is made on the NAS yet: the folder, with all its subfolders, is created the first time it is needed (a starter project or an upload). Each folder the app knows gets a `media-calendar.toml` saying what it holds, so `rg -g media-calendar.toml "advent"` finds it.

The video then moves through its workflow: Pitch, Pre-production, Production, Post-production, Review, Ready, Published (or Dropped). Segments go Planned, Scripted, Recorded, Edited, Final. These are the default steps; an admin can publish a new workflow version on the Workflows screen.

**Order the assets in a segment.** The segment page lists its assets by place, with **Add an asset**. The starter project lays them out in that order (section 7).

Useful tools on the video page:

- **Move this and every later episode** by a set time ("7 days") when the whole run slips.
- **Save as template** turns a finished video into a template for later series.
- The **Calendar** (as a list, a week or a month) and **Problems** screens show what is due and what is late across every video.
- **Google Calendar**, when set up, shows the shoots, releases and deadlines too. Shoots changed there come back to the app; releases and deadlines are put back. The **Calendar sync** page lists what needs an answer.
- **Add and add another**, on every new form, saves and opens a fresh form with the same choices picked, for typing in a whole rundown.

## 4. Shoots and footage uploads

A shoot is an appointment on the video (Appointments screen, or "Add an appointment" on the video page). It books rooms, crew and talent, and the database refuses double bookings. Shoot needs (with due times) and kit lists track what has to be ready, and the video page flags a shoot that ends too late for the finish. A form that picks a person or a place has **New talent** or **New location** beside the picker, which returns to the form with the new one picked.

Each appointment gets a saved folder. It starts in the video's `shoots/<date>_<name>/`; change it to the calendar's `shoots/<year>/…` for a shoot that feeds several videos.

**On the day:**

- **Slate.** **Slate** on the shoot's page (and on My appointments) shows a QR code. Hold it up in front of each camera for a couple of seconds at the start and after a card change. The files after it on that card are filed with the shoot too. Sound recorders can take the same slate as timecode.
- **Release forms.** **Release forms to print** on the shoot's page makes one for each person booked and one for the place, filled in from the shoot (section 6).

**Getting footage onto the NAS:**

- **Camera cards:** copy each card whole into its roll folder (`A-cam/A001/`) with a checksum tool such as `rsync --checksum` or Hedge, and keep the log in `reports/`. This is done outside the app. MXF cards (Sony, Panasonic P2, Canon XF) are copied the same way.
- **Phone or browser:** **Upload to the shoot** on the appointment page (needs Appointments modify). Pick any number of files. Videos and sound go to `media/`, photos to `stills/`, or a folder you name such as `A-cam/A002`. Nothing is overwritten: a taken name gets `-2`. The default size limit is 4 GB per file.

**The variable frame rate fix.** Phones record at a rate that drifts, which makes Kdenlive slip out of sync and stutter. With **Make variable frame rate video constant** ticked (the default), the server checks each video with `ffprobe`. When the average rate differs from the nominal rate, it re-encodes with `ffmpeg` to an H.264 + AAC MP4 at the nearest standard constant rate, high quality (CRF 18). This runs in the background, one file at a time, so the file appears a few minutes later. Only the constant-rate copy is kept; if the re-encode fails, the original is saved instead. Constant-rate video, photos and sound are saved exactly as sent. Untick the box to keep a phone video exactly as recorded.

## 5. Found files and assets

Files become assets through the **Found files** screen; folders, not file names, tell the app what each file is.

**Where files go.** Each file lives at the level of the widest thing that uses it: the video's `media/` for one video, the series' `_package/` for every episode of a series, the calendar's `library/` for several series. Camera originals stay in `shoots/` as they came off the card. The full layout is in [nas-layout.md](nas-layout.md).

**The scan.** Every hour (or on **Look for new files**) the server walks each calendar's folder and lists every file no asset has yet. It guesses the video from the folder and the kind from the folder rules: `<X>-cam/` is A-roll, `stills/` and `photos/` are Photo, `library/music/` is Music bed, `media/audio/` is Voice-over, `thumbnails/` is Thumbnail, `captions/` is Captions. It skips hidden files, Kdenlive projects, the app's own `media-calendar.toml` files, `paperwork/`, `project/`, `exports/` and `reports/`. Files in `inbox/` or unknown folders are listed for a person to file. The same look reads and files the scanned paperwork inbox (section 6).

**Slates and cameras.** The server then reads each new file once, in the background. A shoot's slate in a picture, a video or the sound names the shoot, and so the video. The make, model and serial number a camera writes in its files name the piece of gear. Found files shows both, and the asset keeps them.

**Acting on finds** (Found files modify, plus Assets insert or modify):

- **Add** one or many as new assets, with the guessed video and kind filled in.
- **Match** a find to a planned asset still waiting for its file (a planned Thumbnail, say).
- **Move** an `inbox/` file into the folder of the shoot its slate names, one at a time or all ticked.
- **File this signed release**, when the file is a signed form (section 6).
- **Ignore** it, and it isn't offered again.

Folders an admin marks "add by themselves" skip this step, and the audit log records the server as the one who added them.

**Other ways in.** Found files can upload files into a calendar's `inbox/`. An asset's own page can take an upload from a phone or browser, and an asset with no file shows the folder its file should go in. Assets move through Needed, In progress, Ready and Approved, and the Problems report lists assets not ready by their need date.

**MXF cards.** The scanner skips the card folders with no footage (Sony `General`, `Sub`, `Thmbnl`; P2 `ICON`, `PROXY`, `VOICE`), so each clip is listed once. Tick the XML sidecar files too and ignore them. Browsers can't play MXF, so there is no preview, only the path to open from the NAS.

## 6. Signed releases

While any release a video needs is missing or expired, the database refuses to mark any of its publications Uploaded or Live, so this step gates publishing.

| Kind | Belongs to | Filed from | Saved on the NAS |
| --- | --- | --- | --- |
| Talent release | The person, company-wide | The talent's page, or their booking on a shoot | `_company/paperwork/talent/<person>/<date>_release.pdf` |
| Location release | The place (Locations list) | The location's page | `_company/paperwork/locations/<place>/<date>_release.jpg` |
| Content clearance | One video (a book, a clip, a song) | Releases screen: list the need, then file the signed copy | `<calendar>/paperwork/clearances/` |

- **Print, sign, scan.** Print the form from the shoot's page, or from the person's or place's page. It ends with a page for its QR code. Scan every page into `_company/paperwork/inbox/` once signed. At the next look for new files it is renamed, moved to the person's or place's folder, and becomes their signed release, dated the day it was scanned.
- **Scanned somewhere else?** A signed form in another of the calendar's folders shows on Found files with **File this signed release**.
- **Scanned paperwork** lists what each scan became, and why any was left in the inbox. A blank form has no code, so file it by hand.
- **Signed copy, by hand:** a PDF or a photo uploaded from a phone or browser, or a link, or both. Only people allowed to see the release can open the file.
- **One form covers many videos** until it expires: forms follow the person, the place and the footage.
- **What a video needs is worked out:** everyone booked on its shoots, plus the people and places in the footage it uses. Footage assets carry their shoot, location and people (Asset people), or are marked as needing no release.
- **Where to look:** the Releases section on the video page lists each need with In hand, Missing or Expired. The Problems report shows missing and soon-to-expire releases, and footage whose source isn't recorded.

## 7. Starter Kdenlive project

**Make starter project** on the video page (Videos modify) writes a ready-to-edit Kdenlive project into the video's folder, making that folder and its subfolders on the NAS if they aren't there yet.

**Where it goes:** `<video>/<series>_<video>.kdenlive` (such as `E012/advent-hope/sunday-service_advent-hope.kdenlive`), in the video's folder itself, with every path relative to that folder so a reorder can move the folder to another slot (see "Kdenlive paths" in [nas-layout.md](nas-layout.md)). It never overwrites: a second one is saved as `_v02`, and so on. The video page then shows the full path to copy into Kdenlive.

**What is in it:**

- The segments end to end in rundown order, each with a guide coloured by its kind, at its planned length (one minute when it has no length and nothing placed).
- Each segment's assets, placed by kind and laid end to end on each track in their order in the segment: A-roll on V1 with its sound on A1; B-roll, stock, graphics, lower thirds and photos on V2; voice-over on A2; music on A3; sound effects on A4. A still or a placeholder lasts 5 seconds when something follows it on its track, else to the end of the segment.
- A named, coloured placeholder for each picture asset that has no file yet (A-roll on V1, B-roll and graphics on V2), so the editor sees where it goes; sound still to come (music, voice-over, effects) is named on the segment's guide ("still to come: Theme").
- A coloured placeholder on V1 wherever a segment has nothing there yet, so the rundown reads in order along V1 and a 20-minute rundown already runs 20 minutes.
- Everything else (thumbnails, captions, files whose length is unknown) in the bin, in a folder per segment, plus a "Video" folder for video-wide assets.
- Clip lengths measured with `ffprobe` on the server when it is installed.

**Templates.** The project is built from a template chosen by the video's format:

| Video format | Template | Profile | Export preset it selects |
| --- | --- | --- | --- |
| Long-form, Live stream | `long_form` | 1080p 23.98 fps, 16:9 | YouTube long-form |
| Short / Reel | `short` | 1080x1920 30 fps, 9:16 | YouTube Shorts |

Both extend [`crates/kdenlive/templates/base.kdenlive.xml`](../crates/kdenlive/templates/base.kdenlive.xml), so a layout fix goes in one place.

**Proxies.** Proxy clips are on: when the project first opens, Kdenlive makes small copies of every video wider than 1000 pixels (and images wider than 2000) and edits with those. Kdenlive's project folder is `project/cache` inside the video's folder, so proxies stay on the NAS, are shared by every editor, and are safe to delete later.

**Older projects.** A project made before starter projects used relative paths (saved in `project/`) gets a relative copy in the video's folder from **Upgrade NAS folders** under Admin > Settings, which also moves old `E012_title` folders into their slot folders. It lists what it would do before it does anything; see "Versions" in [nas-layout.md](nas-layout.md).

**Opening it.** Open the project straight from the NAS using the copied path. Paths inside the video's folder are relative, and files from the calendar's library or shared shoots are found through the mount, which is the same path everywhere. A series can also keep a hand-made starter in `_package/project/` for editors who prefer it.

## 8. Editing: the Kdenlive asset sync

The Kdenlive project is the truth about which files a video uses, and the app follows it: every hour, and at once with **Sync from Kdenlive now** on the video page (Assets insert on that calendar).

- **Only the timeline counts.** A file sitting in the bin isn't used yet. Titles and colour clips have no file. A proxied clip counts as its original.
- **A file on the NAS becomes the video's asset.** It is matched to the calendar's asset with that path, or added as a new asset with its kind from the folder rules (Other when no rule fits). A Found files entry for the same path counts as added.
- **What the project drops, the app drops.** A use the sync added ends when the timeline stops using the file; the asset stays in the library. A use a person added by hand stays, since thumbnails and captions never sit on a timeline.
- **A file outside the NAS file root is a warning** on the video and the Problems report until the project stops using it. Move it into the video's folder or the library and relink it in Kdenlive.
- **A project that can't be read is a warning too,** and the uses stay as they were at the last good read.

The sync only reads the project; it never changes a file. It writes only what changed, so an unchanged project leaves nothing in the audit log.

## 9. Export for YouTube

The editor renders in Kdenlive; the app doesn't render and doesn't track the exported file.

1. Open **Render** in Kdenlive. A starter project already selects its preset under Custom: "YouTube long-form" or "YouTube Shorts". If the presets weren't installed (section 1), Kdenlive falls back to its own default, so check first.
2. Save the render into the video's `exports/` folder, named `<series>_<video>_<what>_v<NN>` (no episode number, since that changes when the video is reordered):
    - `exports/review/`: cuts sent round for notes, such as `sunday-service_advent-hope_review_v03.mp4`. Throwaway.
    - `exports/master/`: the finished file, kept forever.
    - `exports/<channel>/`: only when a channel needs its own file (a crop, a length, a bumper), such as `sunday-service_advent-hope_youtube-main_v04.mp4`. A follower that posts the same file needs no folder.
3. Move the video along its workflow: **Send for review**, then **Approve** to Ready.

The presets follow YouTube's recommended upload settings: MP4 with fast start, H.264 High profile, 4:2:0, closed GOP of half the frame rate, BT.709, constant quality CRF 18 with no bitrate cap, and AAC-LC stereo 48 kHz at 384 kbps.

Thumbnails go in `thumbnails/` and captions in `captions/`; the scanner offers them as Thumbnail and Captions assets.

## 10. Publishing and release timing

A video stores one date, its release on the series' clock; every channel's go-live and upload-by time is worked out from it, so moving the release moves everything.

**The rules:**

- **Primary channel:** goes live at the release.
- **Follower:** goes live at the release plus its delay (0 = the same moment). A follower has exactly one primary.
- **Upload by** = go-live minus that channel's upload lead.
- **Finish** = the earliest upload-by over the publications that go out (Skipped and taken-down ones don't count). Milestones, asset needs and stage deadlines count back from the finish.
- Everything counts on the series' clock, so daylight saving is handled the iCalendar way: a skipped clock time uses the offset from before the jump, and a time that happens twice is the first.

**Example:** a Toronto series released Sunday 10:00. YouTube Main is the primary with a 1-day upload lead. Facebook Page follows it with a 2-hour delay and a 2-hour lead.

| Channel | Goes live | Upload by |
| --- | --- | --- |
| YouTube Main (primary) | Sunday 10:00 | Saturday 10:00 |
| Facebook Page (follower) | Sunday 12:00 | Sunday 10:00 |

The finish is Saturday 10:00. The video page shows these times in your own time zone, and the Calendar and Problems screens flag uploads that are due or late.

**On each publication** (Publishing screen):

1. Fill in the title (empty uses the video's working title), description, tags, visibility and Premiere. Template defaults may already be there.
2. Upload the exported file to the platform by hand (section 11), before the upload-by time.
3. Press **Uploaded** (Draft to Scheduled) and paste the **Link on the platform**. The database refuses this while a release is missing or expired.
4. Press **Went live** once it is public; the app records the time.
5. Later steps: **Unschedule**, **Taken down**, or **Skip** a channel (with an optional reason) and **Un-skip** it.
6. Move the video itself to Published on its workflow; that is a separate step.

**Changing channels.** A follower added later gets Drafts for every video still to come. Moving a series or a video to another primary swaps its Draft and Skipped publications for Drafts in the new group; once one is uploaded or live, the move is refused. A person with a channel grant sees only that channel's publications.

## 11. What the app doesn't handle yet

The biggest gap is the last mile: the app knows what to upload and when, but a person moves the file to YouTube and reports back.

| Step | What happens today | What could close the gap |
| --- | --- | --- |
| Upload to YouTube | By hand in YouTube Studio: pick the file, copy title, description and tags from the publication, set visibility, thumbnail and captions, schedule or premiere. Then press Uploaded and paste the link. | YouTube Data API upload from the publication page, using its fields and the export file. |
| Going live | A person presses Went live; nothing checks YouTube. | Read the video's status back from YouTube and record go-live and the link. |
| Rendering | Done in Kdenlive by the editor. | A server-side render with `melt` from the saved project. |
| Tracking the export | The scanner skips `exports/`, so the master and channel files aren't linked to the video or its publications. | Record the latest `exports/master` and `exports/<channel>` file on each publication. |
| Export presets | Installed by hand on each editing computer (section 1). | Shipping them with the Kdenlive install. |
| Copying camera cards | By hand with a checksum tool. | An ingest step that copies and verifies a card into the shoot folder. |
| Whole camera rolls | Found files lists each clip on its own, guessed as A-roll. | Group clips by roll (deferred until it's a problem). |
| New shoot or episode folders | A folder the app doesn't know is listed under the nearest folder it does. | Offer it as a new shoot or video (deferred). |
| Ignoring a whole folder | Ignore each file. | An ignore-folder button (deferred). |
| Video marked Published | Moved by hand on the video's workflow, apart from its publications. | Move it once every publication that goes out is Live. |
| Other platforms (Facebook and so on) | Same as YouTube: manual upload, then the steps in the app. | Each platform's own API. |
