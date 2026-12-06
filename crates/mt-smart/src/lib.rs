//! Shared smart playlist rules and a bound-parameter SQLite compiler.

use rusqlite::types::Value;
use rusqlite::{Connection, functions::FunctionFlags};
use serde::{Deserialize, Serialize};
use specta::Type;

const DAY_MS: i64 = 86_400_000;
const MAX_DEPTH: usize = 8;
const MAX_RULES: usize = 128;

/// Rule columns, including every field available in the desktop song table.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum RuleColumn {
    Checked,
    Title,
    Duration,
    Artist,
    Album,
    AlbumArtist,
    Genre,
    Composer,
    Year,
    TrackNumber,
    Rating,
    PlayCount,
    LastPlayed,
    DateAdded,
    Kind,
    Size,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ColumnKind {
    Text,
    Number,
    Date,
}

impl RuleColumn {
    fn sql(self) -> (&'static str, ColumnKind) {
        use ColumnKind::{Date, Number, Text};
        match self {
            Self::Checked => ("t.checked", Number),
            Self::Title => ("t.title", Text),
            Self::Duration => ("t.duration_ms", Number),
            Self::Artist => ("t.artist", Text),
            Self::Album => ("t.album", Text),
            Self::AlbumArtist => ("t.album_artist", Text),
            Self::Genre => ("t.genre", Text),
            Self::Composer => ("t.composer", Text),
            Self::Year => ("t.year", Number),
            Self::TrackNumber => ("t.track_no", Number),
            Self::Rating => ("t.rating / 20", Number),
            Self::PlayCount => ("t.play_count", Number),
            Self::LastPlayed => ("t.last_played_at", Date),
            Self::DateAdded => ("t.date_added", Date),
            Self::Kind => ("t.codec", Text),
            Self::Size => ("t.size_bytes", Number),
        }
    }
}

/// A comparison input. Numeric dates are UTC epoch milliseconds, rating is
/// expressed in stars, duration is milliseconds and file size is bytes.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(untagged)]
pub enum Operand {
    Text(String),
    Number(f64),
}

/// The fields needed for each comparison. Open-ended and bounded comparisons
/// are separate variants so only the required operands are sent.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Comparison {
    Is { value: Operand },
    Contains { value: String },
    StartsWith { value: String },
    GreaterThan { value: f64 },
    LessThan { value: f64 },
    InRange { lower: f64, upper: f64 },
    InLastDays { days: u32 },
}

/// The relationship between the children of a group.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum Match {
    All,
    Any,
}

/// Rules can be nested, with each group choosing its own match mode.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Rule {
    Group {
        mode: Match,
        rules: Vec<Rule>,
    },
    Compare {
        column: RuleColumn,
        test: Comparison,
    },
}

/// Rank matches before applying the optional limit.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SelectionOrder {
    #[default]
    Name,
    Random,
    MostPlayed,
    LeastRecentlyPlayed,
    HighestRated,
    MostRecentlyPlayed,
    MostRecentlyAdded,
}

impl SelectionOrder {
    fn sql(self) -> &'static str {
        match self {
            Self::Name => "mytunes_smart_fold_v1(t.title) ASC, t.id ASC",
            Self::Random => "mytunes_smart_shuffle_v1(t.id), t.id ASC",
            Self::MostPlayed => "t.play_count DESC, t.id ASC",
            Self::LeastRecentlyPlayed => "t.last_played_at ASC, t.id ASC",
            Self::HighestRated => "t.rating DESC, t.id ASC",
            Self::MostRecentlyPlayed => "t.last_played_at DESC, t.id ASC",
            Self::MostRecentlyAdded => "t.date_added DESC, t.id ASC",
        }
    }
}

/// A count, runtime or storage budget for the ordered results.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, Type)]
#[serde(tag = "unit", content = "amount", rename_all = "snake_case")]
pub enum Limit {
    Items(u32),
    Minutes(f64),
    Gigabytes(f64),
}

/// Complete editable rule set. `live` controls when callers update membership,
/// not the result of evaluating this rule set once.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
pub struct SmartPlaylist {
    pub rule: Rule,
    pub order: SelectionOrder,
    pub limit: Option<Limit>,
    pub live: bool,
}

/// A rule set could not be interpreted without changing its meaning.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RuleError {
    #[error("Choose a comparison and value that match the column type.")]
    InvalidComparison,
    #[error("Enter a positive playlist limit.")]
    InvalidLimit,
    #[error("A playlist can have up to {MAX_RULES} rules and {MAX_DEPTH} nested groups.")]
    TooComplex,
}

/// A query yielding matching track IDs in playlist order, with all operands
/// available separately. Only compiler-owned SQL fragments are spliced in.
pub struct SmartQuery {
    pub sql: String,
    pub parameters: Vec<Value>,
}

/// Register the pure text and shuffle functions used by smart playlist SQL.
/// Stable pseudo-random rank keeps repeated reads of a live playlist consistent.
pub fn register_sql_functions(db: &Connection) -> rusqlite::Result<()> {
    let flags = FunctionFlags::SQLITE_UTF8
        | FunctionFlags::SQLITE_DETERMINISTIC
        | FunctionFlags::SQLITE_INNOCUOUS;
    db.create_scalar_function("mytunes_smart_fold_v1", 1, flags, |ctx| {
        Ok(ctx
            .get::<Option<String>>(0)?
            .map(|text| text.to_lowercase()))
    })?;
    db.create_scalar_function("mytunes_smart_shuffle_v1", 1, flags, |ctx| {
        let id = ctx.get::<String>(0)?;
        Ok(blake3::hash(id.as_bytes()).as_bytes()[..8].to_vec())
    })
}

/// Default rules for a newly opened desktop library.
pub fn built_ins() -> [(&'static str, SmartPlaylist); 4] {
    let playlist = |column, test, order, limit| SmartPlaylist {
        rule: Rule::Group {
            mode: Match::All,
            rules: vec![Rule::Compare { column, test }],
        },
        order,
        limit,
        live: true,
    };
    [
        (
            "Recently Added",
            playlist(
                RuleColumn::DateAdded,
                Comparison::InLastDays { days: 30 },
                SelectionOrder::MostRecentlyAdded,
                None,
            ),
        ),
        (
            "Most Played",
            playlist(
                RuleColumn::PlayCount,
                Comparison::GreaterThan { value: 0.0 },
                SelectionOrder::MostPlayed,
                Some(Limit::Items(25)),
            ),
        ),
        (
            "Recently Played",
            playlist(
                RuleColumn::LastPlayed,
                Comparison::InLastDays { days: 30 },
                SelectionOrder::MostRecentlyPlayed,
                None,
            ),
        ),
        (
            "Top Rated",
            playlist(
                RuleColumn::Rating,
                Comparison::InRange {
                    lower: 4.0,
                    upper: 5.0,
                },
                SelectionOrder::HighestRated,
                None,
            ),
        ),
    ]
}

/// Build a parameterized query for the desktop `tracks` table. Duration and
/// storage limits keep the longest prefix that fits the configured budget.
pub fn compile(playlist: &SmartPlaylist, now_ms: i64) -> Result<SmartQuery, RuleError> {
    let mut parameters = Vec::new();
    let mut count = 0;
    let filter = expression(&playlist.rule, now_ms, &mut parameters, 0, &mut count)?;
    let order = playlist.order.sql();
    let sql = match playlist.limit {
        None => format!("SELECT t.id FROM tracks t WHERE {filter} ORDER BY {order}"),
        Some(Limit::Items(amount)) if amount > 0 => {
            parameters.push(Value::Integer(i64::from(amount)));
            format!("SELECT t.id FROM tracks t WHERE {filter} ORDER BY {order} LIMIT ?")
        }
        Some(limit @ (Limit::Minutes(_) | Limit::Gigabytes(_))) => {
            let (weight, budget) = match limit {
                Limit::Minutes(amount) => ("t.duration_ms", amount * 60_000.0),
                Limit::Gigabytes(amount) => ("t.size_bytes", amount * 1_000_000_000.0),
                Limit::Items(_) => return Err(RuleError::InvalidLimit),
            };
            if !budget.is_finite() || budget <= 0.0 {
                return Err(RuleError::InvalidLimit);
            }
            parameters.push(Value::Real(budget));
            // Compute rank once for Random, then reuse that rank for both the
            // cumulative budget and the emitted order.
            format!(
                "WITH ranked AS (
                   SELECT t.id, max(0, coalesce({weight}, 0)) AS weight,
                          row_number() OVER (ORDER BY {order}) AS rank
                   FROM tracks t WHERE {filter}
                 ), totals AS (
                   SELECT id, rank, total(weight) OVER (ORDER BY rank ROWS UNBOUNDED PRECEDING) AS used
                   FROM ranked
                 ) SELECT id FROM totals WHERE used <= ? ORDER BY rank"
            )
        }
        Some(Limit::Items(_)) => return Err(RuleError::InvalidLimit),
    };
    Ok(SmartQuery { sql, parameters })
}

fn expression(
    rule: &Rule,
    now_ms: i64,
    parameters: &mut Vec<Value>,
    depth: usize,
    count: &mut usize,
) -> Result<String, RuleError> {
    *count += 1;
    if *count > MAX_RULES || depth > MAX_DEPTH {
        return Err(RuleError::TooComplex);
    }
    match rule {
        Rule::Group { mode, rules } => {
            let (empty, join) = match mode {
                Match::All => ("1", " AND "),
                Match::Any => ("0", " OR "),
            };
            if rules.is_empty() {
                return Ok(empty.into());
            }
            let children = rules
                .iter()
                .map(|rule| expression(rule, now_ms, parameters, depth + 1, count))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(format!("({})", children.join(join)))
        }
        Rule::Compare { column, test } => compare(*column, test, now_ms, parameters),
    }
}

fn compare(
    column: RuleColumn,
    test: &Comparison,
    now_ms: i64,
    parameters: &mut Vec<Value>,
) -> Result<String, RuleError> {
    let (field, kind) = column.sql();
    let numeric = kind != ColumnKind::Text;
    let sql = match test {
        Comparison::Is {
            value: Operand::Text(value),
        } if !numeric => {
            parameters.push(Value::Text(value.clone()));
            format!("(mytunes_smart_fold_v1({field}) = mytunes_smart_fold_v1(?))")
        }
        Comparison::Contains { value } | Comparison::StartsWith { value } if !numeric => {
            parameters.push(Value::Text(value.clone()));
            let compare = if matches!(test, Comparison::Contains { .. }) {
                "> 0"
            } else {
                "= 1"
            };
            format!("(instr(mytunes_smart_fold_v1({field}), mytunes_smart_fold_v1(?)) {compare})")
        }
        Comparison::Is {
            value: Operand::Number(value),
        } if kind == ColumnKind::Date && valid_date(*value) => {
            parameters.extend([Value::Real(*value), Value::Real(*value + DAY_MS as f64)]);
            format!("({field} >= ? AND {field} < ?)")
        }
        Comparison::GreaterThan { value } if kind == ColumnKind::Date && valid_date(*value) => {
            parameters.push(Value::Real(*value + DAY_MS as f64));
            format!("({field} >= ?)")
        }
        Comparison::LessThan { value } if kind == ColumnKind::Date && valid_date(*value) => {
            parameters.push(Value::Real(*value));
            format!("({field} < ?)")
        }
        Comparison::InRange { lower, upper }
            if kind == ColumnKind::Date
                && valid_date(*lower)
                && valid_date(*upper)
                && lower <= upper =>
        {
            parameters.extend([Value::Real(*lower), Value::Real(*upper + DAY_MS as f64)]);
            format!("({field} >= ? AND {field} < ?)")
        }
        Comparison::Is {
            value: Operand::Number(value),
        }
        | Comparison::GreaterThan { value }
        | Comparison::LessThan { value }
            if kind == ColumnKind::Number && value.is_finite() =>
        {
            parameters.push(Value::Real(*value));
            let op = match test {
                Comparison::GreaterThan { .. } => ">",
                Comparison::LessThan { .. } => "<",
                _ => "=",
            };
            format!("({field} {op} ?)")
        }
        Comparison::InRange { lower, upper }
            if kind == ColumnKind::Number
                && lower.is_finite()
                && upper.is_finite()
                && lower <= upper =>
        {
            parameters.extend([Value::Real(*lower), Value::Real(*upper)]);
            format!("({field} BETWEEN ? AND ?)")
        }
        Comparison::InLastDays { days } if kind == ColumnKind::Date && *days > 0 => {
            parameters.extend([
                Value::Integer(now_ms.saturating_sub(DAY_MS * i64::from(*days))),
                Value::Integer(now_ms),
            ]);
            format!("({field} BETWEEN ? AND ?)")
        }
        _ => return Err(RuleError::InvalidComparison),
    };
    Ok(sql)
}

fn valid_date(value: f64) -> bool {
    value.is_finite() && value.rem_euclid(DAY_MS as f64) == 0.0
}

#[cfg(test)]
mod tests {
    use rusqlite::{Connection, params_from_iter};

    use super::*;

    const NOW: i64 = 50 * DAY_MS;

    fn library() -> Connection {
        let db = Connection::open_in_memory().expect("test database");
        register_sql_functions(&db).expect("test SQL functions");
        db.execute_batch(
            "CREATE TABLE tracks (id TEXT, title TEXT, artist TEXT, year INTEGER, rating INTEGER,
                     play_count INTEGER, last_played_at INTEGER, date_added INTEGER,
                     size_bytes INTEGER, duration_ms INTEGER);
             INSERT INTO tracks VALUES
                ('a', 'Alpha', 'Day & Night', 2020, 80, 9, 4233600000, 4233600000, 200000000, 60001),
                ('b', 'Bravo', 'Day & Night', 1999, 60, 1, 1728000000, 4233600001,  90000000, 60000),
                ('c', 'Charlie', 'Other', 2021, 100, 7, NULL, 0, 200000000, 30000),
                ('d', '100%_Real', NULL, 2022, 20, 0, NULL, 0, NULL, NULL);",
        )
        .expect("test schema");
        db
    }

    fn matches(db: &Connection, rules: &SmartPlaylist) -> Vec<String> {
        let compiled = compile(rules, NOW).expect("valid rules");
        db.prepare(&compiled.sql)
            .expect("generated SQL is valid")
            .query_map(params_from_iter(&compiled.parameters), |row| row.get(0))
            .expect("query with bound inputs")
            .collect::<rusqlite::Result<_>>()
            .expect("track IDs")
    }

    fn compare_rule(column: RuleColumn, test: Comparison) -> Rule {
        Rule::Compare { column, test }
    }

    #[test]
    fn nested_groups_bind_literal_text_and_rating_stars() {
        let db = library();
        let playlist = SmartPlaylist {
            rule: Rule::Group {
                mode: Match::All,
                rules: vec![
                    Rule::Group {
                        mode: Match::Any,
                        rules: vec![
                            compare_rule(
                                RuleColumn::Artist,
                                Comparison::Contains {
                                    value: "night".into(),
                                },
                            ),
                            compare_rule(
                                RuleColumn::Title,
                                Comparison::StartsWith {
                                    value: "100%_".into(),
                                },
                            ),
                        ],
                    },
                    compare_rule(RuleColumn::Rating, Comparison::GreaterThan { value: 3.0 }),
                ],
            },
            order: SelectionOrder::HighestRated,
            limit: None,
            live: true,
        };
        assert_eq!(matches(&db, &playlist), ["a"]);

        let hostile = "%' OR 1=1 --";
        let adversarial = SmartPlaylist {
            rule: compare_rule(
                RuleColumn::Title,
                Comparison::Contains {
                    value: hostile.into(),
                },
            ),
            ..playlist
        };
        let compiled = compile(&adversarial, NOW).expect("literal text is valid");
        assert!(!compiled.sql.contains(hostile));
        assert_eq!(compiled.parameters, [Value::Text(hostile.into())]);
        assert!(matches(&db, &adversarial).is_empty());
    }

    #[test]
    fn ranked_prefix_cannot_exceed_runtime_or_size() {
        let db = library();
        let mut playlist = SmartPlaylist {
            rule: Rule::Group {
                mode: Match::All,
                rules: vec![],
            },
            order: SelectionOrder::MostPlayed,
            limit: Some(Limit::Minutes(1.5)),
            live: false,
        };
        assert_eq!(matches(&db, &playlist), ["a"]);
        playlist.limit = Some(Limit::Gigabytes(0.40));
        assert_eq!(matches(&db, &playlist), ["a", "c"]);
        playlist.limit = Some(Limit::Items(1));
        assert_eq!(matches(&db, &playlist), ["a"]);
        playlist.order = SelectionOrder::LeastRecentlyPlayed;
        playlist.limit = None;
        assert_eq!(matches(&db, &playlist), ["c", "d", "b", "a"]);
    }

    #[test]
    fn defaults_filter_and_sort_by_real_activity() {
        let db = library();
        let [recent, played, recent_plays, rated] = built_ins();
        assert_eq!(matches(&db, &recent.1), ["b", "a"]);
        assert_eq!(matches(&db, &played.1), ["a", "c", "b"]);
        assert_eq!(matches(&db, &recent_plays.1), ["a", "b"]);
        assert_eq!(matches(&db, &rated.1), ["c", "a"]);
    }

    #[test]
    fn invalid_comparisons_and_bounds_are_rejected() {
        let mut playlist = SmartPlaylist {
            rule: compare_rule(RuleColumn::Year, Comparison::InLastDays { days: 1 }),
            order: SelectionOrder::Name,
            limit: None,
            live: true,
        };
        assert!(matches!(
            compile(&playlist, NOW),
            Err(RuleError::InvalidComparison)
        ));
        playlist.rule = compare_rule(
            RuleColumn::Year,
            Comparison::InRange {
                lower: 2023.0,
                upper: 2020.0,
            },
        );
        assert!(matches!(
            compile(&playlist, NOW),
            Err(RuleError::InvalidComparison)
        ));
        playlist.rule = Rule::Group {
            mode: Match::Any,
            rules: vec![],
        };
        assert!(matches(&library(), &playlist).is_empty());
        playlist.limit = Some(Limit::Gigabytes(f64::INFINITY));
        assert!(matches!(
            compile(&playlist, NOW),
            Err(RuleError::InvalidLimit)
        ));
    }
}
