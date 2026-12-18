//! Fetches league-published player statistics at one-game grain.
//!
//! The stats API exposes game-level rows by date. Share pages within a
//! refresh, then isolate one game before joining or validating any players.

use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use serde_json::Value;
use time::Date;
use tokio::sync::OnceCell;

use crate::{
    api::{fetch_api_text, ApiError},
    models::{DbOfficialGoalieGame, DbOfficialSkaterGame},
    AnyError,
};

const PAGE_SIZE: usize = 100;

#[derive(Deserialize)]
struct Page {
    data: Vec<Value>,
    total: usize,
}

#[derive(Default)]
struct Report {
    by_game: HashMap<i64, Vec<Value>>,
    seen: HashSet<(i64, i64)>,
    total: Option<usize>,
}

impl Report {
    /// Reject incomplete or shifting pagination before accepting any games.
    fn append(&mut self, date: Date, page: Page) -> Result<bool, AnyError> {
        let count = self.seen.len() + page.data.len();
        if *self.total.get_or_insert(page.total) != page.total
            || count > page.total
            || page.data.len() > PAGE_SIZE
            || (page.data.is_empty() && count < page.total)
        {
            return Err("inconsistent official report pagination".into());
        }
        let expected_date = date.to_string();
        for row in page.data {
            let game = row["gameId"].as_i64().ok_or("missing gameId")?;
            let player = row["playerId"].as_i64().ok_or("missing playerId")?;
            if game <= 0
                || player <= 0
                || row["gameDate"] != expected_date
                || !self.seen.insert((game, player))
            {
                return Err("duplicate or out-of-scope official report row".into());
            }
            self.by_game.entry(game).or_default().push(row);
        }
        Ok(count == page.total)
    }

    fn rows<T: serde::de::DeserializeOwned>(
        &self,
        game: i64,
        season: i32,
    ) -> Result<Vec<T>, AnyError> {
        self.by_game
            .get(&game)
            .into_iter()
            .flatten()
            .map(|row| {
                if row.get("seasonId").is_some_and(|id| id != season) {
                    return Err("official report season disagrees with boxscore".into());
                }
                Ok(T::deserialize(row)?)
            })
            .collect()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SkaterSummaryRow {
    player_id: i64,
    skater_full_name: String,
    #[serde(default)]
    position_code: Option<String>,
    #[serde(default, alias = "teamAbbrevs")]
    team_abbrev: Option<String>,
    #[serde(default)]
    goals: Option<i32>,
    #[serde(default)]
    assists: Option<i32>,
    #[serde(default)]
    points: Option<i32>,
    #[serde(default)]
    plus_minus: Option<i32>,
    #[serde(default)]
    penalty_minutes: Option<i32>,
    #[serde(default)]
    shots: Option<i32>,
    #[serde(default)]
    ev_goals: Option<i32>,
    #[serde(default)]
    ev_points: Option<i32>,
    #[serde(default)]
    pp_goals: Option<i32>,
    #[serde(default)]
    pp_points: Option<i32>,
    #[serde(default)]
    sh_goals: Option<i32>,
    #[serde(default)]
    sh_points: Option<i32>,
    #[serde(default)]
    ot_goals: Option<i32>,
    #[serde(default)]
    game_winning_goals: Option<i32>,
    #[serde(default)]
    time_on_ice_per_game: Option<f64>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct SkaterRealtimeRow {
    player_id: i64,
    #[serde(default)]
    hits: Option<i32>,
    #[serde(default)]
    blocked_shots: Option<i32>,
    #[serde(default)]
    giveaways: Option<i32>,
    #[serde(default)]
    takeaways: Option<i32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoalieSummaryRow {
    player_id: i64,
    goalie_full_name: String,
    #[serde(default, alias = "teamAbbrevs")]
    team_abbrev: Option<String>,
    #[serde(default)]
    goals: Option<i32>,
    #[serde(default)]
    assists: Option<i32>,
    #[serde(default)]
    games_started: Option<i32>,
    #[serde(default)]
    wins: Option<i32>,
    #[serde(default)]
    losses: Option<i32>,
    #[serde(default)]
    ties: Option<i32>,
    #[serde(default)]
    ot_losses: Option<i32>,
    #[serde(default)]
    shutouts: Option<i32>,
    #[serde(default)]
    shots_against: Option<i32>,
    #[serde(default)]
    saves: Option<i32>,
    #[serde(default)]
    goals_against: Option<i32>,
    #[serde(default)]
    save_pct: Option<f64>,
    #[serde(default)]
    time_on_ice: Option<i64>,
}

pub struct OfficialGameStats {
    pub game_id: i64,
    pub skaters: Vec<DbOfficialSkaterGame>,
    pub goalies: Vec<DbOfficialGoalieGame>,
}

impl OfficialGameStats {
    /// Structural checks also protect direct library callers of the loader.
    pub fn validate(&self) -> Result<(), String> {
        if self.skaters.is_empty() || self.goalies.is_empty() {
            return Err("official snapshot requires both skater and goalie reports".into());
        }
        let mut players = std::collections::HashSet::new();
        let season = self.skaters[0].season;
        let game_type = self.skaters[0].game_type;
        for (game, player, row_season, kind) in self
            .skaters
            .iter()
            .map(|r| (r.game_id, r.player_id, r.season, r.game_type))
            .chain(
                self.goalies
                    .iter()
                    .map(|r| (r.game_id, r.player_id, r.season, r.game_type)),
            )
        {
            if game != self.game_id
                || player <= 0
                || row_season != season
                || kind != game_type
                || !players.insert(player)
            {
                return Err(
                    "official snapshot contains duplicate or inconsistent identities".into(),
                );
            }
        }
        for skater in &self.skaters {
            if skater.team_abbrev.as_deref().is_none_or(str::is_empty) {
                return Err("official skater team is missing".into());
            }
            if season >= 20092010
                && [
                    skater.goals,
                    skater.assists,
                    skater.shots,
                    skater.pp_points,
                    skater.sh_points,
                    skater.game_winning_goals,
                    skater.hits,
                    skater.blocked_shots,
                    skater.plus_minus,
                ]
                .iter()
                .any(Option::is_none)
            {
                return Err("modern official skater report is missing a scoring category".into());
            }
        }
        for goalie in &self.goalies {
            if goalie.team_abbrev.as_deref().is_none_or(str::is_empty) {
                return Err("official goalie team is missing".into());
            }
            if season >= 20092010
                && [
                    goalie.goals,
                    goalie.assists,
                    goalie.wins,
                    goalie.shutouts,
                    goalie.saves,
                ]
                .iter()
                .any(Option::is_none)
            {
                return Err("modern official goalie report is missing a scoring category".into());
            }
        }
        Ok(())
    }
}

/// A second NHL presentation establishes player inventory before replacement.
/// It is a completeness guard, not an independent statistical accuracy oracle.
fn validate_boxscore(stats: &mut OfficialGameStats, value: &Value) -> Result<(), crate::AnyError> {
    stats.validate()?;
    if value["id"].as_i64() != Some(stats.game_id)
        || !value["gameState"]
            .as_str()
            .is_some_and(crate::process::sync::is_game_completed)
    {
        return Err("official boxscore is not the requested completed game".into());
    }
    let mut expected = std::collections::HashSet::new();
    let mut allowed = std::collections::HashSet::new();
    let mut game_teams = HashMap::new();
    for side in ["homeTeam", "awayTeam"] {
        let team = value[side]["abbrev"]
            .as_str()
            .ok_or("missing boxscore team")?;
        for group in ["forwards", "defense", "goalies"] {
            let rows = value["playerByGameStats"][side][group]
                .as_array()
                .ok_or("missing boxscore player group")?;
            for row in rows {
                let id = row["playerId"]
                    .as_i64()
                    .ok_or("missing boxscore player ID")?;
                if !allowed.insert(id) {
                    return Err("duplicate boxscore player".into());
                }
                // A listed player with explicitly zero ice time did not participate.
                // Apply this to skaters as well as unused goalies. Missing TOI
                // remains required for skaters; do not silently drop them.
                let is_goalie = group == "goalies";
                let toi = row["toi"].as_str();
                let played = match toi {
                    Some("00:00" | "0:00") => false,
                    Some(_) => true,
                    None => group != "goalies",
                };
                if played {
                    expected.insert(id);
                }
                let skater = stats.skaters.iter().find(|r| r.player_id == id);
                let goalie = stats.goalies.iter().find(|r| r.player_id == id);
                if (is_goalie && skater.is_some()) || (!is_goalie && goalie.is_some()) {
                    return Err("official player role disagrees with boxscore".into());
                }
                let abbrev = skater
                    .and_then(|r| r.team_abbrev.as_deref())
                    .or_else(|| goalie.and_then(|r| r.team_abbrev.as_deref()));
                if abbrev.is_some_and(|abbrev| {
                    !abbrev.split(',').any(|candidate| candidate.trim() == team)
                }) {
                    return Err("official player team disagrees with boxscore".into());
                }
                game_teams.insert(id, team.to_owned());
            }
        }
    }
    let actual: std::collections::HashSet<_> = stats
        .skaters
        .iter()
        .map(|r| r.player_id)
        .chain(stats.goalies.iter().map(|r| r.player_id))
        .collect();
    if expected.is_empty() || !expected.is_subset(&actual) || !actual.is_subset(&allowed) {
        let mut missing: Vec<_> = expected.difference(&actual).copied().collect();
        let mut unexpected: Vec<_> = actual.difference(&allowed).copied().collect();
        missing.sort_unstable();
        unexpected.sort_unstable();
        return Err(Box::new(crate::error::Deferred(format!(
            "official reports disagree with completed boxscore player inventory for game {}: expected={}, actual={}, allowed={}, missing_player_ids={missing:?}, unexpected_player_ids={unexpected:?}",
            stats.game_id,
            expected.len(),
            actual.len(),
            allowed.len(),
        ))));
    }
    // Summary teamAbbrevs can include season-wide trades even with a game filter
    // (Guentzel: PIT,CAR in 2023020345). The boxscore identifies the game team.
    for row in &mut stats.skaters {
        row.team_abbrev = game_teams.get(&row.player_id).cloned();
    }
    for row in &mut stats.goalies {
        row.team_abbrev = game_teams.get(&row.player_id).cloned();
    }
    Ok(())
}

fn report_url(report: &str, date: Date, game_type: i16, start: usize) -> String {
    // Keep the NHL web client's canonical filter order and explicit stable sort.
    format!(
        "https://api.nhle.com/stats/rest/en/{report}?isAggregate=false&isGame=true\
         &sort=%5B%7B%22property%22%3A%22playerId%22%2C%22direction%22%3A%22ASC%22%7D%5D\
         &start={start}&limit={PAGE_SIZE}&factCayenneExp=gamesPlayed%3E%3D1\
         &cayenneExp=gameDate%3C%3D%22{date}%2023%3A59%3A59%22\
         %20and%20gameDate%3E%3D%22{date}%22%20and%20gameTypeId%3D{game_type}"
    )
}

fn parse_game_stats(
    game_id: i64,
    game_type: i16,
    season: i32,
    reports: &DailyReports,
) -> Result<OfficialGameStats, AnyError> {
    let summaries = reports
        .summaries
        .rows::<SkaterSummaryRow>(game_id, season)?;
    let realtime = reports
        .realtime
        .rows::<SkaterRealtimeRow>(game_id, season)?;
    let goalies = reports.goalies.rows::<GoalieSummaryRow>(game_id, season)?;
    if summaries.is_empty() || goalies.is_empty() || (season >= 20092010 && realtime.is_empty()) {
        return Err(Box::new(crate::error::Deferred(format!(
            "official reports not yet published for game {game_id}"
        ))));
    }
    if season >= 20092010
        && summaries
            .iter()
            .map(|row| row.player_id)
            .collect::<HashSet<_>>()
            != realtime.iter().map(|row| row.player_id).collect()
    {
        return Err("incomplete official skater reports".into());
    }
    let mut realtime_by_player: HashMap<i64, SkaterRealtimeRow> = realtime
        .into_iter()
        .map(|row| (row.player_id, row))
        .collect();

    let skaters = summaries
        .into_iter()
        .map(|row| {
            let realtime = realtime_by_player
                .remove(&row.player_id)
                .unwrap_or_default();
            DbOfficialSkaterGame {
                game_id,
                player_id: row.player_id,
                season,
                game_type,
                team_abbrev: row.team_abbrev,
                full_name: row.skater_full_name,
                position_code: row.position_code,
                goals: row.goals,
                assists: row.assists,
                points: row.points,
                plus_minus: row.plus_minus,
                penalty_minutes: row.penalty_minutes,
                shots: row.shots,
                ev_goals: row.ev_goals,
                ev_points: row.ev_points,
                pp_goals: row.pp_goals,
                pp_points: row.pp_points,
                sh_goals: row.sh_goals,
                sh_points: row.sh_points,
                ot_goals: row.ot_goals,
                game_winning_goals: row.game_winning_goals,
                hits: realtime.hits,
                blocked_shots: realtime.blocked_shots,
                giveaways: realtime.giveaways,
                takeaways: realtime.takeaways,
                time_on_ice_seconds: row
                    .time_on_ice_per_game
                    .map(|seconds| seconds.round() as i32),
            }
        })
        .collect();
    let goalies = goalies
        .into_iter()
        .map(|row| DbOfficialGoalieGame {
            game_id,
            player_id: row.player_id,
            season,
            game_type,
            team_abbrev: row.team_abbrev,
            full_name: row.goalie_full_name,
            goals: row.goals,
            assists: row.assists,
            games_started: row.games_started,
            wins: row.wins,
            losses: row.losses,
            ties: row.ties,
            ot_losses: row.ot_losses,
            shutouts: row.shutouts,
            shots_against: row.shots_against,
            saves: row.saves,
            goals_against: row.goals_against,
            save_pct: row.save_pct,
            time_on_ice_seconds: row.time_on_ice,
        })
        .collect();

    Ok(OfficialGameStats {
        game_id,
        skaters,
        goalies,
    })
}

#[derive(Debug, thiserror::Error)]
#[error("NHL {report} request failed: {source}")]
struct OfficialReportFetchError {
    report: &'static str,
    #[source]
    source: ApiError,
}

async fn fetch_report(report: &'static str, url: &str) -> Result<String, OfficialReportFetchError> {
    fetch_api_text(url)
        .await
        .map_err(|source| OfficialReportFetchError { report, source })
}

async fn fetch_pages(report: &'static str, date: Date, game_type: i16) -> Result<Report, AnyError> {
    let mut rows = Report::default();
    loop {
        let start = rows.seen.len();
        let url = report_url(report, date, game_type, start);
        let body = fetch_report(report, &url)
            .await
            .map_err(|e| format!("{e} (date={date}, type={game_type}, start={start})"))?;
        let page = serde_json::from_str(&body)
            .map_err(|e| format!("invalid NHL {report} page for {date} at {start}: {e}"))?;
        if rows
            .append(date, page)
            .map_err(|e| format!("NHL {report} for {date} at {start}: {e}"))?
        {
            return Ok(rows);
        }
    }
}

struct DailyReports {
    summaries: Report,
    realtime: Report,
    goalies: Report,
    source_attempt: Option<i64>,
}

impl DailyReports {
    async fn fetch(date: Date, game_type: i16) -> Result<Self, AnyError> {
        let (summaries, realtime, goalies) = tokio::try_join!(
            fetch_pages("skater/summary", date, game_type),
            fetch_pages("skater/realtime", date, game_type),
            fetch_pages("goalie/summary", date, game_type),
        )?;
        Ok(Self {
            summaries,
            realtime,
            goalies,
            source_attempt: crate::provenance::attempt_id(),
        })
    }
}

/// Share a complete set of pages (or the fetch failure) only within this batch.
pub(crate) struct ReportBatch {
    date: Date,
    game_type: i16,
    pages: OnceCell<Result<DailyReports, String>>,
}

impl ReportBatch {
    pub(crate) fn new(date: Date, game_type: i16) -> Self {
        Self {
            date,
            game_type,
            pages: OnceCell::new(),
        }
    }

    pub(crate) async fn fetch(&self, game_id: i64) -> Result<OfficialGameStats, AnyError> {
        let (game, body) = fetch_boxscore(game_id).await?;
        self.for_boxscore(game_id, game, &body).await
    }

    async fn for_boxscore(
        &self,
        game_id: i64,
        game: BoxscoreScope,
        body: &Value,
    ) -> Result<OfficialGameStats, AnyError> {
        if game.id != game_id
            || game.game_date != self.date
            || game.game_type != self.game_type
            || !crate::process::sync::is_game_completed(&game.game_state)
        {
            return Err("boxscore is not the requested completed game, date and type".into());
        }
        let reports = self
            .pages
            .get_or_init(|| async {
                DailyReports::fetch(self.date, self.game_type)
                    .await
                    .map_err(|e| e.to_string())
            })
            .await
            .as_ref()
            .map_err(String::as_str)?;
        if let Some(source) = reports.source_attempt {
            crate::provenance::link_official_reports(source).await?;
        }
        let mut stats = parse_game_stats(game_id, self.game_type, game.season, reports)?;
        validate_boxscore(&mut stats, body)?;
        Ok(stats)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BoxscoreScope {
    id: i64,
    game_date: Date,
    game_type: i16,
    game_state: String,
    season: i32,
}

async fn fetch_boxscore(game_id: i64) -> Result<(BoxscoreScope, Value), AnyError> {
    let url = format!("https://api-web.nhle.com/v1/gamecenter/{game_id}/boxscore");
    let value: Value = serde_json::from_str(&fetch_report("gamecenter/boxscore", &url).await?)?;
    Ok((BoxscoreScope::deserialize(&value)?, value))
}

/// Fetch all official player statistics for one completed NHL game.
pub async fn fetch_official_game_stats(
    game_id: i64,
    game_type: i16,
) -> Result<OfficialGameStats, AnyError> {
    let (game, body) = fetch_boxscore(game_id).await?;
    ReportBatch::new(game.game_date, game_type)
        .for_boxscore(game_id, game, &body)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_rejected_report_without_losing_http_status() {
        let error = OfficialReportFetchError {
            report: "skater/realtime",
            source: ApiError::Other(400),
        };
        assert_eq!(
            error.to_string(),
            "NHL skater/realtime request failed: HTTP error: 400"
        );
        assert!(matches!(
            std::error::Error::source(&error).and_then(|source| source.downcast_ref::<ApiError>()),
            Some(ApiError::Other(400))
        ));
    }

    #[test]
    fn builds_paginated_date_report_url() {
        let url = report_url("skater/summary", DATE, 3, 100);
        assert!(url.contains("isAggregate=false&isGame=true&sort="));
        assert!(url.contains("&start=100&limit=100&factCayenneExp=gamesPlayed%3E%3D1"));
        assert!(url.ends_with("gameDate%3C%3D%222026-12-17%2023%3A59%3A59%22%20and%20gameDate%3E%3D%222026-12-17%22%20and%20gameTypeId%3D3"));
        assert!(!url.contains("gameId"));
    }

    const DATE: Date = time::macros::date!(2026 - 12 - 17);

    #[test]
    fn combines_skater_reports_and_goalie_summary() {
        let mut reports = complete_reports();
        reports[0]["data"][0]["timeOnIcePerGame"] = serde_json::json!(901.6);
        reports[1]["data"][0]["hits"] = serde_json::json!(4);
        reports[1]["data"][0]["blockedShots"] = serde_json::json!(2);
        reports[2]["data"][0]["wins"] = serde_json::json!(1);
        reports[2]["data"][0]["shutouts"] = serde_json::json!(1);
        reports[2]["data"][0]["goals"] = serde_json::json!(1);
        reports[2]["data"][0]["assists"] = serde_json::json!(2);
        let stats = parse_reports(&reports).unwrap();
        assert_eq!(stats.skaters[0].season, 20262027);
        assert_eq!(stats.skaters[0].team_abbrev.as_deref(), Some("MTL"));
        assert_eq!(stats.skaters[0].hits, Some(4));
        assert_eq!(stats.skaters[0].blocked_shots, Some(2));
        assert_eq!(stats.skaters[0].time_on_ice_seconds, Some(902));
        assert_eq!(stats.goalies[0].wins, Some(1));
        assert_eq!(stats.goalies[0].shutouts, Some(1));
        assert_eq!(stats.goalies[0].goals, Some(1));
        assert_eq!(stats.goalies[0].assists, Some(2));
    }

    fn complete_reports() -> [serde_json::Value; 3] {
        use serde_json::json;
        let mut pages = [
            json!({"total":2,"data":[
                {"playerId":1,"skaterFullName":"Home Skater","teamAbbrev":"MTL",
                 "goals":0,"assists":0,"shots":0,"ppPoints":0,"shPoints":0,"gameWinningGoals":0,"plusMinus":0},
                {"playerId":3,"skaterFullName":"Away Skater","teamAbbrev":"TOR",
                 "goals":0,"assists":0,"shots":0,"ppPoints":0,"shPoints":0,"gameWinningGoals":0,"plusMinus":0}
            ]}),
            json!({"total":2,"data":[{"playerId":1,"hits":0,"blockedShots":0},{"playerId":3,"hits":0,"blockedShots":0}]}),
            json!({"total":2,"data":[
                {"playerId":2,"goalieFullName":"Home Goalie","teamAbbrev":"MTL",
                 "goals":0,"assists":0,"wins":0,"shutouts":0,"saves":0},
                {"playerId":4,"goalieFullName":"Away Goalie","teamAbbrev":"TOR",
                 "goals":0,"assists":0,"wins":0,"shutouts":0,"saves":0}
            ]}),
        ];
        for page in &mut pages {
            for row in page["data"].as_array_mut().unwrap() {
                row["gameId"] = json!(2026020551);
                row["gameDate"] = json!("2026-12-17");
            }
        }
        pages
    }

    fn parse_reports(reports: &[Value; 3]) -> Result<OfficialGameStats, AnyError> {
        parse_game_stats(2026020551, 2, 20262027, &daily(reports)?)
    }

    fn daily(reports: &[Value; 3]) -> Result<DailyReports, AnyError> {
        let read = |i: usize| -> Result<Report, AnyError> {
            let mut report = Report::default();
            if !report.append(DATE, Page::deserialize(&reports[i])?)? {
                return Err("missing page".into());
            }
            Ok(report)
        };
        Ok(DailyReports {
            summaries: read(0)?,
            realtime: read(1)?,
            goalies: read(2)?,
            source_attempt: None,
        })
    }

    #[test]
    fn pages_are_partitioned_before_matching_player_ids() {
        let pages = complete_reports();
        let mut data = daily(&pages).unwrap();
        let mut rows = Report::default();
        let mut first = pages[0].clone();
        first["total"] = serde_json::json!(4);
        let mut second = first.clone();
        for row in second["data"].as_array_mut().unwrap() {
            row["gameId"] = serde_json::json!(2026020552);
            row["goals"] = serde_json::json!(3);
        }
        assert!(!rows
            .append(DATE, Page::deserialize(&first).unwrap())
            .unwrap());
        assert!(rows
            .append(DATE, Page::deserialize(&second).unwrap())
            .unwrap());
        data.summaries = rows;
        let stats = parse_game_stats(2026020551, 2, 20262027, &data).unwrap();
        assert_eq!(stats.skaters.len(), 2);
        assert_eq!(stats.skaters[0].goals, Some(0));
        assert!(parse_game_stats(2026020552, 2, 20262027, &data)
            .err()
            .unwrap()
            .is::<crate::error::Deferred>());
    }

    #[test]
    fn rejects_inconsistent_pages_and_malformed_rows() {
        use serde_json::json;
        let mut page = complete_reports()[0].clone();
        page["total"] = json!(4);
        for bad in [
            "duplicate",
            "empty",
            "changed",
            "wrong date",
            "missing game",
            "overflow",
        ] {
            let mut report = Report::default();
            assert!(!report
                .append(DATE, Page::deserialize(&page).unwrap())
                .unwrap());
            let mut next = page.clone();
            for row in next["data"].as_array_mut().unwrap() {
                row["gameId"] = json!(2026020552);
            }
            match bad {
                "duplicate" => next = page.clone(),
                "empty" => next["data"] = json!([]),
                "changed" => next["total"] = json!(5),
                "wrong date" => next["data"][0]["gameDate"] = json!("2026-12-18"),
                "missing game" => next["data"][0]["gameId"] = Value::Null,
                "overflow" => next["data"].as_array_mut().unwrap().push(json!({})),
                _ => unreachable!(),
            }
            assert!(
                report
                    .append(DATE, Page::deserialize(&next).unwrap())
                    .is_err(),
                "{bad}"
            );
        }
        assert!(serde_json::from_str::<Page>(r#"{"data":[]}"#).is_err());
        let mut reports = complete_reports();
        reports[2]["data"][0]["seasonId"] = json!(20252026);
        assert!(parse_reports(&reports).is_err());
    }

    fn completed_boxscore() -> serde_json::Value {
        serde_json::json!({
            "id":2026020551,"gameState":"OFF",
            "homeTeam":{"abbrev":"MTL"},"awayTeam":{"abbrev":"TOR"},
            "playerByGameStats":{
                "homeTeam":{"forwards":[{"playerId":1}],"defense":[],"goalies":[{"playerId":2,"toi":"60:00"}]},
                "awayTeam":{"forwards":[{"playerId":3}],"defense":[],"goalies":[{"playerId":4,"toi":"60:00"}]}
            }
        })
    }

    #[tokio::test]
    async fn wrong_boxscore_scope_stops_before_fetching_reports() {
        let batch = ReportBatch::new(DATE, 2);
        let mut body = completed_boxscore();
        body["gameType"] = serde_json::json!(2);
        body["gameDate"] = serde_json::json!("2026-12-17");
        body["season"] = serde_json::json!(20262027);
        for (field, wrong) in [
            ("gameDate", serde_json::json!("2026-12-16")),
            ("gameType", serde_json::json!(3)),
            ("gameState", serde_json::json!("LIVE")),
            ("id", serde_json::json!(2026020552)),
        ] {
            let mut other = body.clone();
            other[field] = wrong;
            let scope = BoxscoreScope::deserialize(&other).unwrap();
            assert!(batch.for_boxscore(2026020551, scope, &other).await.is_err());
            assert!(batch.pages.get().is_none());
        }
    }

    #[test]
    fn complete_inventory_does_not_allow_missing_modern_scoring_categories() {
        let boxscore = completed_boxscore();
        validate_boxscore(&mut parse_reports(&complete_reports()).unwrap(), &boxscore).unwrap();
        for (report, fields) in [
            (
                0,
                &[
                    "goals",
                    "assists",
                    "shots",
                    "ppPoints",
                    "shPoints",
                    "gameWinningGoals",
                    "plusMinus",
                ][..],
            ),
            (1, &["hits", "blockedShots"][..]),
            (2, &["goals", "assists", "wins", "shutouts", "saves"][..]),
        ] {
            for field in fields {
                let mut reports = complete_reports();
                reports[report]["data"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove(*field);
                let mut stats = parse_reports(&reports).unwrap();
                assert!(
                    validate_boxscore(&mut stats, &boxscore).is_err(),
                    "accepted missing {field}"
                );
            }
        }
    }

    #[test]
    fn historical_unavailable_categories_remain_null() {
        let mut reports = complete_reports();
        for report in [0, 2] {
            for row in reports[report]["data"].as_array_mut().unwrap() {
                row["seasonId"] = serde_json::json!(19901991);
                row.as_object_mut().unwrap().remove("goals");
            }
        }
        reports[1] = serde_json::json!({"total":0,"data":[]});
        let stats = parse_game_stats(2026020551, 2, 19901991, &daily(&reports).unwrap()).unwrap();
        stats.validate().unwrap();
        assert_eq!(stats.skaters[0].goals, None);
        assert_eq!(stats.skaters[0].hits, None);
        assert_eq!(stats.goalies[0].goals, None);
    }

    #[test]
    fn unpublished_reports_are_typed_deferrals_and_recover_when_complete() {
        for empty_reports in [vec![0, 1], vec![1], vec![2], vec![0, 1, 2]] {
            let mut reports = complete_reports();
            for index in empty_reports {
                reports[index] = serde_json::json!({"total":0,"data":[]});
            }
            let error = parse_reports(&reports).err().unwrap();
            assert!(error.is::<crate::error::Deferred>());
        }
        assert!(parse_reports(&complete_reports()).is_ok());
        let error = daily(&[Value::Null, Value::Null, Value::Null])
            .err()
            .unwrap();
        assert!(!error.is::<crate::error::Deferred>());
    }

    #[test]
    fn rejects_truncated_reports() {
        for report in 0..3 {
            let mut reports = complete_reports();
            reports[report]["total"] = serde_json::json!(3);
            let error = parse_reports(&reports).err().unwrap();
            assert!(!error.is::<crate::error::Deferred>());
        }
    }

    #[test]
    fn nonparticipating_skater_is_allowed_but_not_required() {
        let mut boxscore = completed_boxscore();
        boxscore["playerByGameStats"]["homeTeam"]["forwards"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"playerId":8482742,"toi":"00:00"}));
        let mut stats = parse_reports(&complete_reports()).unwrap();
        validate_boxscore(&mut stats, &boxscore).unwrap();

        // If the same player has actually played, their official report is mandatory.
        boxscore["playerByGameStats"]["homeTeam"]["forwards"][1]["toi"] =
            serde_json::json!("10:03");
        let error = validate_boxscore(&mut stats, &boxscore).unwrap_err();
        assert!(error.to_string().contains("missing_player_ids=[8482742]"));

        // Missing skater TOI is not proof of nonparticipation.
        boxscore["playerByGameStats"]["homeTeam"]["forwards"][1]
            .as_object_mut()
            .unwrap()
            .remove("toi");
        assert!(validate_boxscore(&mut stats, &boxscore).is_err());
    }

    #[test]
    fn mismatched_boxscore_inventory_is_deferred_with_player_ids() {
        let mut stats = parse_reports(&complete_reports()).unwrap();
        let mut boxscore = completed_boxscore();
        boxscore["playerByGameStats"]["homeTeam"]["forwards"][0]["playerId"] =
            serde_json::json!(99);
        let error = validate_boxscore(&mut stats, &boxscore).unwrap_err();
        assert!(error.is::<crate::error::Deferred>());
        let message = error.to_string();
        assert!(message.contains("missing_player_ids=[99]"), "{message}");
        assert!(message.contains("unexpected_player_ids=[1]"), "{message}");
    }

    #[test]
    fn boxscore_roles_and_nonmissing_teams_are_required() {
        let boxscore = completed_boxscore();
        let mut stats = parse_reports(&complete_reports()).unwrap();
        stats.skaters[0].team_abbrev = None;
        assert!(validate_boxscore(&mut stats, &boxscore).is_err());
        let mut stats = parse_reports(&complete_reports()).unwrap();
        stats.goalies[0].team_abbrev = None;
        assert!(validate_boxscore(&mut stats, &boxscore).is_err());
        let mut stats = parse_reports(&complete_reports()).unwrap();
        let mut swapped = boxscore;
        swapped["playerByGameStats"]["homeTeam"]["forwards"][0]["playerId"] = serde_json::json!(2);
        swapped["playerByGameStats"]["homeTeam"]["goalies"][0]["playerId"] = serde_json::json!(1);
        assert!(validate_boxscore(&mut stats, &swapped).is_err());
    }

    #[test]
    fn season_team_lists_are_validated_and_resolved_to_the_boxscore_team() {
        let mut stats = parse_reports(&complete_reports()).unwrap();
        stats.skaters[0].team_abbrev = Some("MTL,CAR".into());
        stats.goalies[0].team_abbrev = Some("CAR,MTL".into());
        validate_boxscore(&mut stats, &completed_boxscore()).unwrap();
        assert_eq!(stats.skaters[0].team_abbrev.as_deref(), Some("MTL"));
        assert_eq!(stats.goalies[0].team_abbrev.as_deref(), Some("MTL"));
        for invalid in ["PIT,CAR", "XMTL,CAR"] {
            stats.skaters[0].team_abbrev = Some(invalid.into());
            assert!(validate_boxscore(&mut stats, &completed_boxscore()).is_err());
        }
    }
}
