//! Copying between templates and videos, once and with no link kept afterwards:
//!
//! * [`fill_videos`]: new videos get the template's rundown (as fresh segments), the assets they
//!   and their segments use, milestones, kits, and a publication on each channel of their
//!   group with the template's publishing defaults (a channel the template leaves out starts
//!   Skipped, when it lists any).
//! * [`save_as_template`]: a video's format, workflow, brief, script, segments (each becomes a
//!   library segment), asset uses, milestones, kits and the publications that go out become a
//!   new video template.
//! * [`add_slots`]: a series' next slots from its cadence, each an ordinary video in the first
//!   stage of the template's workflow, filled from the template.
//!
//! Dates never need converting: everything on a template is already an offset from the finish.
//! Archived library segments, assets and kit lists are left out of a copy.

use chrono::NaiveDateTime;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::planning::{database_error, publications, segments, videos};

/// Copies template `template_id` into the new videos `video_ids`, which have no segments,
/// milestones, kits or publications yet. Every video must be on the template's calendar; the
/// composite keys refuse anything else.
pub async fn fill_videos(
    conn: &mut PgConnection,
    template_id: Uuid,
    video_ids: &[Uuid],
) -> Result<(), sqlx::Error> {
    if video_ids.is_empty() {
        return Ok(());
    }
    let at = workflow::start(&mut *conn, &segments::KIND, None, None)
        .await
        .map_err(database_error)?;
    // The rundown, numbered from 1 in order, skipping archived library segments.
    sqlx::query!(
        "INSERT INTO segments (calendar_id, video_id, position, title, kind_id, planned_seconds,
                               project_url, workflow_id, state_id, script)
         SELECT v.calendar_id, v.pkid, l.n, l.title, l.kind_id, l.planned_seconds, l.project_url,
                $3, $4, l.script
           FROM videos v
          CROSS JOIN (SELECT (row_number() OVER (ORDER BY r.position))::int AS n, g.*
                        FROM video_template_segments r
                        JOIN segment_templates g ON g.pkid = r.segment_template_id
                                                AND g.archived_at IS NULL
                       WHERE r.video_template_id = $1 AND r.archived_at IS NULL) l
          WHERE v.pkid = ANY($2)",
        template_id,
        video_ids,
        at.workflow_id,
        at.state_id,
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "INSERT INTO segment_assets (calendar_id, segment_id, asset_id, notes, needed_before)
         SELECT s.calendar_id, s.pkid, a.asset_id, a.notes, a.needed_before
           FROM (SELECT (row_number() OVER (ORDER BY r.position))::int AS n, r.segment_template_id
                   FROM video_template_segments r
                   JOIN segment_templates g ON g.pkid = r.segment_template_id
                                           AND g.archived_at IS NULL
                  WHERE r.video_template_id = $1 AND r.archived_at IS NULL) l
           JOIN segments s ON s.video_id = ANY($2) AND s.position = l.n AND s.archived_at IS NULL
           JOIN segment_template_assets a ON a.segment_template_id = l.segment_template_id
                                         AND a.archived_at IS NULL
           JOIN assets x ON x.pkid = a.asset_id AND x.archived_at IS NULL",
        template_id,
        video_ids,
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "INSERT INTO video_assets (calendar_id, video_id, asset_id, notes, needed_before)
         SELECT v.calendar_id, v.pkid, a.asset_id, a.notes, a.needed_before
           FROM videos v
           JOIN video_template_assets a ON a.video_template_id = $1 AND a.archived_at IS NULL
           JOIN assets x ON x.pkid = a.asset_id AND x.archived_at IS NULL
          WHERE v.pkid = ANY($2)",
        template_id,
        video_ids,
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "INSERT INTO milestones (calendar_id, video_id, name, before_finish)
         SELECT v.calendar_id, v.pkid, m.name, m.before_finish
           FROM videos v
           JOIN milestone_templates m ON m.video_template_id = $1 AND m.archived_at IS NULL
          WHERE v.pkid = ANY($2)",
        template_id,
        video_ids,
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "INSERT INTO video_kits (calendar_id, video_id, package_template_id)
         SELECT v.calendar_id, v.pkid, k.package_template_id
           FROM videos v
           JOIN video_template_kits k ON k.video_template_id = $1 AND k.archived_at IS NULL
           JOIN package_templates p ON p.pkid = k.package_template_id AND p.archived_at IS NULL
          WHERE v.pkid = ANY($2)",
        template_id,
        video_ids,
    )
    .execute(&mut *conn)
    .await?;
    publications::add_drafts(&mut *conn, video_ids).await?;
    apply_publishing_defaults(conn, template_id, video_ids).await
}

/// Gives the new videos' Drafts the template's publishing defaults, and moves a Draft on a
/// channel the template leaves out to Skipped, when the template lists any channel.
async fn apply_publishing_defaults(
    conn: &mut PgConnection,
    template_id: Uuid,
    video_ids: &[Uuid],
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE publications p
            SET visibility_id = t.visibility_id, is_premiere = t.is_premiere, title = t.title,
                description = t.description, tags = t.tags
           FROM publication_templates t
          WHERE t.video_template_id = $1 AND t.archived_at IS NULL
            AND t.channel_id = p.channel_id AND p.video_id = ANY($2) AND p.archived_at IS NULL",
        template_id,
        video_ids,
    )
    .execute(&mut *conn)
    .await?;
    let lists_any = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM publication_templates
                           WHERE video_template_id = $1 AND archived_at IS NULL) AS "any!""#,
        template_id
    )
    .fetch_one(&mut *conn)
    .await?;
    if !lists_any {
        return Ok(());
    }
    let left_out = sqlx::query!(
        "SELECT p.pkid, p.workflow_id, p.state_id FROM publications p
          WHERE p.video_id = ANY($2) AND p.archived_at IS NULL
            AND NOT EXISTS (SELECT 1 FROM publication_templates t
                             WHERE t.video_template_id = $1 AND t.archived_at IS NULL
                               AND t.channel_id = p.channel_id)",
        template_id,
        video_ids,
    )
    .fetch_all(&mut *conn)
    .await?;
    for p in left_out {
        let at = workflow::At {
            workflow_id: p.workflow_id,
            state_id: p.state_id,
        };
        let steps = workflow::steps_from(&mut *conn, &at)
            .await
            .map_err(database_error)?;
        // A workflow with no Skip step from its first stage leaves the Draft as it is.
        let Some(skip) = steps.into_iter().find(|s| s.code == "not_needed") else {
            continue;
        };
        sqlx::query!(
            "UPDATE publications SET state_id = $2, skip_reason = 'Not in the template'
              WHERE pkid = $1",
            p.pkid,
            skip.to_state_id
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Makes a new video from template `template_id` in `series_id`, released at the clock time
/// `release_local` on the series' primary channel, in the first stage of the template's
/// workflow. None when the series isn't a live series on the template's calendar.
pub async fn new_video(
    conn: &mut PgConnection,
    template_id: Uuid,
    series_id: Uuid,
    working_title: &str,
    episode_number: Option<i32>,
    release_local: NaiveDateTime,
) -> Result<Option<Uuid>, sqlx::Error> {
    let Some(workflow_id) = sqlx::query_scalar!(
        "SELECT workflow_id FROM video_templates WHERE pkid = $1 AND archived_at IS NULL",
        template_id
    )
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(None);
    };
    let at = workflow::start(&mut *conn, &videos::KIND, Some(workflow_id), None)
        .await
        .map_err(database_error)?;
    let video = sqlx::query_scalar!(
        "INSERT INTO videos (calendar_id, series_id, primary_channel_id, episode_number,
                             working_title, release_local, format_id, workflow_id, state_id,
                             brief, script)
         SELECT s.calendar_id, s.pkid, s.primary_channel_id, $3, $4, $5, t.format_id, $6, $7,
                t.brief, t.script
           FROM series s JOIN video_templates t ON t.pkid = $1 AND t.calendar_id = s.calendar_id
          WHERE s.pkid = $2 AND s.archived_at IS NULL
         RETURNING pkid",
        template_id,
        series_id,
        episode_number,
        working_title,
        release_local,
        at.workflow_id,
        at.state_id,
    )
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(video) = video {
        fill_videos(conn, template_id, &[video]).await?;
    }
    Ok(video)
}

/// Saves live video `video_id` as a new video template named `name` on its calendar. Each
/// segment becomes a library segment named after the template ('Weekly episode 2. Intro').
pub async fn save_as_template(
    conn: &mut PgConnection,
    video_id: Uuid,
    name: &str,
) -> Result<Uuid, sqlx::Error> {
    let template = sqlx::query_scalar!(
        "INSERT INTO video_templates (calendar_id, name, format_id, workflow_id, brief, script)
         SELECT calendar_id, $2, format_id, workflow_id, brief, script
           FROM videos WHERE pkid = $1 AND archived_at IS NULL
         RETURNING pkid",
        video_id,
        name
    )
    .fetch_one(&mut *conn)
    .await?;
    let segments = sqlx::query!(
        "SELECT pkid, position FROM segments
          WHERE video_id = $1 AND archived_at IS NULL ORDER BY position",
        video_id
    )
    .fetch_all(&mut *conn)
    .await?;
    for (n, segment) in (1..).zip(segments) {
        let library = sqlx::query_scalar!(
            "INSERT INTO segment_templates (calendar_id, name, kind_id, title, script,
                                            planned_seconds, project_url)
             SELECT calendar_id, $2 || ' ' || $3 || '. ' || title, kind_id, title, script,
                    planned_seconds, project_url
               FROM segments WHERE pkid = $1
             RETURNING pkid",
            segment.pkid,
            name,
            n.to_string(),
        )
        .fetch_one(&mut *conn)
        .await?;
        sqlx::query!(
            "INSERT INTO video_template_segments (calendar_id, video_template_id,
                                                  segment_template_id, position)
             SELECT calendar_id, $1, pkid, $3 FROM segment_templates WHERE pkid = $2",
            template,
            library,
            n
        )
        .execute(&mut *conn)
        .await?;
        sqlx::query!(
            "INSERT INTO segment_template_assets (calendar_id, segment_template_id, asset_id,
                                                  notes, needed_before)
             SELECT calendar_id, $2, asset_id, notes, needed_before
               FROM segment_assets WHERE segment_id = $1 AND archived_at IS NULL",
            segment.pkid,
            library
        )
        .execute(&mut *conn)
        .await?;
    }
    sqlx::query!(
        "INSERT INTO video_template_assets (calendar_id, video_template_id, asset_id, notes,
                                            needed_before)
         SELECT calendar_id, $2, asset_id, notes, needed_before
           FROM video_assets WHERE video_id = $1 AND archived_at IS NULL",
        video_id,
        template
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "INSERT INTO milestone_templates (calendar_id, video_template_id, name, before_finish)
         SELECT calendar_id, $2, name, before_finish
           FROM milestones WHERE video_id = $1 AND archived_at IS NULL",
        video_id,
        template
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "INSERT INTO video_template_kits (calendar_id, video_template_id, package_template_id)
         SELECT calendar_id, $2, package_template_id
           FROM video_kits WHERE video_id = $1 AND archived_at IS NULL",
        video_id,
        template
    )
    .execute(&mut *conn)
    .await?;
    // Only the channels the video goes out on; the rest start Skipped on videos made from it.
    sqlx::query!(
        "INSERT INTO publication_templates (calendar_id, video_template_id, channel_id,
                                            visibility_id, is_premiere, title, description, tags)
         SELECT p.calendar_id, $2, p.channel_id, p.visibility_id, p.is_premiere, p.title,
                p.description, p.tags
           FROM publications p
           JOIN workflow_states ws ON ws.pkid = p.state_id
          WHERE p.video_id = $1 AND p.archived_at IS NULL
            AND ws.code NOT IN ('not_needed', 'removed')",
        video_id,
        template
    )
    .execute(&mut *conn)
    .await?;
    Ok(template)
}

/// Archives series `series_id`'s live cadence, if any, and gives it a new one: `cycle`
/// (Postgres interval text, already checked) with a release time at the place in its cycle of
/// each clock time in `examples` ('2027-01-05 10:00' in a 7-day cycle is Tuesday 10:00).
/// Existing slots never move.
pub async fn set_cadence(
    conn: &mut PgConnection,
    series_id: Uuid,
    cycle: &str,
    examples: &[NaiveDateTime],
) -> Result<Uuid, sqlx::Error> {
    sqlx::query!(
        "UPDATE series_cadences SET archived_at = now()
          WHERE series_id = $1 AND archived_at IS NULL",
        series_id
    )
    .execute(&mut *conn)
    .await?;
    let cadence = sqlx::query_scalar!(
        "INSERT INTO series_cadences (calendar_id, series_id, cycle)
         SELECT calendar_id, pkid, $2::text::interval FROM series WHERE pkid = $1
         RETURNING pkid",
        series_id,
        cycle
    )
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query!(
        "INSERT INTO cadence_times (calendar_id, cadence_id, cycle, offset_in_cycle)
         SELECT DISTINCT c.calendar_id, c.pkid, c.cycle, t - cadence_cycle_start(t, c.cycle)
           FROM series_cadences c CROSS JOIN unnest($2::timestamp[]) t
          WHERE c.pkid = $1",
        cadence,
        examples
    )
    .execute(&mut *conn)
    .await?;
    Ok(cadence)
}

/// Where the next slots of a series start: just after its latest live episode's release, or
/// now on its primary channel's clock if that is later.
pub async fn next_slot_from(
    conn: &mut PgConnection,
    series_id: Uuid,
) -> Result<NaiveDateTime, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT greatest((SELECT max(v.release_local) + INTERVAL '1 second' FROM videos v
                             WHERE v.series_id = s.pkid AND v.archived_at IS NULL),
                           now() AT TIME ZONE tz.code) AS "from!"
             FROM series s
             JOIN channels ch ON ch.pkid = s.primary_channel_id
             JOIN time_zones tz ON tz.pkid = ch.time_zone_id
            WHERE s.pkid = $1"#,
        series_id
    )
    .fetch_one(conn)
    .await
}

/// Adds `how_many` slots to series `series_id` at its cadence's first release times at or after
/// the clock time `from_local`: videos named 'Episode N', numbered on from the series' highest
/// live episode, in the first stage of template `template_id`'s workflow and filled from it.
/// Returns the new videos in release order; none when the series has no cadence or the
/// template isn't on its calendar.
pub async fn add_slots(
    conn: &mut PgConnection,
    series_id: Uuid,
    template_id: Uuid,
    how_many: i32,
    from_local: NaiveDateTime,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let Some(workflow_id) = sqlx::query_scalar!(
        "SELECT workflow_id FROM video_templates WHERE pkid = $1 AND archived_at IS NULL",
        template_id
    )
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(Vec::new());
    };
    let at = workflow::start(&mut *conn, &videos::KIND, Some(workflow_id), None)
        .await
        .map_err(database_error)?;
    let slots = sqlx::query!(
        r#"WITH c AS (
               SELECT c.cycle, array_agg(t.offset_in_cycle) AS offsets
                 FROM series_cadences c
                 JOIN cadence_times t ON t.cadence_id = c.pkid
                WHERE c.series_id = $1 AND c.archived_at IS NULL
                GROUP BY c.pkid, c.cycle),
           slot AS (
               SELECT r AS release_local, row_number() OVER (ORDER BY r)::int AS n
                 FROM c CROSS JOIN cadence_slots(c.cycle, c.offsets, $3, $4) r)
           INSERT INTO videos (calendar_id, series_id, primary_channel_id, episode_number,
                               working_title, release_local, format_id, workflow_id, state_id,
                               brief, script)
           SELECT s.calendar_id, s.pkid, s.primary_channel_id, e.top + slot.n,
                  'Episode ' || (e.top + slot.n), slot.release_local, t.format_id, $5, $6,
                  t.brief, t.script
             FROM series s
             JOIN video_templates t ON t.pkid = $2 AND t.calendar_id = s.calendar_id
            CROSS JOIN (SELECT coalesce(max(episode_number), 0) AS top FROM videos
                         WHERE series_id = $1 AND archived_at IS NULL) e
            CROSS JOIN slot
            WHERE s.pkid = $1 AND s.archived_at IS NULL
            ORDER BY slot.n
           RETURNING pkid, release_local"#,
        series_id,
        template_id,
        from_local,
        how_many,
        at.workflow_id,
        at.state_id,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut slots: Vec<(Uuid, NaiveDateTime)> = slots
        .into_iter()
        .map(|r| (r.pkid, r.release_local))
        .collect();
    slots.sort_by_key(|(_, at)| *at);
    let ids: Vec<Uuid> = slots.into_iter().map(|(id, _)| id).collect();
    fill_videos(conn, template_id, &ids).await?;
    Ok(ids)
}
