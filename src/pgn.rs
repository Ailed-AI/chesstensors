//! Reading and writing PGN.

use crate::fields::{Date, Kind, MATE, kind_of};
use crate::{Error, Game, Item, Move, Result, Value};
use cozy_chess::{Board, Color, Move as Legal, Piece, Square, util};
use rayon::prelude::*;
use std::borrow::Cow;
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

// ---------------------------------------------------------------- splitting

/// Splits a PGN stream into games without holding the whole file.
///
/// A `[` starts a new game only outside comments. If a comment is never closed, looking ahead to
/// the next brace tells a tag-like line inside a comment from the start of the next game.
pub struct RawGames<R> {
    input: R,
    ahead: VecDeque<Vec<u8>>,
    line: u64,
}
pub struct RawGame {
    /// Line of the file where the game starts, from 1.
    pub line: u64,
    pub bytes: Vec<u8>,
}
/// How far to look for the end of a suspicious comment.
const LOOK_AHEAD: usize = 1 << 20;

fn is_tag(line: &[u8]) -> bool {
    let Some(rest) = line.strip_prefix(b"[") else { return false };
    let name = rest.iter().take_while(|b| b.is_ascii_alphanumeric() || **b == b'_').count();
    name > 0 && rest[name..].trim_ascii_start().first() == Some(&b'"')
}
fn is_result(token: &[u8]) -> bool {
    matches!(token, b"1-0" | b"0-1" | b"1/2-1/2" | b"*")
}

impl<R: BufRead> RawGames<R> {
    pub fn new(input: R) -> Self {
        RawGames { input, ahead: VecDeque::new(), line: 0 }
    }
    fn read(&mut self) -> std::io::Result<Vec<u8>> {
        let mut l = vec![];
        self.input.read_until(b'\n', &mut l)?;
        Ok(l)
    }
    fn next_line(&mut self) -> std::io::Result<Vec<u8>> {
        match self.ahead.pop_front() {
            Some(l) => Ok(l),
            None => self.read(),
        }
    }
    /// Is the next brace after this point a closing one?
    fn comment_closes(&mut self) -> std::io::Result<bool> {
        let (mut i, mut seen) = (0, 0);
        while seen < LOOK_AHEAD {
            if i == self.ahead.len() {
                let l = self.read()?;
                if l.is_empty() {
                    return Ok(false);
                }
                self.ahead.push_back(l);
            }
            let l = &self.ahead[i];
            if !is_tag(l)
                && let Some(b) = l.iter().find(|b| matches!(b, b'{' | b'}'))
            {
                return Ok(*b == b'}');
            }
            seen += l.len();
            i += 1;
        }
        Ok(false)
    }
    fn game(&mut self) -> std::io::Result<Option<RawGame>> {
        let (mut bytes, mut start) = (vec![], self.line + 1);
        let (mut tags, mut moves, mut comment, mut blank, mut ended) = (false, false, false, true, false);
        loop {
            let l = self.next_line()?;
            if l.is_empty() {
                return Ok((!bytes.is_empty()).then_some(RawGame { line: start, bytes }));
            }
            let body = l.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&l);
            let empty = body.trim_ascii().is_empty();
            let new_game = if comment {
                blank && is_tag(body) && !self.comment_closes()?
            } else {
                !empty && (ended || (body[0] == b'[' && (moves || (tags && blank))))
            };
            if new_game {
                self.ahead.push_front(l);
                return Ok(Some(RawGame { line: start, bytes }));
            }
            self.line += 1;
            if empty {
                blank = true;
            } else {
                if !tags && !moves {
                    start = self.line;
                }
                if !comment && body[0] == b'[' {
                    tags = true;
                } else if comment || body[0] != b'%' {
                    moves = true;
                    let mut last = 0;
                    for (i, b) in body.iter().enumerate() {
                        match b {
                            b'}' if comment => (comment, last) = (false, i + 1),
                            b'{' if !comment => comment = true,
                            b';' if !comment => {
                                last = body.len();
                                break;
                            }
                            _ => {}
                        }
                    }
                    let tail = body[last..].trim_ascii();
                    ended = !comment && is_result(tail.rsplit(|b| b.is_ascii_whitespace()).next().unwrap_or(tail));
                }
                blank = false;
            }
            bytes.extend(l);
        }
    }
}
impl<R: BufRead> Iterator for RawGames<R> {
    type Item = std::io::Result<RawGame>;
    fn next(&mut self) -> Option<Self::Item> {
        self.game().transpose()
    }
}

// ---------------------------------------------------------------- positions and moves

/// Reads a FEN, including Chess960 castling rights written as KQkq or as rook files.
pub fn parse_position(fen: &str) -> Result<Board> {
    if let Ok(b) = Board::from_fen(fen, false).or_else(|_| Board::from_fen(fen, true)) {
        return Ok(b);
    }
    let bad = || Error::Invalid(format!("position {fen:?}"));
    // KQkq means "the outermost rook" when the rooks are not at home.
    let mut part: Vec<String> = fen.split_whitespace().map(str::to_owned).collect();
    part.extend(["w", "-", "-", "0", "1"].iter().skip(part.len().saturating_sub(1)).map(|s| s.to_string()));
    let rows: Vec<&str> = part[0].split('/').collect();
    let mut rights = String::new();
    for c in part[2].chars() {
        let row = rows.get(if c.is_ascii_uppercase() { 7 } else { 0 }).ok_or_else(bad)?;
        let squares: String = row.chars().map(|p| p.to_digit(10).map_or(p.to_string(), |n| " ".repeat(n as usize))).collect();
        let (king, rook) = if c.is_ascii_uppercase() { ('K', 'R') } else { ('k', 'r') };
        let file = match c.to_ascii_uppercase() {
            'K' => squares.rfind(rook).filter(|r| Some(*r) > squares.find(king)),
            'Q' => squares.find(rook).filter(|r| Some(*r) < squares.find(king)),
            _ => {
                rights.push(c);
                continue;
            }
        };
        let f = (b'a' + file.ok_or_else(bad)? as u8) as char;
        rights.push(if c.is_ascii_uppercase() { f.to_ascii_uppercase() } else { f });
    }
    part[2] = rights;
    Board::from_fen(&part.join(" "), true).map_err(|_| bad())
}

fn store(b: &Board, m: Legal) -> Move {
    let castling = b.color_on(m.to) == Some(b.side_to_move());
    Move::new(m.from as u8, m.to as u8, m.promotion.map_or(0, |p| p as u8), castling)
}
/// The legal move for a stored one, if it is legal here.
fn legal(b: &Board, m: Move) -> Option<Legal> {
    let promotion = match m.promotion() {
        0 => None,
        p @ 1..=4 => Some(Piece::index(p as usize)),
        _ => return None,
    };
    let l = Legal { from: Square::index(m.from() as usize), to: Square::index(m.to() as usize), promotion };
    (b.is_legal(l) && store(b, l) == m).then_some(l)
}
pub(crate) fn play(b: &Board, m: Move) -> Result<Board> {
    let bad = || Error::Invalid(format!("illegal move {}{}", Square::index(m.from() as usize), Square::index(m.to() as usize)));
    if m == Move::NULL {
        return b.null_move().ok_or_else(bad);
    }
    let mut n = b.clone();
    n.play_unchecked(legal(b, m).ok_or_else(bad)?);
    Ok(n)
}
pub(crate) fn start(g: &Game) -> Result<Board> {
    g.text("start_position").map_or_else(|| Ok(Board::default()), parse_position)
}

/// Where a legal en passant capture would land. The board itself remembers every double step.
pub(crate) fn en_passant(b: &Board) -> Option<Square> {
    let to = Square::new(b.en_passant()?, cozy_chess::Rank::Sixth.relative_to(b.side_to_move()));
    let pawns = b.pieces(Piece::Pawn);
    b.generate_moves(|set| pawns.has(set.from) && set.to.has(to)).then_some(to)
}

/// Checks that every move, variations included, is legal.
pub fn check_legal(g: &Game) -> Result<()> {
    walk(g, &mut |_, _| Ok(()))
}

enum Step<'a> {
    /// A move, the position before it, and its index if it belongs to the main line.
    Move(&'a Board, Move, Option<usize>),
    Item(&'a Item),
}
#[derive(Clone)]
struct Cursor {
    now: Board,
    before: Board,
    /// Half-moves since move 1 of White.
    ply: usize,
}
type Visit<'a> = &'a mut dyn FnMut(Step, usize) -> Result<()>;
impl Cursor {
    fn step(&mut self, m: Move, main: Option<usize>, visit: Visit) -> Result<()> {
        let next = play(&self.now, m)?;
        visit(Step::Move(&self.now, m, main), self.ply)?;
        self.before = std::mem::replace(&mut self.now, next);
        self.ply += 1;
        Ok(())
    }
}
/// Visits the game in reading order.
fn walk(g: &Game, visit: Visit) -> Result<()> {
    let now = start(g)?;
    let ply = (now.fullmove_number() as usize).saturating_sub(1) * 2 + (now.side_to_move() == Color::Black) as usize;
    let mut at = Cursor { before: now.clone(), now, ply };
    let (mut main, mut stack) = (0..g.moves.len(), vec![]);
    for item in &g.notes {
        match item {
            Item::Main(n) => {
                for i in main.by_ref().take(*n as usize) {
                    at.step(g.moves[i], Some(i), visit)?;
                }
            }
            Item::Move(m) => at.step(*m, None, visit)?,
            _ => visit(Step::Item(item), at.ply)?,
        }
        match item {
            Item::Open => {
                stack.push(at.clone());
                at.now = at.before.clone();
                at.ply = at.ply.saturating_sub(1);
            }
            Item::Close => at = stack.pop().ok_or_else(|| Error::Invalid("variation closed twice".into()))?,
            _ => {}
        }
    }
    main.try_for_each(|i| at.step(g.moves[i], Some(i), visit))
}

// ---------------------------------------------------------------- tags

/// PGN tags and their fields. Tags that need more than a rename are handled in `typed`.
const TAGS: &[(&str, &str)] = &[
    ("Event", "event"),
    ("Site", "site"),
    ("Date", "date"),
    ("Round", "round"),
    ("White", "white.name"),
    ("Black", "black.name"),
    ("Result", "result"),
    ("Board", "board"),
    ("WhiteTitle", "white.title"),
    ("BlackTitle", "black.title"),
    ("WhiteElo", "white.rating"),
    ("BlackElo", "black.rating"),
    ("WhiteTeam", "white.team"),
    ("BlackTeam", "black.team"),
    ("WhiteFideId", "white.fide_id"),
    ("BlackFideId", "black.fide_id"),
    ("WhiteRatingDiff", "org.lichess.white.rating_diff"),
    ("BlackRatingDiff", "org.lichess.black.rating_diff"),
    ("Variant", "variant"),
    ("FEN", "start_position"),
    ("ECO", "eco"),
    ("Opening", "opening"),
    ("TimeControl", "time_control"),
    ("Termination", "termination"),
    ("Annotator", "annotator"),
];
const ROSTER: [(&str, &str); 7] =
    [("Event", "?"), ("Site", "?"), ("Date", "????.??.??"), ("Round", "?"), ("White", "?"), ("Black", "?"), ("Result", "*")];
/// Tag order of the original, then its trailing newlines unless they are the usual two. Kept in exact mode.
/// A leading comma means that Black's move number is not repeated after a comment, as in older Lichess files.
pub(crate) const LAYOUT: &str = "pgn.layout";
/// Why a game could not be read, kept in exact mode.
const FAILURE: &str = "pgn.error";
/// Movetext result, when it contradicts the Result tag.
const TERMINATOR: &str = "pgn.terminator";
const RESULTS: [&str; 4] = ["*", "1-0", "0-1", "1/2-1/2"];

fn parse_date(s: &str) -> Option<Date> {
    let mut p = s.split('.');
    let mut part = || {
        let x = p.next()?;
        if x.bytes().all(|b| b == b'?') { Some(0) } else { x.parse::<u16>().ok() }
    };
    let d = Date { year: part()?, month: part()? as u8, day: part()? as u8 };
    (Date::unpack(d.pack()) == Some(d) && d.year > 0).then_some(d)
}
fn show_date(d: Date) -> String {
    let two = |v: u8| if v == 0 { "??".to_owned() } else { format!("{v:02}") };
    format!("{:04}.{}.{}", d.year, two(d.month), two(d.day))
}
/// Days since 1970-01-01 (proleptic Gregorian), and back. Standard civil-calendar arithmetic.
pub(crate) fn days(d: Date) -> i64 {
    let y = d.year as i64 - (d.month <= 2) as i64;
    let doy = (153 * ((d.month as i64 + 9) % 12) + 2) / 5 + d.day as i64 - 1;
    y * 365 + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) + doy - 719_468
}
/// Such as `2018-05-31T22:00:02Z`.
pub(crate) fn show_instant(secs: i64) -> String {
    let d = civil(secs.div_euclid(86_400)).unwrap_or(Date { year: 0, month: 0, day: 0 });
    format!("{:04}-{:02}-{:02}T{}Z", d.year, d.month, d.day, show_time(secs.rem_euclid(86_400)))
}
fn civil(days: i64) -> Option<Date> {
    let z = days + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = u16::try_from(yoe + era * 400 + (month <= 2) as i64).ok()?;
    Some(Date { year, month: month as u8, day: (doy - (153 * mp + 2) / 5 + 1) as u8 })
}
fn show_time(secs: i64) -> String {
    format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}
pub(crate) fn parse_time(s: &str) -> Option<i64> {
    let v = s.split(':').try_fold(0i64, |t, p| Some(t.checked_mul(60)? + p.parse::<u16>().ok()? as i64))?;
    (v < 86_400 && show_time(v) == s).then_some(v)
}

pub(crate) fn untyped(name: &str, v: &Value) -> String {
    match (kind_of(name), v) {
        (_, Value::Text(s)) => s.clone(),
        (Some(Kind::Date), Value::Int(v)) => Date::unpack(*v).map_or_else(|| "????.??.??".into(), show_date),
        (Some(Kind::Result), Value::Int(v)) => RESULTS.get(*v as usize).unwrap_or(&"*").to_string(),
        (_, Value::Int(v)) if name.ends_with("rating_diff") => format!("{v:+}"),
        (_, Value::Int(v)) => v.to_string(),
    }
}
/// The typed value of a tag, if turning it back into text gives the same text.
fn typed(name: &str, s: &str) -> Option<Value> {
    let v = match kind_of(name) {
        Some(Kind::Text) => Value::Text(s.to_owned()),
        Some(Kind::Date) => Value::Int(parse_date(s)?.pack()),
        Some(Kind::Result) => Value::Int(RESULTS.iter().position(|r| *r == s).filter(|r| *r > 0)? as i64),
        _ => Value::Int(s.parse().ok()?),
    };
    (untyped(name, &v) == s && crate::fields::validate(name, &v).is_ok()).then_some(v)
}

fn set_tags(g: &mut Game, tags: Vec<(String, String)>) -> Result<()> {
    let find = |n: &str| tags.iter().find(|t| t.0 == n).map(|t| t.1.as_str());
    let started =
        find("UTCDate").and_then(parse_date).filter(|d| d.day > 0 && civil(days(*d)) == Some(*d)).zip(find("UTCTime").and_then(parse_time));
    if let Some((d, t)) = started {
        g.set("start_time", Value::Int(days(d) * 86_400 + t));
    }
    let clock =
        find("TimeControl").and_then(|s| s.split_once('+')).and_then(|(b, i)| Some((b.parse::<u32>().ok()?, i.parse::<u32>().ok()?)));
    let clock = clock.filter(|(b, i)| find("TimeControl") == Some(&format!("{b}+{i}")));
    if let Some((base, increment)) = clock {
        g.set("time.base", Value::Int(base.into()));
        g.set("time.increment", Value::Int(increment.into()));
    }
    for (i, (tag, text)) in tags.iter().enumerate() {
        match tags[..i].iter().find(|t| t.0 == *tag) {
            // Lichess studies repeat FEN. Harmless while both agree.
            Some(t) if t.1 == *text => continue,
            Some(_) => return Err(Error::Invalid(format!("tag {tag} has two values"))),
            None => {}
        }
        let skip = match tag.as_str() {
            "UTCDate" | "UTCTime" => started.is_some(),
            "TimeControl" => clock.is_some(),
            "SetUp" => text == "1" && find("FEN").is_some() || text == "0",
            _ => ROSTER.iter().any(|(n, unknown)| n == tag && unknown == text) || (text == "?" && TAGS.iter().any(|t| t.0 == tag)),
        };
        if skip {
            continue;
        }
        match TAGS.iter().find(|t| t.0 == tag).and_then(|(_, name)| Some((*name, typed(name, text)?))) {
            Some((name, v)) => g.set(name, v),
            None => g.set(format!("pgn.{tag}"), Value::Text(text.clone())),
        }
    }
    Ok(())
}
/// Text of a tag as PGN shows it, or `None` if the game does not have it.
fn tag_text(g: &Game, tag: &str) -> Option<String> {
    if let Some(v) = g.text(&format!("pgn.{tag}")) {
        return Some(v.to_owned());
    }
    match tag {
        "UTCDate" => Some(show_date(civil(g.int("start_time")?.div_euclid(86_400))?)),
        "UTCTime" => Some(show_time(g.int("start_time")?.rem_euclid(86_400))),
        "SetUp" => g.get("start_position").map(|_| "1".to_owned()),
        "TimeControl" if g.get("time.base").is_some() => Some(format!("{}+{}", g.int("time.base")?, g.int("time.increment").unwrap_or(0))),
        _ => {
            let name = TAGS.iter().find(|t| t.0 == tag)?.1;
            g.get(name).map(|v| untyped(name, v))
        }
    }
}

// ---------------------------------------------------------------- comments

fn show_clock(ms: i32) -> String {
    let (s, ms) = (ms / 1000, ms % 1000);
    let mut o = format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60);
    if ms > 0 {
        o += format!(".{ms:03}").trim_end_matches('0');
    }
    o
}
fn parse_clock(s: &str) -> Option<i32> {
    let (whole, fraction) = s.split_once('.').unwrap_or((s, ""));
    let secs = whole.split(':').try_fold(0i32, |t, p| t.checked_mul(60)?.checked_add(p.parse::<u16>().ok()?.into()))?;
    let ms: i32 = if fraction.is_empty() { 0 } else { format!("{fraction:0<3}").parse().ok()? };
    let v = secs.checked_mul(1000)?.checked_add(ms)?;
    (show_clock(v) == s).then_some(v)
}
fn show_eval(v: i32) -> String {
    let (sign, a) = (if v < 0 { "-" } else { "" }, v.unsigned_abs());
    if a > MATE as u32 / 2 {
        return format!("#{sign}{}", MATE as u32 - a.min(MATE as u32));
    }
    match a % 100 {
        c if c % 10 == 0 => format!("{sign}{}.{}", a / 100, c / 10),
        c => format!("{sign}{}.{c:02}", a / 100),
    }
}
fn parse_eval(s: &str) -> Option<i32> {
    let v = if let Some(m) = s.strip_prefix('#') {
        let n = m.trim_start_matches('-').parse::<u16>().ok()? as i32;
        if m.starts_with('-') { n - MATE } else { MATE - n }
    } else {
        (s.parse::<f64>().ok().filter(|v| v.abs() < 1000.0)? * 100.0).round() as i32
    };
    (show_eval(v) == s).then_some(v)
}
/// Takes `[%name value]` out of a comment, if the value is one we can store without loss.
fn extract(text: &mut String, name: &str, parse: fn(&str) -> Option<i32>) -> Option<i32> {
    let a = text.find(&format!("[%{name} "))?;
    let len = text[a..].find(']')?;
    let v = parse(&text[a + name.len() + 3..a + len])?;
    text.replace_range(a..=a + len, "");
    Some(v)
}

// ---------------------------------------------------------------- parsing

/// PGN is officially Latin-1 and in practice UTF-8.
fn decode(b: &[u8]) -> Cow<'_, str> {
    std::str::from_utf8(b).map_or_else(|_| b.iter().map(|b| *b as char).collect::<String>().into(), Cow::Borrowed)
}
const GLYPHS: [&str; 6] = ["!", "?", "!!", "??", "!?", "?!"];

struct Parser {
    game: Game,
    at: Cursor,
    stack: Vec<Cursor>,
    /// Main-line moves since the last note.
    run: u32,
}
impl Parser {
    fn note(&mut self, item: Item) {
        if self.run > 0 {
            self.game.notes.push(Item::Main(std::mem::take(&mut self.run)));
        }
        self.game.notes.push(item);
    }
    fn san(&mut self, san: &str) -> Result<()> {
        let m = match san {
            "--" | "Z0" => Move::NULL,
            _ => {
                let san = if san.starts_with("0-0") { Cow::Owned(san.replace('0', "O")) } else { Cow::Borrowed(san) };
                let m = util::parse_san_move(&self.at.now, &san)
                    .map_err(|_| Error::Invalid(format!("move {san:?} at ply {}", self.game.moves.len() + 1)))?;
                store(&self.at.now, m)
            }
        };
        let main = self.stack.is_empty();
        self.at.step(m, None, &mut |_, _| Ok(()))?;
        if main {
            self.game.moves.push(m);
            self.run += 1;
        } else {
            self.game.notes.push(Item::Move(m));
        }
        Ok(())
    }
    fn comment(&mut self, raw: &[u8]) {
        // The same comment must not differ because a file was saved on Windows.
        let mut text = decode(raw).replace("\r\n", "\n");
        if self.stack.is_empty()
            && let Some(last) = self.game.moves.len().checked_sub(1)
        {
            for (name, parse, series) in
                [("clk", parse_clock as fn(&str) -> Option<i32>, &mut self.game.clock), ("eval", parse_eval, &mut self.game.eval)]
            {
                if series.len() <= last
                    && let Some(v) = extract(&mut text, name, parse)
                {
                    series.resize(last, None);
                    series.push(Some(v));
                }
            }
        }
        let text = text.trim();
        if !text.is_empty() {
            self.note(Item::Comment(text.to_owned()));
        }
    }
}

fn parse_tags(b: &[u8]) -> Result<(Vec<(String, String)>, usize)> {
    let (mut tags, mut i) = (vec![], 0);
    loop {
        while b.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        let line_start = i == 0 || b[i - 1] == b'\n';
        if b.get(i) == Some(&b'%') && line_start {
            i = b[i..].iter().position(|c| *c == b'\n').map_or(b.len(), |n| i + n);
            continue;
        }
        if b.get(i) != Some(&b'[') {
            return Ok((tags, i));
        }
        let bad = || Error::Invalid("malformed tag".into());
        let line = &b[i + 1..];
        let line = &line[..line.iter().position(|c| *c == b'\n').unwrap_or(line.len())];
        let quote = line.iter().position(|c| *c == b'"').ok_or_else(bad)?;
        let name = std::str::from_utf8(line[..quote].trim_ascii())
            .ok()
            .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
            .ok_or_else(bad)?;
        // A quote ends the value only when the bracket follows: many files forget to escape quotes.
        let (mut value, mut j) = (vec![], quote + 1);
        loop {
            match line.get(j).ok_or_else(bad)? {
                b'\\' if matches!(line.get(j + 1), Some(b'"' | b'\\')) => {
                    value.push(line[j + 1]);
                    j += 1;
                }
                b'"' if line[j + 1..].trim_ascii_start().first() == Some(&b']') => break,
                c => value.push(*c),
            }
            j += 1;
        }
        tags.push((name.to_owned(), decode(&value).into_owned()));
        i += 1 + j + line[j..].iter().position(|c| *c == b']').ok_or_else(bad)? + 1;
    }
}

/// Parses one game. With `exact`, a game that would not export to the same bytes keeps them.
pub fn parse(raw: &[u8], exact: bool) -> Result<Game> {
    let b = raw.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(raw);
    let (tags, mut i) = parse_tags(b)?;
    let mut game = Game::default();
    let layout = tags.iter().map(|t| t.0.as_str()).collect::<Vec<_>>().join(",");
    set_tags(&mut game, tags)?;
    if let Some(v) = game.text("variant")
        && !["standard", "chess", "from position", "chess960", "chess 960", "fischerandom", "fischerrandom"]
            .contains(&v.to_lowercase().as_str())
    {
        return Err(Error::Unsupported(format!("variant {v:?}")));
    }
    let now = start(&game)?;
    let mut p = Parser { game, at: Cursor { before: now.clone(), now, ply: 0 }, stack: vec![], run: 0 };
    let mut end = None;
    while let Some(&c) = b.get(i) {
        let rest = &b[i..];
        let until = |stop: &dyn Fn(u8) -> bool| rest.iter().position(|c| stop(*c)).unwrap_or(rest.len());
        i += match c {
            _ if c.is_ascii_whitespace() || c == b'.' => 1,
            b'%' if i == 0 || b[i - 1] == b'\n' => until(&|c| c == b'\n'),
            _ if end.is_some() => return Err(Error::Invalid("text after the result".into())),
            b'{' => {
                let n = until(&|c| c == b'}');
                if n == rest.len() {
                    return Err(Error::Invalid("comment never closed".into()));
                }
                p.comment(&rest[1..n]);
                n + 1
            }
            b';' => {
                let n = until(&|c| c == b'\n');
                p.comment(&rest[1..n]);
                n
            }
            b'(' => {
                if p.game.moves.is_empty() {
                    return Err(Error::Invalid("variation before the first move".into()));
                }
                p.note(Item::Open);
                p.stack.push(p.at.clone());
                p.at.now = p.at.before.clone();
                1
            }
            b')' => {
                p.at = p.stack.pop().ok_or_else(|| Error::Invalid("variation closed twice".into()))?;
                p.note(Item::Close);
                1
            }
            b'$' => {
                let n = 1 + rest[1..].iter().take_while(|c| c.is_ascii_digit()).count();
                p.note(Item::Nag(decode(&rest[1..n]).parse().map_err(|_| Error::Invalid("annotation glyph".into()))?));
                n
            }
            b'!' | b'?' => {
                let n = until(&|c| c != b'!' && c != b'?');
                let g = GLYPHS.iter().position(|g| g.as_bytes() == &rest[..n]).ok_or_else(|| Error::Invalid("annotation glyph".into()))?;
                p.note(Item::Nag(g as u8 + 1));
                n
            }
            _ => {
                let n = until(&|c| c.is_ascii_whitespace() || b"(){};$!?".contains(&c));
                let word = &rest[..n];
                if is_result(word) {
                    if !p.stack.is_empty() {
                        n
                    } else {
                        end = Some(decode(word).into_owned());
                        n
                    }
                } else if c.is_ascii_digit() && !word.starts_with(b"0-0") {
                    // A move number, possibly glued to the move: "12.Nf3".
                    let k = word.iter().take_while(|c| c.is_ascii_digit()).count();
                    if k == n || word[k] == b'.' { k } else { return Err(Error::Invalid(format!("unexpected {:?}", decode(word)))) }
                } else {
                    p.san(&decode(word))?;
                    n
                }
            }
        }
        .max(1);
    }
    if !p.stack.is_empty() {
        return Err(Error::Invalid("variation never closed".into()));
    }
    let mut g = p.game;
    for s in [&mut g.clock, &mut g.eval] {
        if !s.is_empty() {
            s.resize(g.moves.len(), None);
        }
    }
    let shown = tag_text(&g, "Result").unwrap_or_else(|| "*".into());
    match end {
        Some(end) if end == shown => {}
        // The movetext knows something the tag does not say.
        Some(end) if g.get("result").is_none() && !layout.split(',').any(|t| t == "Result") => match typed("result", &end) {
            Some(v) => g.set("result", v),
            None => g.set(TERMINATOR, Value::Text(end)),
        },
        Some(end) => g.set(TERMINATOR, Value::Text(end)),
        None => g.set(TERMINATOR, Value::Text(String::new())),
    }
    if exact {
        let newlines = raw.iter().rev().take_while(|b| **b == b'\n').count();
        let layout = if newlines == 2 { layout } else { format!("{layout}{}", "\n".repeat(newlines + 1)) };
        let same = |g: &Game| to_pgn(g).is_ok_and(|t| t.as_bytes() == raw);
        g.set(LAYOUT, Value::Text(layout.clone()));
        if !same(&g) {
            g.fields.retain(|f| f.0 != LAYOUT);
            g.set(LAYOUT, Value::Text(format!(",{layout}")));
            if !same(&g) {
                g.fields.retain(|f| f.0 != LAYOUT);
                g.set(LAYOUT, Value::Text(layout));
                g.source = Some(raw.to_vec());
            }
        }
    }
    Ok(g)
}

/// For games that change: what exact mode kept no longer describes them.
pub(crate) fn forget_original(g: &mut Game) {
    g.fields.retain(|f| f.0 != LAYOUT);
    g.source = None;
}

/// A game that could not be read, for exact mode: nothing is lost and the reason is recorded.
pub fn unreadable(raw: Vec<u8>, why: &Error) -> Game {
    let mut g = Game { source: Some(raw), ..Game::default() };
    g.set(FAILURE, Value::Text(why.to_string()));
    g
}

// ---------------------------------------------------------------- writing

/// Writes one game. Exact copies are not used here; see [`export`].
pub fn to_pgn(g: &Game) -> Result<String> {
    let mut o = String::with_capacity(1024);
    let mut tag = |name: &str, value: &str| {
        let value =
            if value.contains(['"', '\\']) { Cow::Owned(value.replace('\\', "\\\\").replace('"', "\\\"")) } else { Cow::Borrowed(value) };
        o.extend(["[", name, " \"", &value, "\"]\n"]);
    };
    let unknown = |t: &str| ROSTER.iter().find(|r| r.0 == t).map_or("?", |r| r.1);
    if let Some(layout) = g.text(LAYOUT) {
        for t in layout.trim_end_matches('\n').split(',').filter(|t| !t.is_empty()) {
            tag(t, &tag_text(g, t).unwrap_or_else(|| unknown(t).into()));
        }
    } else {
        for (t, unknown) in ROSTER {
            tag(t, &tag_text(g, t).unwrap_or_else(|| unknown.into()));
        }
        for t in ["UTCDate", "UTCTime", "SetUp"].into_iter().chain(TAGS.iter().map(|t| t.0)).filter(|t| ROSTER.iter().all(|r| r.0 != *t)) {
            if let Some(v) = tag_text(g, t) {
                tag(t, &v);
            }
        }
        for (name, v) in &g.fields {
            let known =
                |n: &str| ROSTER.iter().any(|r| r.0 == n) || TAGS.iter().any(|t| t.0 == n) || ["UTCDate", "UTCTime", "SetUp"].contains(&n);
            if let (Some(t), Value::Text(v)) = (name.strip_prefix("pgn."), v)
                && !known(t)
                && name != TERMINATOR
            {
                tag(t, v);
            }
        }
    }
    if !o.is_empty() {
        o.push('\n');
    }
    let result = g.text(TERMINATOR).map_or_else(|| tag_text(g, "Result").unwrap_or_else(|| "*".into()), str::to_owned);
    // PGN repeats the number of a Black move after anything that is not a move.
    let mut number = true;
    let after_comment = !g.text(LAYOUT).is_some_and(|l| l.starts_with(','));
    // Clock and eval go after the glyphs of their move, so hold them until something else comes.
    let mut held = String::new();
    walk(g, &mut |step, ply| {
        let glyph = if let Step::Item(Item::Nag(n @ 1..=6)) = step { Some(GLYPHS[*n as usize - 1]) } else { None };
        if let Some(glyph) = glyph
            && o.ends_with(' ')
            && o[..o.len() - 1].ends_with(|c: char| c.is_ascii_alphanumeric() || c == '+' || c == '#')
            && !number
        {
            o.pop();
            o += glyph;
            o.push(' ');
            return Ok(());
        }
        if !held.is_empty() {
            o += &std::mem::take(&mut held);
            number |= after_comment;
        }
        match step {
            Step::Move(b, m, main) => {
                if ply.is_multiple_of(2) {
                    let _ = write!(o, "{}. ", ply / 2 + 1);
                } else if number {
                    let _ = write!(o, "{}... ", ply / 2 + 1);
                }
                number = false;
                match legal(b, m) {
                    Some(l) => {
                        let _ = write!(o, "{} ", util::display_san_move(b, l));
                    }
                    None => o += "-- ",
                }
                let at = |s: &[Option<i32>]| main.and_then(|i| s.get(i).copied().flatten());
                let (eval, clock) = (at(&g.eval), at(&g.clock));
                if eval.is_some() || clock.is_some() {
                    held += "{ ";
                    eval.iter().for_each(|v| {
                        let _ = write!(held, "[%eval {}] ", show_eval(*v));
                    });
                    clock.iter().for_each(|v| {
                        let _ = write!(held, "[%clk {}] ", show_clock(*v));
                    });
                    held += "} ";
                }
            }
            Step::Item(Item::Comment(s)) if !s.contains('}') => {
                let _ = write!(o, "{{ {s} }} ");
                number |= after_comment;
            }
            Step::Item(Item::Comment(s)) if !s.contains('\n') => {
                let _ = writeln!(o, "; {s}");
                number |= after_comment;
            }
            Step::Item(Item::Comment(_)) => return Err(Error::Invalid("comment cannot be written in PGN".into())),
            Step::Item(Item::Nag(n)) => {
                let _ = write!(o, "${n} ");
            }
            Step::Item(Item::Open) => {
                o.push('(');
                number = true;
            }
            Step::Item(Item::Close) => {
                o.truncate(o.trim_end_matches(' ').len());
                o += ") ";
                number = true;
            }
            Step::Item(_) => {}
        }
        Ok(())
    })?;
    o += &held;
    o += &result;
    // One newline more than needed marks "not the usual two", so that zero can be told apart.
    let marks = g.text(LAYOUT).map_or(0, |l| l.len() - l.trim_end_matches('\n').len());
    o += &"\n".repeat(if marks == 0 { 2 } else { marks - 1 });
    Ok(o)
}

/// The original bytes when the file kept them, otherwise freshly written PGN.
pub fn export(g: &Game) -> Result<Vec<u8>> {
    match &g.source {
        Some(s) => Ok(s.clone()),
        None => to_pgn(g).map(String::into_bytes),
    }
}

// ---------------------------------------------------------------- whole files

/// Opens a PGN file, decompressing it if it is zstd.
pub fn open(path: impl AsRef<Path>) -> Result<Box<dyn BufRead>> {
    input(std::fs::File::open(path)?)
}
/// Buffers a PGN stream, decompressing it if it is zstd.
pub fn input(from: impl Read + 'static) -> Result<Box<dyn BufRead>> {
    let mut f = BufReader::with_capacity(1 << 20, from);
    // Either a zstd frame or a skippable one: Lichess compresses with pzstd, whose files start with the latter.
    if matches!(f.fill_buf()?, [0x28, 0xB5, 0x2F, 0xFD, ..] | [0x50..=0x5F, 0x2A, 0x4D, 0x18, ..]) {
        return Ok(Box::new(BufReader::with_capacity(1 << 20, zstd::Decoder::with_buffer(f)?)));
    }
    Ok(Box::new(f))
}

/// Raw games parsed per round; bounds memory use.
const BATCH: usize = 32768;

/// Converts PGN into a file, which appears under its name only when complete. Returns how many games were read and
/// how many could not be. `report` gets the line and reason of each of these; with `exact` their text is kept.
pub fn pack(from: impl BufRead, to: impl AsRef<Path>, exact: bool, mut report: impl FnMut(u64, &Error)) -> Result<(u64, u64)> {
    let mut w = crate::Writer::create(to)?;
    let mut games = RawGames::new(from);
    let (mut good, mut bad) = (0, 0);
    loop {
        let raw = games.by_ref().take(BATCH).collect::<std::io::Result<Vec<_>>>()?;
        if raw.is_empty() {
            break;
        }
        for (raw, game) in raw
            .into_par_iter()
            .map(|r| {
                let g = parse(&r.bytes, exact);
                (r, g)
            })
            .collect::<Vec<_>>()
        {
            match game {
                Ok(g) => {
                    good += 1;
                    w.push(g)?;
                }
                Err(e) => {
                    bad += 1;
                    report(raw.line, &e);
                    if exact {
                        w.push(unreadable(raw.bytes, &e))?;
                    }
                }
            }
        }
    }
    w.close()?;
    Ok((good, bad))
}
