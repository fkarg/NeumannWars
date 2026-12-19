use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Result, Transaction, TransactionBehavior, params};
use serde_json::{Value, json};

const METRICS: [&str; 9] = [
    "points",
    "kills",
    "longest_hit",
    "self_hits",
    "posthumous_kills",
    "kill_streak",
    "planet_hits",
    "longest_miss",
    "pacifist_energy",
];

pub(crate) struct History {
    db: Connection,
    budget: u64,
    cached_totals: Option<(i64, Vec<Value>)>,
}

impl History {
    pub(crate) fn open(path: &Path, budget: u64) -> Result<Self> {
        let mut db = Connection::open(path)?;
        db.execute_batch(
            "PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS games (
                id INTEGER PRIMARY KEY,
                ended_at INTEGER NOT NULL DEFAULT (unixepoch()),
                bytes INTEGER NOT NULL,
                summary TEXT NOT NULL CHECK(json_valid(summary))
             );
             CREATE TABLE IF NOT EXISTS replays (
                game INTEGER PRIMARY KEY REFERENCES games(id),
                data BLOB NOT NULL
             );
             CREATE INDEX IF NOT EXISTS sizes ON replays(game, length(data));
             CREATE TABLE IF NOT EXISTS bests (
                game INTEGER REFERENCES replays(game) ON DELETE CASCADE,
                metric TEXT NOT NULL,
                score NUMERIC NOT NULL,
                name TEXT NOT NULL,
                tick INTEGER NOT NULL,
                PRIMARY KEY (game, metric)
             );
             CREATE INDEX IF NOT EXISTS leaders ON bests(metric, score DESC, game DESC);
             -- Older summaries came from visible-map interactive arenas.
             CREATE TEMP VIEW contexts AS
             SELECT id, summary, coalesce(summary ->> 'format', 'arena') AS format,
                    coalesce(summary ->> 'map_visible', 1) AS map_visible,
                    coalesce(summary ->> 'duration_ticks', summary ->> 'ticks') AS ticks
             FROM games;",
        )?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        prune(&tx, budget)?;
        tx.commit()?;
        Ok(Self {
            db,
            budget,
            cached_totals: None,
        })
    }

    pub(crate) fn save(&mut self, summary: &str, compressed: &[u8]) -> Result<i64> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let size = compressed.len() as u64;
        tx.execute(
            "INSERT INTO games(bytes, summary) VALUES (?, ?)",
            params![size as i64, summary],
        )?;
        let id = tx.last_insert_rowid();
        // An oversized game keeps its summary without evicting every playable game.
        if size <= self.budget {
            prune(&tx, self.budget - size)?;
            tx.execute(
                "INSERT INTO replays(game, data) VALUES (?, ?)",
                params![id, compressed],
            )?;
            let mut best = tx.prepare(
                "INSERT INTO bests(game, metric, score, name, tick)
                 SELECT ?1, ?2, value ->> ?2, value ->> 'name', value ->> (?2 || '_tick')
                 FROM json_each(?3, '$.players')
                 WHERE (value ->> ?2) > 0
                   AND trim(value ->> 'name') NOT IN ('Anonymous', '')
                 ORDER BY (value ->> ?2) DESC, key LIMIT 1",
            )?;
            for metric in METRICS {
                best.execute(params![id, metric, summary])?;
            }
        }
        tx.commit()?;
        Ok(id)
    }

    pub(crate) fn list(&self, before: Option<i64>) -> Result<Vec<Value>> {
        let mut stmt = self.db.prepare(
            "SELECT id, ended_at, bytes, replays.game IS NOT NULL, summary
             FROM games LEFT JOIN replays ON replays.game = games.id
             WHERE games.id < ? ORDER BY games.id DESC LIMIT 50",
        )?;
        stmt.query_map([before.unwrap_or(i64::MAX)], |row| {
            let summary = json_column(row, 4)?;
            Ok(json!({
                "id":row.get::<_, i64>(0)?,
                "ended_at":row.get::<_, i64>(1)?,
                "bytes":row.get::<_, i64>(2)?,
                "available":row.get::<_, bool>(3)?,
                "summary":summary,
            }))
        })?
        .collect()
    }

    pub(crate) fn load(&self, id: Option<i64>) -> Result<Option<Vec<u8>>> {
        self.db.query_row(
            "SELECT data FROM replays WHERE game = coalesce(?, (SELECT max(game) FROM replays))",
            [id], |row| row.get(0)
        ).optional()
    }

    pub(crate) fn totals(&mut self) -> Result<Vec<Value>> {
        // Summaries are append-only, including when a replay expires.
        let latest = self
            .db
            .query_row("SELECT coalesce(max(id), 0) FROM games", [], |row| {
                row.get::<_, i64>(0)
            })?;
        if let Some((id, totals)) = &self.cached_totals
            && *id == latest
        {
            return Ok(totals.clone());
        }
        let mut stmt = self.db.prepare(
            "SELECT json_object(
                'name', value ->> 'name', 'ticks', ticks, 'format', format,
                'map_visible', json(iif(map_visible, 'true', 'false')),
                'games', count(DISTINCT contexts.id),
                'playing_ticks', sum(value ->> 'playing_ticks'),
                'points', sum(value ->> 'points'), 'kills', sum(value ->> 'kills'),
                'deaths', sum(value ->> 'deaths'), 'shots', sum(value ->> 'shots'),
                'hits', sum(value ->> 'hits'), 'debris_kills', sum(value ->> 'debris_kills'),
                'energy_spent', sum(value ->> 'energy_spent'), 'distance', sum(value ->> 'distance'),
                'energy_earned', sum(value ->> 'energy_earned'), 'self_hits', sum(value ->> 'self_hits'),
                'energy_wasted', sum(value ->> 'energy_wasted'),
                'planet_hits', sum(value ->> 'planet_hits'),
                'posthumous_kills', sum(value ->> 'posthumous_kills'),
                'quarters', CASE WHEN count(value ->> 'quarters') > 0 THEN json_array(
                    json_object('shots', sum(value ->> '$.quarters[0].shots'), 'hits', sum(value ->> '$.quarters[0].hits')),
                    json_object('shots', sum(value ->> '$.quarters[1].shots'), 'hits', sum(value ->> '$.quarters[1].hits')),
                    json_object('shots', sum(value ->> '$.quarters[2].shots'), 'hits', sum(value ->> '$.quarters[2].hits')),
                    json_object('shots', sum(value ->> '$.quarters[3].shots'), 'hits', sum(value ->> '$.quarters[3].hits'))
                ) END)
             FROM contexts, json_each(summary, '$.players')
             WHERE trim(value ->> 'name') NOT IN ('Anonymous', '')
             GROUP BY format, map_visible, ticks, value ->> 'name'
             ORDER BY format, map_visible, ticks DESC, value ->> 'name'",
        )?;
        let totals = stmt
            .query_map([], |row| json_column(row, 0))?
            .collect::<Result<Vec<_>>>()?;
        self.cached_totals = Some((latest, totals.clone()));
        Ok(totals)
    }

    pub(crate) fn records(&self) -> Result<Vec<Value>> {
        let mut stmt = self.db.prepare(
            "WITH ranked AS (
                SELECT metric, score, name, game, tick, format, map_visible, ticks,
                       row_number() OVER (
                           PARTITION BY format, map_visible, ticks, metric
                           ORDER BY score DESC, game DESC
                       ) AS place
                FROM bests JOIN contexts ON contexts.id = bests.game
             )
             SELECT json_object('metric', metric, 'value', score, 'name', name, 'game', game,
                                'tick', tick, 'format', format, 'ticks', ticks,
                                'map_visible', json(iif(map_visible, 'true', 'false')))
             FROM ranked JOIN json_each(?) ON value = metric
             WHERE place = 1 ORDER BY format, map_visible, ticks DESC, key",
        )?;
        stmt.query_map([json!(METRICS).to_string()], |row| json_column(row, 0))?
            .collect()
    }
}

fn json_column(row: &rusqlite::Row<'_>, column: usize) -> Result<Value> {
    let text: String = row.get(column)?;
    serde_json::from_str(&text).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            column,
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })
}

// Read blob sizes from the covering index and free the oldest pages before
// inserting the new replay. The budget excludes summaries and database overhead.
fn prune(tx: &Transaction<'_>, budget: u64) -> Result<()> {
    let used: i64 = tx.query_row(
        "SELECT coalesce(sum(length(data)), 0) FROM replays INDEXED BY sizes",
        [],
        |row| row.get(0),
    )?;
    let mut excess = (used as u64).saturating_sub(budget);
    if excess == 0 {
        return Ok(());
    }
    let mut stmt =
        tx.prepare("SELECT game, length(data) FROM replays INDEXED BY sizes ORDER BY game")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let size: i64 = row.get(1)?;
        excess = excess.saturating_sub(size as u64);
        if excess == 0 {
            tx.execute(
                "DELETE FROM replays WHERE game <= ?",
                [row.get::<_, i64>(0)?],
            )?;
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn exact_budget_fits_and_one_byte_over_evicts_only_the_oldest_replay() {
        let mut history = History::open(Path::new(":memory:"), 6).unwrap();
        assert_eq!(history.load(None).unwrap(), None);
        let first = history.save(r#"{"shots":3}"#, b"abc").unwrap();
        let second = history.save(r#"{"shots":1}"#, b"def").unwrap();
        assert_eq!(history.load(Some(first)).unwrap().unwrap(), b"abc");
        let third = history.save(r#"{"shots":2}"#, b"g").unwrap();
        assert_eq!(history.load(Some(first)).unwrap(), None);
        assert_eq!(history.load(Some(second)).unwrap().unwrap(), b"def");
        assert_eq!(history.load(None).unwrap().unwrap(), b"g");

        let rows = history.list(None).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["id"], third);
        assert_eq!(rows[0]["available"], true);
        assert_eq!(rows[1]["id"], second);
        assert!(rows[2]["ended_at"].as_i64().unwrap() > 0);
        assert_eq!(
            rows[2],
            json!({
                "id":first, "ended_at":rows[2]["ended_at"], "bytes":3,
                "available":false, "summary":{"shots":3}
            })
        );
    }

    #[test]
    fn an_oversized_round_keeps_its_summary_and_the_previous_playable_replay() {
        let mut history = History::open(Path::new(":memory:"), 3).unwrap();
        history.save("{}", b"abc").unwrap();
        let oversized = history.save(r#"{"score":17}"#, b"abcd").unwrap();
        assert_eq!(history.load(Some(oversized)).unwrap(), None);
        assert_eq!(history.load(None).unwrap().unwrap(), b"abc");
        let rows = history.list(None).unwrap();
        assert_eq!(rows[0]["summary"]["score"], 17);
        assert_eq!(rows[0]["available"], false);
    }

    #[test]
    fn pagination_excludes_the_cursor_and_is_stable_across_new_saves() {
        let mut history = History::open(Path::new(":memory:"), 100).unwrap();
        for _ in 0..52 {
            history.save("{}", b"a").unwrap();
        }
        let page = history.list(None).unwrap();
        assert_eq!(page.len(), 50);
        assert_eq!(page[0]["id"], 52);
        let cursor = page[49]["id"].as_i64().unwrap();
        history.save("{}", b"b").unwrap();
        let older = history.list(Some(cursor)).unwrap();
        assert_eq!(older.len(), 2);
        assert_eq!(older[0]["id"], 2);
        assert_eq!(older[1]["id"], 1);
    }

    #[test]
    fn reopening_applies_a_smaller_budget_and_preserves_every_summary() {
        let path =
            std::env::temp_dir().join(format!("neumannwars-{}.sqlite3", rand::random::<u64>()));
        {
            let mut history = History::open(&path, 12).unwrap();
            for bytes in [b"abc", b"def", b"ghi"] {
                history.save("{}", bytes).unwrap();
            }
        }
        {
            let history = History::open(&path, 3).unwrap();
            assert_eq!(history.list(None).unwrap().len(), 3);
            assert_eq!(history.load(Some(1)).unwrap(), None);
            assert_eq!(history.load(Some(2)).unwrap(), None);
            assert_eq!(history.load(None).unwrap().unwrap(), b"ghi");
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn parallel_writers_share_the_replay_budget_and_keep_every_summary() {
        let path =
            std::env::temp_dir().join(format!("neumannwars-{}.sqlite3", rand::random::<u64>()));
        let mut history = History::open(&path, 3).unwrap();
        history.save("{}", b"old").unwrap();
        let start = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    start.wait();
                    History::open(&path, 3).unwrap().save("{}", b"x").unwrap();
                });
            }
        });
        let rows = history.list(None).unwrap();
        assert_eq!(rows.len(), 5);
        assert!(rows[..3].iter().all(|row| row["available"] == true));
        assert!(rows[3..].iter().all(|row| row["available"] == false));
        drop(history);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn records_use_the_best_named_player_and_link_to_an_available_replay() {
        let mut history = History::open(Path::new(":memory:"), 2).unwrap();
        history
            .save(
                r#"{"ticks":60,"players":[
                    {"name":"Anonymous","points":25,"points_tick":14},
                    {"name":"","points":18,"points_tick":13},
                    {"name":"Ada","points":9,"points_tick":15,"kills":6,"kills_tick":9},
                    {"name":"Max","points":7,"points_tick":12,"kills":7,"kills_tick":12}
                ]}"#,
                b"a",
            )
            .unwrap();
        history
            .save(
                r#"{"ticks":60,"players":[
                    {"name":"Lin","points":8,"points_tick":33,"kills":7,"kills_tick":22,
                     "longest_hit":44.5,"longest_hit_tick":19,"self_hits":0,"self_hits_tick":0}
                ]}"#,
                b"b",
            )
            .unwrap();
        assert_eq!(
            history.records().unwrap(),
            vec![
                json!({"format":"arena","map_visible":true,"ticks":60,"metric":"points","value":9,"name":"Ada","game":1,"tick":15}),
                json!({"format":"arena","map_visible":true,"ticks":60,"metric":"kills","value":7,"name":"Lin","game":2,"tick":22}),
                json!({"format":"arena","map_visible":true,"ticks":60,"metric":"longest_hit","value":44.5,"name":"Lin","game":2,"tick":19}),
            ]
        );
        history
            .save(
                r#"{"ticks":60,"players":[{"name":"Eve","self_hits":2,"self_hits_tick":41}]}"#,
                b"c",
            )
            .unwrap();
        let records = history.records().unwrap();
        assert_eq!(records.len(), 4);
        assert_eq!(
            records[0],
            json!({"format":"arena","map_visible":true,"ticks":60,"metric":"points","value":8,"name":"Lin","game":2,"tick":33})
        );
        assert_eq!(
            records[3],
            json!({"format":"arena","map_visible":true,"ticks":60,"metric":"self_hits","value":2,"name":"Eve","game":3,"tick":41})
        );
    }

    #[test]
    fn totals_follow_appends_from_this_and_other_writers() {
        let path =
            std::env::temp_dir().join(format!("neumannwars-{}.sqlite3", rand::random::<u64>()));
        let mut reader = History::open(&path, 10).unwrap();
        let summary = r#"{"ticks":60,"players":[{"name":"Ada","shots":5}]}"#;
        assert!(reader.totals().unwrap().is_empty());
        reader.save(summary, b"a").unwrap();
        assert_eq!(reader.totals().unwrap()[0]["shots"], 5);
        assert_eq!(reader.totals().unwrap()[0]["shots"], 5);
        History::open(&path, 10)
            .unwrap()
            .save(summary, b"b")
            .unwrap();
        assert_eq!(reader.totals().unwrap()[0]["shots"], 10);
        drop(reader);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn totals_include_expired_games_and_pool_sessions_only_within_the_same_duration() {
        let mut history = History::open(Path::new(":memory:"), 1).unwrap();
        for ticks in [60, 60, 120] {
            let summary = json!({"ticks":ticks,"players":[
                {"name":"Bot","shots":3,"hits":1,"playing_ticks":20},
                {"name":"Bot","shots":1,"hits":0,"playing_ticks":40},
                {"name":"Anonymous","shots":1}
            ]});
            history.save(&summary.to_string(), b"a").unwrap();
        }
        let totals = history.totals().unwrap();
        assert_eq!(totals.len(), 2);
        let short = totals.iter().find(|row| row["ticks"] == 60).unwrap();
        assert_eq!(short["games"], 2);
        assert_eq!(short["shots"], 8);
        assert_eq!(short["hits"], 2);
        assert_eq!(short["playing_ticks"], 120);
        assert_eq!(short["format"], "arena");
        assert_eq!(short["map_visible"], true);
        assert_eq!(short["quarters"], Value::Null);
        assert_eq!(short["planet_hits"], Value::Null);
    }

    #[test]
    fn separate_records_and_totals_by_format_visibility_and_configured_duration() {
        let mut history = History::open(Path::new(":memory:"), 5).unwrap();
        for (format, visible, duration, points) in [
            ("arena", false, 60, 2),
            ("arena", false, 60, 1),
            ("arena", true, 60, 3),
            ("arena", false, 120, 4),
            ("tournament", false, 60, 5),
        ] {
            let summary = json!({
                "ticks":points + 5, "duration_ticks":duration, "format":format, "map_visible":visible,
                "players":[{"name":"Ada","points":points,"points_tick":points,
                    "energy_wasted":points,"planet_hits":points+1,"planet_hits_tick":3,
                    "posthumous_kills":points+2,"posthumous_kills_tick":4,
                    "kill_streak":points+3,"kill_streak_tick":5,
                    "longest_miss":230.5,"longest_miss_tick":6,
                    "quarters":[{"shots":points,"hits":0},{"shots":4,"hits":2},
                        {"shots":3,"hits":1},{"shots":2,"hits":points.min(2)}]
                }]
            });
            history.save(&summary.to_string(), b"a").unwrap();
        }
        let blind = |row: &&Value| {
            row["format"] == "arena" && row["map_visible"] == false && row["ticks"] == 60
        };
        let totals = history.totals().unwrap();
        assert_eq!(totals.len(), 4);
        let pooled = totals.iter().find(blind).unwrap();
        assert_eq!(pooled["energy_wasted"], 3);
        assert_eq!(pooled["planet_hits"], 5);
        assert_eq!(pooled["posthumous_kills"], 7);
        assert_eq!(
            pooled["quarters"],
            json!([
                {"shots":3,"hits":0},{"shots":8,"hits":4},{"shots":6,"hits":2},{"shots":4,"hits":3}
            ])
        );
        let records = history.records().unwrap();
        assert_eq!(records.len(), 20);
        for (metric, score, game, tick) in [
            ("points", json!(2), 1, 2),
            ("planet_hits", json!(3), 1, 3),
            ("posthumous_kills", json!(4), 1, 4),
            ("kill_streak", json!(5), 1, 5),
            ("longest_miss", json!(230.5), 2, 6),
        ] {
            let best = records
                .iter()
                .filter(blind)
                .find(|r| r["metric"] == metric)
                .unwrap();
            assert_eq!(best["value"], score);
            assert_eq!(best["game"], game);
            assert_eq!(best["tick"], tick);
        }
    }
}
