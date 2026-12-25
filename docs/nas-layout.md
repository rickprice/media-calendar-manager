# Media folders on the NAS

How to lay out the footage, assets, editing projects and exports that go with the calendar,
on the company's NAS. Everything lives under one folder, `media-calendar-manager/`, and that
folder is the app's **file root** (`FILE_ROOT`, or Admin > Settings). The app stores every
path relative to it, so the layout below is also the shape of the paths you see in the app.

The app writes into this folder as well as reading it: it creates folders when they are
first needed, writes new Kdenlive starter projects, saves files people upload from their
phone or browser, and keeps a small `media-calendar.toml` in each folder it knows. It never
deletes or overwrites anyone's file. It moves only these:

- a video's folder, from one episode slot to another, when the video is reordered on its series
  page (rule 4), or into its slot by **Upgrade NAS folders** (see "Versions");
- files in an `inbox/`, into the shoot their slate names, when a person asks (see "Slates");
- signed or scanned paperwork, into the folder its label names (see "Scanned paperwork").

See [deployment.md](deployment.md) for mounting it read-write.

Everything here is built, except where it says "not built": how each part works is under
[App changes](#app-changes).

## The idea in four rules

1. **The folders follow the calendar.** Calendar, then series, then episode, the same tree
   you see in the app. Anyone who knows the app can find a file without being told.
2. **Each file lives at the level of the widest thing that uses it.** Used by one episode: in
   the episode. By every episode of one series: in the series' `_package`. By several
   series: in the calendar's `library`. By several calendars: in `_company`.
3. **What the camera recorded stays as it came off the card.** Camera originals go in a
   `shoots` folder, one folder per shoot, and are never renamed, edited or moved. Edits point
   at them; they don't copy them. A shoot for one episode goes in that episode's `shoots`; a
   shoot meant for several videos goes in the calendar's `shoots` (rule 2 again).
4. **Slots stay put; videos move between them.** A series has a fixed folder per episode
   slot, named for its number (`E012`, or the planned date when it has none), and each video
   lives in a folder of its own inside its slot, named for the video (`E012/advent-hope`).
   Slot folders are never renamed or deleted. When a video is reordered into another slot on
   its series page, the app moves the video's folder, whole, into the new slot
   (`E012/advent-hope` to `E014/advent-hope`, making `E014/` if needed) and changes every path
   it saved inside it. Kdenlive projects inside the video folder use relative paths, so they
   still open (see "Kdenlive paths"). A folder saved in the old style (`E012_advent-hope`) is
   moved to the new style on its first reorder, or all at once by **Upgrade NAS folders**
   (see "Versions"). Renaming a video or moving its release date
   doesn't move anything.

## The tree

```text
media-calendar-manager/                      the file root (FILE_ROOT)
├── README.txt                               a short copy of these rules
│
├── _company/                                shared by every calendar
│   ├── gear/                                equipment model thumbnails
│   │   └── sony-fx3.jpg
│   ├── paperwork/                           personal data: tighter NAS permissions
│   │   ├── inbox/                           the scanner saves here; filed by label
│   │   ├── forms/                           your own release form wording, if any
│   │   ├── talent/jane-doe/                 everything one person signed
│   │   │   └── 2026-12-03_release.pdf
│   │   └── locations/cafe-on-king-st/       every release for one place
│   │       └── 2026-11-20_release.jpg
│   ├── templates/
│   │   ├── kdenlive/                        reference projects for kdenlive-starter
│   │   ├── titles/                          Kdenlive title templates (.kdenlivetitle)
│   │   ├── luts/                            colour LUTs (.cube)
│   │   └── render-presets/
│   └── fonts/
│
└── main-brand/                              one folder per calendar
    ├── inbox/                               unsorted arrivals; file them within a week
    ├── library/                             assets shared across series
    │   ├── b-roll/
    │   ├── stock/
    │   ├── graphics/                        logos, bugs, backgrounds
    │   ├── photos/                          headshots, places, licensed photos
    │   ├── lower-thirds/
    │   ├── music/
    │   ├── sfx/
    │   └── other/
    ├── shoots/                              shoots that feed several videos, by year
    │   └── 2026/
    │       └── 2026-12-05_interview-pastor-ann/
    │           ├── A-cam/
    │           │   ├── A001/                one card, copied exactly as it was
    │           │   └── A002/
    │           ├── B-cam/
    │           │   └── B001/
    │           ├── sound/
    │           │   └── S001/
    │           ├── stills/                  photos
    │           ├── media/                   clips and sound uploaded from a phone or browser
    │           └── reports/                 camera and sound reports, copy logs
    ├── paperwork/                           content clearances (a book, a clip)
    │   └── clearances/
    └── sunday-service/                      one folder per series
        ├── _package/                        used by every episode of this series
        │   ├── open/                        the opening titles
        │   ├── close/
        │   ├── music/                       theme and beds
        │   ├── graphics/                    lower-third and thumbnail templates
        │   └── project/                     the series' starter Kdenlive project
        ├── E012/                            a slot: one per episode number, never renamed
        │   └── advent-hope/                 the video in that slot; moves when it is reordered
        │       ├── media-calendar.toml      what this folder holds (the app writes it)
        │       ├── sunday-service_advent-hope.kdenlive   the project, paths relative to here
        │       ├── shoots/                  shoots for this video only
        │       │   └── 2026-12-03_sermon-studio-a/
        │       │       └── A-cam/A001/      same layout as the calendar's shoots
        │       ├── project/
        │       │   └── cache/               Kdenlive proxies and thumbnails (rebuildable)
        │       ├── media/                   made for this video only
        │       │   ├── footage/             screen recordings, phone clips, not from a shoot
        │       │   ├── graphics/
        │       │   ├── photos/              edited or sent-in photos for this video
        │       │   └── audio/               voice-over, music edits
        │       ├── captions/
        │       │   └── sunday-service_advent-hope_en.srt
        │       ├── thumbnails/
        │       │   └── sunday-service_advent-hope_thumb_v02.png
        │       └── exports/
        │           ├── review/              cuts sent round for notes
        │           │   └── sunday-service_advent-hope_review_v03.mp4
        │           ├── master/              the finished, high-quality file
        │           │   └── sunday-service_advent-hope_master_v04.mov
        │           ├── youtube-main/        one folder per channel that gets its own file
        │           │   └── sunday-service_advent-hope_youtube-main_v04.mp4
        │           └── facebook-page/
        ├── E013/                            made when a video first needs a folder there
        └── 2026-12-24/                      a slot with no episode number (see Names)
            └── christmas-eve/
```

## What goes where

| You have | It goes in | Why there |
| --- | --- | --- |
| Cards from a shoot for one video | `<video>/shoots/<date>_<shoot>/<cam>/<roll>/` | Only this video uses it, so it sits beside the edit. |
| Cards from a shoot for several videos (B-roll day, a conference, an interview cut into a series) | `<calendar>/shoots/<year>/<date>_<shoot>/<cam>/<roll>/` | Several videos draw on it, so no one episode owns it. |
| A clip a guest emailed, a phone video | `<calendar>/inbox/`, then filed | Somewhere to land before anyone decides what it is. |
| Music, sound effects, stock, logos used by several series | `<calendar>/library/<kind>/` | The calendar's asset library, like the app's. |
| The series' open, theme, lower-third template | `<calendar>/<series>/_package/` | Every episode of the series uses it, no other series does. |
| Graphics, photos, voice-over, screen recordings for one video | `<video>/media/` | Only this video uses it. |
| Photos taken at a shoot | that shoot's `stills/`, as they came off the camera | Like footage, they are originals. |
| Photos used across series (host headshots, the building), licensed photos | `<calendar>/library/photos/` | Kept apart from logos and designed graphics. |
| The Kdenlive project | `<video>/` | Beside what it edits, so its paths stay relative (see "Kdenlive paths"). |
| Proxies and Kdenlive's thumbnails | `<video>/project/cache/` | Shared by every editor, and safe to delete. |
| Review cuts | `<video>/exports/review/` | Throwaway; delete after the episode is live. |
| The finished master | `<video>/exports/master/` | The one file every channel version is made from. Keep forever. |
| A channel's own upload (its crop, length, bumper) | `<video>/exports/<channel>/` | Only when it differs from the master. A follower that posts the same file needs no folder. |
| Thumbnails, captions | `<video>/thumbnails/`, `<video>/captions/` | Delivered with the video; named for the channel when they differ. |
| Signed talent releases | `_company/paperwork/talent/<person>/` | Kept with the person (talent is company-wide), named for the day it was filed. One release covers every video until it expires. Personal data: give `paperwork` folders tighter NAS permissions than the rest. |
| Signed location releases | `_company/paperwork/locations/<place>/` | Kept with the location, named for the day it was filed. One release covers every video until it expires. |
| Release form wording | `_company/paperwork/forms/` | `talent_release.md` and `location_release.md`: the company's own wording for printed release forms (README, "Release forms"). None: the built-in wording. |
| Scanned paperwork | `_company/paperwork/inbox/`, then filed | The office scanner saves here. A scan with a paperwork label is filed by itself (see "Scanned paperwork"); the rest wait for a person. |
| Signed content clearances | `<calendar>/paperwork/clearances/` | Named for the video and what is cleared. |
| Equipment model pictures | `_company/gear/` | Gear is company-wide in the app. |
| Kdenlive templates, LUTs, fonts | `_company/templates/`, `_company/fonts/` | Used by every calendar. |

**Which `shoots` folder?** Decide when the shoot is planned: if it is booked for one episode
and nothing else, use that episode's `shoots`; if it is meant for more than one video, or you
aren't sure, use the calendar's. Inside, both look the same: `<date>_<shoot>/<cam>/<roll>/`
(the episode's has no year folder, since an episode has only a few shoots).

**When a one-episode shoot later feeds another video**, leave the footage where it is. The
second video's assets simply point into the first episode's `shoots` folder; the app shows
the path, so nobody has to guess. Don't copy it (two copies drift apart and double the space)
and don't move it (the first episode's project and assets would lose their files). Move it to
the calendar's `shoots` only if you also update every path that points at it, which
**Move a folder** (Admin > Settings) does in one step.

The same goes for any other file: when an asset made for one episode later gets reused, leave it where it is: the app keeps
its path, and moving it would break that link. Move it to the library only if you also update
the asset's path in the app.

## Names

The same rules for every folder and file, so names work on Windows, Mac and Linux, in
shells and in URLs:

- **Lowercase letters, digits and hyphens** inside a part: `advent-hope`, `pastor-ann`.
  No spaces, accents or punctuation. Keep a part under about 40 characters.
- **Underscores separate parts**: `2026-12-05_interview-pastor-ann`,
  `sunday-service_advent-hope_master_v04.mov`.
- **Dates are ISO 8601**, `YYYY-MM-DD`, so folders sort by date.
- **A leading underscore** marks a folder that is not a calendar, series or episode
  (`_company`, `_package`), and sorts it first.
- **Versions are `_v01`, `_v02`**, two digits, at the end before the extension. Never
  `final`, `final2` or `new`.

Each kind of folder gets its name from the app:

| Folder | Named from | Example |
| --- | --- | --- |
| Calendar | the calendar's name | `main-brand` |
| Series | the series' title | `sunday-service` |
| Episode slot with a number | `E` + number to 3 digits | `E012` |
| Episode slot without a number | the release date it was first planned for | `2026-12-24` |
| Video (inside its slot) | the video's working title | `advent-hope` |
| Shoot | the appointment's date + name (under its year in the calendar's `shoots`) | `2026-12-05_interview-pastor-ann` |
| Channel exports | the channel's name | `youtube-main` |
| Camera / roll | camera letter + `-cam`, then letter + 3-digit roll, in the order the cards were shot | `A-cam/A001`, `sound/S001` |

Slots are named by number because a slot's number never changes; what changes is which
video sits in it. A slot without a number keeps the date it was first planned for, even if
the release moves later; the app shows the real date. The video's own folder is named for the
video, so it says what it holds wherever it is moved.

**Files that leave their folder** (exports, thumbnails, captions, projects) start with the
series and the video's folder name, so a file found on someone's desktop or attached to an
email still says what it is. The episode number is left out because it changes when the
video is reordered:

```text
<series>_<video>_<what>[_<channel>]_v<NN>.<ext>
sunday-service_advent-hope.kdenlive
sunday-service_advent-hope_master_v04.mov
sunday-service_advent-hope_youtube-main_v04.mp4
sunday-service_advent-hope_thumb_youtube-main_v02.png
sunday-service_advent-hope_en.srt
```

Camera originals keep the names the camera gave them (`C0001.MP4`, `A001C003_261205_R1AB.mov`).
Renaming them breaks the camera's own metadata and the link back to camera reports.

## Shoot day: copying cards

1. Copy each card whole into its roll folder (`A-cam/A001/`), with the camera's folder
   structure intact. Don't pick out clips.
2. Check the copy against the card before the card is wiped, with a tool that compares
   checksums (`rsync --checksum`, Shotput Pro, Hedge or similar). Save its log in `reports/`.
3. One card, one roll number, never reused. A second camera gets the next letter.
4. Add the clips the edit will use as assets in the app, with their path below the file
   root. The asset's path points into whichever `shoots/` holds the card; nothing is copied.

### From a phone or a desktop

On the shoot's appointment page, **Upload to the shoot** sends any number of files straight
into the shoot's folder: videos and sound into `media/`, photos into `stills/`, or a folder
you name (`A-cam/A002`, `sound`). Video with a variable frame rate, which is what most phones
record, is re-encoded on the server at the nearest standard constant rate (H.264 and AAC in an
MP4, high quality) before it lands, because Kdenlive drifts out of sync on variable rate
clips; untick the box to keep the file exactly as recorded. The re-encode is the one
exception to "originals as they came off the card", and only for video uploaded this way.
Then add the files as assets from Found files, like a copied card.

### Slates

Every shoot has a slate: **Slate** on the shoot's page (and on My appointments) shows a QR code
holding the calendar, the video, the location, the shoot's name and its **slate number**, a
number the app gives each shoot once and never reuses. It is the label format of
[field-label-tools](https://github.com/rickprice/field-label-tools): hold the code up in front
of each camera for a couple of seconds at the start of the first take or after a card change,
or print the page and tape it to a board. When an admin has saved the address of
field-label-tools' slate page (Admin > Settings), **Open slate and timecode** opens it with the
shoot filled in; it plays the same fields as timecode, so a sound recorder or a camera's sound
input that hears it carries the shoot in every file, with no picture needed.

After each look for new files, the server reads each new find once, in the background, one file
at a time:

- a photo (JPEG, PNG, or camera RAW: CR2, CR3, NEF, ARW, DNG, RAF, RW2…): a QR code;
- a video (including MXF and AVCHD): a QR code in its first two minutes, else timecode in any
  sound channel;
- a sound file (WAV, BWF, FLAC, MP3, AAC…): timecode in any channel.

A file with no slate of its own **follows the QR slate before it** in the same folder, by name,
because cameras number their files in the order they shot them: shoot the slate once and the
clips or photos after it on that card are the same shoot, until the next slate. When a card
rolls over into its next numbered folder (`DCIM/100CANON`, then `101CANON`; `100GOPRO`, then
`101GOPRO`), the run carries on into it. A find whose slate names
a shoot on its own calendar guesses that shoot's video, shows the shoot in Found files, and
once added its asset belongs to the shoot (which is what releases are worked out from). The
shoot's slate page lists every file filed by it.

**Filing the inbox.** A find in an `inbox/` folder whose slate names a shoot can be moved into
that shoot's folder from Found files, one at a time or all ticked at once: photos into
`stills/`, everything else into `media/`, never over a file that is there. Camera cards copied
into `shoots/` stay exactly where they were copied (rule 3); their slate only links them to the
shoot. Reading video and sound needs `ffmpeg` and `ffprobe` on the server; without them those
files wait unread.

### Which camera made it

The same reader also reads what each file says about the device that made it: the make, model
and serial number in a photo's EXIF (RAW too), in the XML file a Sony, Canon or Panasonic P2
camera keeps beside each clip (`C0001M01.XML`, `CONTENTS/CLIP/<clip>.XML`), or in a video's or
sound file's own tags. That names a piece of your gear:

1. the one piece whose serial number (under Gear) is the file's; else
2. the one piece packed for the file's shoot (by slate) whose model shares a model word with
   the file's: a gear model named `Sony FX3` matches a file from an `ILME-FX3`.

Two pieces that fit equally match neither, and nothing is guessed. The match is worked out
afresh each time, so typing a serial into the gear later, or finishing the shoot's packing
list, still files earlier finds. Found files shows each find's camera; an asset added from it
keeps it, under "Camera or recorder" on the asset, where a person can change it. The folder
letters (`A-cam`, `B-cam`) stay roles on the day, not cameras. Phones and action cameras often
write a model but no serial: put one of them in the shoot's packing list and its files match.

### Scanned paperwork

Paperwork carries a field-label QR code too, so a scan files itself. A paperwork label's id is
its number (`paperwork_labels`, one sequence for every kind) and its extra field `paperwork`
says its kind, so it is never taken for a shoot's slate:

- **Release forms.** On a person's or a place's page, "Print a release form to sign" makes a
  form with what it covers and how many months it lasts (for a place, also who will sign). A
  shoot's page prints one for each person booked and for its place, filled in from the shoot. The
  code is on a last page of its own, so scan every page. Needs Insert on Talent or Locations. The
  wording and how to use your own are in the README ("Release forms").
- **Paperwork folders.** Under Admin > Paperwork folders, an admin names a folder on the NAS
  (`_company/paperwork/receipts`) and prints its cover sheet. It can be used again and again.

Scan into `_company/paperwork/inbox/` (a PDF, or a phone photo of the page). After every look
for new files (hourly, "Look for new files" on Found files, or "Look for new files now" on Scanned paperwork: one check, which files the inbox before the page comes back and says what it did), the server reads each new
scan once, looking at the last 20 pages from the end (rendered at 300 dpi, so print the code at
least 2 inches across), and files it as the server:

| The label | What happens |
|---|---|
| A talent or location release form | Moves to the person's or the place's paperwork folder as `<day scanned>_release.pdf` and becomes their signed release: what it covers from the form, signed the day it was scanned, expiring that many months later. One form makes one release; a second scan of it stays in the inbox. Edit the dates on the release if it was signed earlier. |
| A paperwork folder's cover sheet | Moves into that folder as `<day scanned>_<label name>.pdf` (`2026-12-04_receipts.pdf`). |
| None, a shoot slate, a number the app didn't print, or a password-protected PDF | Stays in the inbox, for a person to file. |

A scan less than a minute old waits for the next look (the scanner may still be writing it),
and a file is read again only if it changes. **Scanned paperwork** (`/paperwork`, for people who
may see Talent) lists what each scan became and why anything was left.

**Found anywhere else.** A signed form scanned into some other folder in a calendar (a
calendar's `inbox/`, or a folder someone made for scans) is a find on **Found files** like any
other file. Its slate is read there too (PDFs from the last page back, photos whole), so the
list shows "Signed talent release, form 12" and its page offers **File this signed release**:
the same move and the same standard name as the paperwork inbox, filed as the person who
pressed it. It takes Found files modify on the calendar and Insert on Talent or Locations (an
admin for a cover sheet). The find is then done with, and Scanned paperwork lists it.
Media files are never renamed. Found files can also upload files into a calendar's `inbox/`.
Admin > Settings > **Where things are** lists every inbox and paperwork folder.

### MXF cards

Pro cameras (Sony XDCAM and XAVC, Panasonic P2, Canon XF) record MXF files inside the card's
own folder layout. Copy the card whole like any other, and add the clips as assets:

- **Sony:** the clips are `XDROOT/Clip/*.MXF`. Picture and sound are in one file.
- **Panasonic P2:** the picture is `CONTENTS/VIDEO/*.MXF` and each sound channel is its own
  file in `CONTENTS/AUDIO/`. Add the sound files too when the edit uses the camera's sound.
- **Canon XF:** the clips are `CONTENTS/CLIPS001/<clip>/*.MXF`; a long take is split across
  several numbered files in the same folder.

The scanner skips the card folders that hold no footage (camera metadata, thumbnails,
low-resolution proxies, voice memos), so a card lists its clips, as A-roll like any shoot.
The metadata files cameras keep beside each clip (Sony's `C0001M01.XML`, Canon's `.XML`,
`.CIF`, `.CPF`) are still listed: tick them all and ignore them. Kdenlive opens MXF directly.
Browsers can't play MXF, so the app offers no preview for it, only the path to open it from
the NAS (the same goes for AVCHD `.MTS`, `.mkv` and `.avi`).

## How the app derives paths

Everything the app stores is a path below the file root, so for the example above:

| Thing | Path the app stores |
| --- | --- |
| The video's folder | `main-brand/sunday-service/E012/advent-hope` |
| Its Kdenlive project | `main-brand/sunday-service/E012/advent-hope/sunday-service_advent-hope.kdenlive` |
| A clip from a shared shoot (asset) | `main-brand/shoots/2026/2026-12-05_interview-pastor-ann/A-cam/A001/C0003.MP4` |
| A clip from the video's own shoot (asset) | `main-brand/sunday-service/E012/advent-hope/shoots/2026-12-03_sermon-studio-a/A-cam/A001/C0001.MP4` |
| The series' theme (asset) | `main-brand/sunday-service/_package/music/sunday-service_theme.wav` |
| An equipment model's thumbnail | `_company/gear/sony-fx3.jpg` |
| Jane Doe's signed release, filed on 3 December 2026 | `_company/paperwork/talent/jane-doe/2026-12-03_release.pdf` |

The NAS is mounted at the file root's path on the server and on every editing computer, so
the full path is the same everywhere (`/mnt/media/media-calendar-manager/main-brand/…`).
Everything stays on the NAS: projects, proxies (`project/cache`), renders and originals.

The app **suggests** a folder from the names when a calendar, series, video or shoot is
made and **saves** it. It always reads the saved path, not one worked out again from today's
names, so renaming a video or moving its date leaves its files where they are. The one change
it makes by itself is a reorder: the video's folder moves to its new slot and every saved path
inside it follows, in one audited step.

**Folders are made when they are needed.** Saving a folder in the app makes nothing on the
NAS. A video's folder is made, with its full set of subfolders (`shoots`, `project/cache`,
`media/…`, `captions`, `thumbnails`, `exports/…`) and its `media-calendar.toml`, the first
time something needs it: a starter project, or an upload into it. Its slot folder is made then
too. A reorder moves a video's folder only if it is already on the NAS, making just the bare
slot folder to hold it; otherwise only the saved paths change. So planning ideas that never get
made leave no empty folders behind.

**Kdenlive starter projects.** "Make starter project" on a video's page (needs Videos
modify) writes `<video>/<series>_<video>.kdenlive`, or `…_v02.kdenlive` and on if
that name is taken, and makes the video's folders if they aren't there yet. It never overwrites a file. The project
holds:

- the segments in running order, each with a guide, at its planned length (a one-minute
  placeholder when it has neither a length nor anything placed);
- each segment's assets, placed by kind: A-roll on V1 (its sound on A1),
  B-roll, stock, graphics, lower thirds and photos on V2, voice-over on A2, music on A3,
  sound effects on A4. On each track they follow each other end to end, in their order in the
  segment ("Place in the segment" on the asset's use). A picture asset with no file yet gets a
  named placeholder on its track,
  and sound still to come is named on the segment's guide; V1 always has something, the
  segment's own placeholder when nothing else is there. A still or a placeholder lasts 5 seconds
  when something follows it on its track, else to the end of the segment. Thumbnails, captions and
  anything whose length can't be known go in the bin, in the segment's folder. Video-wide assets go
  in a "Video" bin folder;
- every path relative to the video's folder, with no fixed root, so the project opens
  wherever the folder is (see "Kdenlive paths");
- `project/cache` (inside the video's folder) as Kdenlive's project folder, for proxies.

Files are measured on the server with `ffprobe` when it is installed; without it, a placed
clip runs for its segment's planned length. The path is saved on the video
(`videos.project_path`), whose page shows its full path to copy.

A series' `_package/project/` can hold its own starter project for editors who'd rather begin
from a hand-made one.

## Finding new files

Folders, not file names, say what a file is. The scanner (item 6 below) walks the tree and
works out each new file from where it sits:

- **What it belongs to** comes from the folders the app has saved: a file under
  `main-brand/sunday-service/E012/advent-hope/` belongs to that video, one under a shoot's
  folder to that shoot, one under `library/` or `_package/` to the calendar's library.
- **What kind it is** comes from the folder it is in, using the table below.
- **The file name helps but never decides.** A name in the
  `<series>_<video>_<what>[_<channel>]_v<NN>` pattern tells versions apart and flags a file
  that looks like it is in the wrong video. Camera originals and files from outside keep
  whatever names they came with, so a scheme that relied on names could never catch them.

| Folder | Asset kind in the app |
| --- | --- |
| `shoots/…/<X>-cam/` | A-roll (a person changes it to B-roll for a calendar shoot) |
| `shoots/…/sound/` | A-roll sound, kept with its shoot |
| `shoots/…/stills/` | Photo |
| `library/photos/`, `media/photos/` | Photo |
| `library/b-roll/` | B-roll |
| `library/stock/` | Stock footage |
| `library/graphics/`, `media/graphics/`, `_package/graphics/`, `_package/open/`, `_package/close/` | Graphic |
| `library/lower-thirds/` | Lower third |
| `library/music/`, `_package/music/` | Music bed |
| `library/sfx/` | Sound effects |
| `media/audio/` | Voice-over |
| `media/footage/` | B-roll |
| `thumbnails/` | Thumbnail |
| `captions/` | Captions |
| `library/other/` | Other |
| `exports/<channel>/`, `exports/master/` | Not an asset: the file for that channel's publication, or the master |
| `exports/review/`, `project/`, `project/cache/`, `shoots/…/reports/`, `*.kdenlive`, `media-calendar.toml` | Ignored |
| Camera card folders that hold no footage: `XDROOT/General`, `Sub`, `Edit`, `Take`, `Thmbnl` (Sony); `CONTENTS/CLIP`, `ICON`, `PROXY`, `VOICE` (Panasonic P2) | Ignored (see "MXF cards" below) |
| `inbox/`, or any folder not in this list | Listed for a person to file; never imported |

**Not built:** finding a shoot's cards as whole rolls ("new roll `A-cam/A003` on Interview: Pastor
Ann"). For now each clip is listed on its own.

**A person confirms each find,** unless an admin has set its folder to add by itself (below). The scanner fills a
list of found files, each with its guessed video and kind. From there a person either:

- **matches** it to an asset the video is still waiting for (a planned Thumbnail, say), which
  fills in that asset's path; or
- **adds** it as a new asset, with the guesses filled in and changeable; or
- **ignores** it, and it is not offered again.

**Unexpected files are welcome.** Most finds won't match anything planned: an extra B-roll
clip, a second thumbnail, a new music bed. Adding them should be quicker than typing them in:

- **Add many at once.** Tick several finds (or a whole roll, or everything new in a folder)
  and add them as new assets in one step, each with its guessed video and kind.
- **New folders, not just new files (not built).** A shoot folder the app doesn't know yet
  (`shoots/2026/2026-12-09_choir-rehearsal/`) would be offered as a new shoot on the right video,
  with its date and name read from the folder name and its folder saved. A new episode
  folder would be offered the same way, as a new video in that series. A person would still check the
  details, because a folder name can't give a release time or a workflow.
- **Folders that add by themselves (optional).** An admin can mark a folder, say
  `library/sfx/`, as one whose new files become assets without anyone confirming. The audit
  log records them as added by the scanner, from that folder's setting. Off by default; turn
  it on only for folders where a wrong guess costs nothing.

Each of those is an ordinary write, so it goes through the usual access check and lands in
the audit log under the person who did it. Outside folders set to add by themselves, a stray file never turns into a wrong
asset by itself, and someone without access to a calendar never sees its found files.

## Finding a folder

Every calendar, series, video and shoot folder holds a small `media-calendar.toml` that
the app writes: the record's id and page, its title, series, episode number, release (on the
series' clock), format and state. The app rewrites it every hour (and when it makes a starter
project) whenever one of those changes, so it is right even when a folder's name is not.
Its first lines say which `format` the file is and which folder `layout` the folder follows
(see "Versions"). Edit things in the app, not in the file. The app never makes a folder just for this file,
and leaves alone a file of that name that it didn't write. The file scanner skips it.

From a shell at the top of the NAS folder, with ripgrep:

```sh
rg -i -g media-calendar.toml "advent hope"          # which folder is that video?
rg -l -g media-calendar.toml 'state = "Editing"'    # every folder being edited
rg -l -g media-calendar.toml 'id = "4f1c…"'         # the folder of a record from the app
```

## Kdenlive paths

A starter project sits in its video's folder and names every file relative to that folder
(`media/footage/a.mov`, `shoots/2026-12-03_sermon/A-cam/A001/C0001.MP4`,
`../../../library/music/theme.wav`), with no fixed `root`, so it opens wherever the folder is.
Kdenlive's cache and proxies go in `project/cache` (also relative).

When Kdenlive saves, it keeps a path relative only if the file is **inside the project's
folder**, and writes a full path for anything else (checked in the Kdenlive 26.04.3 and MLT
source). That is why the project lives in the video's folder and not in `project/`: the
video's own files (`media/`, `shoots/`, `captions/`) stay relative, so moving the video's
folder to another slot never breaks the project. Files from the series' `_package/` or the
calendar's `library/` or `shoots/` become full paths after the first save; that still works
because the NAS is mounted at the same path everywhere, and a reorder doesn't move them.
When a saved project's `root` folder is gone (the folder moved), Kdenlive uses the project
file's own folder instead, and so does the app's project sync.

Projects made before this change sit in `project/`, so their own files are full paths once
Kdenlive has saved them. **Upgrade NAS folders** (see "Versions") writes each one a copy with
relative paths in the video's folder and points the video at it.

## Versions

Everything the app writes on the NAS carries a version number, so a later version of the app
can tell old files from new and bring them up to date:

| What | Where the number is | Versions |
| --- | --- | --- |
| Folder layout | `layout =` in each `media-calendar.toml` | 1: episode folders named `E012_title`. 2: a slot folder with the video's folder inside, `E012/title`. |
| The folder file itself | `format =` in each `media-calendar.toml` | 1: the keys described under "Finding a folder". |
| Starter projects | `kdenlive:docproperties.mediacalendartemplate` in the `.kdenlive` | 1 (no number): full paths, saved in `project/`. 2: paths relative to the project's own folder, no fixed root. |

Kdenlive keeps settings it doesn't know when it saves, so a project keeps its number after an
editor works on it. The numbers live in code as `folder_files::LAYOUT`, `folder_files::FORMAT`
and `kdenlive::TEMPLATE_VERSION`; raise one whenever what it describes changes in a way old
files need upgrading for, and teach the upgrade below the step.

**Upgrade NAS folders** (Admin > Settings, admins only) brings older folders and files up to
the current versions. It first lists, video by video, what it would do, and changes nothing.
Press **Upgrade** and, for each video:

1. a layout 1 folder (`sunday/E012_hope`) moves into its slot folder (`sunday/E012/hope`): it
   is renamed on the NAS, the slot folder made if needed, and every path the app saved inside
   it follows, in one audited transaction (a folder not on the NAS yet only has its paths
   changed);
2. a project older than version 2 gets a copy, `<series>_<video>.kdenlive`, in the video's
   folder, with every path made relative to it and the version recorded, and the video points
   at the copy. The old project stays where it was, unchanged;
3. every `media-calendar.toml` is rewritten with its new `layout`.

Nothing is deleted or written over: a taken name gets `_v02`, and a video whose new folder is
already taken (on the NAS or by another video) is left, with the reason listed. Close the
videos' projects in Kdenlive first. Running it again finds nothing to do. To find what still
needs it from a shell: `rg -l -g media-calendar.toml 'layout = 1'`.

## Kdenlive projects stay in step

Editors work in Kdenlive, so a video's project (the `.kdenlive` in its folder) is the truth about
which files the video uses; the app follows it. Every hour, before it looks for new files,
the app reads each video's project (and "Sync from Kdenlive now" on the video page does it at
once, for anyone with Assets insert on that calendar):

- **Only the timeline counts.** A file sitting in the project bin isn't used yet. Colours,
  titles and other generated clips have no file. A proxied clip counts as its original.
- **A file on the NAS becomes the video's asset.** It is matched to the calendar's asset with
  that path; a file with no asset yet becomes a new one, its kind from the folder table above
  (Other when no folder says), and a found file with that path counts as added.
- **What the project drops, the app drops.** A use the sync added ends once the project stops
  using the file (the asset itself stays in the library). A use a person added by hand stays,
  because thumbnails and captions never sit on a timeline. A file a segment already uses
  isn't added again for the whole video.
- **A file outside the file root is a warning.** The app can't keep track of it, so it is
  listed on the video and on the Problems report until the project stops using it. Move the
  file into the video's folder (or the library) and point Kdenlive at the new place.
- **A project that can't be read is a warning too,** and the video's uses stay as they were at
  the last good read.

Nothing here changes a file: the sync only reads projects.

## Archive and clean-up

Archiving something in the app hides it; it does not move files. Leave them where they are.

When the NAS fills up, these are safe to delete once an episode is live, in this order:

1. `project/cache/`: Kdenlive rebuilds proxies when it needs them.
2. `exports/review/`.
3. Older versions in `exports/`, keeping the highest `_v` in each folder.

Never delete any `shoots/`, `exports/master/` or `paperwork/` without a decision to: they are the
company's originals, the finished programme, and its legal proof.

To move a finished calendar or series to slower storage, move the whole folder, then change
the stored paths that start with it in one step (see below), so nothing breaks half way.

## Setting it up

The app makes these folders itself: when the file root is saved, before every hourly look for
new files (only when the root already holds something, so an unmounted NAS never fills the
server's disk), and with **Create missing folders** under Admin > Settings > Where things are,
which lists what it made. It only ever makes folders. By hand, for a calendar called
`main-brand`, that is:

```sh
cd /mnt/media/media-calendar-manager      # wherever the NAS is mounted
mkdir -p _company/{gear,fonts,templates/{kdenlive,titles,luts,render-presets}}
mkdir -p _company/paperwork/{inbox,talent,locations,forms}
mkdir -p main-brand/{inbox,shoots,paperwork/clearances}
mkdir -p main-brand/library/{b-roll,stock,graphics,photos,lower-thirds,music,sfx,other}
```

Then for each series:

```sh
mkdir -p main-brand/sunday-service/_package/{open,close,music,graphics,project}
```

Leave the slot and video folders to the app: it makes `E012/advent-hope/` and everything in
it the first time the video needs them. By hand, the same thing is:

```sh
mkdir -p main-brand/sunday-service/E012/advent-hope/{shoots,project/cache,media/{footage,graphics,photos,audio},captions,thumbnails,exports/{review,master}}
```

## App changes

All of these are built; the notes below say how each works and what is still left out.

1. **A saved folder** (built, migration 0017). `folder_path` on calendars, series, videos
   and appointments: a path below the file root, named from the names above when the row is
   made (`calendar_folder()`, `series_folder()`, `video_folder()`, `appointment_folder()`;
   a video's is `<series>/E012/<title>`), changed on its own only when a reorder moves a
   video to another slot, editable on each form ("Folder on the NAS"; empty keeps it).
   Unique among all rows of its table, archived ones included, so a second "Sunday service"
   gets `sunday-service-2`. An appointment's folder starts in its video's `shoots/`;
   change it to the calendar's `shoots/` for a shoot meant for several videos. The series,
   video and appointment pages show the folder with the full path to copy.
2. **Suggested asset paths** (built). Each asset kind has a library folder and an episode
   folder (`asset_kinds.library_folder`, `episode_folder`). An asset with no file shows the
   folder its file would go in: the video's when exactly one video uses it, else the
   calendar's `library/<kind>/`. A file typed as a bare name (`intro.wav`) is saved in that
   folder.
3. **One Kdenlive project per video** (built, migration 0018). The generator makes one project per episode, but the
   app links a project per segment (`segments.project_url`). A `videos.project_path`, filled
   from the folder above, fits how the starter is used; segments can keep theirs for anyone
   editing a segment on its own.
4. **"Make starter project" on a video** (built). Fills a `kdenlive::Spec` from the rundown and its
   assets and writes it into the video's folder, with relative paths. The app writes it into the file root,
   which is why [deployment.md](deployment.md) mounts the share read-write. It never
   overwrites: if a project is already there, the new one gets the next free name.
5. **Move a folder** (built, Admin > Settings). An admin action that changes every stored path starting with one prefix
   (folders of every kind, assets, video projects, found files, signed forms, scans and model
   thumbnails) in one audited transaction, for
   when a calendar or series moves to other storage.
6. **Find new files** (built, migration 0020). The server looks every hour, and anyone who
   can act on finds can press "Look for new files". It walks each calendar's folder (not
   `_company/`), skips hidden files, links, `paperwork/` and paths an asset already has, and
   lists the rest in `found_files`: path, size, changed time, the calendar and video whose
   folders hold it, and the kind its folder suggests. Rows are never deleted, only resolved
   (added, matched or ignored). It is its own screen, **Found files** (`found_files`),
   granted per role like any other, company-wide or on a calendar: view to see the list,
   modify to match or ignore. Adding a find as a new asset also needs insert on Assets, and
   matching it to a planned asset needs modify on Assets, so the screen never lets anyone do
   more to assets than their role already allows. The folder-to-kind table above lives in the
   database (`found_file_folders`, Admin > File folders), where an admin adds folders and
   marks the ones that add by themselves (`library/sfx/`, say); those assets are recorded in
   the audit log as the server's. A folder with no kind (`project/`, `exports/`, `reports/`)
   is skipped with everything in it. Not built yet: finding whole camera rolls and offering
   new shoot or episode folders as new appointments or videos; for now each clip is listed
   on its own, guessed as A-roll, and a new folder's files are listed under the nearest
   folder the app knows.
7. **Versions and Upgrade NAS folders** (built). Folder files carry `format` and `layout`,
   starter projects their template version, and Admin > Settings > Upgrade NAS folders moves
   old folders into slot folders and gives old projects relative copies (see "Versions").
8. **Reorder episodes** (built, migration 0030). A series page moves a video into another slot; its
   folder moves with it, on the NAS and in every saved path (rule 4). The move is refused if a
   Kdenlive project in the folder still names its files by full path: run Upgrade NAS folders first.
9. **Slates and cameras** (built, migrations 0026 and 0027). Each find is read once for its
   shoot's slate and for the camera that made it (see "Slates" and "Which camera made it").
10. **Scanned paperwork** (built, migrations 0028, 0031 and 0032). Printed forms and cover sheets
    file themselves when scanned, and a signed release found in a calendar's folders can be filed
    from Found files (see "Scanned paperwork").
11. **Standard folders** (built). Made when missing, and listed under Admin > Settings > Where
    things are (see "Setting it up").
