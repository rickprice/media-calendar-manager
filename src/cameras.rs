//! Which camera or recorder made each found file (docs/nas-layout.md, "Which camera made it").
//!
//! After the slates, the reader looks once at each find for what it says about the device that
//! made it: the make, model and serial number in a photo's EXIF (RAW too); in the XML file a
//! Sony, Canon or Panasonic camera keeps beside each clip; or in a video's or sound file's
//! tags. What it reads goes in `found_file_cameras`, and `found_file_camera_matches` names the
//! piece of gear: the one with that serial number, else the one piece of that model packed for
//! the find's shoot. An asset made from the find, by a person or by a folder that adds by
//! itself, gets that camera unless it already has one. Video and sound tags need `ffprobe`.

use std::{
    collections::HashMap,
    path::{Path as FsPath, PathBuf},
    process::Command,
};

use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::{
    audit::{self, RequestMeta},
    error::AppError,
    files,
    slates::{self, Readable},
};

/// What a file says about the device that made it. All empty when it says nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Device {
    pub make: Option<String>,
    pub model: Option<String>,
    pub serial_number: Option<String>,
}

impl Device {
    fn is_empty(&self) -> bool {
        self.make.is_none() && self.model.is_none() && self.serial_number.is_none()
    }

    /// Fills what is still missing from `other`.
    fn or(self, other: Device) -> Device {
        Device {
            make: self.make.or(other.make),
            model: self.model.or(other.model),
            serial_number: self.serial_number.or(other.serial_number),
        }
    }
}

/// A value worth keeping: trimmed, without NULs, not empty, at most 200 characters.
fn clean(value: &str) -> Option<String> {
    let value: String = value
        .chars()
        .filter(|c| !c.is_control())
        .take(200)
        .collect();
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_string())
}

// ===== Camera-card XML beside a clip =====

/// The device in a camera's clip XML: Sony's `<Device manufacturer=… modelName=… serialNo=…/>`,
/// or Panasonic P2's and Canon's `<Device><Manufacturer>…</Manufacturer><ModelName>…`
/// `<SerialNo.>…`.
pub fn device_in_xml(text: &str) -> Device {
    let Ok(doc) = roxmltree::Document::parse(text) else {
        return Device::default();
    };
    let Some(device) = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case("device"))
    else {
        return Device::default();
    };
    let mut found = Device::default();
    let mut take = |name: &str, value: &str| {
        let name = name.to_ascii_lowercase();
        let slot = if name.starts_with("manufacturer") || name == "make" {
            &mut found.make
        } else if name.starts_with("model") {
            &mut found.model
        } else if name.starts_with("serial") {
            &mut found.serial_number
        } else {
            return;
        };
        if slot.is_none() {
            *slot = clean(value);
        }
    };
    for attribute in device.attributes() {
        take(attribute.name(), attribute.value());
    }
    for child in device.children().filter(|n| n.is_element()) {
        take(child.tag_name().name(), child.text().unwrap_or_default());
    }
    found
}

/// The XML files a camera may keep for the clip at `path`: Sony `C0001M01.XML` beside it,
/// Canon `<clip>.XML` beside it, Panasonic P2 `CONTENTS/CLIP/<clip>.XML` for
/// `CONTENTS/VIDEO/<clip>.MXF`.
fn sidecars(path: &FsPath) -> Vec<PathBuf> {
    let (Some(dir), Some(stem)) = (path.parent(), path.file_stem().and_then(|s| s.to_str())) else {
        return Vec::new();
    };
    let mut candidates = vec![
        dir.join(format!("{stem}M01.XML")),
        dir.join(format!("{stem}M01.xml")),
        dir.join(format!("{stem}.XML")),
        dir.join(format!("{stem}.xml")),
    ];
    if let Some(contents) = dir.parent() {
        candidates.push(contents.join("CLIP").join(format!("{stem}.XML")));
    }
    candidates
}

fn from_sidecar(path: &FsPath) -> Device {
    for xml in sidecars(path) {
        // Clip XML is a few kilobytes; anything far bigger isn't one.
        let small = std::fs::metadata(&xml).is_ok_and(|m| m.is_file() && m.len() < 1_000_000);
        if !small {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(&xml) {
            let device = device_in_xml(&text);
            if !device.is_empty() {
                return device;
            }
        }
    }
    Device::default()
}

// ===== EXIF =====

fn from_exif(path: &FsPath) -> Device {
    let Ok(file) = std::fs::File::open(path) else {
        return Device::default();
    };
    let mut reader = std::io::BufReader::new(file);
    let Ok(exif) = exif::Reader::new().read_from_container(&mut reader) else {
        return Device::default();
    };
    let text = |tag: exif::Tag| match &exif.get_field(tag, exif::In::PRIMARY)?.value {
        exif::Value::Ascii(parts) => parts
            .iter()
            .find_map(|part| clean(&String::from_utf8_lossy(part))),
        _ => None,
    };
    Device {
        make: text(exif::Tag::Make),
        model: text(exif::Tag::Model),
        serial_number: text(exif::Tag::BodySerialNumber),
    }
}

// ===== Video and sound tags =====

/// The device in a file's tags, as ffprobe reports them (any case): QuickTime's
/// `com.apple.quicktime.make`/`.model`, plain `make`/`model`, `manufacturer`, a sound
/// recorder's `originator` (BWF), and any tag with "serial" in its name.
pub fn device_in_tags(tags: &HashMap<String, String>) -> Device {
    let mut found = Device::default();
    let mut keys: Vec<&String> = tags.keys().collect();
    keys.sort();
    for key in keys {
        let name = key.to_ascii_lowercase();
        let name = name.rsplit('.').next().unwrap_or(&name);
        let slot = match name {
            "make" | "manufacturer" => &mut found.make,
            "model" | "originator" => &mut found.model,
            _ if name.contains("serial") => &mut found.serial_number,
            _ => continue,
        };
        if slot.is_none() {
            *slot = clean(&tags[key]);
        }
    }
    found
}

#[derive(serde::Deserialize, Default)]
struct Probed {
    #[serde(default)]
    format: Tagged,
    #[serde(default)]
    streams: Vec<Tagged>,
}

#[derive(serde::Deserialize, Default)]
struct Tagged {
    #[serde(default)]
    tags: HashMap<String, String>,
}

fn from_tags(path: &FsPath) -> Device {
    let Ok(out) = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format_tags:stream_tags",
            "-of",
            "json",
        ])
        .arg(path)
        .stdin(std::process::Stdio::null())
        .output()
    else {
        return Device::default();
    };
    let probed: Probed = serde_json::from_slice(&out.stdout).unwrap_or_default();
    let mut tags = probed.format.tags;
    for stream in probed.streams {
        for (key, value) in stream.tags {
            tags.entry(key).or_insert(value);
        }
    }
    device_in_tags(&tags)
}

/// What the file at `path` says about the device that made it: a clip's camera XML first,
/// then its own tags (ffprobe, only when `ffprobe` is true) or EXIF. Blocking.
pub(crate) fn read_file(path: &FsPath, readable: Readable, ffprobe: bool) -> Device {
    match readable {
        Readable::Photo | Readable::Raw => from_exif(path),
        // A scan of paperwork: no camera made it.
        Readable::Pdf => Device::default(),
        Readable::Video | Readable::Sound => {
            let sidecar = from_sidecar(path);
            if ffprobe {
                sidecar.or(from_tags(path))
            } else {
                sidecar
            }
        }
    }
}

// ===== Saving and matching =====

/// Saves what was read from the find, and gives the asset made from it (if any) its camera,
/// unless it has one already.
pub async fn save_read(
    conn: &mut PgConnection,
    found_id: Uuid,
    device: &Device,
) -> Result<(), sqlx::Error> {
    let saved = sqlx::query!(
        "INSERT INTO found_file_cameras (found_file_id, make, model, serial_number)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (found_file_id) DO NOTHING",
        found_id,
        device.make,
        device.model,
        device.serial_number
    )
    .execute(&mut *conn)
    .await?;
    if saved.rows_affected() == 1 {
        sqlx::query!(
            "UPDATE assets x SET camera_id = m.camera_id
               FROM found_files f
               JOIN found_file_camera_matches m ON m.found_file_id = f.pkid
              WHERE f.pkid = $1 AND x.pkid = f.asset_id AND x.camera_id IS NULL",
            found_id
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Reads every find not read yet for its camera, one at a time. Without ffprobe, video and
/// sound are read for their camera XML alone. Returns how many it read.
pub async fn read_pending(pool: &PgPool, meta: &RequestMeta) -> Result<usize, AppError> {
    let mut conn = pool.acquire().await?;
    let Some(root) = files::root(&mut conn).await? else {
        return Ok(0);
    };
    drop(conn);
    let ffprobe = tokio::task::spawn_blocking(slates::have_ffmpeg)
        .await
        .map_err(|_| AppError::Internal)?;
    let mut done = 0;
    let mut after: Option<Uuid> = None;
    loop {
        let batch = sqlx::query!(
            "SELECT f.pkid, f.path FROM found_files f
              WHERE f.ignored_at IS NULL
                AND NOT EXISTS (SELECT 1 FROM found_file_cameras c WHERE c.found_file_id = f.pkid)
                AND ($1::uuid IS NULL OR f.pkid > $1)
              ORDER BY f.pkid
              LIMIT 200",
            after
        )
        .fetch_all(pool)
        .await?;
        let Some(last) = batch.last() else {
            break;
        };
        after = Some(last.pkid);
        for find in batch {
            let device = match slates::readable(FsPath::new(&find.path)) {
                None => Device::default(),
                Some(readable) => {
                    let Some(file) = files::locate(&root.path, &find.path).await else {
                        continue; // gone from the NAS, or outside the root: try again later
                    };
                    tokio::task::spawn_blocking(move || read_file(&file, readable, ffprobe))
                        .await
                        .map_err(|_| AppError::Internal)?
                }
            };
            let mut tx = audit::begin(pool, None, meta).await?;
            save_read(&mut tx, find.pkid, &device).await?;
            tx.commit().await?;
            done += 1;
        }
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sony_clip_xml_names_its_camera() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<NonRealTimeMeta xmlns="urn:schemas-professionalDisc:nonRealTimeMeta:ver.2.20">
  <Duration value="250"/>
  <Device manufacturer="Sony" modelName="ILME-FX3" serialNo="5012345"/>
  <RecordingMode type="normal"/>
</NonRealTimeMeta>"#;
        assert_eq!(
            device_in_xml(xml),
            Device {
                make: Some("Sony".into()),
                model: Some("ILME-FX3".into()),
                serial_number: Some("5012345".into()),
            }
        );
    }

    #[test]
    fn p2_clip_xml_names_its_camera() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<P2Main xmlns="urn:schemas-Professional-Plug-in:P2:ClipMetadata:v3.1">
  <ClipContent><ClipMetadata><Access/>
    <Device><Manufacturer>Panasonic</Manufacturer><SerialNo.>C3TB00123</SerialNo.><ModelName>AJ-PX270</ModelName></Device>
  </ClipMetadata></ClipContent>
</P2Main>"#;
        let device = device_in_xml(xml);
        assert_eq!(device.make.as_deref(), Some("Panasonic"));
        assert_eq!(device.model.as_deref(), Some("AJ-PX270"));
        assert_eq!(device.serial_number.as_deref(), Some("C3TB00123"));
        assert!(device_in_xml("<a>not a clip</a>").is_empty());
        assert!(device_in_xml("not xml").is_empty());
    }

    #[test]
    fn tags_name_make_model_and_serial() {
        let tags = HashMap::from([
            ("com.apple.quicktime.make".to_string(), "Apple".to_string()),
            (
                "com.apple.quicktime.model".to_string(),
                "iPhone 15 Pro".to_string(),
            ),
            ("encoder".to_string(), "Lavf".to_string()),
        ]);
        assert_eq!(
            device_in_tags(&tags),
            Device {
                make: Some("Apple".into()),
                model: Some("iPhone 15 Pro".into()),
                serial_number: None,
            }
        );
        let recorder = HashMap::from([
            ("originator".to_string(), "ZOOM F6".to_string()),
            ("SerialNumber".to_string(), " F6-0042 ".to_string()),
        ]);
        let device = device_in_tags(&recorder);
        assert_eq!(device.model.as_deref(), Some("ZOOM F6"));
        assert_eq!(device.serial_number.as_deref(), Some("F6-0042"));
    }

    #[test]
    fn sidecars_cover_sony_canon_and_p2() {
        let found = sidecars(FsPath::new("/n/A001/XDROOT/Clip/C0001.MXF"));
        assert!(found.contains(&PathBuf::from("/n/A001/XDROOT/Clip/C0001M01.XML")));
        let p2 = sidecars(FsPath::new("/n/A001/CONTENTS/VIDEO/0001AB.MXF"));
        assert!(p2.contains(&PathBuf::from("/n/A001/CONTENTS/CLIP/0001AB.XML")));
    }
}
