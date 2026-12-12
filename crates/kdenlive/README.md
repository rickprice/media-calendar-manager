# kdenlive

Writes Kdenlive starter projects from a short description of the show: the profile, the
tracks, the segments in running order with the clips each one uses, and extra files for the
bin. Use it as a library (the calendar app can fill a `Spec` from a video's segments and
assets) or from the command line with a YAML file.

What you get when you open the project:

- The timeline is named after the show, with 2 video and 4 audio tracks unless you ask for
  others.
- Segments sit end to end. Each one has a guide that spans it, coloured by its kind (intro,
  song, interview …), so the rundown reads straight off the timeline ruler.
- V1 carries the rundown: a segment with nothing on V1 gets a coloured placeholder clip of
  its length there, so the segments read in order and a 20-minute rundown already runs 20
  minutes.
- A segment's `placeholders` stand in for pictures not shot or made yet: named, coloured
  clips on the video track they will go on. Its `note` is added to its guide.
- Every file is in the bin, in folders: a clip's `folder`, else the segment's title. Files
  under `assets` that no segment uses go in the bin too (in `Media` unless given a folder).

The output follows Kdenlive 26.04's project format (document version 1.1, used since
Kdenlive 23.04). Kdenlive re-reads every file when the project opens, so file hashes and
sizes are left for it to fill in.

## Command line

```sh
cargo run -p kdenlive --bin kdenlive-starter -- show.yaml -o show.kdenlive
```

- `-o` defaults to the YAML's name with `.kdenlive`.
- Files are probed with `ffprobe` to learn their length and whether they have picture and
  sound. A file that can't be probed gets a warning and its length from `assets`.
- `--no-probe` skips probing altogether (the NAS isn't mounted where you generate). Lengths
  then come from the YAML, and the kind of file is guessed from its extension.
- Relative `media_root` and `project_folder` are relative to the YAML file. The project
  folder (where Kdenlive keeps its cache) defaults to the output file's folder.
- Every path in the project is written relative to the output file's folder, with no fixed
  `root`, so the project still opens after its folder is moved or renamed (Kdenlive and melt
  take relative paths from the project file's folder). A file with nothing but `/` in common
  with it keeps its full path. In code, set `Spec::saved_in` to the folder the file goes in.
  Kdenlive itself writes full paths for files outside the project's folder when it saves, so
  keep the project beside the media it uses.
- Every project records the starter-project version that made it
  (`kdenlive:docproperties.mediacalendartemplate`, `kdenlive::TEMPLATE_VERSION`, now 2).
  `kdenlive::template_version` reads it back (1 when missing), and `kdenlive::relocate` rewrites
  an older saved project for a new folder with relative paths, touching only path properties.

## The YAML

See [`examples/variety-show.yaml`](examples/variety-show.yaml) for a full 20-minute show.

```yaml
title: "Variety Hour, episode 12"   # the timeline's name
output: long_form                   # the default; or short (picks the template)
profile: atsc_1080p_2398            # default: atsc_1080p_2398, or vertical_hd_30 for a short;
                                    # atsc_720p_*, atsc_1080p_*, uhd_2160p_* with 2398, 24,
                                    # 25, 2997, 30, 50, 5994 or 60, or vertical_hd_30 / _60
media_root: /mnt/nas/media          # clip paths are relative to this
tracks: { video: 2, audio: 4 }      # the default

segments:
  - title: Intro
    kind: intro                     # guide category (colour)
    planned: "0:30"                 # at least this long; longer clips stretch it
    clips:
      - { asset: show/open.mov, track: V1 }
      - { asset: music/theme.wav, track: A3, length: "0:30", folder: Music }
  - title: "Interview: Pastor Ann"
    kind: interview
    planned: "6:00"                 # nothing on V1: a placeholder holds its place
    placeholders:                   # pictures still to come, by name
      - { name: "Church outside", track: V2, at: 5, length: 10 }
    note: "still to come: walk-in music"   # shown on the guide

assets:                             # bin-only files, and lengths for --no-probe
  - { path: broll/church.mov, folder: B-roll, length: "1:12" }
```

A clip takes:

| key      | meaning                                                          | default             |
| -------- | ---------------------------------------------------------------- | ------------------- |
| `asset`  | the file, relative to `media_root` unless absolute               | required            |
| `track`  | `V1`, `V2` … or `A1`, `A2` … (V1 is the lowest video track, A1 the audio track nearest the video) | required |
| `at`     | where it starts, from the start of the segment                   | `0`                 |
| `from`   | where to start inside the file                                   | `0`                 |
| `length` | how much of the file to use                                      | the rest of the file; for a still image, the rest of the segment or 5 s |
| `folder` | the bin folder                                                   | the segment's title |

A placeholder takes `name` (the clip is called "<name> (placeholder)"), `track` (a video
track: a placeholder has no sound), and `at` and `length` as for a clip; its length defaults
to the rest of the segment, or 5 s. It is coloured like the segment's guide and listed in the
bin's Placeholders folder.

Lengths are seconds (`90`, `2.5`), `m:ss` / `h:mm:ss` (`"1:30"`), or frames (`"120f"`).

To hear a video's own sound, place the same file a second time on an audio track; the
video track copy plays picture only and the audio track copy sound only, as in Kdenlive.

## The templates

Each output has a template in `templates/`, named after it:

| output      | template                    | profile (default)        | exports with         |
| ----------- | --------------------------- | ------------------------ | -------------------- |
| `long_form` | `long_form.kdenlive.xml`    | 1080p 23.98 fps, 16:9    | `YouTube long-form`  |
| `short`     | `short.kdenlive.xml`        | 1080x1920 30 fps, 9:16   | `YouTube Shorts`     |

The calendar app picks `short` for videos whose format is Short / Reel, and `long_form` for
everything else (live streams included). Both start from
[`templates/base.kdenlive.xml`](templates/base.kdenlive.xml) and only add their export
settings, so a fix to the layout goes in the base once.

The base is a Kdenlive project as Kdenlive saves it, with `{{ }}` and `{% %}` where the
rundown goes (askama syntax). Every setting that is the same in each project is typed there,
so to change one, or to follow a new Kdenlive release, edit the template: open a project saved
by Kdenlive in a text editor, find the same `<property name="...">` line and copy its value
across. `src/write.rs` only works out the ids, clips, tracks and guides. To add another
output, add a variant to `Output` in `src/spec.rs`, a template named after it, and a line in
`write.rs`.

### Export presets (install once)

A project can only name its export preset; the encoding lives in the preset. The two YouTube
presets are in [`export/youtube.xml`](export/youtube.xml), which follows
[YouTube's recommended upload settings](https://support.google.com/youtube/answer/1722171):
MP4 with fast start, H.264 High profile, 4:2:0, 2 B-frames, closed GOP of half the frame rate,
BT.709, constant quality (CRF 18, no bitrate cap), AAC-LC stereo 48 kHz at 384 kbps. Copy it
to `~/.local/share/kdenlive/export/` and restart Kdenlive; the presets show under Custom in
the Render dialog and starter projects select theirs. Without it, Kdenlive falls back to its
own default preset.

Proxy clips are on, as in the real projects: Kdenlive makes a small copy of every video wider
than 1000 pixels (and every image wider than 2000) when the project first opens, and edits
with those.

## Tests

`cargo test -p kdenlive` checks the structure against what Kdenlive 26.04 writes. When
`ffmpeg` and `melt` (MLT's player, the engine under Kdenlive) are installed, a further test
makes real media, generates a project, renders it with `melt` and checks the picture and
sound at each segment.
