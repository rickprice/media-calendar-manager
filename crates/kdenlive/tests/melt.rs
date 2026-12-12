//! Renders a generated project with `melt` (the engine Kdenlive plays and renders with) and
//! checks what comes out. The project's paths are relative to its own folder, so it still
//! plays after its folder is moved. Skipped when `ffmpeg` or `melt` isn't installed.

use kdenlive::{generate, FfProbe, Options, Spec};
use std::path::Path;
use std::process::Command;

fn have(tool: &str) -> bool {
    Command::new(tool).arg("-version").output().is_ok()
}

fn run(cmd: &mut Command) -> String {
    let out = cmd.output().expect("run");
    assert!(
        out.status.success(),
        "{cmd:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn ffmpeg(dir: &Path, args: &[&str]) {
    run(Command::new("ffmpeg")
        .current_dir(dir)
        .args(["-v", "error", "-y"])
        .args(args));
}

/// Average colour of the frame at `t` seconds.
fn colour_at(file: &Path, t: f64) -> [u8; 3] {
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-ss", &t.to_string(), "-i"])
        .arg(file)
        .args([
            "-frames:v",
            "1",
            "-vf",
            "scale=1:1",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "-",
        ])
        .output()
        .unwrap();
    [out.stdout[0], out.stdout[1], out.stdout[2]]
}

/// Mean loudness in dB of half a second from `t`.
fn loudness_at(file: &Path, t: f64) -> f64 {
    let out = Command::new("ffmpeg")
        .args(["-v", "info", "-ss", &t.to_string(), "-t", "0.5", "-i"])
        .arg(file)
        .args(["-vn", "-af", "volumedetect", "-f", "null", "-"])
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&out.stderr);
    let line = log
        .lines()
        .find(|l| l.contains("mean_volume:"))
        .expect("volumedetect output");
    line.split("mean_volume:")
        .nth(1)
        .unwrap()
        .trim()
        .trim_end_matches(" dB")
        .parse()
        .unwrap()
}

#[test]
fn melt_renders_the_rundown() {
    if !have("ffmpeg") || !have("ffprobe") || !have("melt") {
        eprintln!("skipped: needs ffmpeg, ffprobe and melt");
        return;
    }
    // An episode folder and a shoot folder beside it, as on the NAS. The project is written
    // relative to the episode folder, then the whole show is moved before melt plays it.
    let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join("kdenlive-melt");
    let _ = std::fs::remove_dir_all(&base);
    let show = base.join("show");
    let shoot = show.join("shoots/2026-12-05_studio");
    let media = show.join("E01/media");
    std::fs::create_dir_all(&shoot).unwrap();
    std::fs::create_dir_all(&media).unwrap();
    ffmpeg(
        &shoot,
        &[
            "-f",
            "lavfi",
            "-i",
            "color=white:size=1280x720:rate=25:duration=3",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=3",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-c:a",
            "aac",
            "-shortest",
            "cam.mp4",
        ],
    );
    ffmpeg(
        &media,
        &[
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=660:duration=4",
            "theme.wav",
        ],
    );

    let yaml = format!(
        r#"
title: Melt check
profile: atsc_720p_25
media_root: {}
project_folder: {}
saved_in: {}
segments:
  - title: Intro
    kind: intro
    planned: 2
    clips:
      - {{ asset: E01/media/theme.wav, track: A3, length: 2 }}
  - title: Song
    kind: song
    clips:
      - {{ asset: shoots/2026-12-05_studio/cam.mp4, track: V1 }}
      - {{ asset: shoots/2026-12-05_studio/cam.mp4, track: A1 }}
  - title: Interview
    kind: interview
    planned: 2
  - title: Close
    kind: song
    planned: 1
    clips:
      - {{ asset: shoots/2026-12-05_studio/cam.mp4, track: V1, length: 1 }}
    placeholders:
      - {{ name: Logo, track: V2, at: 0.5 }}
"#,
        show.display(),
        show.join("E01/project/cache").display(),
        show.join("E01").display(),
    );
    let spec = Spec::from_yaml(&yaml).unwrap();
    let project = generate(&spec, &FfProbe, &Options::default()).unwrap();
    assert!(project.warnings.is_empty(), "{:?}", project.warnings);
    assert!(
        !project.xml.contains(&*show.to_string_lossy()),
        "every path should be relative"
    );
    assert!(project
        .xml
        .contains(">../shoots/2026-12-05_studio/cam.mp4<"));
    std::fs::write(show.join("E01/show.kdenlive"), project.xml).unwrap();

    let moved = base.join("moved");
    std::fs::rename(&show, &moved).unwrap();
    let kdenlive = moved.join("E01/show.kdenlive");
    let dir = base;
    let rendered = dir.join("out.mp4");
    let _ = std::fs::remove_file(&rendered);
    // melt may warn that qtblend needs X; the checks below don't need compositing.
    run(Command::new("melt")
        .arg(&kdenlive)
        .arg("-quiet")
        .arg("-consumer")
        .arg(format!("avformat:{}", rendered.display()))
        .args(["vcodec=libx264", "preset=ultrafast", "acodec=aac"]));

    let duration: f64 = run(Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "csv=p=0",
        ])
        .arg(&rendered))
    .trim()
    .parse()
    .unwrap();
    assert!(
        (duration - 8.0).abs() < 0.1,
        "rendered {duration} s, expected 8"
    );

    // Intro: the placeholder in the intro colour, with the theme playing.
    let [r, g, b] = colour_at(&rendered, 1.0);
    assert!(
        r > 120 && g < 120 && b > 150,
        "intro placeholder should be purple, got {r},{g},{b}"
    );
    assert!(loudness_at(&rendered, 0.5) > -40.0);
    // Song: the white camera with its own sound.
    assert!(colour_at(&rendered, 3.5).iter().all(|c| *c > 200));
    assert!(loudness_at(&rendered, 3.0) > -40.0);
    // Interview: the teal placeholder, silent.
    let [r, g, b] = colour_at(&rendered, 6.0);
    assert!(
        r < 80 && g > 150 && b > 120,
        "interview placeholder should be teal, got {r},{g},{b}"
    );
    assert!(loudness_at(&rendered, 5.6) < -60.0);
    // Close: the white camera, then the logo's placeholder over it on V2, in the song colour.
    assert!(colour_at(&rendered, 7.2).iter().all(|c| *c > 200));
    let [r, g, b] = colour_at(&rendered, 7.7);
    assert!(
        r < 100 && g > 120 && b > 180,
        "logo placeholder should be blue, got {r},{g},{b}"
    );
}

/// An old project (full paths, a root, saved in `project/`) is moved with its folder and
/// rewritten with `relocate`: melt still plays every clip from the new place.
#[test]
fn melt_plays_an_old_project_after_relocate() {
    if !have("ffmpeg") || !have("ffprobe") || !have("melt") {
        eprintln!("skipped: needs ffmpeg, ffprobe and melt");
        return;
    }
    let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join("kdenlive-relocate");
    let _ = std::fs::remove_dir_all(&base);
    let old = base.join("show/E01_hope");
    std::fs::create_dir_all(old.join("media")).unwrap();
    std::fs::create_dir_all(old.join("project")).unwrap();
    ffmpeg(
        &old.join("media"),
        &[
            "-f",
            "lavfi",
            "-i",
            "color=white:size=1280x720:rate=25:duration=2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "cam.mp4",
        ],
    );
    // The old way: full paths, root = the project folder.
    let yaml = format!(
        "title: Old\nprofile: atsc_720p_25\nmedia_root: {}\nproject_folder: {}\nsegments:\n  - title: A\n    clips:\n      - {{ asset: media/cam.mp4, track: V1 }}\n",
        old.display(),
        old.join("project/cache").display()
    );
    let spec = Spec::from_yaml(&yaml).unwrap();
    let project = generate(&spec, &FfProbe, &Options::default()).unwrap();
    assert!(project.xml.contains(&*old.to_string_lossy()));
    let old_file = old.join("project/show_E01.kdenlive");
    std::fs::write(&old_file, &project.xml).unwrap();

    let new = base.join("show/E01/hope");
    let rewritten =
        kdenlive::relocate(&project.xml, &old_file, &new, &[(old.clone(), new.clone())]).unwrap();
    std::fs::create_dir_all(new.parent().unwrap()).unwrap();
    std::fs::rename(&old, &new).unwrap();
    let new_file = new.join("show_hope.kdenlive");
    std::fs::write(&new_file, &rewritten).unwrap();
    assert!(rewritten.contains(">media/cam.mp4<"), "{rewritten}");

    let rendered = base.join("out.mp4");
    run(Command::new("melt")
        .arg(&new_file)
        .arg("-quiet")
        .arg("-consumer")
        .arg(format!("avformat:{}", rendered.display()))
        .args(["vcodec=libx264", "preset=ultrafast", "an=1"]));
    assert!(
        colour_at(&rendered, 1.0).iter().all(|c| *c > 200),
        "the clip plays"
    );
}
