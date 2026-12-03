//! Planning: series, videos, their rundown (segments) and milestones, the assets they use,
//! where they are published, the clearances they need, the calendar and the problems report. Everything here belongs to one calendar, and every read and write checks
//! the person's access to that screen on the calendar the row lives on, as stored in the
//! database (CLAUDE.md rule 4).
//!
//! The only stored plan date is a video's release (`videos.release_local`, a clock time on its
//! series' primary channel). Go-live times, upload deadlines, the finish, milestones and stage
//! deadlines are all worked out from it in the database (`publication_times`,
//! `planned_videos`, `calendar_entries`), so moving the release moves everything.

pub mod asset_people;
pub mod asset_uses;
pub mod assets;
pub mod calendar;
pub mod clearances;
pub mod milestones;
pub mod problems;
pub mod publications;
pub mod segments;
pub mod series;
pub mod starter;
pub mod steps;
pub mod video_kits;
pub mod videos;

use axum::Router;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    access::{Access, Calendars, Permission, Scope, Screen},
    crud::{self, form::Choice},
    AppState,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .merge(crud::resource_routes::<series::Series>())
        .merge(crud::resource_routes::<videos::Videos>())
        .merge(videos::routes())
        .merge(crud::resource_routes::<segments::Segments>())
        .merge(segments::routes())
        .merge(crud::resource_routes::<milestones::Milestones>())
        .merge(crud::resource_routes::<video_kits::VideoKits>())
        .merge(crud::resource_routes::<assets::Assets>())
        .merge(assets::routes())
        .merge(crud::resource_routes::<asset_people::AssetPeople>())
        .merge(crud::resource_routes::<asset_uses::VideoAssets>())
        .merge(crud::resource_routes::<asset_uses::SegmentAssets>())
        .merge(crud::resource_routes::<publications::Publications>())
        .merge(publications::routes())
        .merge(crud::resource_routes::<clearances::ClearanceNeeds>())
        .merge(crud::resource_routes::<clearances::Clearances>())
        .merge(clearances::routes())
        .merge(crud::list_routes::<problems::Problems>())
        .merge(calendar::routes())
}

/// The calendars where the person may open `screen`.
pub fn viewable(access: &Access, screen: Screen) -> Calendars {
    access.calendars(screen, Permission::View)
}

/// May the person open `screen` on at least one calendar?
pub fn can_open(access: &Access, screen: Screen) -> bool {
    !viewable(access, screen).is_empty()
}

/// May the person add rows on `screen` on at least one calendar?
pub fn can_add(access: &Access, screen: Screen) -> bool {
    !access.calendars(screen, Permission::Insert).is_empty()
}

pub(crate) fn choice(value: impl ToString, label: impl Into<String>) -> Choice {
    Choice {
        value: value.to_string(),
        label: label.into(),
    }
}

/// Only the choices on calendars in `calendars`.
pub(crate) fn on(calendars: &Calendars, rows: Vec<(Uuid, Uuid, String)>) -> Vec<Choice> {
    rows.into_iter()
        .filter(|(_, calendar_id, _)| calendars.contains(*calendar_id))
        .map(|(pkid, _, label)| choice(pkid, label))
        .collect()
}

/// The live videos on `calendars`, labelled by calendar, series, episode and title.
pub async fn video_choices(
    conn: &mut PgConnection,
    calendars: &Calendars,
) -> Result<Vec<Choice>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT v.pkid, v.calendar_id,
                  c.name || ': ' || s.title
                    || coalesce(' #' || v.episode_number, '') || ' ' || v.working_title AS "label!"
             FROM videos v
             JOIN series s ON s.pkid = v.series_id AND s.archived_at IS NULL
             JOIN calendars c ON c.pkid = v.calendar_id AND c.archived_at IS NULL
            WHERE v.archived_at IS NULL
            ORDER BY lower(c.name), lower(s.title), v.release_local"#
    )
    .fetch_all(conn)
    .await?;
    Ok(on(
        calendars,
        rows.into_iter()
            .map(|r| (r.pkid, r.calendar_id, r.label))
            .collect(),
    ))
}

/// The calendar a live video is on (its series and calendar live too), as a scope.
pub async fn video_scope(
    conn: &mut PgConnection,
    video_id: Option<Uuid>,
) -> Result<Option<Scope>, sqlx::Error> {
    let Some(video_id) = video_id else {
        return Ok(None);
    };
    let calendar = sqlx::query_scalar!(
        "SELECT v.calendar_id FROM videos v
           JOIN series s ON s.pkid = v.series_id AND s.archived_at IS NULL
           JOIN calendars c ON c.pkid = v.calendar_id AND c.archived_at IS NULL
          WHERE v.pkid = $1 AND v.archived_at IS NULL",
        video_id
    )
    .fetch_optional(conn)
    .await?;
    Ok(calendar.map(Scope::Calendar))
}

/// The versions offered for new items of `kind`, the default first.
pub async fn workflow_choices(
    conn: &mut PgConnection,
    kind: workflow::Kind,
) -> Result<Vec<Choice>, sqlx::Error> {
    let offered = workflow::offered(conn, &kind, None)
        .await
        .map_err(database_error)?;
    Ok(offered
        .into_iter()
        .map(|o| {
            let label = format!(
                "{} v{}{}",
                o.name,
                o.version,
                if o.is_default { " (default)" } else { "" }
            );
            choice(o.pkid, label)
        })
        .collect())
}

/// A workflow error inside a statement that can only fail in the database: a refusal there
/// means the form offered something that is no longer offered, which reads as a missing row.
pub(crate) fn database_error(err: workflow::Error) -> sqlx::Error {
    match err {
        workflow::Error::Database(err) => err,
        workflow::Error::NotFound | workflow::Error::Refused(_) => sqlx::Error::RowNotFound,
    }
}
