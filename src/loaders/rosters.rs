//! Transactional persistence of complete NHL current-roster observations.

use crate::error::LoadError;
use crate::models::CurrentRosterObservation;

const SOURCE: &str = "https://api-web.nhle.com/v1/roster/{team}/current";

/// Insert one complete roster snapshot and all of its memberships.
///
/// A partial fetch is rejected so downstream consumers can safely treat the
/// latest persisted snapshot as the complete draft-eligibility source.
pub async fn insert_roster_snapshot(
    pool: &sqlx::PgPool,
    observation: &CurrentRosterObservation,
) -> Result<i64, LoadError> {
    observation.validate().map_err(LoadError::Validation)?;

    let team_abbrevs: Vec<&str> = observation
        .memberships
        .iter()
        .map(|membership| membership.team_abbrev.as_str())
        .collect();
    let player_ids: Vec<i64> = observation
        .memberships
        .iter()
        .map(|membership| membership.player_id)
        .collect();
    let roster_groups: Vec<&str> = observation
        .memberships
        .iter()
        .map(|membership| membership.roster_group.as_str())
        .collect();
    let position_codes: Vec<Option<&str>> = observation
        .memberships
        .iter()
        .map(|membership| membership.position_code.as_deref())
        .collect();
    let sweater_numbers: Vec<Option<i16>> = observation
        .memberships
        .iter()
        .map(|membership| membership.sweater_number)
        .collect();

    let mut transaction = pool.begin().await?;

    // A shortened standings response can agree with its own reported count.
    // Check the stored schedule independently, even for direct loader calls.
    // At season rollover the newest regular-season schedule takes precedence.
    let seasons = crate::process::sync::active_seasons(time::OffsetDateTime::now_utc().date());
    let missing: Vec<String> = sqlx::query_scalar(
        r#"WITH scheduled AS (
               SELECT DISTINCT unnest(ARRAY[home_team_id, away_team_id]) AS team_id
               FROM games
               WHERE game_type=2 AND season=(
                   SELECT MAX(season) FROM games WHERE game_type=2 AND season=ANY($1)
               )
           ), required AS (
               SELECT team_id FROM scheduled
               UNION
               SELECT team_id FROM roster_memberships
               WHERE snapshot_id=(SELECT MAX(snapshot_id) FROM roster_snapshots)
                 AND NOT EXISTS (SELECT 1 FROM scheduled)
           )
           SELECT abbrev FROM required JOIN teams USING(team_id)
           WHERE abbrev <> ALL($2) ORDER BY abbrev"#,
    )
    .bind(seasons)
    .bind(&team_abbrevs)
    .fetch_all(&mut *transaction)
    .await?;
    if !missing.is_empty() {
        return Err(LoadError::Validation(format!(
            "roster snapshot is missing expected clubs: {}",
            missing.join(", ")
        )));
    }
    let snapshot_id: i64 = sqlx::query_scalar(
        r#"INSERT INTO roster_snapshots (source, team_count, player_count)
           VALUES ($1, $2, $3)
           RETURNING snapshot_id"#,
    )
    .bind(SOURCE)
    .bind(observation.fetched_team_count as i32)
    .bind(observation.memberships.len() as i32)
    .fetch_one(&mut *transaction)
    .await?;

    let inserted = sqlx::query(
        r#"INSERT INTO roster_memberships
               (snapshot_id, team_id, player_id, roster_group, position_code, sweater_number)
           SELECT $1, teams.team_id, source.player_id, source.roster_group,
                  source.position_code, source.sweater_number
           FROM unnest(
               $2::text[], $3::bigint[], $4::text[], $5::text[], $6::smallint[]
           ) AS source(team_abbrev, player_id, roster_group, position_code, sweater_number)
           JOIN teams ON teams.abbrev = source.team_abbrev"#,
    )
    .bind(snapshot_id)
    .bind(&team_abbrevs)
    .bind(&player_ids)
    .bind(&roster_groups)
    .bind(&position_codes)
    .bind(&sweater_numbers)
    .execute(&mut *transaction)
    .await?
    .rows_affected();

    if inserted != observation.memberships.len() as u64 {
        return Err(LoadError::Validation(format!(
            "roster snapshot expected {} memberships but matched {inserted} known team rows",
            observation.memberships.len()
        )));
    }

    transaction.commit().await?;
    Ok(snapshot_id)
}
