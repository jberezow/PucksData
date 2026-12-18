<h1 align="center">
  <img src="docs/assets/pucksdata-logo.png" alt="PucksData" width="900">
</h1>

<p align="center">
  <a href="https://github.com/jberezow/pucksdata/actions/workflows/ci.yml"><img src="https://github.com/jberezow/pucksdata/actions/workflows/ci.yml/badge.svg?branch=prime" alt="CI status"></a>
  <a href="https://github.com/jberezow/pucksdata/actions/workflows/canary.yml"><img src="https://github.com/jberezow/pucksdata/actions/workflows/canary.yml/badge.svg?branch=prime" alt="NHL API canary status"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-yellow.svg" alt="MIT License"></a>
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/Rust-2021-orange.svg" alt="Rust 2021"></a>
</p>

PucksData fetches NHL data and turns it into a queryable PostgreSQL database.
Written in Rust, it supports historical backfills and scheduled updates for
hockey analysis, visualizations, applications and machine-learning datasets.

It stores teams, players, schedules, play-by-play events, shifts and official
player statistics. Ingestion tracks failures, retries missing games, checks
recent results for corrections and retains timestamped source observations and
normalized revisions. Analysis and prediction belong in downstream tools.

## How it works

```mermaid
flowchart LR
    NHL[Unofficial NHL APIs] --> Fetch[Rust fetchers]
    Fetch --> Normalize[Typed normalization]
    Normalize --> PG[(PostgreSQL)]
    CLI[CLI · Backfill · Scheduled sync] --> Fetch
    PG --> Readers[SQL · Analysis · Applications]
```

Writes are transactional and repeatable. Backfills track per-game progress;
`status` reports coverage and ingestion problems. The daemon performs the same
sync as the CLI on a configurable interval.

## Quick start

You need a stable [Rust toolchain](https://rustup.rs/) and PostgreSQL 14 or newer:

```bash
git clone https://github.com/jberezow/pucksdata.git
cd pucksdata
cp .env.example .env
```

Create an empty PostgreSQL database, then set `DATABASE_URL` and
`MIGRATION_DATABASE_URL` in `.env`. Both can use the same local database; hosted installations should use a restricted ingestion connection
for the former and a schema-owner connection for the latter.

For a new database:

```bash
./scripts/run-migrations.sh
cargo install --path .
```

New databases start from a consolidated schema baseline. Existing databases
retain their migration history and follow the archived upgrade chain; use
[the upgrade guide](OPERATIONS.md#upgrading-an-existing-database).

Load the entity catalogue and a season of games, then its events:

```bash
pucksdata fetch teams # Includes current NHL light/dark team logo URLs
pucksdata fetch seasons
pucksdata fetch games --season 20252026
pucksdata fetch players
pucksdata backfill --season 20252026
pucksdata status --season 20252026
```

These commands can be restarted safely. Use `fetch games --all` followed by
`backfill` for the full historical event archive. Official statistics and shifts
have separate commands below.

## Commands

Run `pucksdata --help` or `pucksdata <COMMAND> --help` for all options.
Seasons use the NHL's eight-digit format, such as `20252026` for 2025–26.

| Command | Purpose |
| --- | --- |
| `fetch teams` / `fetch seasons` / `fetch players` | Refresh entities and current roster observations |
| `fetch games --season 20252026` | Load one season's schedule and game metadata |
| `fetch games --all` | Load game metadata across available seasons |
| `fetch events 2025020001` | Load one game's play-by-play |
| `backfill --season 20252026` | Resume missing historical event loads |
| `backfill --season 20252026 --refresh` | Re-fetch and replace a season's event snapshots |
| `backfill --season 20252026 --missing-event-details` | Fetch only completed games missing missed-shot, giveaway or takeaway details; reruns skip populated games |
| `replay-event-details --season 20252026` | Preview missing event details recoverable from accepted archived responses; add `--apply` to write them |
| `fetch official-stats --season 20252026` | Load official skater and goalie season totals; omit the season for all seasons |
| `fetch official-game-stats --game 2025020001` | Load a completed game's official player statistics |
| `fetch official-game-stats --from 2026-01-01 --to 2026-01-31` | Load or audit completed games in an inclusive date range |
| `sync` | Refresh metadata, fill event gaps and check recent completed games for corrections |
| `sync --from 2026-01-01` | Recheck completed games from a date, including existing events |
| `daemon --interval-secs 21600` | Sync immediately, then every six hours |
| `status --season 20252026` | Report coverage and ingestion health |
| `shifts backfill --season 20252026` | Load raw player shifts for a season |
| `shifts reconstruct --game 2025020001` | Derive event lineups from stored shifts |
| `shifts audit --season 20252026` | Assess reconstruction coverage and quality |
| `sync-games --daily` | Discover schedules, refresh active rosters, and audit official game stats |
| `refresh-derived` | Refresh invalidated analytical rollups |

Recurring `sync-games` commands (including `--daily`) log warnings and exit
successfully when official reports are not published yet or another importer
holds the writer lock. Deferred reports are recorded as `unavailable` and remain
eligible for retry. Accepted games are preserved, and an incomplete daily pass
does not advance the successful-sync watermark. A clean process exit means the
pass ended safely, not that all source data is fresh. Database errors, malformed
reports, and unexpected failures still exit unsuccessfully. Manual fetch commands
retain their failure exit status for incomplete reports.

Current roster publication requires the same club list in the NHL standings and
that season's schedule calendar. Every club must return members, and each player
ID may occur only once. The loader checks stored regular-season clubs as well,
using the previous snapshot when no active schedule exists. A disagreement
preserves the last accepted snapshot for readers. Inspect the rejected clubs or
duplicate player ID and retry after the source has settled. The daily official
game audit can still run while the roster feed is inconsistent.

Daily maintenance publishes separate success times in `public.sync_state`.
A pass that refreshed the schedule advances `daily_schedule` and records
`daily_rosters` and `daily_official_reports` only for stages that succeeded.
An official audit requires the refreshed schedule and all selected reports.
An empty successful audit records zero games. A missing report preserves the
previous report timestamp. Readers that require every stage should keep
using `official_games` for the complete daily pass. Frequent game polling
does not advance any of these markers.

The default sync correction window is three days, widened to fourteen on
Sundays (UTC). Failed or partial syncs return an error and preserve the previous
success watermark. Shift ingestion runs separately from sync.

`status` returns a nonzero exit code for unhealthy data. Review its report before
using `--fix`; use `--json` for monitoring or `--json --no-fail` for an
informational report.

For pool sizing (`DB_POOL_MAX_CONNECTIONS`, default **5**), scheduling, reader
grants and upgrade instructions, see [Operations](OPERATIONS.md).

## Data and coverage

| Dataset | What it provides |
| --- | --- |
| Entities and games | Franchise identities, players, current roster observations, seasons and game metadata |
| Events | Shared play-by-play metadata, with details for goals, shots on goal, missed shots, hits, blocks, penalties, faceoffs, giveaways and takeaways |
| Official statistics | NHL-published skater and goalie season and completed-game totals, separate from event-derived counts |
| Shifts | Typed source intervals from 2010–11 onward, with fetch outcomes and source team identities |
| History and observability | Source captures, normalized revisions, ingestion attempts, coverage and health views |
| Analytical views | Coverage metadata, correction feeds and materialized hit/blocked-shot season totals |

Goals also appear in `shots`, which represents shots on net; missed shots remain
separate. Event strength is
recorded from the event owner's perspective; unknown strength remains null.
Resolve raw shift team IDs through `nhl_team_identities` before joining franchise
IDs in `games` or `teams`.

Coverage varies by statistic and season. Query `analytics.coverage` for known
source limits and `analytics.coverage_observed` for data actually present in your
database. Scheduled, unplayed games do not count as missing completed-game data.
For missed shots, giveaways and takeaways, `analytics.event_fact_coverage`
distinguishes stored base events from extracted details and player attribution.
Historical source gaps remain visible; ingestion cannot reconstruct observations
that the NHL does not publish. Source and revision history is captured from the
point ingestion observes it, not retroactively.

See [event data](docs/events.md) for event tables and attribution gaps,
[schema conventions](docs/schema-conventions.md) for identifiers and reader
contracts, [ingestion history](docs/ingestion-history.md) for revisions and
corrections, and [on-ice reconstruction](docs/on-ice-reconstruction.md) for lineup
uncertainty and validation.

## Docker

```bash
docker build -t pucksdata .
docker run --rm --env-file .env pucksdata
```

The default command starts the daemon. Append `sync` or `status` for one-shot
operation. Apply migrations before starting the container; the runtime image
does not apply them automatically.

## Development

SQLx query metadata is committed in `.sqlx/`, and `SQLX_OFFLINE=true` lets builds
run without a database.

```bash
cargo fmt --all -- --check
cargo check --all-targets
cargo clippy --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps
cargo test --all-targets
```

For the database-backed suite, install the SQLx CLI used by the upgrade checks,
then start disposable PostgreSQL:

```bash
cargo install sqlx-cli --version 0.9.0 --locked --no-default-features --features rustls,postgres
./scripts/test-database.sh
```

The script uses port `55432`, applies migrations, runs the tests and removes its
container and storage afterward. Database tests use `TEST_DATABASE_URL`, never
the application `DATABASE_URL`. The database name must contain `test` unless
`PUCKSDATA_ALLOW_UNSAFE_TEST_DATABASE=1` explicitly allows another disposable
database. Without a test URL, local database tests are skipped; CI requires it.

CI uses an isolated database. A separate live NHL canary checks upstream
responses; game maintenance runs on the ingestion service; the workflow provides manual maintenance. See
[Operations](OPERATIONS.md#scheduled-workflows) for deployment configuration.

## Scope

The NHL APIs are public but unofficial and unversioned. PucksData targets NHL
franchise games; international and national-team competitions are outside its
schema. Sync processes completed games, without live-game polling. Expected
goals, predictive models and application-specific scoring are downstream work.

## License

[MIT](LICENSE).

For frequent game-only refreshes and durable notifications of committed official
revisions, see [game update webhooks](docs/GAME_WEBHOOKS.md). These supplement the
full sync and its correction audits; delivery is disabled until configured.

Current team branding is available through `analytics.nhl_team_branding` (franchise ID, abbreviation, full name, optional `logo_url` and `dark_logo_url`, and branding observation time). Apply migrations before running `fetch teams` to populate the URLs. Names remain available before the first branding refresh; missing source variants retain previously known URLs. This catalog describes current branding, not branding at a historical game date.
