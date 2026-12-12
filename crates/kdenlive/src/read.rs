//! Reads a saved Kdenlive project back: which files its timeline uses.
//!
//! A clip on the timeline is a `<producer>` or `<chain>` that a track's playlist plays
//! (`<entry producer="…">`). The project bin (`main_bin`) also lists every file, used or not,
//! so it doesn't count: a file only in the bin isn't used yet. Generated clips (colours,
//! titles) have no file. A proxied clip names its own file in `kdenlive:originalurl`, and a
//! speed change in `warp_resource`. Relative paths are relative to the project's `root`, or,
//! as Kdenlive does, to the project file's own folder when it has no root or the root folder
//! isn't there any more (the project was moved).

use std::{
    collections::{BTreeSet, HashSet},
    path::{Component, Path, PathBuf},
};

/// What went wrong reading a project.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    #[error("not a Kdenlive project: {0}")]
    Xml(#[from] roxmltree::Error),
    #[error("not a Kdenlive project: it has no <mlt> element")]
    NotMlt,
}

/// Services that make their picture or sound themselves, so name no file.
const GENERATED: [&str; 6] = [
    "color",
    "colour",
    "kdenlivetitle",
    "blank",
    "noise",
    "count",
];

/// Every file the timeline of the project at `project_file` uses, as absolute paths with
/// `.` and `..` worked out, sorted and each once.
pub fn used_files(xml: &str, project_file: &Path) -> Result<Vec<PathBuf>, ReadError> {
    let doc = roxmltree::Document::parse(xml)?;
    let mlt = doc.root_element();
    if !mlt.has_tag_name("mlt") {
        return Err(ReadError::NotMlt);
    }
    let base = match mlt
        .attribute("root")
        .filter(|r| !r.is_empty() && Path::new(r).is_dir())
    {
        Some(root) => PathBuf::from(root),
        None => project_file
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default(),
    };
    let bin = mlt.attribute("producer").unwrap_or("main_bin");

    // Producers a track plays.
    let mut played: HashSet<&str> = HashSet::new();
    for playlist in mlt
        .children()
        .filter(|n| n.has_tag_name("playlist") && n.attribute("id") != Some(bin))
    {
        for entry in playlist.children().filter(|n| n.has_tag_name("entry")) {
            if let Some(id) = entry.attribute("producer") {
                played.insert(id);
            }
        }
    }

    let mut files = BTreeSet::new();
    for clip in mlt
        .children()
        .filter(|n| n.has_tag_name("producer") || n.has_tag_name("chain"))
    {
        if !clip.attribute("id").is_some_and(|id| played.contains(id)) {
            continue;
        }
        let prop = |name: &str| {
            clip.children()
                .find(|p| p.has_tag_name("property") && p.attribute("name") == Some(name))
                .and_then(|p| p.text())
                .map(str::trim)
                .filter(|v| !v.is_empty())
        };
        if prop("mlt_service").is_some_and(|s| GENERATED.contains(&s)) {
            continue;
        }
        let file = prop("kdenlive:originalurl")
            .or_else(|| prop("warp_resource"))
            .or_else(|| prop("resource"));
        let Some(file) = file else { continue };
        if file.starts_with('<') || file == "black" {
            continue; // MLT's own placeholders
        }
        files.insert(normalize(&base.join(file)));
    }
    Ok(files.into_iter().collect())
}

/// Works out `.` and `..` without looking at the disk.
pub(crate) fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(body: &str) -> String {
        format!(
            r#"<?xml version='1.0' encoding='utf-8'?>
<mlt LC_NUMERIC="C" producer="main_bin" root="/nas/show/E01/project" version="7.38.0">
 <producer id="producer0"><property name="resource">black</property><property name="mlt_service">color</property></producer>
 <chain id="chain0"><property name="resource">/nas/show/E01/media/a.mov</property><property name="mlt_service">avformat-novalidate</property></chain>
 <chain id="chain1"><property name="resource">/nas/show/E01/media/a.mov</property><property name="mlt_service">avformat-novalidate</property></chain>
 <chain id="chain2"><property name="resource">/nas/show/E01/media/bin-only.mov</property></chain>
 <producer id="producer1"><property name="resource">0x1abc9cff</property><property name="mlt_service">color</property></producer>
 <producer id="producer2"><property name="resource">../media/logo.png</property><property name="mlt_service">qimage</property></producer>
 <producer id="producer3"><property name="resource">/nas/show/E01/project/cache/proxy/x.mkv</property><property name="kdenlive:originalurl">/home/ed/Downloads/x.mov</property></producer>
 <producer id="producer4"><property name="resource">1.5:/nas/song.wav</property><property name="warp_resource">/nas/song.wav</property><property name="mlt_service">timewarp</property></producer>
 <producer id="producer5"><property name="mlt_service">kdenlivetitle</property><property name="xmldata">&lt;kdenlivetitle/&gt;</property></producer>
 <playlist id="main_bin">
  <entry producer="chain0"/><entry producer="chain2"/><entry producer="producer2"/>
 </playlist>
 <playlist id="playlist0">
  {body}
 </playlist>
 <tractor id="tractor0"><track producer="producer0"/><track producer="playlist0"/></tractor>
</mlt>"#
        )
    }

    #[test]
    fn lists_the_files_the_timeline_plays() {
        let xml = project(
            r#"<entry producer="chain1"/><blank length="10"/><entry producer="producer1"/>
               <entry producer="producer2"/><entry producer="producer3"/>
               <entry producer="producer4"/><entry producer="producer5"/>"#,
        );
        let files = used_files(&xml, Path::new("/nas/show/E01/project/e.kdenlive")).unwrap();
        let files: Vec<String> = files.iter().map(|f| f.display().to_string()).collect();
        assert_eq!(
            files,
            vec![
                "/home/ed/Downloads/x.mov",
                "/nas/show/E01/media/a.mov",
                "/nas/show/E01/media/logo.png",
                "/nas/song.wav",
            ]
        );
    }

    #[test]
    fn a_file_only_in_the_bin_is_not_used() {
        let xml = project("");
        let files = used_files(&xml, Path::new("/nas/e.kdenlive")).unwrap();
        assert!(files.is_empty());
    }

    #[test]
    fn without_a_root_paths_are_from_the_project_folder() {
        let xml = r#"<mlt producer="main_bin">
            <chain id="c"><property name="resource">clips/a.mov</property></chain>
            <playlist id="p"><entry producer="c"/></playlist></mlt>"#;
        let files = used_files(xml, Path::new("/nas/E01/project/e.kdenlive")).unwrap();
        assert_eq!(files, vec![PathBuf::from("/nas/E01/project/clips/a.mov")]);
    }

    #[test]
    fn a_root_that_is_gone_means_the_project_moved() {
        // Kdenlive does the same: a missing root becomes the project file's folder.
        let xml = r#"<mlt producer="main_bin" root="/old/place/E01">
            <chain id="c"><property name="resource">media/a.mov</property></chain>
            <playlist id="p"><entry producer="c"/></playlist></mlt>"#;
        let files = used_files(xml, Path::new("/nas/E01_moved/e.kdenlive")).unwrap();
        assert_eq!(files, vec![PathBuf::from("/nas/E01_moved/media/a.mov")]);
    }

    #[test]
    fn a_root_that_is_there_wins() {
        let root = std::env::temp_dir();
        let xml = format!(
            r#"<mlt producer="main_bin" root="{}">
            <chain id="c"><property name="resource">media/a.mov</property></chain>
            <playlist id="p"><entry producer="c"/></playlist></mlt>"#,
            root.display()
        );
        let files = used_files(&xml, Path::new("/nas/E01/e.kdenlive")).unwrap();
        assert_eq!(files, vec![root.join("media/a.mov")]);
    }

    #[test]
    fn refuses_what_is_not_a_project() {
        assert!(used_files("<html/>", Path::new("/e.kdenlive")).is_err());
        assert!(used_files("not xml", Path::new("/e.kdenlive")).is_err());
    }

    #[test]
    fn reads_a_generated_project() {
        use crate::{generate, GuessProbe, Options, Spec};
        let spec = Spec::from_yaml(include_str!("../examples/variety-show.yaml")).unwrap();
        let made = generate(&spec, &GuessProbe, &Options { fixed_ids: true }).unwrap();
        let files = used_files(&made.xml, Path::new("/nas/e.kdenlive")).unwrap();
        assert!(!files.is_empty());
        assert!(files.iter().all(|f| f.is_absolute()));
    }
}
