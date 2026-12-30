//! What a game is made of, and the registry that gives every field one name, type and meaning.

use crate::{Error, Move, Result, wire::INT_LIMIT};
use std::borrow::Cow;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Int(i64),
    Text(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Int,
    Text,
    /// Packed by [`Date`].
    Date,
    /// Seconds since 1970-01-01 UTC.
    Instant,
    /// 1 White won, 2 Black won, 3 draw. Unknown is absent.
    Result,
}

/// Registered fields. If a game has one of these facts, it goes here and nowhere else.
pub const REGISTRY: &[(&str, Kind)] = &[
    ("event", Kind::Text),
    ("site", Kind::Text),
    ("date", Kind::Date),
    ("start_time", Kind::Instant),
    ("round", Kind::Text),
    ("board", Kind::Int),
    ("white.name", Kind::Text),
    ("black.name", Kind::Text),
    ("result", Kind::Result),
    ("white.title", Kind::Text),
    ("black.title", Kind::Text),
    ("white.rating", Kind::Int),
    ("black.rating", Kind::Int),
    ("white.team", Kind::Text),
    ("black.team", Kind::Text),
    ("white.fide_id", Kind::Int),
    ("black.fide_id", Kind::Int),
    ("eco", Kind::Text),
    ("opening", Kind::Text),
    // Seconds. Anything richer than base+increment goes in `time_control`.
    ("time.base", Kind::Int),
    ("time.increment", Kind::Int),
    ("time_control", Kind::Text),
    ("termination", Kind::Text),
    ("annotator", Kind::Text),
    ("variant", Kind::Text),
    // FEN. Absent means the standard position.
    ("start_position", Kind::Text),
];

/// Names used by sections that are not plain fields.
pub(crate) const RESERVED: &[&str] = &["plies", "moves", "clock", "eval", "notes", "source"];

pub fn kind_of(name: &str) -> Option<Kind> {
    REGISTRY.iter().find(|f| f.0 == name).map(|f| f.1)
}

/// Checks one field against the registry. Private names are `pgn.<Tag>` or start with a reversed
/// domain, like `org.lichess.white.rating_diff`.
pub fn validate(name: &str, value: &Value) -> Result<()> {
    let bad = |why: &str| Err(Error::Invalid(format!("field {name:?}: {why}")));
    if let Value::Int(v) = value
        && v.abs() >= INT_LIMIT
    {
        return bad("number out of range");
    }
    match (kind_of(name), value) {
        (Some(Kind::Text), Value::Text(_)) | (Some(Kind::Int | Kind::Instant), Value::Int(_)) => Ok(()),
        (Some(Kind::Date), Value::Int(v)) if Date::unpack(*v).is_some() => Ok(()),
        (Some(Kind::Result), Value::Int(1..=3)) => Ok(()),
        (Some(k), _) => bad(&format!("expected {k:?}")),
        (None, _) if RESERVED.contains(&name) => bad("reserved name"),
        (None, _) => {
            let private = name.strip_prefix("pgn.").is_some_and(|t| !t.is_empty())
                || (name.split('.').count() >= 3
                    && !name.starts_with("white.")
                    && !name.starts_with("black.")
                    && name.split('.').all(|p| {
                        !p.is_empty() && p.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
                    }));
            if private { Ok(()) } else { bad("not registered; private fields need a reversed domain") }
        }
    }
}

/// A date whose month or day may be unknown (0).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Date {
    pub year: u16,
    pub month: u8,
    pub day: u8,
}
impl Date {
    /// Sorts in calendar order.
    pub fn pack(self) -> i64 {
        self.year as i64 * 512 + self.month as i64 * 32 + self.day as i64
    }
    pub fn unpack(v: i64) -> Option<Date> {
        let d = Date { year: u16::try_from(v >> 9).ok()?, month: (v >> 5 & 15) as u8, day: (v & 31) as u8 };
        (d.year <= 9999 && d.month <= 12 && (d.month > 0 || d.day == 0)).then_some(d)
    }
}

/// Evaluations are centipawns for White. Mate in n is `MATE - n`, or `n - MATE` for Black.
pub const MATE: i32 = 1_000_000;

/// One step of the annotated game, in reading order.
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    /// Advance this many moves of the main line.
    Main(u32),
    /// A move inside a variation.
    Move(Move),
    Comment(String),
    /// Numeric annotation glyph: 1 is `!`, 2 is `?`, and so on.
    Nag(u8),
    /// Start a variation that replaces the last move.
    Open,
    Close,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Game {
    pub fields: Vec<(Cow<'static, str>, Value)>,
    /// The main line.
    pub moves: Vec<Move>,
    /// Milliseconds left after each move. Empty, or one entry per move.
    pub clock: Vec<Option<i32>>,
    /// See [`MATE`]. Empty, or one entry per move.
    pub eval: Vec<Option<i32>>,
    /// Comments, glyphs and variations. Empty when there are none.
    pub notes: Vec<Item>,
    /// Original PGN bytes, kept in exact mode when exporting would not reproduce them.
    pub source: Option<Vec<u8>>,
}

impl Game {
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.fields.iter().find(|f| f.0 == name).map(|f| &f.1)
    }
    pub fn int(&self, name: &str) -> Option<i64> {
        if let Some(Value::Int(v)) = self.get(name) { Some(*v) } else { None }
    }
    pub fn text(&self, name: &str) -> Option<&str> {
        if let Some(Value::Text(v)) = self.get(name) { Some(v) } else { None }
    }
    pub fn set(&mut self, name: impl Into<Cow<'static, str>>, value: Value) {
        self.fields.push((name.into(), value));
    }
    /// The rules every stored game follows. Legality of the moves is checked by [`crate::pgn::check_legal`].
    pub fn validate(&self) -> Result<()> {
        for (i, (name, value)) in self.fields.iter().enumerate() {
            validate(name, value)?;
            if self.fields[..i].iter().any(|f| f.0 == *name) {
                return Err(Error::Invalid(format!("field {name:?} appears twice")));
            }
        }
        for s in [&self.clock, &self.eval] {
            if !s.is_empty() && s.len() != self.moves.len() {
                return Err(Error::Invalid("clock and eval need one entry per move".into()));
            }
        }
        let (mut depth, mut main) = (0u32, 0u64);
        for item in &self.notes {
            match item {
                Item::Main(n) if depth == 0 => main += *n as u64,
                Item::Main(_) => return Err(Error::Invalid("main line inside a variation".into())),
                Item::Move(_) if depth == 0 => return Err(Error::Invalid("variation move outside a variation".into())),
                Item::Open if main == 0 => return Err(Error::Invalid("variation before the first move".into())),
                Item::Open => depth += 1,
                Item::Close => depth = depth.checked_sub(1).ok_or_else(|| Error::Invalid("variation closed twice".into()))?,
                _ => {}
            }
        }
        if depth > 0 || main > self.moves.len() as u64 {
            return Err(Error::Invalid("notes do not match the moves".into()));
        }
        Ok(())
    }
}
