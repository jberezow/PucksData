//! Fetches game metadata (stats + boxscore) and builds the team-ID-to-franchise-ID map.
use serde::Deserialize;
use std::collections::HashMap;

use crate::{
    api::{fetch_api_text, ApiError},
    models::DbGame,
    AnyError,
};

/// Generic paginated response wrapper for the NHL stats REST API.
#[derive(Deserialize)]
pub struct StatsApiResponse<T> {
    pub data: Vec<T>,
    pub total: i64,
}

/// Stats /en/game endpoint record.
///
/// The stats API names the visitor fields `visitingTeamId` and
/// `visitingScore`, unlike the boxscore API's nested `awayTeam` object.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct StatsGameRecord {
    pub id: i64,
    pub season: i32,
    #[serde(rename = "gameDate")]
    pub game_date: String, // "YYYY-MM-DD"
    #[serde(rename = "gameType")]
    pub game_type: i16,
    #[serde(rename = "homeTeamId")]
    pub home_team_id: i64,
    #[serde(rename = "visitingTeamId")]
    pub away_team_id: i64,
    #[serde(rename = "homeScore")]
    pub home_score: Option<i16>,
    #[serde(rename = "visitingScore")]
    pub away_score: Option<i16>,
}

/// Localized name object used by the web API (e.g. venue, venueLocation).
#[derive(Deserialize)]
pub struct LocalizedName {
    pub default: String,
}

/// Team sub-object within a boxscore response.
#[derive(Deserialize)]
pub struct BoxscoreTeam {
    pub id: i64,
    pub score: Option<i16>,
}

/// Boxscore /v1/gamecenter/{id}/boxscore endpoint.
///
/// The web API uses nested `awayTeam` and `homeTeam` objects.
#[derive(Deserialize)]
pub struct BoxscoreGame {
    pub id: i64,
    #[serde(rename = "startTimeUTC")]
    pub start_time_utc: Option<String>, // ISO 8601 UTC string
    #[serde(rename = "gameState")]
    pub game_state: Option<String>,
    pub venue: Option<LocalizedName>,
    #[serde(rename = "venueLocation")]
    pub venue_location: Option<LocalizedName>,
    #[serde(rename = "homeTeam")]
    pub home_team: BoxscoreTeam,
    #[serde(rename = "awayTeam")]
    pub away_team: BoxscoreTeam,
}

/// Deserialization record for the /team endpoint used to build the ID map.
#[derive(Deserialize)]
struct TeamIdRecord {
    id: i64,
    #[serde(rename = "franchiseId")]
    franchise_id: Option<i64>,
}

/// Fetch a map of NHL team ID → franchise ID.
///
/// The stats /game endpoint returns `homeTeamId`/`visitingTeamId` in the NHL team ID space
/// (e.g. VGK=54, SEA=55), but the `teams` table is keyed by franchise ID (e.g. VGK=38, SEA=39).
/// This map is used to translate game team IDs to franchise IDs before DB insertion.
pub async fn fetch_team_id_to_franchise_id_map() -> Result<HashMap<i64, i64>, AnyError> {
    if let Some(mapping) = crate::process::team_attribution::current_mapping() {
        return Ok(mapping);
    }
    #[derive(Deserialize)]
    struct TeamListResponse {
        data: Vec<TeamIdRecord>,
    }
    let json = fetch_api_text("https://api.nhle.com/stats/rest/en/team?limit=-1").await?;
    let resp: TeamListResponse = serde_json::from_str(&json)?;
    let map = resp
        .data
        .into_iter()
        .filter_map(|r| r.franchise_id.map(|fid| (r.id, fid)))
        .collect();
    Ok(map)
}

/// Fetch all games for a season from the stats endpoint (paginates at limit=500).
///
/// If the upstream rejects its season filter, reconcile the official club schedules.
pub async fn fetch_games_for_season(season_year: i32) -> Result<Vec<StatsGameRecord>, AnyError> {
    let mut all_games: Vec<StatsGameRecord> = Vec::new();
    let mut start: usize = 0;
    let limit: usize = 500;
    let mut expected_total = None;
    loop {
        let url = format!(
            "https://api.nhle.com/stats/rest/en/game?limit={limit}&start={start}&sort=id&dir=asc&cayenneExp=season%3D{season_year}"
        );
        let json = match fetch_api_text(&url).await {
            Ok(json) => json,
            Err(ApiError::Other(400)) => {
                tracing::warn!(
                    season = season_year,
                    "season catalog filter rejected; reconciling club schedules"
                );
                return fetch_club_catalog(season_year).await;
            }
            Err(error) => return Err(error.into()),
        };
        let resp: StatsApiResponse<StatsGameRecord> = serde_json::from_str(&json)?;
        if resp.total < 0 || expected_total.is_some_and(|total| total != resp.total) {
            return Err("game catalog changed during pagination; retry required".into());
        }
        expected_total = Some(resp.total);
        let batch_len = resp.data.len();
        if batch_len == 0 && all_games.len() < resp.total as usize {
            return Err("truncated game catalog".into());
        }
        all_games.extend(resp.data);
        if batch_len == 0 || all_games.len() >= resp.total as usize {
            break;
        }
        start += limit;
    }
    let unique: std::collections::HashSet<_> = all_games.iter().map(|g| g.id).collect();
    if unique.len() != all_games.len()
        || all_games.iter().any(|g| g.season != season_year)
        || all_games.len() != expected_total.unwrap_or(0) as usize
    {
        return Err("inconsistent game catalog identity/count".into());
    }
    Ok(all_games)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CalendarTeam {
    id: i64,
    season_id: i32,
    pub(super) abbrev: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClubGame {
    id: i64,
    season: i32,
    game_date: String,
    game_type: i16,
    home_team: BoxscoreTeam,
    away_team: BoxscoreTeam,
}

#[derive(Deserialize)]
struct ClubSchedule {
    games: Vec<ClubGame>,
}

pub(super) async fn fetch_calendar_teams(season: i32) -> Result<Vec<CalendarTeam>, AnyError> {
    #[derive(Deserialize)]
    struct Calendar {
        teams: Vec<CalendarTeam>,
    }
    let url = format!(
        "https://api-web.nhle.com/v1/schedule-calendar/{}-12-01",
        season / 10000
    );
    let calendar: Calendar = serde_json::from_str(&fetch_api_text(&url).await?)?;
    let mut teams = std::collections::HashSet::new();
    let mut abbrevs = std::collections::HashSet::new();
    if calendar.teams.is_empty()
        || calendar.teams.iter().any(|t| {
            t.season_id != season
                || t.id <= 0
                || !teams.insert(t.id)
                || !abbrevs.insert(t.abbrev.as_str())
                || t.abbrev.len() != 3
                || !t.abbrev.bytes().all(|b| b.is_ascii_uppercase())
        })
    {
        return Err("club calendar has missing, duplicate or wrong-season teams".into());
    }
    Ok(calendar.teams)
}

async fn fetch_club_catalog(season: i32) -> Result<Vec<StatsGameRecord>, AnyError> {
    let mut schedules = Vec::new();
    for team in fetch_calendar_teams(season).await? {
        let url = format!(
            "https://api-web.nhle.com/v1/club-schedule-season/{}/{season}",
            team.abbrev
        );
        let schedule: ClubSchedule = serde_json::from_str(&fetch_api_text(&url).await?)?;
        schedules.push((team.id, schedule));
    }
    reconcile_club_catalog(season, schedules)
}

fn reconcile_club_catalog(
    season: i32,
    schedules: Vec<(i64, ClubSchedule)>,
) -> Result<Vec<StatsGameRecord>, AnyError> {
    let mut games = HashMap::<i64, (StatsGameRecord, std::collections::HashSet<i64>)>::new();
    if schedules.is_empty() {
        return Err("empty club catalog".into());
    }
    for (team, schedule) in schedules {
        if schedule.games.is_empty() {
            return Err("empty club schedule".into());
        }
        for game in schedule.games {
            if game.season != season
                || game.id / 1_000_000 != i64::from(season / 10000)
                || game.home_team.id == game.away_team.id
                || (team != game.home_team.id && team != game.away_team.id)
            {
                return Err("club schedule returned an inconsistent game identity".into());
            }
            let record = StatsGameRecord {
                id: game.id,
                season: game.season,
                game_date: game.game_date,
                game_type: game.game_type,
                home_team_id: game.home_team.id,
                away_team_id: game.away_team.id,
                home_score: game.home_team.score,
                away_score: game.away_team.score,
            };
            match games.entry(record.id) {
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert((record, std::collections::HashSet::from([team])));
                }
                std::collections::hash_map::Entry::Occupied(mut entry) => {
                    let (previous, seen) = entry.get_mut();
                    if previous != &record || !seen.insert(team) {
                        return Err("club schedules conflict or repeat a game".into());
                    }
                }
            }
        }
    }
    // A partial feed must not silently become an accepted season catalog.
    if games.values().any(|(_, teams)| teams.len() != 2) {
        return Err("club catalog is missing an opponent's game confirmation".into());
    }
    let mut games: Vec<_> = games.into_values().map(|(game, _)| game).collect();
    games.sort_unstable_by_key(|g| g.id);
    Ok(games)
}

/// Fetch the boxscore for a single game. On serde parse failure returns ApiError::Other(0).
pub async fn fetch_game_boxscore(game_id: i64) -> Result<BoxscoreGame, ApiError> {
    let url = format!("https://api-web.nhle.com/v1/gamecenter/{game_id}/boxscore");
    let json = fetch_api_text(&url).await?;
    serde_json::from_str(&json).map_err(|_e| ApiError::Other(0))
}

/// Fetch the list of all season year integers from the seasons endpoint (for --all mode).
pub async fn fetch_seasons_list() -> Result<Vec<i32>, AnyError> {
    let json = fetch_api_text("https://api-web.nhle.com/v1/season").await?;
    let years: Vec<i32> = serde_json::from_str(&json)?;
    Ok(years)
}

/// Merge a stats record and an optional boxscore into a DbGame.
///
/// `team_id_map` translates NHL team IDs (as returned by the stats /game endpoint's
/// `homeTeamId`/`visitingTeamId` fields) to franchise IDs, which are the primary keys
/// stored in the `teams` table. Without this translation the FK constraint on
/// `games(home_team_id)` / `games(away_team_id)` will fire for any team whose NHL team ID
/// differs from its franchise ID (e.g. VGK: team_id=54, franchise_id=38).
pub fn transform_game(
    stats: &StatsGameRecord,
    boxscore: Option<&BoxscoreGame>,
    team_id_map: &HashMap<i64, i64>,
) -> Result<DbGame, AnyError> {
    use time::macros::format_description;
    let game_date = time::Date::parse(
        &stats.game_date,
        format_description!("[year]-[month]-[day]"),
    )?;

    let (start_time_utc, venue, venue_location, game_state) = match boxscore {
        Some(bs) => {
            if bs.id != stats.id
                || bs.home_team.id != stats.home_team_id
                || bs.away_team.id != stats.away_team_id
            {
                return Err("boxscore game/team identity mismatch".into());
            }
            let ts = bs.start_time_utc.as_deref().and_then(|s| {
                time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).ok()
            });
            let v = bs.venue.as_ref().map(|v| v.default.clone());
            let vl = bs.venue_location.as_ref().map(|v| v.default.clone());
            let gs = bs.game_state.clone();
            (ts, v, vl, gs)
        }
        None => (None, None, None, None),
    };

    // Translate NHL team IDs → franchise IDs (teams table primary key).
    //
    // Fallback to raw ID is intentionally NOT used here: non-NHL team IDs (e.g. European
    // exhibition clubs like EHC Red Bull München / id=7509) are absent from both the /team
    // endpoint and the teams table. Inserting the raw ID would always produce an FK violation.
    // Instead we surface an Err so the caller can skip + warn for that game.
    let home_team_id = team_id_map
        .get(&stats.home_team_id)
        .copied()
        .ok_or_else(|| {
            format!(
                "unmapped home_team_id {} for game {}",
                stats.home_team_id, stats.id
            )
        })?;
    let away_team_id = team_id_map
        .get(&stats.away_team_id)
        .copied()
        .ok_or_else(|| {
            format!(
                "unmapped away_team_id {} for game {}",
                stats.away_team_id, stats.id
            )
        })?;

    Ok(DbGame {
        game_id: stats.id,
        season: stats.season,
        game_date,
        start_time_utc,
        home_team_id,
        away_team_id,
        game_type: stats.game_type,
        venue,
        venue_location,
        game_state,
        home_score: stats.home_score,
        away_score: stats.away_score,
    })
}

// ── Bulk enriched fetch ───────────────────────────────────────────────────────

const MAX_CONCURRENT_BOXSCORES: usize = 10;

/// Game types represented by NHL-franchise teams in this database.
fn is_supported_game_type(game_type: i16) -> bool {
    matches!(game_type, 1..=4)
}

/// Enumerate all games for a season, concurrently fetch their boxscores (10-permit semaphore),
/// transform and return game records. Unexpected failures abort the catalog refresh.
pub async fn fetch_games_for_season_enriched(
    season_year: i32,
    pb: &indicatif::ProgressBar,
) -> Result<Vec<DbGame>, AnyError> {
    let team_id_map = fetch_team_id_to_franchise_id_map().await?;
    let mut stats_records = fetch_games_for_season(season_year).await?;
    let fetched_count = stats_records.len();
    stats_records.retain(|game| is_supported_game_type(game.game_type));
    let unsupported_count = fetched_count - stats_records.len();
    if unsupported_count > 0 {
        pb.suspend(|| {
            tracing::warn!(
                "info: skipped {unsupported_count} out-of-scope game(s) for season {season_year}"
            )
        });
    }

    enrich_games(stats_records, team_id_map, pb).await
}

async fn enrich_games(
    stats_records: Vec<StatsGameRecord>,
    team_id_map: HashMap<i64, i64>,
    pb: &indicatif::ProgressBar,
) -> Result<Vec<DbGame>, AnyError> {
    pb.set_length(stats_records.len() as u64);
    pb.set_message("game enrichment");

    let semaphore = std::sync::Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_BOXSCORES));
    let team_id_map = std::sync::Arc::new(team_id_map);
    let mut join_set: tokio::task::JoinSet<
        Result<(StatsGameRecord, Option<BoxscoreGame>), ApiError>,
    > = tokio::task::JoinSet::new();

    for stats in stats_records {
        let sem = semaphore.clone();
        join_set.spawn(crate::provenance::inherit(async move {
            let _permit = sem.acquire_owned().await.unwrap();
            let bs = match fetch_game_boxscore(stats.id).await {
                Ok(b) => Some(b),
                // 404 is expected for unplayed games (e.g. playoff series that ended
                // before game 6 or 7). Silently use stats-only data — no warning needed.
                Err(crate::api::ApiError::NotFound) => None,
                Err(e) => return Err(e),
            };
            Ok((stats, bs))
        }));
    }

    let mut games = Vec::new();
    while let Some(res) = join_set.join_next().await {
        pb.inc(1);
        match res {
            Ok(Ok((stats, bs))) => match transform_game(&stats, bs.as_ref(), &team_id_map) {
                Ok(game) => games.push(game),
                Err(e) if stats.game_type == 1 => pb.suspend(|| {
                    tracing::warn!("excluded out-of-scope exhibition game {}: {e}", stats.id)
                }),
                Err(e) => return Err(e),
            },
            Ok(Err(e)) => return Err(e.into()),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(games)
}

#[derive(sqlx::FromRow)]
struct StoredSchedule {
    game_id: i64,
    season: i32,
    game_date: time::Date,
    home_team_id: i64,
    away_team_id: i64,
    game_type: i16,
    home_score: Option<i16>,
    away_score: Option<i16>,
    game_state: Option<String>,
    checked_at: Option<time::OffsetDateTime>,
}

fn needs_enrichment(
    fresh: &DbGame,
    stored: Option<&StoredSchedule>,
    audit_from: time::Date,
    today: time::Date,
) -> bool {
    let Some(old) = stored else {
        return true;
    };
    let catalog_changed = (
        fresh.season,
        fresh.game_date,
        fresh.home_team_id,
        fresh.away_team_id,
        fresh.game_type,
        // Missing source scores preserve stored values, just like the loader's COALESCE.
        fresh.home_score.or(old.home_score),
        fresh.away_score.or(old.away_score),
    ) != (
        old.season,
        old.game_date,
        old.home_team_id,
        old.away_team_id,
        old.game_type,
        old.home_score,
        old.away_score,
    );
    let near_game =
        fresh.game_date >= audit_from && fresh.game_date <= today + time::Duration::days(14);
    let unresolved = fresh.game_date <= today
        && !old
            .game_state
            .as_deref()
            .is_some_and(crate::process::sync::is_game_completed)
        && old.checked_at.is_none_or(|checked| checked.date() < today);
    catalog_changed || near_game || unresolved
}

/// Discover the entire catalog, but enrich only changed/new/nearby/unresolved
/// games plus at most 100 older checks per season. Periodic checks cover fields
/// absent from the catalog (start time, venue, state), including distant games.
/// Checkpoints are persisted by the caller only after accepted game writes.
pub async fn fetch_incremental_games(
    pool: &sqlx::PgPool,
    season: i32,
    audit_from: time::Date,
    today: time::Date,
) -> Result<Vec<DbGame>, AnyError> {
    let map = fetch_team_id_to_franchise_id_map().await?;
    let stats = fetch_games_for_season(season).await?;
    let stored: Vec<StoredSchedule> = sqlx::query_as(
        "SELECT g.game_id,g.season,g.game_date,g.home_team_id,g.away_team_id,
                g.game_type,g.home_score,g.away_score,g.game_state,c.checked_at
         FROM games g LEFT JOIN ingestion.schedule_checks c USING(game_id) WHERE g.season=$1",
    )
    .bind(season)
    .fetch_all(pool)
    .await?;
    let stored: HashMap<_, _> = stored
        .into_iter()
        .map(|game| (game.game_id, game))
        .collect();
    let selected = select_enrichment(stats, &map, &stored, audit_from, today)?;
    enrich_games(selected, map, &indicatif::ProgressBar::hidden()).await
}

fn select_enrichment(
    stats: Vec<StatsGameRecord>,
    map: &HashMap<i64, i64>,
    stored: &HashMap<i64, StoredSchedule>,
    audit_from: time::Date,
    today: time::Date,
) -> Result<Vec<StatsGameRecord>, AnyError> {
    let mut immediate = Vec::new();
    let mut periodic = Vec::new();
    let catalog_count = stats.len();
    for record in stats
        .into_iter()
        .filter(|s| is_supported_game_type(s.game_type))
    {
        let fresh = match transform_game(&record, None, map) {
            Ok(game) => game,
            Err(error) if record.game_type == 1 => {
                tracing::warn!(
                    "excluded out-of-scope exhibition game {}: {error}",
                    record.id
                );
                continue;
            }
            Err(error) => return Err(error),
        };
        let old = stored.get(&record.id);
        if needs_enrichment(&fresh, old, audit_from, today) {
            immediate.push(record);
        } else {
            let checked = old.and_then(|old| old.checked_at);
            if checked.is_none_or(|checked| checked.date() <= today - time::Duration::days(7)) {
                periodic.push((checked, record));
            }
        }
    }
    periodic.sort_by_key(|(checked, record)| (*checked, record.id));
    let urgent_count = immediate.len();
    immediate.extend(periodic.into_iter().take(100).map(|(_, record)| record));
    tracing::info!(
        "[schedule] catalog={catalog_count} immediate={} periodic={} boxscores={}",
        urgent_count,
        immediate.len() - urgent_count,
        immediate.len()
    );
    Ok(immediate)
}

// ── Single game fetch ─────────────────────────────────────────────────────────

/// Fetch a single game by ID (for --game mode). Fetches stats + boxscore and transforms.
pub async fn fetch_single_game(game_id: i64) -> Result<DbGame, AnyError> {
    let team_id_map = fetch_team_id_to_franchise_id_map().await?;
    let url = format!("https://api.nhle.com/stats/rest/en/game?cayenneExp=id%3D{game_id}");
    let json = fetch_api_text(&url).await?;
    let resp: StatsApiResponse<StatsGameRecord> = serde_json::from_str(&json)?;
    let stats = resp
        .data
        .into_iter()
        .next()
        .ok_or_else(|| format!("game {game_id} not found in stats API"))?;
    if stats.id != game_id {
        return Err("game catalog returned a different game".into());
    }
    let bs = match fetch_game_boxscore(game_id).await {
        Ok(value) => Some(value),
        Err(ApiError::NotFound) => None,
        Err(error) => return Err(error.into()),
    };
    transform_game(&stats, bs.as_ref(), &team_id_map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::{date, datetime};

    fn club_schedule() -> ClubSchedule {
        serde_json::from_value(serde_json::json!({"games": [{
            "id": 2026020001, "season": 20262027, "gameDate": "2026-09-29",
            "gameType": 2, "homeTeam": {"id": 12, "score": 0},
            "awayTeam": {"id": 13, "score": 1}
        }]}))
        .unwrap()
    }

    #[test]
    fn club_catalog_requires_agreement_from_both_participants() {
        let games =
            reconcile_club_catalog(20262027, vec![(12, club_schedule()), (13, club_schedule())])
                .unwrap();
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].id, 2026020001);
        assert_eq!(
            (games[0].home_score, games[0].away_score),
            (Some(0), Some(1))
        );
        assert!(reconcile_club_catalog(20262027, vec![(12, club_schedule())]).is_err());
        assert!(reconcile_club_catalog(20262027, vec![]).is_err());
        assert!(reconcile_club_catalog(
            20262027,
            vec![(12, club_schedule()), (13, ClubSchedule { games: vec![] })]
        )
        .is_err());
        for change in ["score", "date", "season", "id", "opponent", "duplicate"] {
            let mut other = club_schedule();
            match change {
                "score" => other.games[0].away_team.score = Some(2),
                "date" => other.games[0].game_date = "2026-09-30".into(),
                "season" => other.games[0].season = 20252026,
                "id" => other.games[0].id = 2025020001,
                "opponent" => other.games[0].away_team.id = 14,
                "duplicate" => other.games.extend(club_schedule().games),
                _ => unreachable!(),
            }
            assert!(
                reconcile_club_catalog(20262027, vec![(12, club_schedule()), (13, other)]).is_err(),
                "accepted invalid club feed: {change}"
            );
        }
    }

    #[test]
    fn club_catalog_preserves_unplayed_games_without_inventing_scores() {
        let mut home = club_schedule();
        let mut away = club_schedule();
        for schedule in [&mut home, &mut away] {
            schedule.games[0].home_team.score = None;
            schedule.games[0].away_team.score = None;
        }
        let games = reconcile_club_catalog(20262027, vec![(12, home), (13, away)]).unwrap();
        assert_eq!((games[0].home_score, games[0].away_score), (None, None));
    }

    #[tokio::test]
    #[ignore = "calls live NHL catalog and club schedule endpoints; no database writes"]
    async fn live_club_catalog_matches_season_contract() {
        let season = crate::process::sync::current_season();
        let games = fetch_games_for_season(season).await.unwrap();
        assert!(games.len() > 1000);
        assert!(games.iter().all(|g| g.season == season));
        assert!(games.windows(2).all(|pair| pair[0].id < pair[1].id));
    }

    fn catalog(id: i64, day: &str) -> StatsGameRecord {
        StatsGameRecord {
            id,
            season: 20252026,
            game_date: day.into(),
            game_type: 2,
            home_team_id: 1,
            away_team_id: 2,
            home_score: Some(3),
            away_score: Some(2),
        }
    }

    fn stored(stats: &StatsGameRecord) -> StoredSchedule {
        StoredSchedule {
            game_id: stats.id,
            season: stats.season,
            game_date: time::Date::parse(
                &stats.game_date,
                time::macros::format_description!("[year]-[month]-[day]"),
            )
            .unwrap(),
            home_team_id: 11,
            away_team_id: 22,
            game_type: stats.game_type,
            home_score: stats.home_score,
            away_score: stats.away_score,
            game_state: Some("OFF".into()),
            checked_at: Some(datetime!(2026-09-25 12:00 UTC)),
        }
    }

    #[test]
    fn enrichment_keeps_new_changed_recent_upcoming_and_unresolved_games() {
        let map = HashMap::from([(1, 11), (2, 22)]);
        let stats = catalog(1, "2026-06-01");
        let fresh = transform_game(&stats, None, &map).unwrap();
        let mut old = stored(&stats);
        let from = date!(2026 - 09 - 23);
        let today = date!(2026 - 09 - 26);
        assert!(needs_enrichment(&fresh, None, from, today));
        assert!(!needs_enrichment(&fresh, Some(&old), from, today));
        old.home_score = Some(4);
        assert!(needs_enrichment(&fresh, Some(&old), from, today));
        old.home_score = fresh.home_score;
        old.game_state = Some("PPD".into());
        assert!(needs_enrichment(&fresh, Some(&old), from, today));
        old.checked_at = Some(datetime!(2026-09-26 01:00 UTC));
        assert!(!needs_enrichment(&fresh, Some(&old), from, today));
        for day in ["2026-09-23", "2026-09-26", "2026-10-10"] {
            let stats = catalog(2, day);
            let fresh = transform_game(&stats, None, &map).unwrap();
            assert!(needs_enrichment(&fresh, Some(&stored(&stats)), from, today));
        }
    }

    #[test]
    fn omitted_club_scores_do_not_reenrich_unchanged_distant_games() {
        let map = HashMap::from([(1, 11), (2, 22)]);
        let mut stats = catalog(1, "2026-12-01");
        let old = stored(&stats);
        stats.home_score = None;
        stats.away_score = None;
        let fresh = transform_game(&stats, None, &map).unwrap();
        assert!(!needs_enrichment(
            &fresh,
            Some(&old),
            date!(2026 - 09 - 23),
            date!(2026 - 09 - 26)
        ));
        stats.home_score = Some(0);
        let changed = transform_game(&stats, None, &map).unwrap();
        assert!(needs_enrichment(
            &changed,
            Some(&old),
            date!(2026 - 09 - 23),
            date!(2026 - 09 - 26)
        ));
    }

    #[test]
    fn periodic_enrichment_is_bounded_oldest_first_and_does_not_limit_urgent_games() {
        let map = HashMap::from([(1, 11), (2, 22)]);
        let mut stats: Vec<_> = (1..=105).map(|id| catalog(id, "2026-12-01")).collect();
        let mut existing: HashMap<_, _> = stats
            .iter()
            .map(|s| {
                let mut old = stored(s);
                old.checked_at = None;
                (s.id, old)
            })
            .collect();
        existing.get_mut(&1).unwrap().checked_at = Some(datetime!(2026-09-01 12:00 UTC));
        stats.push(catalog(200, "2026-12-01")); // New: does not consume audit budget.
        let selected = select_enrichment(
            stats,
            &map,
            &existing,
            date!(2026 - 09 - 23),
            date!(2026 - 09 - 26),
        )
        .unwrap();
        assert_eq!(selected.len(), 101);
        assert_eq!(selected[0].id, 200);
        assert_eq!(selected[1].id, 2); // Never checked precedes even an old check.
        assert_eq!(selected[100].id, 101);
    }

    #[test]
    fn supported_game_types_exclude_international_games() {
        for game_type in 1..=4 {
            assert!(is_supported_game_type(game_type));
        }
        assert!(!is_supported_game_type(9));
        assert!(!is_supported_game_type(18));
    }
}
