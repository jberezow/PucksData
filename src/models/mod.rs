//! Plain-Rust DB model structs that map 1-to-1 to database table columns.
use time::Date;

/// A team record mapping to the `teams` table.
pub struct DbTeam {
    pub team_id: i64,
    pub full_name: String,
    pub common_name: String,
    pub place_name: String,
    pub abbrev: String,
}

/// A season record mapping to the `seasons` table.
pub struct DbSeason {
    pub season_year: i32,
    pub start_date: Option<Date>,
    pub end_date: Option<Date>,
    pub regular_season_end_date: Option<Date>,
}

/// A player record mapping to the `players` table.
pub struct DbPlayer {
    pub player_id: i64,
    pub first_name: String,
    pub last_name: String,
    pub position: Option<String>,
    pub shoots_catches: Option<String>,
    pub current_team_abbrev: Option<String>,
    pub headshot_url: Option<String>,
    pub birth_date: Option<Date>,
    pub height_cm: Option<i16>,
    pub weight_kg: Option<i16>,
    pub draft_year: Option<i16>,
    pub draft_round: Option<i16>,
    pub draft_pick: Option<i16>,
    pub draft_team_abbrev: Option<String>,
    pub draft_overall_pick: Option<i16>,
}

/// One player returned by an NHL current team-roster endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbRosterMembership {
    pub team_abbrev: String,
    pub player_id: i64,
    pub roster_group: String,
    pub position_code: Option<String>,
    pub sweater_number: Option<i16>,
}

/// A fetch attempt across every team returned by the active-team endpoint.
///
/// Incomplete observations remain useful for discovering player IDs, but only
/// complete observations may be persisted as an authoritative snapshot.
pub struct CurrentRosterObservation {
    pub expected_team_count: usize,
    pub fetched_team_count: usize,
    pub memberships: Vec<DbRosterMembership>,
}

impl CurrentRosterObservation {
    pub fn is_complete(&self) -> bool {
        self.validate().is_ok()
    }

    /// A successful HTTP response can still describe an empty club or a player
    /// on two different teams during a trade. Neither is safe to publish.
    pub fn validate(&self) -> Result<(), String> {
        if self.expected_team_count == 0 || self.fetched_team_count != self.expected_team_count {
            return Err(format!(
                "roster snapshot received {} of {} expected clubs",
                self.fetched_team_count, self.expected_team_count
            ));
        }
        let mut clubs = std::collections::HashSet::new();
        let mut players = std::collections::HashMap::new();
        for member in &self.memberships {
            let club = member.team_abbrev.as_str();
            if club.is_empty() || member.player_id <= 0 {
                return Err("roster snapshot contains an invalid club or player ID".into());
            }
            clubs.insert(club);
            if let Some(previous) = players.insert(member.player_id, club) {
                return Err(format!(
                    "duplicate roster player {} in {previous} and {club}",
                    member.player_id
                ));
            }
        }
        if clubs.len() != self.expected_team_count {
            return Err(format!(
                "roster snapshot has {} nonempty clubs, expected {}",
                clubs.len(),
                self.expected_team_count
            ));
        }
        Ok(())
    }
}

/// A game record mapping to the `games` table.
pub struct DbGame {
    pub game_id: i64,
    pub season: i32,
    pub game_date: Date,
    pub start_time_utc: Option<time::OffsetDateTime>,
    pub home_team_id: i64,
    pub away_team_id: i64,
    pub game_type: i16,
    pub venue: Option<String>,
    pub venue_location: Option<String>,
    pub game_state: Option<String>,
    pub home_score: Option<i16>,
    pub away_score: Option<i16>,
}

// ── Event model structs ───────────────────────────────────────────────────────

/// Parsed rows and diagnostics from one game’s play-by-play feed.
#[derive(Default)]
pub struct EventBatch {
    pub events: Vec<DbEvent>,
    pub goals: Vec<DbGoal>,
    pub shots: Vec<DbShot>,
    pub missed_shots: Vec<DbMissedShot>,
    pub giveaways: Vec<DbTurnover>,
    pub takeaways: Vec<DbTurnover>,
    pub hits: Vec<DbHit>,
    pub blocks: Vec<DbBlock>,
    pub penalties: Vec<DbPenalty>,
    pub faceoffs: Vec<DbFaceoff>,
    pub warnings: Vec<String>,
}

/// Rows written by an atomic event snapshot replacement.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct EventCounts {
    pub events: usize,
    pub goals: usize,
    pub shots: usize,
    pub missed_shots: usize,
    pub giveaways: usize,
    pub takeaways: usize,
    pub hits: usize,
    pub blocks: usize,
    pub penalties: usize,
    pub faceoffs: usize,
}

/// Base event row — maps to the `events` table.
pub struct DbEvent {
    pub game_id: i64,
    pub event_id_in_game: i32,
    pub period: i16,
    pub period_type: String,
    pub time_in_period: String,
    pub event_type: String,
    pub x_coord: Option<i16>,
    pub y_coord: Option<i16>,
    pub zone_code: Option<String>,
    pub event_owner_team_id: Option<i64>, // franchise ID after translation
    pub away_goalie_present: Option<bool>,
    pub away_skater_count: Option<i16>,
    pub home_skater_count: Option<i16>,
    pub home_goalie_present: Option<bool>,
    pub strength: Option<String>,
    pub strength_source: StrengthSource,
    pub situation_code: Option<String>,
}

/// One raw typeCode 517 row converted to typed columns.
#[derive(Debug, Clone)]
pub struct DbShift {
    pub source_shift_id: i64,
    pub game_id: i64,
    pub type_code: i32,
    pub player_id: Option<i64>,
    pub team_id: Option<i64>,
    pub period: Option<i16>,
    pub shift_number: Option<i32>,
    pub start_time: Option<String>,
    pub end_time: Option<String>,
    pub duration: Option<String>,
    pub start_time_seconds: Option<i32>,
    pub end_time_seconds: Option<i32>,
    pub duration_seconds: Option<i32>,
    pub event_number: Option<i32>,
    pub detail_code: Option<i32>,
    pub event_description: Option<String>,
    pub event_details: Option<String>,
}

/// NHL source used to determine an event's owner-relative manpower strength.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrengthSource {
    SituationCode,
    ScoringSummary,
    HtmlReport,
    Unavailable,
}

impl StrengthSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SituationCode => "situation_code",
            Self::ScoringSummary => "scoring_summary",
            Self::HtmlReport => "html_report",
            Self::Unavailable => "unavailable",
        }
    }
}

/// Goal child row — maps to the `goals` table.
#[derive(serde::Serialize)]
pub struct DbGoal {
    pub event_id_in_game: i32, // used to look up events(id) after base insert
    pub scorer_player_id: Option<i64>,
    pub assist1_player_id: Option<i64>,
    pub assist2_player_id: Option<i64>,
    pub goalie_id: Option<i64>,
    pub shot_type: Option<String>,
}

/// Shot-on-goal child row — maps to the `shots` table.
#[derive(serde::Serialize)]
pub struct DbShot {
    pub event_id_in_game: i32,
    pub shooting_player_id: Option<i64>,
    pub goalie_in_net_id: Option<i64>,
    pub shot_type: Option<String>,
}

/// Missed attempt, distinct from a shot on goal.
#[derive(serde::Serialize)]
pub struct DbMissedShot {
    pub event_id_in_game: i32,
    pub shooting_player_id: Option<i64>,
    pub goalie_in_net_id: Option<i64>,
    pub shot_type: Option<String>,
    pub miss_reason: Option<String>,
}

/// Player attribution shared by giveaway and takeaway rows.
#[derive(serde::Serialize)]
pub struct DbTurnover {
    pub event_id_in_game: i32,
    pub player_id: Option<i64>,
}

/// Hit child row — maps to the `hits` table.
#[derive(serde::Serialize)]
pub struct DbHit {
    pub event_id_in_game: i32,
    pub hitting_player_id: Option<i64>,
    pub hittee_player_id: Option<i64>,
}

/// Blocked-shot child row — maps to the `blocks` table.
#[derive(serde::Serialize)]
pub struct DbBlock {
    pub event_id_in_game: i32,
    pub blocking_player_id: Option<i64>,
    pub shooting_player_id: Option<i64>,
}

/// Penalty child row — maps to the `penalties` table.
#[derive(serde::Serialize)]
pub struct DbPenalty {
    pub event_id_in_game: i32,
    pub committed_by_player_id: Option<i64>,
    pub drawn_by_player_id: Option<i64>,
    pub infraction_type: Option<String>,
    pub duration_minutes: Option<i16>,
}

/// Faceoff child row — maps to the `faceoffs` table.
#[derive(serde::Serialize)]
pub struct DbFaceoff {
    pub event_id_in_game: i32,
    pub winning_player_id: Option<i64>,
    pub losing_player_id: Option<i64>,
}

/// Official NHL skater season totals — maps to `analytics.official_skater_seasons`.
///
/// Published by the league rather than derived from play-by-play. Fields the
/// NHL did not record in a given era arrive as `None`.
pub struct DbOfficialSkaterSeason {
    pub player_id: i64,
    pub season: i32,
    pub game_type: i16,
    pub full_name: String,
    pub position_code: Option<String>,
    pub shoots_catches: Option<String>,
    pub team_abbrevs: Option<String>,
    pub games_played: Option<i32>,
    pub goals: Option<i32>,
    pub assists: Option<i32>,
    pub points: Option<i32>,
    pub plus_minus: Option<i32>,
    pub penalty_minutes: Option<i32>,
    pub shots: Option<i32>,
    pub shooting_pct: Option<f64>,
    pub ev_goals: Option<i32>,
    pub ev_points: Option<i32>,
    pub pp_goals: Option<i32>,
    pub pp_points: Option<i32>,
    pub sh_goals: Option<i32>,
    pub sh_points: Option<i32>,
    pub ot_goals: Option<i32>,
    pub game_winning_goals: Option<i32>,
    pub points_per_game: Option<f64>,
    pub faceoff_win_pct: Option<f64>,
    pub time_on_ice_per_game: Option<f64>,
}

/// Official NHL goalie season totals — maps to `analytics.official_goalie_seasons`.
pub struct DbOfficialGoalieSeason {
    pub player_id: i64,
    pub season: i32,
    pub game_type: i16,
    pub full_name: String,
    pub shoots_catches: Option<String>,
    pub team_abbrevs: Option<String>,
    pub games_played: Option<i32>,
    pub games_started: Option<i32>,
    pub wins: Option<i32>,
    pub losses: Option<i32>,
    pub ties: Option<i32>,
    pub ot_losses: Option<i32>,
    pub shutouts: Option<i32>,
    pub shots_against: Option<i32>,
    pub saves: Option<i32>,
    pub goals_against: Option<i32>,
    pub save_pct: Option<f64>,
    pub goals_against_average: Option<f64>,
    pub time_on_ice: Option<i64>,
    pub goals: Option<i32>,
    pub assists: Option<i32>,
    pub points: Option<i32>,
    pub penalty_minutes: Option<i32>,
}

/// Official NHL skater statistics for one completed game.
#[derive(Clone, Debug)]
pub struct DbOfficialSkaterGame {
    pub game_id: i64,
    pub player_id: i64,
    pub season: i32,
    pub game_type: i16,
    pub team_abbrev: Option<String>,
    pub full_name: String,
    pub position_code: Option<String>,
    pub goals: Option<i32>,
    pub assists: Option<i32>,
    pub points: Option<i32>,
    pub plus_minus: Option<i32>,
    pub penalty_minutes: Option<i32>,
    pub shots: Option<i32>,
    pub ev_goals: Option<i32>,
    pub ev_points: Option<i32>,
    pub pp_goals: Option<i32>,
    pub pp_points: Option<i32>,
    pub sh_goals: Option<i32>,
    pub sh_points: Option<i32>,
    pub ot_goals: Option<i32>,
    pub game_winning_goals: Option<i32>,
    pub hits: Option<i32>,
    pub blocked_shots: Option<i32>,
    pub giveaways: Option<i32>,
    pub takeaways: Option<i32>,
    pub time_on_ice_seconds: Option<i32>,
}

/// Official NHL goalie statistics for one completed game.
#[derive(Clone, Debug)]
pub struct DbOfficialGoalieGame {
    pub game_id: i64,
    pub player_id: i64,
    pub season: i32,
    pub game_type: i16,
    pub team_abbrev: Option<String>,
    pub full_name: String,
    pub goals: Option<i32>,
    pub assists: Option<i32>,
    pub games_started: Option<i32>,
    pub wins: Option<i32>,
    pub losses: Option<i32>,
    pub ties: Option<i32>,
    pub ot_losses: Option<i32>,
    pub shutouts: Option<i32>,
    pub shots_against: Option<i32>,
    pub saves: Option<i32>,
    pub goals_against: Option<i32>,
    pub save_pct: Option<f64>,
    pub time_on_ice_seconds: Option<i64>,
}
