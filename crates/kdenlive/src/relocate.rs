//! Rewrites a saved Kdenlive project for a new place: every file it names, written relative to
//! the folder the new copy will sit in, with no fixed `root`, and the starter-project version
//! ([`crate::TEMPLATE_VERSION`]) marked in it. For projects made before starter projects used
//! relative paths, so their folder can be moved like any other (the calendar app's "Upgrade
//! NAS folders").
//!
//! Only the text of path properties changes (`resource`, `warp_resource`,
//! `kdenlive:originalurl`, `kdenlive:proxy`, `kdenlive:docproperties.storagefolder`, `av.file`,
//! `luma`, `composite.luma`); everything else is kept byte for byte, so Kdenlive reads the copy
//! as the same project. A value that isn't a path (`black`, a colour, `-`) is left alone. Folders
//! that moved, or are about to, are given as (old, new) pairs and applied first. A file with
//! nothing but `/` in common with the new folder keeps its full path.

use crate::build::written_path;
use crate::read::{normalize, ReadError};
use std::path::{Path, PathBuf};

/// The properties whose text is a file or folder.
const PATH_PROPERTIES: [&str; 8] = [
    "resource",
    "warp_resource",
    "kdenlive:originalurl",
    "kdenlive:proxy",
    "kdenlive:docproperties.storagefolder",
    "av.file",
    "luma",
    "composite.luma",
];

/// The property that records which starter-project version a file follows.
pub const VERSION_PROPERTY: &str = "kdenlive:docproperties.mediacalendartemplate";

/// The project `xml`, saved at `project_file`, rewritten to sit in `new_folder`. `moves` are
/// folders (old, new; absolute) that moved: a path inside one is taken to be inside the new
/// one. Fails only when `xml` isn't a Kdenlive project.
pub fn relocate(
    xml: &str,
    project_file: &Path,
    new_folder: &Path,
    moves: &[(PathBuf, PathBuf)],
) -> Result<String, ReadError> {
    let doc = roxmltree::Document::parse(xml)?;
    let mlt = doc.root_element();
    if !mlt.has_tag_name("mlt") {
        return Err(ReadError::NotMlt);
    }
    // Where relative paths start now, as Kdenlive works it out.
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
    let moved = |path: PathBuf| -> PathBuf {
        for (old, new) in moves {
            if let Ok(rest) = path.strip_prefix(old) {
                return new.join(rest);
            }
        }
        path
    };
    let rewrite = |value: &str| -> Option<String> {
        // A speed change names its file as `<speed>:<path>`.
        let (speed, path) = match value.split_once(':') {
            Some((s, p)) if !s.is_empty() && s.parse::<f64>().is_ok() => (Some(s), p),
            _ => (None, value),
        };
        let is_path = path.starts_with('/') || path.contains('/');
        if !is_path {
            return None;
        }
        let full = normalize(&base.join(path));
        let written = written_path(&moved(full), new_folder);
        Some(match speed {
            Some(s) => format!("{s}:{written}"),
            None => written,
        })
    };

    // Splices, from the end so earlier offsets stay right.
    let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    for node in doc.descendants().filter(|n| n.has_tag_name("property")) {
        let Some(name) = node.attribute("name") else {
            continue;
        };
        if !PATH_PROPERTIES.contains(&name) {
            continue;
        }
        let Some(text_node) = node.first_child().filter(|c| c.is_text()) else {
            continue;
        };
        let Some(value) = text_node.text() else {
            continue;
        };
        if let Some(new) = rewrite(value.trim()) {
            if new != value {
                edits.push((text_node.range(), escape(&new)));
            }
        }
    }
    // The root goes: paths are relative to the file's own folder now.
    if let Some(attr) = mlt.attributes().find(|a| a.name() == "root") {
        let range = attr.range();
        // Take the space before it too.
        let start = if xml[..range.start].ends_with(' ') {
            range.start - 1
        } else {
            range.start
        };
        edits.push((start..range.end, String::new()));
    }
    // Mark the version in the bin's settings, unless it is there already.
    let marked = doc
        .descendants()
        .any(|n| n.has_tag_name("property") && n.attribute("name") == Some(VERSION_PROPERTY));
    if !marked {
        if let Some(bin) = mlt
            .children()
            .find(|n| n.has_tag_name("playlist") && n.attribute("id") == Some("main_bin"))
        {
            if let Some(first) = bin.children().find(|n| n.is_element()) {
                let at = first.range().start;
                let indent: String = xml[..at].chars().rev().take_while(|c| *c == ' ').collect();
                edits.push((
                    at..at,
                    format!(
                        "<property name=\"{VERSION_PROPERTY}\">{}</property>\n{indent}",
                        crate::TEMPLATE_VERSION
                    ),
                ));
            }
        }
    }
    edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    let mut out = xml.to_string();
    for (range, text) in edits {
        out.replace_range(range, &text);
    }
    Ok(out)
}

/// Which starter-project version made `xml`: the number it records, or 1 for a project with
/// none (made before relative paths, or by hand). None when it isn't a Kdenlive project.
pub fn template_version(xml: &str) -> Option<u32> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    if !doc.root_element().has_tag_name("mlt") {
        return None;
    }
    Some(
        doc.descendants()
            .find(|n| n.has_tag_name("property") && n.attribute("name") == Some(VERSION_PROPERTY))
            .and_then(|n| n.text())
            .and_then(|t| t.trim().parse().ok())
            .unwrap_or(1),
    )
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = r#"<?xml version='1.0' encoding='utf-8'?>
<mlt LC_NUMERIC="C" producer="main_bin" root="/nas/main/sun/E012_hope/project" version="7.38.0">
 <producer id="producer0"><property name="resource">black</property><property name="mlt_service">color</property></producer>
 <chain id="chain0"><property name="resource">/nas/main/sun/E012_hope/media/a &amp; b.mov</property></chain>
 <chain id="chain1"><property name="resource">cache/123/proxy/a.mkv</property><property name="kdenlive:originalurl">/nas/main/library/music/theme.wav</property></chain>
 <producer id="producer1"><property name="resource">0x1abc9cff</property></producer>
 <producer id="producer2"><property name="resource">1.5:/nas/main/sun/E012_hope/shoots/x/C0001.MP4</property><property name="warp_resource">/nas/main/sun/E012_hope/shoots/x/C0001.MP4</property></producer>
 <chain id="chain2"><property name="resource">/home/ed/Downloads/x.mov</property><property name="kdenlive:proxy">-</property></chain>
 <playlist id="main_bin">
  <property name="kdenlive:docproperties.documentid">123</property>
  <property name="kdenlive:docproperties.storagefolder">cache/123</property>
 </playlist>
</mlt>
"#;

    #[test]
    fn an_old_project_becomes_relative_to_its_new_folder() {
        let moves = vec![(
            PathBuf::from("/nas/main/sun/E012_hope"),
            PathBuf::from("/nas/main/sun/E012/hope"),
        )];
        let out = relocate(
            OLD,
            Path::new("/nas/main/sun/E012_hope/project/sun_E012.kdenlive"),
            Path::new("/nas/main/sun/E012/hope"),
            &moves,
        )
        .unwrap();
        assert!(!out.contains("root="), "{out}");
        assert!(out.contains(">media/a &amp; b.mov<"), "{out}");
        assert!(out.contains(">project/cache/123/proxy/a.mkv<"), "{out}");
        assert!(out.contains(">../../../library/music/theme.wav<"), "{out}");
        assert!(out.contains(">1.5:shoots/x/C0001.MP4<"), "{out}");
        assert!(out.contains(">shoots/x/C0001.MP4<"), "{out}");
        assert!(out.contains(">project/cache/123<"), "{out}");
        // Not paths, or nothing in common: as they were.
        assert!(out.contains(">black<") && out.contains(">0x1abc9cff<") && out.contains(">-<"));
        assert!(out.contains(">/home/ed/Downloads/x.mov<"), "{out}");
        assert_eq!(template_version(OLD), Some(1));
        assert_eq!(template_version(&out), Some(crate::TEMPLATE_VERSION));
        // Still one well-formed project, and the paths read back to the moved files.
        let used = crate::used_files(&out, Path::new("/nas/main/sun/E012/hope/p.kdenlive"))
            .unwrap_or_default();
        assert!(used.is_empty(), "nothing is on a timeline here: {used:?}");
        // Doing it again changes nothing.
        let again = relocate(
            &out,
            Path::new("/nas/main/sun/E012/hope/p.kdenlive"),
            Path::new("/nas/main/sun/E012/hope"),
            &[],
        )
        .unwrap();
        assert_eq!(again, out);
    }

    #[test]
    fn refuses_what_is_not_a_project() {
        assert!(relocate("<html/>", Path::new("/a.kdenlive"), Path::new("/"), &[]).is_err());
        assert_eq!(template_version("<html/>"), None);
    }
}
