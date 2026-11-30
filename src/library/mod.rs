//! The Templates screen: each calendar's library of video templates (with their rundown of
//! library segments, the assets they always use, milestones, kits and publishing defaults),
//! segment templates and series templates; copying a template into new videos and a video back
//! into a new template ([`copy`]); and the series wizard, cadences and slots ([`wizard`]).
//!
//! A template is a starting point with no workflow state, publications or dates, so the database
//! can never schedule one. Copying happens once: editing a template never changes the videos
//! made from it, and the audit log records which template a video started from.
//!
//! Using a template to make videos needs view on Templates and insert on Videos (or Series, for
//! the wizard) on the template's calendar; editing templates needs the Templates permissions.

pub mod copy;
pub mod parts;
pub mod rule;
pub mod segment_templates;
pub mod series_templates;
pub mod video_templates;
pub mod wizard;

use axum::Router;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    access::{Calendars, Scope, Screen},
    crud::{self, form::Choice},
    planning::on,
    AppState,
};

pub const SCREEN: Screen = Screen::Templates;

pub fn router() -> Router<AppState> {
    Router::new()
        .merge(crud::resource_routes::<video_templates::VideoTemplates>())
        .merge(video_templates::routes())
        .merge(crud::resource_routes::<segment_templates::SegmentTemplates>())
        .merge(segment_templates::routes())
        .merge(crud::resource_routes::<parts::TemplateRundown>())
        .merge(crud::resource_routes::<parts::TemplateAssets>())
        .merge(crud::resource_routes::<parts::SegmentTemplateAssets>())
        .merge(crud::resource_routes::<parts::TemplateMilestones>())
        .merge(crud::resource_routes::<parts::TemplateKits>())
        .merge(crud::resource_routes::<parts::PublishingDefaults>())
        .merge(crud::resource_routes::<series_templates::SeriesTemplates>())
        .merge(wizard::routes())
}

/// The calendar a live video template is on (its calendar live too), as a scope.
pub async fn template_scope(
    conn: &mut PgConnection,
    template_id: Option<Uuid>,
) -> Result<Option<Scope>, sqlx::Error> {
    let Some(template_id) = template_id else {
        return Ok(None);
    };
    let calendar = sqlx::query_scalar!(
        "SELECT t.calendar_id FROM video_templates t
           JOIN calendars c ON c.pkid = t.calendar_id AND c.archived_at IS NULL
          WHERE t.pkid = $1 AND t.archived_at IS NULL",
        template_id
    )
    .fetch_optional(conn)
    .await?;
    Ok(calendar.map(Scope::Calendar))
}

/// The calendar a live segment template is on (its calendar live too), as a scope.
pub async fn segment_template_scope(
    conn: &mut PgConnection,
    template_id: Option<Uuid>,
) -> Result<Option<Scope>, sqlx::Error> {
    let Some(template_id) = template_id else {
        return Ok(None);
    };
    let calendar = sqlx::query_scalar!(
        "SELECT t.calendar_id FROM segment_templates t
           JOIN calendars c ON c.pkid = t.calendar_id AND c.archived_at IS NULL
          WHERE t.pkid = $1 AND t.archived_at IS NULL",
        template_id
    )
    .fetch_optional(conn)
    .await?;
    Ok(calendar.map(Scope::Calendar))
}

/// The live calendars in `calendars`, by name.
pub async fn calendar_choices(
    conn: &mut PgConnection,
    calendars: &Calendars,
) -> Result<Vec<Choice>, sqlx::Error> {
    let rows = sqlx::query!(
        "SELECT pkid, name FROM calendars WHERE archived_at IS NULL ORDER BY lower(name)"
    )
    .fetch_all(conn)
    .await?;
    Ok(on(
        calendars,
        rows.into_iter().map(|r| (r.pkid, r.pkid, r.name)).collect(),
    ))
}

/// The live video templates on `calendars`, labelled by calendar and name.
pub async fn video_template_choices(
    conn: &mut PgConnection,
    calendars: &Calendars,
) -> Result<Vec<Choice>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT t.pkid, t.calendar_id, c.name || ': ' || t.name AS "label!"
             FROM video_templates t
             JOIN calendars c ON c.pkid = t.calendar_id AND c.archived_at IS NULL
            WHERE t.archived_at IS NULL
            ORDER BY lower(c.name), lower(t.name)"#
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

/// The live segment templates on `calendars`, labelled by calendar and name.
pub async fn segment_template_choices(
    conn: &mut PgConnection,
    calendars: &Calendars,
) -> Result<Vec<Choice>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT t.pkid, t.calendar_id, c.name || ': ' || t.name AS "label!"
             FROM segment_templates t
             JOIN calendars c ON c.pkid = t.calendar_id AND c.archived_at IS NULL
            WHERE t.archived_at IS NULL
            ORDER BY lower(c.name), lower(t.name)"#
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

/// The live channels on `calendars`, labelled by calendar and name.
pub async fn channel_choices(
    conn: &mut PgConnection,
    calendars: &Calendars,
) -> Result<Vec<Choice>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT ch.pkid, ch.calendar_id,
                  c.name || ': ' || ch.name || CASE WHEN ch.is_primary THEN ' (primary)' ELSE '' END
                    AS "label!"
             FROM channels ch
             JOIN calendars c ON c.pkid = ch.calendar_id AND c.archived_at IS NULL
            WHERE ch.archived_at IS NULL
            ORDER BY lower(c.name), lower(ch.name)"#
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

/// The formats offered for new videos and templates.
pub async fn format_choices(conn: &mut PgConnection) -> Result<Vec<Choice>, sqlx::Error> {
    Ok(
        sqlx::query!("SELECT pkid, label FROM video_formats WHERE is_active ORDER BY sort_order")
            .fetch_all(conn)
            .await?
            .into_iter()
            .map(|f| crate::planning::choice(f.pkid, f.label))
            .collect(),
    )
}
