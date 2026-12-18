#[test]
fn test_player_landing_deserialize() {
    let json = r#"{
        "playerId": 8478402,
        "firstName": {"default": "Connor"},
        "lastName": {"default": "McDavid"},
        "position": "C",
        "shootsCatches": "L",
        "currentTeamAbbrev": "EDM",
        "headshot": "https://assets.nhle.com/mugs/nhl/20262027/EDM/8478402.png",
        "birthDate": "1997-01-13",
        "heightInCentimeters": 185,
        "weightInKilograms": 88,
        "draftDetails": {"year": 2015, "teamAbbrev": "EDM", "round": 1, "pickInRound": 1, "overallPick": 1}
    }"#;
    let player: pucksdata::fetchers::players::PlayerLanding = serde_json::from_str(json).unwrap();
    assert_eq!(player.first_name.default, "Connor");
    assert_eq!(player.last_name.default, "McDavid");
    assert_eq!(
        player.headshot.as_deref(),
        Some("https://assets.nhle.com/mugs/nhl/20262027/EDM/8478402.png")
    );
    assert!(player.draft_details.is_some());

    let json2 = r#"{
        "playerId": 9999999,
        "firstName": {"default": "Test"},
        "lastName": {"default": "Player"},
        "position": null,
        "shootsCatches": null
    }"#;
    let p2: pucksdata::fetchers::players::PlayerLanding = serde_json::from_str(json2).unwrap();
    assert_eq!(p2.first_name.default, "Test");
    assert!(p2.current_team_abbrev.is_none());
    assert!(p2.headshot.is_none());
    assert!(p2.draft_details.is_none());
}

#[tokio::test]
async fn test_players_upsert_idempotent() {
    if !common::test_database_configured() {
        return;
    }
    let pool = common::test_pool().await;
    let record = pucksdata::models::DbPlayer {
        player_id: 9000001,
        first_name: "Test".into(),
        last_name: "Player".into(),
        position: Some("C".into()),
        shoots_catches: Some("L".into()),
        current_team_abbrev: None,
        headshot_url: Some("https://assets.nhle.com/mugs/nhl/latest/9000001.png".into()),
        birth_date: None,
        height_cm: Some(185),
        weight_kg: Some(90),
        draft_year: None,
        draft_round: None,
        draft_pick: None,
        draft_team_abbrev: None,
        draft_overall_pick: None,
    };
    pucksdata::loaders::players::upsert_players(pool, std::slice::from_ref(&record))
        .await
        .unwrap();
    let before: String =
        sqlx::query_scalar("SELECT xmin::text FROM players WHERE player_id=9000001")
            .fetch_one(pool)
            .await
            .unwrap();
    pucksdata::loaders::players::upsert_players(pool, std::slice::from_ref(&record))
        .await
        .unwrap();
    let after: String =
        sqlx::query_scalar("SELECT xmin::text FROM players WHERE player_id=9000001")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(
        before, after,
        "unchanged metadata must not rewrite the tuple"
    );

    let initial_headshot_url: Option<String> =
        sqlx::query_scalar!("SELECT headshot_url FROM players WHERE player_id = 9000001")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(
        initial_headshot_url.as_deref(),
        Some("https://assets.nhle.com/mugs/nhl/latest/9000001.png")
    );
    pucksdata::loaders::players::upsert_players(
        pool,
        &[pucksdata::models::DbPlayer {
            player_id: 9000001,
            first_name: "Test".into(),
            last_name: "Player Updated".into(),
            position: Some("C".into()),
            shoots_catches: Some("L".into()),
            current_team_abbrev: None,
            headshot_url: None,
            birth_date: None,
            height_cm: Some(185),
            weight_kg: Some(90),
            draft_year: None,
            draft_round: None,
            draft_pick: None,
            draft_team_abbrev: None,
            draft_overall_pick: None,
        }],
    )
    .await
    .unwrap();
    let count: i64 = sqlx::query_scalar!("SELECT COUNT(*) FROM players WHERE player_id = 9000001")
        .fetch_one(pool)
        .await
        .unwrap()
        .unwrap_or(0);
    assert_eq!(count, 1, "upsert produced more than one row");
    let name: String =
        sqlx::query_scalar!("SELECT last_name FROM players WHERE player_id = 9000001")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(name, "Player Updated");
    let headshot_url: Option<String> =
        sqlx::query_scalar!("SELECT headshot_url FROM players WHERE player_id = 9000001")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(
        headshot_url, None,
        "successful upsert did not clear a removed headshot"
    );
    sqlx::query!("DELETE FROM players WHERE player_id = 9000001")
        .execute(pool)
        .await
        .unwrap();
}
mod common;

#[test]
fn test_current_roster_observation_completeness() {
    let complete = pucksdata::models::CurrentRosterObservation {
        expected_team_count: 1,
        fetched_team_count: 1,
        memberships: vec![pucksdata::models::DbRosterMembership {
            team_abbrev: "TST".into(),
            player_id: 9_000_002,
            roster_group: "forward".into(),
            position_code: Some("C".into()),
            sweater_number: Some(97),
        }],
    };
    assert!(complete.is_complete());

    let partial = pucksdata::models::CurrentRosterObservation {
        expected_team_count: 2,
        fetched_team_count: 1,
        memberships: complete.memberships,
    };
    assert!(!partial.is_complete());
}

#[tokio::test]
async fn test_complete_roster_snapshot_is_queryable() {
    if !common::test_database_configured() {
        return;
    }
    let pool = common::test_pool().await;

    sqlx::query(
        "INSERT INTO teams (team_id, full_name, common_name, place_name, abbrev) \
         VALUES (9000002, 'Test Team', 'Test', 'Test Place', 'TST') \
         ON CONFLICT (team_id) DO NOTHING",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO players (player_id, first_name, last_name, position) \
         VALUES (9000002, 'Roster', 'Player', 'C') \
         ON CONFLICT (player_id) DO NOTHING",
    )
    .execute(pool)
    .await
    .unwrap();

    let observation = pucksdata::models::CurrentRosterObservation {
        expected_team_count: 1,
        fetched_team_count: 1,
        memberships: vec![pucksdata::models::DbRosterMembership {
            team_abbrev: "TST".into(),
            player_id: 9_000_002,
            roster_group: "forward".into(),
            position_code: Some("C".into()),
            sweater_number: Some(97),
        }],
    };
    let snapshot_id = pucksdata::loaders::rosters::insert_roster_snapshot(pool, &observation)
        .await
        .unwrap();

    let membership: (String, i64, String) = sqlx::query_as(
        "SELECT team_abbrev, player_id, roster_group \
         FROM analytics.current_rosters WHERE player_id = $1",
    )
    .bind(9_000_002_i64)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(membership, ("TST".into(), 9_000_002, "forward".into()));

    // A bad feed must not advance the view, including when HTTP succeeded.
    let member = observation.memberships[0].clone();
    for (expected, memberships) in [
        (2, vec![member.clone()]),
        (1, vec![member.clone(), member.clone()]),
        (
            2,
            vec![
                member.clone(),
                pucksdata::models::DbRosterMembership {
                    team_abbrev: "ALT".into(),
                    ..member.clone()
                },
            ],
        ),
        (
            1,
            vec![pucksdata::models::DbRosterMembership {
                player_id: 0,
                ..member.clone()
            }],
        ),
        (
            1,
            vec![pucksdata::models::DbRosterMembership {
                team_abbrev: "ALT".into(),
                ..member.clone()
            }],
        ),
    ] {
        let candidate = pucksdata::models::CurrentRosterObservation {
            expected_team_count: expected,
            fetched_team_count: expected,
            memberships,
        };
        let result = pucksdata::loaders::rosters::insert_roster_snapshot(pool, &candidate).await;
        assert!(matches!(
            result,
            Err(pucksdata::error::LoadError::Validation(_))
        ));
        let visible: i64 = sqlx::query_scalar(
            "SELECT snapshot_id FROM analytics.current_rosters WHERE player_id=9000002",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(visible, snapshot_id);
    }

    // The new season includes a club absent even from the previous snapshot.
    sqlx::query(
        "INSERT INTO teams(team_id,full_name,common_name,place_name,abbrev)
         VALUES (9000003, 'Other Club', 'Other', 'Elsewhere', 'TSC')",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO games(game_id,season,game_date,home_team_id,away_team_id,game_type)
         VALUES (9000003001,$1,CURRENT_DATE,9000002,9000003,2)",
    )
    .bind(pucksdata::process::sync::current_season())
    .execute(pool)
    .await
    .unwrap();
    let error = pucksdata::loaders::rosters::insert_roster_snapshot(pool, &observation)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("TSC"));
    let mut expanded = observation;
    expanded.expected_team_count += 1;
    expanded.fetched_team_count += 1;
    expanded
        .memberships
        .push(pucksdata::models::DbRosterMembership {
            team_abbrev: "TSC".into(),
            player_id: 9_000_003,
            ..member
        });
    let next = pucksdata::loaders::rosters::insert_roster_snapshot(pool, &expanded)
        .await
        .unwrap();
    sqlx::query("DELETE FROM roster_snapshots WHERE snapshot_id=$1")
        .bind(next)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM games WHERE game_id=9000003001")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM teams WHERE team_id=9000003")
        .execute(pool)
        .await
        .unwrap();

    sqlx::query("DELETE FROM roster_snapshots WHERE snapshot_id = $1")
        .bind(snapshot_id)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM players WHERE player_id = 9000002")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM teams WHERE team_id = 9000002")
        .execute(pool)
        .await
        .unwrap();
}
