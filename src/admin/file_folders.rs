//! File folders: which folder on the NAS says what kind of asset a found file is, for the
//! scanner (see `found_files`). A folder is a run of folder names that can sit anywhere in a
//! path, such as `library/music`; the one nearest the file wins. A folder with no kind holds
//! files that are not assets (`project`, `exports`), and the scanner doesn't look inside. An
//! admin can let a folder add its new files by themselves. Admins only.

use std::collections::HashMap;

use sqlx::PgConnection;
use uuid::Uuid;

use super::choice;
use crate::{
    access::Access,
    crud::{
        form::{Choice, Field, FieldKind, Input},
        list::{Column, Kind, ListDef},
        ListResource, Record, Resource,
    },
};

pub struct FileFolders;

static COLUMNS: [Column; 3] = [
    Column {
        key: "folder",
        label: "Folder",
        sql: "f.folder",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "kind",
        label: "Asset kind",
        sql: "coalesce(k.label, 'Not assets: skipped')",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "auto_add",
        label: "Adds by itself",
        sql: "f.auto_add",
        kind: Kind::Bool,
        shown: true,
    },
];

static DEF: ListDef = ListDef {
    code: "file_folders",
    title: "File folders",
    from: "found_file_folders f LEFT JOIN asset_kinds k ON k.pkid = f.kind_id",
    id: "f.pkid",
    live: Some("f.archived_at IS NULL"),
    columns: &COLUMNS,
    sort: &[("folder", false)],
};

static FIELDS: [Field; 3] = [
    Field {
        name: "folder",
        label: "Folder",
        kind: FieldKind::Text(200),
        required: true,
        help: "One or more folder names, such as library/music or stills. They match anywhere \
               in a path; the folder nearest the file wins.",
    },
    Field {
        name: "kind_id",
        label: "Asset kind",
        kind: FieldKind::Choice,
        required: false,
        help: "Empty: files here are not assets, and the scanner skips the folder and \
               everything in it.",
    },
    Field {
        name: "auto_add",
        label: "Add new files here by themselves",
        kind: FieldKind::Bool,
        required: false,
        help: "Without anyone checking them. Only for folders where a wrong guess costs \
               nothing; needs a kind.",
    },
];

impl ListResource for FileFolders {
    const PATH: &'static str = "/admin/file-folders";
    const DEF: &'static ListDef = &DEF;

    fn can_view(access: &Access) -> bool {
        access.is_admin()
    }

    fn can_insert(access: &Access) -> bool {
        access.is_admin()
    }
}

impl Resource for FileFolders {
    const NOUN: &'static str = "file folder";
    const FIELDS: &'static [Field] = &FIELDS;

    async fn choices(
        conn: &mut PgConnection,
        _access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        let kinds =
            sqlx::query!("SELECT pkid, label FROM asset_kinds WHERE is_active ORDER BY sort_order")
                .fetch_all(conn)
                .await?;
        Ok(HashMap::from([(
            "kind_id",
            kinds.into_iter().map(|k| choice(k.pkid, k.label)).collect(),
        )]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            "SELECT folder, kind_id, auto_add FROM found_file_folders
              WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.folder.clone(),
            values: HashMap::from([
                ("folder".into(), r.folder),
                (
                    "kind_id".into(),
                    r.kind_id.map(|k| k.to_string()).unwrap_or_default(),
                ),
                ("auto_add".into(), r.auto_add.to_string()),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO found_file_folders (folder, kind_id, auto_add) VALUES ($1, $2, $3)
             RETURNING pkid",
            tidy(&input.text("folder")),
            input.id("kind_id"),
            input.bool("auto_add"),
        )
        .fetch_one(conn)
        .await
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE found_file_folders SET folder = $2, kind_id = $3, auto_add = $4
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            tidy(&input.text("folder")),
            input.id("kind_id"),
            input.bool("auto_add"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        let done = sqlx::query!(
            "UPDATE found_file_folders SET archived_at = now()
              WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .execute(conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        Some(match constraint {
            "found_file_folders_folder_unique" => "That folder already has a rule.",
            "found_file_folders_folder_ok" => {
                "Give folder names separated by /, with no / at either end and no . or .. parts."
            }
            "found_file_folders_auto_add_has_kind" => {
                "A folder that adds files by itself needs a kind to add them as."
            }
            _ => return None,
        })
    }
}

/// Folders as people type them: Windows separators and slashes at either end are tidied away.
fn tidy(typed: &str) -> String {
    typed
        .trim()
        .replace('\\', "/")
        .trim_matches('/')
        .to_string()
}
