//! Checks the generated project's structure against what Kdenlive 26.04 writes.

use kdenlive::{generate, Error, GuessProbe, MediaInfo, MediaKind, Options, Probe, Spec};
use std::path::Path;

/// Pretends every file exists: `.wav` is 60 s of sound, `.png` a still, the rest 10 s of
/// picture and sound.
struct FakeProbe;

impl Probe for FakeProbe {
    fn probe(&self, path: &Path) -> Result<MediaInfo, String> {
        let name = path.to_string_lossy();
        Ok(if name.ends_with(".wav") {
            MediaInfo {
                kind: MediaKind::Audio,
                seconds: Some(60.0),
            }
        } else if name.ends_with(".png") {
            MediaInfo {
                kind: MediaKind::Image,
                seconds: None,
            }
        } else if name.ends_with("silent.mov") {
            MediaInfo {
                kind: MediaKind::Video,
                seconds: Some(10.0),
            }
        } else {
            MediaInfo {
                kind: MediaKind::AudioVideo,
                seconds: Some(10.0),
            }
        })
    }
}

const SHOW: &str = r#"
title: "Show & Tell"
profile: atsc_1080p_25
media_root: /nas
segments:
  - title: Intro
    kind: intro
    planned: 4
    clips:
      - { asset: logo.png, track: V2 }
      - { asset: theme.wav, track: A3, length: 4 }
  - title: Song
    kind: song
    clips:
      - { asset: cam.mov, track: V1 }
      - { asset: cam.mov, track: A1 }
  - title: Interview
    kind: interview
    planned: "1:00"
  - title: Outro
    kind: intro
    planned: 2
    clips:
      - { asset: theme.wav, track: A3, at: 1, from: 30, length: 1 }
assets:
  - { path: broll.mov, folder: B-roll }
"#;

fn make(yaml: &str) -> Result<String, Error> {
    let spec = Spec::from_yaml(yaml)?;
    generate(&spec, &FakeProbe, &Options { fixed_ids: true }).map(|g| g.xml)
}

fn prop<'a>(node: roxmltree::Node<'a, 'a>, name: &str) -> Option<&'a str> {
    node.children()
        .find(|c| c.has_tag_name("property") && c.attribute("name") == Some(name))
        .map(|c| c.text().unwrap_or(""))
}

fn by_id<'a>(doc: &'a roxmltree::Document, id: &str) -> roxmltree::Node<'a, 'a> {
    doc.descendants()
        .find(|n| n.attribute("id") == Some(id))
        .unwrap_or_else(|| panic!("no element {id}"))
}

/// (blank length or entry producer, in, out) for each item of a playlist.
fn items(playlist: roxmltree::Node) -> Vec<(String, u64, u64)> {
    playlist
        .children()
        .filter(|c| c.is_element() && !c.has_tag_name("property"))
        .map(|c| {
            let n = |k| c.attribute(k).map_or(0, |v: &str| v.parse().unwrap());
            if c.has_tag_name("blank") {
                ("blank".to_string(), n("length"), 0)
            } else {
                (
                    c.attribute("producer").unwrap().to_string(),
                    n("in"),
                    n("out"),
                )
            }
        })
        .collect()
}

#[test]
fn lays_out_a_show() {
    let xml = make(SHOW).unwrap();
    let doc = roxmltree::Document::parse(&xml).unwrap();
    let root = doc.root_element();
    assert_eq!(root.attribute("producer"), Some("main_bin"));
    assert_eq!(root.attribute("root"), Some("/nas"));
    let profile = root.children().find(|c| c.has_tag_name("profile")).unwrap();
    assert_eq!(profile.attribute("frame_rate_num"), Some("25"));

    // The last tractor wraps the sequence, which holds black + 4 audio + 2 video tracks.
    let project = root
        .children()
        .filter(|c| c.has_tag_name("tractor"))
        .next_back()
        .unwrap();
    assert_eq!(prop(project, "kdenlive:projectTractor"), Some("1"));
    let seq_id = project
        .children()
        .find(|c| c.has_tag_name("track"))
        .unwrap()
        .attribute("producer")
        .unwrap();
    let seq = by_id(&doc, seq_id);
    assert_eq!(prop(seq, "kdenlive:uuid"), Some(seq_id));
    assert_eq!(prop(seq, "kdenlive:clipname"), Some("Show & Tell"));
    let tracks: Vec<_> = seq.children().filter(|c| c.has_tag_name("track")).collect();
    assert_eq!(tracks.len(), 7);
    assert_eq!(tracks[0].attribute("producer"), Some("producer0"));
    assert_eq!(
        prop(by_id(&doc, "producer0"), "kdenlive:playlistid"),
        Some("black_track")
    );
    // Total: 4 s + 10 s + 60 s + 2 s at 25 fps.
    assert_eq!(seq.attribute("out"), Some("1899"));
    assert_eq!(
        prop(seq, "kdenlive:sequenceproperties.audioTarget"),
        Some("3")
    );
    assert_eq!(
        prop(seq, "kdenlive:sequenceproperties.videoTarget"),
        Some("4")
    );
    let services: Vec<_> = seq
        .children()
        .filter(|c| c.has_tag_name("transition"))
        .map(|t| prop(t, "mlt_service").unwrap())
        .collect();
    assert_eq!(services, ["mix", "mix", "mix", "mix", "qtblend", "qtblend"]);

    // Track order is A4, A3, A2, A1, V1, V2.
    let track = |i: usize| by_id(&doc, tracks[i].attribute("producer").unwrap());
    let first_playlist = |i: usize| {
        let t = track(i);
        by_id(
            &doc,
            t.children()
                .find(|c| c.has_tag_name("track"))
                .unwrap()
                .attribute("producer")
                .unwrap(),
        )
    };
    for i in 1..=4 {
        assert_eq!(
            prop(track(i), "kdenlive:audio_track"),
            Some("1"),
            "track {i}"
        );
    }
    assert_eq!(prop(track(5), "kdenlive:audio_track"), None);

    // V1 runs the whole rundown in order: the intro's placeholder (its logo is on V2), the
    // song, then placeholders for the interview and outro.
    let v1 = items(first_playlist(5));
    assert_eq!(v1.len(), 4, "{v1:?}");
    assert_eq!((v1[0].1, v1[0].2), (0, 99));
    assert_eq!(
        prop(by_id(&doc, &v1[0].0), "kdenlive:clipname"),
        Some("Intro (placeholder)")
    );
    assert_eq!((v1[3].1, v1[3].2), (0, 49));
    assert_eq!((v1[1].1, v1[1].2), (0, 249));
    assert_eq!((v1[2].1, v1[2].2), (0, 1499));
    let placeholder = by_id(&doc, &v1[2].0);
    assert_eq!(prop(placeholder, "mlt_service"), Some("color"));
    assert_eq!(prop(placeholder, "resource"), Some("0x1abc9cff"));
    assert_eq!(
        prop(placeholder, "kdenlive:clipname"),
        Some("Interview (placeholder)")
    );
    // The camera's picture on V1 doesn't play its sound; its copy on A1 doesn't decode picture.
    assert_eq!(prop(by_id(&doc, &v1[1].0), "set.test_audio"), Some("1"));
    let a1 = items(first_playlist(4));
    assert_eq!(prop(by_id(&doc, &a1[1].0), "set.test_image"), Some("1"));
    assert_eq!(
        prop(by_id(&doc, &a1[1].0), "kdenlive:control_uuid"),
        prop(by_id(&doc, &v1[1].0), "kdenlive:control_uuid")
    );

    // A3: theme under the intro, then again in the outro, one second in, from 30 s.
    let a3 = items(first_playlist(2));
    assert_eq!(a3.len(), 3, "{a3:?}");
    assert_eq!((a3[0].1, a3[0].2), (0, 99));
    assert_eq!(a3[1], ("blank".to_string(), 1875 - 100, 0));
    assert_eq!((a3[2].1, a3[2].2), (750, 774));

    // V2: the logo fills the intro.
    let v2 = items(first_playlist(6));
    assert_eq!((v2[0].1, v2[0].2), (0, 99));
    assert_eq!(prop(by_id(&doc, &v2[0].0), "mlt_service"), Some("qimage"));

    // Guides span each segment; "intro" is used twice so there are three categories.
    let guides: serde_json::Value =
        serde_json::from_str(prop(seq, "kdenlive:sequenceproperties.guides").unwrap()).unwrap();
    let spans: Vec<_> = guides
        .as_array()
        .unwrap()
        .iter()
        .map(|g| {
            (
                g["comment"].as_str().unwrap(),
                g["pos"].as_u64().unwrap(),
                g["duration"].as_u64().unwrap(),
                g["type"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        spans,
        [
            ("Intro", 0, 100, 0),
            ("Song", 100, 250, 1),
            ("Interview", 350, 1500, 2),
            ("Outro", 1850, 50, 0)
        ]
    );

    // The bin: folders, every file once, and the sequence last.
    let bin = by_id(&doc, "main_bin");
    assert_eq!(prop(bin, "kdenlive:docproperties.version"), Some("1.1"));
    assert_eq!(
        prop(bin, "kdenlive:docproperties.profile"),
        Some("atsc_1080p_25")
    );
    assert_eq!(prop(bin, "kdenlive:docproperties.uuid"), Some(seq_id));
    // No project folder given: Kdenlive uses its own default.
    assert_eq!(prop(bin, "kdenlive:docproperties.storagefolder"), None);
    // Kdenlive makes proxy clips for the camera files when the project opens.
    assert_eq!(prop(bin, "kdenlive:docproperties.enableproxy"), Some("1"));
    assert_eq!(prop(bin, "kdenlive:docproperties.generateproxy"), Some("1"));
    assert_eq!(
        prop(bin, "kdenlive:docproperties.generateimageproxy"),
        Some("1")
    );
    // A long-form video exports with the YouTube long-form preset.
    assert_eq!(
        prop(bin, "kdenlive:docproperties.renderprofile"),
        Some("YouTube long-form")
    );
    assert_eq!(
        prop(bin, "kdenlive:docproperties.rendercategory"),
        Some("custom")
    );
    let categories: serde_json::Value =
        serde_json::from_str(prop(bin, "kdenlive:docproperties.guidesCategories").unwrap())
            .unwrap();
    assert_eq!(categories.as_array().unwrap().len(), 3);
    assert_eq!(categories[1]["comment"], "song");
    let folders: Vec<_> = bin
        .children()
        .filter(|c| {
            c.attribute("name")
                .is_some_and(|n| n.starts_with("kdenlive:folder.-1."))
        })
        .map(|c| c.text().unwrap())
        .collect();
    assert_eq!(
        folders,
        ["Sequences", "B-roll", "Intro", "Placeholders", "Song"]
    );
    let entries: Vec<_> = bin.children().filter(|c| c.has_tag_name("entry")).collect();
    // broll, logo, theme, intro placeholder, cam, two placeholders, sequence
    assert_eq!(entries.len(), 8);
    assert_eq!(entries[7].attribute("producer"), Some(seq_id));
    let resources: Vec<_> = [0, 1, 2, 4]
        .iter()
        .map(|&i| &entries[i])
        .map(|e| prop(by_id(&doc, e.attribute("producer").unwrap()), "resource").unwrap())
        .collect();
    assert_eq!(
        resources,
        [
            "/nas/broll.mov",
            "/nas/logo.png",
            "/nas/theme.wav",
            "/nas/cam.mov"
        ]
    );
    let mut ids: Vec<_> = entries
        .iter()
        .map(|e| prop(by_id(&doc, e.attribute("producer").unwrap()), "kdenlive:id"))
        .collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 8, "bin ids must be unique");
}

/// Pictures still to come stand in as named, coloured clips on their own tracks, and the
/// guide says what sound is still to come.
#[test]
fn placeholders_stand_in_for_pictures_to_come() {
    let xml = make(
        r#"
title: T
profile: atsc_1080p_25
segments:
  - title: Talk
    kind: talk
    planned: 10
    note: "still to come: Theme"
    placeholders:
      - { name: Pastor on camera, track: V1 }
      - { name: Church outside, track: V2, at: 2, length: 3 }
  - title: Close
    clips:
      - { asset: cam.mov, track: V1 }
    placeholders:
      - { name: Logo, track: V2 }
"#,
    )
    .unwrap();
    let doc = roxmltree::Document::parse(&xml).unwrap();
    let playlist = |name: &str| {
        // The first playlist of the track whose clips include `name`.
        doc.descendants()
            .filter(|n| n.has_tag_name("playlist"))
            .find(|p| {
                p.children().any(|e| {
                    e.attribute("producer")
                        .is_some_and(|id| prop(by_id(&doc, id), "kdenlive:clipname") == Some(name))
                })
            })
            .unwrap_or_else(|| panic!("no track holds {name}"))
    };
    let named = |items: Vec<(String, u64, u64)>| -> Vec<(String, u64, u64)> {
        items
            .into_iter()
            .map(|(p, i, o)| {
                let name = if p == "blank" {
                    p
                } else {
                    prop(by_id(&doc, &p), "kdenlive:clipname")
                        .unwrap_or("file")
                        .to_string()
                };
                (name, i, o)
            })
            .collect()
    };
    // V1: the pastor for the whole talk, then the camera.
    assert_eq!(
        named(items(playlist("Pastor on camera (placeholder)"))),
        [
            ("Pastor on camera (placeholder)".to_string(), 0, 249),
            ("file".to_string(), 0, 249),
        ]
    );
    // V2: two seconds in, three seconds long; then the logo over all of the close.
    assert_eq!(
        named(items(playlist("Church outside (placeholder)"))),
        [
            ("blank".to_string(), 50, 0),
            ("Church outside (placeholder)".to_string(), 0, 74),
            ("blank".to_string(), 250 - 125, 0),
            ("Logo (placeholder)".to_string(), 0, 249),
        ]
    );
    let seq = doc
        .descendants()
        .find(|n| prop(*n, "kdenlive:producer_type") == Some("17"))
        .unwrap();
    let guides: serde_json::Value =
        serde_json::from_str(prop(seq, "kdenlive:sequenceproperties.guides").unwrap()).unwrap();
    assert_eq!(guides[0]["comment"], "Talk: still to come: Theme");
    assert_eq!(guides[1]["comment"], "Close");
}

#[test]
fn a_short_is_vertical_and_exports_as_a_short() {
    let xml =
        make("title: Clip\noutput: short\nsegments:\n  - { title: Hook, planned: 15 }\n").unwrap();
    let doc = roxmltree::Document::parse(&xml).unwrap();
    let profile = doc
        .descendants()
        .find(|n| n.has_tag_name("profile"))
        .unwrap();
    assert_eq!(profile.attribute("width"), Some("1080"));
    assert_eq!(profile.attribute("height"), Some("1920"));
    assert_eq!(profile.attribute("display_aspect_num"), Some("9"));
    assert_eq!(profile.attribute("display_aspect_den"), Some("16"));
    let bin = by_id(&doc, "main_bin");
    assert_eq!(
        prop(bin, "kdenlive:docproperties.profile"),
        Some("vertical_hd_30")
    );
    assert_eq!(
        prop(bin, "kdenlive:docproperties.renderprofile"),
        Some("YouTube Shorts")
    );
    assert_eq!(prop(bin, "kdenlive:docproperties.enableproxy"), Some("1"));
}

/// The presets the templates name are the ones in export/youtube.xml.
#[test]
fn templates_name_the_shipped_presets() {
    let presets =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("export/youtube.xml"))
            .unwrap();
    let doc = roxmltree::Document::parse(&presets).unwrap();
    let names: Vec<&str> = doc
        .descendants()
        .filter(|n| n.has_tag_name("profile"))
        .filter_map(|n| n.attribute("name"))
        .collect();
    for yaml in ["title: A\n", "title: A\noutput: short\n"] {
        let xml = make(yaml).unwrap();
        let doc = roxmltree::Document::parse(&xml).unwrap();
        let wanted = prop(
            by_id(&doc, "main_bin"),
            "kdenlive:docproperties.renderprofile",
        )
        .unwrap();
        assert!(
            names.contains(&wanted),
            "{wanted} isn't in export/youtube.xml"
        );
    }
}

/// Project Settings > Project folder is the storage folder minus the document id.
#[test]
fn sets_the_project_folder() {
    let xml = make("title: A\nproject_folder: /nas/show/E01/project/cache\n").unwrap();
    let doc = roxmltree::Document::parse(&xml).unwrap();
    let bin = by_id(&doc, "main_bin");
    let id = prop(bin, "kdenlive:docproperties.documentid").unwrap();
    assert_eq!(
        prop(bin, "kdenlive:docproperties.storagefolder"),
        Some(format!("/nas/show/E01/project/cache/{id}").as_str())
    );
}

/// Saved in a known folder, the project names its files and its project folder from there and
/// has no root, so it opens wherever that folder is moved to.
#[test]
fn paths_are_relative_to_where_it_is_saved() {
    let yaml = r#"
title: A
media_root: /nas/main
project_folder: /nas/main/sun/E01/project/cache
saved_in: /nas/main/sun/E01
segments:
  - title: S
    clips:
      - { asset: sun/E01/media/a.mov, track: V1 }
      - { asset: shoots/x/cam.mov, track: V2 }
assets:
  - path: /home/ed/b.mov
"#;
    let xml = make(yaml).unwrap();
    let doc = roxmltree::Document::parse(&xml).unwrap();
    assert_eq!(doc.root_element().attribute("root"), None);
    let resources: Vec<&str> = doc
        .descendants()
        .filter(|n| n.has_tag_name("chain") || n.has_tag_name("producer"))
        .filter_map(|n| prop(n, "resource"))
        .collect();
    assert!(resources.contains(&"media/a.mov"), "{resources:?}");
    assert!(
        resources.contains(&"../../shoots/x/cam.mov"),
        "{resources:?}"
    );
    // Nothing in common with the project's folder but `/`: kept whole.
    assert!(resources.contains(&"/home/ed/b.mov"), "{resources:?}");
    let bin = by_id(&doc, "main_bin");
    let id = prop(bin, "kdenlive:docproperties.documentid").unwrap();
    assert_eq!(
        prop(bin, "kdenlive:docproperties.storagefolder"),
        Some(format!("project/cache/{id}").as_str())
    );
}

#[test]
fn same_input_same_file() {
    assert_eq!(make(SHOW).unwrap(), make(SHOW).unwrap());
}

#[test]
fn the_example_generates() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/examples/variety-show.yaml"
    ))
    .unwrap();
    let spec = Spec::from_yaml(&text).unwrap();
    // Offline, the lengths come from the example's assets list.
    let out = generate(&spec, &GuessProbe, &Options { fixed_ids: true }).unwrap();
    roxmltree::Document::parse(&out.xml).unwrap();
    assert!(out.warnings.is_empty());
    // 20 minutes at 23.976 fps, each segment rounded to whole frames:
    // 719 + 5754 + 8631 + 5754 + 7193 + 719 = 28770.
    let doc = roxmltree::Document::parse(&out.xml).unwrap();
    let seq = doc
        .descendants()
        .find(|n| prop(*n, "kdenlive:producer_type") == Some("17"))
        .unwrap();
    assert_eq!(seq.attribute("out"), Some("28769"));
}

#[test]
fn explains_mistakes() {
    let err = |yaml: &str| make(&format!("title: T\n{yaml}")).unwrap_err().to_string();
    assert!(err("profile: hd\n").contains("unknown profile \"hd\""));
    assert!(
        err("segments:\n  - { title: S, clips: [ { asset: a.mov, track: V3 } ] }\n")
            .contains("uses track V3")
    );
    assert!(
        err("segments:\n  - { title: S, clips: [ { asset: a.wav, track: V1 } ] }\n")
            .contains("no picture")
    );
    assert!(
        err("segments:\n  - { title: S, clips: [ { asset: silent.mov, track: A1 } ] }\n")
            .contains("no sound")
    );
    assert!(err("segments:\n  - { title: S }\n").contains("has no length"));
    assert!(err(
        "segments:\n  - { title: S, planned: 5, placeholders: [ { name: Music, track: A1 } ] }\n"
    )
    .contains("go on video tracks"));
    assert!(err(
        "segments:\n  - { title: S, clips: [ { asset: a.mov, track: V1, from: 8, length: 5 } ] }\n"
    )
    .contains("past its end"));
    assert!(err("segments:\n  - { title: S, clips: [ { asset: a.mov, track: V1 }, { asset: b.mov, track: V1, at: 5 } ] }\n")
        .contains("overlap on V1"));
    assert!(err("tracks: { video: 0, audio: 2 }\n").contains("1 to 20 video tracks"));
    assert!(err("segments:\n  - { title: S, planned: \"1:xx\" }\n").contains("not a length"));

    // Offline with no length to go on.
    let spec = Spec::from_yaml(
        "title: T\nsegments:\n  - { title: S, clips: [ { asset: a.mov, track: V1 } ] }\n",
    )
    .unwrap();
    let e = generate(&spec, &GuessProbe, &Options::default())
        .unwrap_err()
        .to_string();
    assert!(e.contains("needs the length of a.mov"), "{e}");
}
