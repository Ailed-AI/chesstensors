//! Finding games with an expression such as `player.rating >= 2500 and eco ~ B9 and not result = 1/2-1/2`.
//!
//! A test on a fact the game does not have is neither true nor false, so the game is not found, with or without `not`.

use crate::fields::{Date, Kind, Value, kind_of, validate};
use crate::file::{Block, Encoding, Moves};
use crate::{Error, Move, Result, pgn};
use cozy_chess::{Board, Color, Piece};

/// The language, for `--help` and error messages.
pub const HELP: &str = r#"A search is one or more tests joined by `and`, `or`, `not` and parentheses:

  white.rating >= 2000           = != < <= > >= on any field; text is compared letter by letter
  date = 2018.05                 a year, month or day; start_time also takes 2018-05-31T12:30
  event ~ blitz                  contains, ignoring case; !~ does not contain
  player.name = "Carlsen, M"     White or Black; quote values with spaces
  plies < 40                     half-moves
  has eval                       the game has this field, or clock, eval, notes
  moves "1. e4 c5 2. Nf3"        starts with these moves
  position "<FEN>"               reaches this position; only pieces and side to move count, and the side is optional.
                                 In place of a piece: ? anything, ! any piece, A any White piece, a any Black piece
  material "KRP+kr"              reaches exactly these pieces; P+ is one or more, P* any number
  material "KRP+kr" for 4        and keeps them for 4 half-moves, which leaves out the middle of an exchange
  player.material "KRP+kr"       the same with White and Black in either role
  checkmate, stalemate           how the game ends on the board

`not` never finds games where the fact is unknown. Variations are not searched."#;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Op {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Has,
    Lacks,
}
use Op::*;
const OPS: [(&str, Op, Op); 8] =
    [("=", Eq, Ne), ("!=", Ne, Eq), ("<", Lt, Ge), ("<=", Le, Gt), (">", Gt, Le), (">=", Ge, Lt), ("~", Has, Lacks), ("!~", Lacks, Has)];

#[derive(Debug)]
enum Node {
    All(Vec<Node>),
    Any(Vec<Node>),
    /// The value as written, and as the range of numbers it covers.
    Field(String, Op, String, Option<(i64, i64)>),
    /// The last member of these negates the test.
    Present(String, bool),
    Opening(Vec<Move>, bool),
    Position(Pattern, bool),
    /// With the number of half-moves it has to last.
    Material([(u32, u32); 12], usize, bool),
    /// Whether the last position without legal moves must be check.
    End(bool, bool),
}

/// A parsed search.
#[derive(Debug)]
pub struct Query(Node);

fn bad<T>(why: impl Into<String>) -> Result<T> {
    Err(Error::Query(why.into()))
}

#[derive(Debug, PartialEq)]
enum Token {
    Word(String),
    Quoted(String),
    Sign(String),
}
fn tokens(s: &str) -> Result<Vec<Token>> {
    let (mut out, mut rest) = (vec![], s.trim_start());
    while let Some(c) = rest.chars().next() {
        let len = match c {
            '"' | '\'' => {
                let Some(end) = rest[1..].find(c) else { return bad(format!("quote without end: {rest}")) };
                out.push(Token::Quoted(rest[1..=end].into()));
                end + 2
            }
            '(' | ')' => 1,
            '=' | '!' | '<' | '>' | '~' => {
                let two = rest.get(..2).filter(|t| OPS.iter().any(|o| o.0 == *t));
                two.map_or(1, str::len)
            }
            _ => {
                let end = rest.find(|c: char| c.is_whitespace() || "\"'()=!<>~".contains(c)).unwrap_or(rest.len());
                out.push(Token::Word(rest[..end].into()));
                end
            }
        };
        if "()=!<>~".contains(c) {
            out.push(Token::Sign(rest[..len].into()));
        }
        rest = rest[len..].trim_start();
    }
    Ok(out)
}

struct Parser(std::iter::Peekable<std::vec::IntoIter<Token>>);
impl Parser {
    fn keyword(&mut self, k: &str) -> bool {
        self.0.next_if(|t| matches!(t, Token::Word(w) if w.eq_ignore_ascii_case(k))).is_some()
    }
    fn sign(&mut self, s: &str) -> bool {
        self.0.next_if(|t| matches!(t, Token::Sign(w) if w == s)).is_some()
    }
    fn value(&mut self, after: &str) -> Result<String> {
        match self.0.next() {
            Some(Token::Word(w) | Token::Quoted(w)) => Ok(w),
            _ => bad(format!("missing value after {after}")),
        }
    }
    /// `not` is pushed down to the tests, where it turns `and` into `or` and the other way round.
    fn any(&mut self, not: bool, depth: usize) -> Result<Node> {
        let mut v = vec![self.all(not, depth)?];
        while self.keyword("or") {
            v.push(self.all(not, depth)?);
        }
        Ok(join(v, not))
    }
    fn all(&mut self, not: bool, depth: usize) -> Result<Node> {
        let mut v = vec![self.test(not, depth)?];
        while self.keyword("and") {
            v.push(self.test(not, depth)?);
        }
        Ok(join(v, !not))
    }
    fn test(&mut self, mut not: bool, depth: usize) -> Result<Node> {
        while self.keyword("not") {
            not = !not;
        }
        if self.sign("(") {
            if depth > 100 {
                return bad("too many parentheses");
            }
            let n = self.any(not, depth + 1)?;
            return if self.sign(")") { Ok(n) } else { bad("missing )") };
        }
        let name = match self.0.next() {
            Some(Token::Word(w)) => w,
            Some(Token::Quoted(w) | Token::Sign(w)) => return bad(format!("expected a test, found {w}")),
            None => return bad("expected a test, found the end"),
        };
        match name.to_ascii_lowercase().as_str() {
            "checkmate" => return Ok(Node::End(true, not)),
            "stalemate" => return Ok(Node::End(false, not)),
            "moves" => return Ok(Node::Opening(opening(&self.value("moves")?)?, not)),
            "position" => return Ok(Node::Position(Pattern::parse(&self.value("position")?)?, not)),
            "material" | "player.material" => {
                let white = material(&self.value("material")?)?;
                let mut last = 0;
                if self.keyword("for") {
                    let n = self.value("for")?;
                    last = n.parse::<u16>().or_else(|_| bad(format!("{n:?} is not a number of half-moves")))? as usize;
                }
                let node = Node::Material(white, last, not);
                if name.starts_with(['m', 'M']) {
                    return Ok(node);
                }
                let mut black = white;
                black.rotate_left(6);
                return Ok(join(vec![node, Node::Material(black, last, not)], not));
            }
            "has" => {
                let name = self.value("has")?;
                return each_side(&name, not, |name| {
                    if !["clock", "eval", "notes"].contains(&name) {
                        known(name)?;
                    }
                    Ok(Node::Present(name.into(), not))
                });
            }
            _ => {}
        }
        let Some(op) = self.0.next_if(|t| matches!(t, Token::Sign(s) if OPS.iter().any(|o| o.0 == s))) else {
            return bad(format!("expected =, <, >, ~ or similar after {name}"));
        };
        let Token::Sign(sign) = op else { unreachable!() };
        let (_, yes, no) = OPS.into_iter().find(|o| o.0 == sign).unwrap();
        let (op, value) = (if not { no } else { yes }, self.value(&format!("{name} {sign}"))?);
        // `player.x != v` means neither of them, the same as `not player.x = v`.
        each_side(&name, matches!(op, Ne | Lacks) || (not && !matches!(op, Eq | Has)), |name| {
            known(name)?;
            Ok(Node::Field(name.into(), op, value.clone(), range(name, op, &value)?))
        })
    }
}
fn join(mut v: Vec<Node>, all: bool) -> Node {
    if v.len() == 1 {
        return v.remove(0);
    }
    // Cheap tests first, so that the others see fewer games.
    v.sort_by_key(cost);
    if all { Node::All(v) } else { Node::Any(v) }
}
fn cost(n: &Node) -> u8 {
    match n {
        Node::All(v) | Node::Any(v) => v.iter().map(cost).max().unwrap_or(0),
        Node::Field(..) | Node::Present(..) => 0,
        Node::Opening(..) => 1,
        Node::Position(..) | Node::Material(..) => 2,
        Node::End(..) => 3,
    }
}
/// `player.x` stands for `white.x` or `black.x`; for both of them when `all`.
fn each_side(name: &str, all: bool, test: impl Fn(&str) -> Result<Node>) -> Result<Node> {
    match name.strip_prefix("player.") {
        Some(rest) => Ok(join(vec![test(&format!("white.{rest}"))?, test(&format!("black.{rest}"))?], all)),
        None => test(name),
    }
}
/// A typo must not look like a fact that no game has.
fn known(name: &str) -> Result<()> {
    if name == "plies" || kind_of(name).is_some() || validate(name, &Value::Text(String::new())).is_ok() {
        return Ok(());
    }
    bad(format!("there is no field {name:?}"))
}

fn range(name: &str, op: Op, value: &str) -> Result<Option<(i64, i64)>> {
    let kind = if name == "plies" { Some(Kind::Int) } else { kind_of(name) };
    if !matches!(kind, None | Some(Kind::Text)) && matches!(op, Has | Lacks) {
        return bad(format!("{name} is not text; use =, < or >"));
    }
    let r = match kind {
        None | Some(Kind::Text) => return Ok(value.parse().ok().map(|v| (v, v))),
        Some(Kind::Int) => value.parse().ok().map(|v| (v, v)),
        Some(Kind::Result) if !matches!(op, Eq | Ne) => return bad("result can only be compared with = and !="),
        Some(Kind::Result) => ["1-0", "0-1", "1/2-1/2"].iter().position(|r| *r == value).map(|i| (i as i64 + 1, i as i64 + 1)),
        Some(Kind::Date) => date(value).map(|d| (d.pack(), last(d.pack()))),
        Some(Kind::Instant) => instant(value),
    };
    if r.is_none() { bad(format!("{value:?} is not a value for {name}")) } else { Ok(r) }
}
/// `2018`, `2018.05` or `2018.05.31`, also with dashes.
fn date(s: &str) -> Option<Date> {
    let mut p = s.split(['.', '-']);
    let mut part = |digits: usize| match p.next() {
        None => Some(0),
        Some(x) if x.len() == digits && x.bytes().all(|b| b.is_ascii_digit()) => x.parse::<u16>().ok().filter(|v| *v > 0),
        _ => None,
    };
    let d = Date { year: part(4)?, month: part(2)? as u8, day: part(2)? as u8 };
    (p.next().is_none() && Date::unpack(d.pack()) == Some(d)).then_some(d)
}
/// The last day a date may be when its month or day is unknown.
fn last(d: i64) -> i64 {
    d | if d >> 5 & 15 == 0 { 12 << 5 | 31 } else { 0 } | if d & 31 == 0 { 31 } else { 0 }
}
fn instant(s: &str) -> Option<(i64, i64)> {
    let (day, time) = s.split_once('T').map_or((s, None), |(d, t)| (d, Some(t)));
    let d = date(day)?;
    let at = |year: u16, month: u8, day: u8| pgn::days(Date { year, month, day }) * 86_400;
    let start = at(d.year, d.month.max(1), d.day.max(1));
    if let Some(t) = time {
        let minutes = t.len() == 5;
        let t = pgn::parse_time(&if minutes { format!("{t}:00") } else { t.into() }).filter(|_| d.day > 0)?;
        return Some((start + t, start + t + if minutes { 59 } else { 0 }));
    }
    let end = match d {
        Date { month: 0 | 12, day: 0, .. } => at(d.year + 1, 1, 1),
        Date { day: 0, .. } => at(d.year, d.month + 1, 1),
        _ => start + 86_400,
    };
    Some((start, end - 1))
}

fn opening(text: &str) -> Result<Vec<Move>> {
    let g = if text.trim_start().starts_with('[') {
        return bad("moves takes moves, not tags");
    } else {
        pgn::parse(format!("{text} *").as_bytes(), false)
    };
    match g {
        Ok(g) if !g.moves.is_empty() => Ok(g.moves),
        Ok(_) => bad(format!("no moves in {text:?}")),
        Err(e) => bad(format!("moves {text:?}: {e}")),
    }
}

const LETTERS: &str = "PNBRQKpnbrqk";
/// Smallest and largest number of each piece, in the order of [`LETTERS`].
fn material(text: &str) -> Result<[(u32, u32); 12]> {
    let mut n = [(0u32, 0u32); 12];
    let mut before = None;
    for c in text.chars().filter(|c| !c.is_whitespace()) {
        match (LETTERS.find(c), before) {
            (Some(i), _) => {
                n[i] = (n[i].0 + 1, n[i].1.saturating_add(1));
                before = Some(i);
            }
            (None, Some(i)) if c == '+' || c == '*' => {
                n[i] = (n[i].0 - (c == '*') as u32, u32::MAX);
                before = None;
            }
            _ => return bad(format!("material {text:?}: write pieces like KRP+kr, White in capitals")),
        }
    }
    if n[5].0 > 1 || n[11].0 > 1 || before.is_none() && n.iter().all(|n| n.1 == 0) {
        return bad(format!("material {text:?}: impossible"));
    }
    (n[5], n[11]) = ((1, 1), (1, 1));
    Ok(n)
}

#[derive(Debug, Default)]
struct Pattern {
    pieces: [u64; 12],
    white: u64,
    black: u64,
    some: u64,
    empty: u64,
    side: Option<bool>,
}
impl Pattern {
    fn parse(text: &str) -> Result<Pattern> {
        let wrong = || Error::Query(format!("position {text:?}"));
        let mut words = text.split_whitespace();
        let rows: Vec<&str> = words.next().ok_or_else(wrong)?.split('/').collect();
        let mut p = Pattern::default();
        for (i, row) in rows.iter().enumerate() {
            let mut file = 0;
            for c in row.chars() {
                let width = c.to_digit(10).unwrap_or(1);
                if file + width > 8 || width == 0 || i > 7 {
                    return Err(wrong());
                }
                let at = ((1u64 << width) - 1) << (56 - 8 * i as u32 + file);
                match c {
                    '0'..='9' => p.empty |= at,
                    '?' => {}
                    '!' => p.some |= at,
                    'A' => p.white |= at,
                    'a' => p.black |= at,
                    _ => p.pieces[LETTERS.find(c).ok_or_else(wrong)?] |= at,
                }
                file += width;
            }
            if file != 8 {
                return Err(wrong());
            }
        }
        p.side = match words.next() {
            None => None,
            Some("w") => Some(false),
            Some("b") => Some(true),
            _ => return Err(wrong()),
        };
        if rows.len() == 8 { Ok(p) } else { Err(wrong()) }
    }
    fn matches(&self, b: &Pieces) -> bool {
        self.pieces.iter().zip(&b.by).all(|(want, have)| want & !have == 0) && self.side.is_none_or(|s| s == b.black) && {
            let (white, black) = (b.by[..6].iter().fold(0, |a, x| a | x), b.by[6..].iter().fold(0, |a, x| a | x));
            self.white & !white == 0 && self.black & !black == 0 && self.some & !(white | black) == 0 && self.empty & (white | black) == 0
        }
    }
}

const NONE: u8 = 12;
/// Where the pieces are. Moves were checked when the file was written, so this follows them without rules; on a file
/// with illegal moves the answer is meaningless but nothing breaks.
#[derive(Clone)]
struct Pieces {
    at: [u8; 64],
    by: [u64; 12],
    black: bool,
}
impl Pieces {
    fn new(b: &Board) -> Pieces {
        let mut p = Pieces { at: [NONE; 64], by: [0; 12], black: b.side_to_move() == Color::Black };
        for i in 0..12 {
            for s in b.colored_pieces(if i < 6 { Color::White } else { Color::Black }, Piece::index(i % 6)) {
                p.put(s as u8, i as u8);
            }
        }
        p
    }
    fn put(&mut self, square: u8, piece: u8) {
        let old = std::mem::replace(&mut self.at[square as usize], piece);
        if old != NONE {
            self.by[old as usize] &= !(1 << square);
        }
        if piece != NONE {
            self.by[piece as usize] |= 1 << square;
        }
    }
    fn play(&mut self, m: Move) {
        let (from, to) = (m.from(), m.to());
        self.black = !self.black;
        if m == Move::NULL {
            return;
        }
        let piece = self.at[from as usize];
        if m.is_castling() {
            let (rook, rank, short) = (self.at[to as usize], from & 56, to > from);
            self.put(from, NONE);
            self.put(to, NONE);
            self.put(rank + if short { 6 } else { 2 }, piece);
            self.put(rank + if short { 5 } else { 3 }, rook);
            return;
        }
        if (piece == 0 || piece == 6) && (from ^ to) & 7 != 0 && self.at[to as usize] == NONE {
            self.put(from & 56 | to & 7, NONE);
        }
        self.put(from, NONE);
        self.put(to, if m.promotion() == 0 || piece == NONE { piece } else { piece / 6 * 6 + m.promotion() });
    }
}

/// Reads each part of a block at most once, and only if a test needs it.
struct Data<'a> {
    block: &'a Block<'a>,
    moves: Option<Moves>,
    starts: Vec<Option<Board>>,
}
impl Data<'_> {
    fn load(&mut self) -> Result<()> {
        if self.moves.is_none() {
            let starts = self.block.texts("start_position")?;
            let one = |i| starts.as_ref().and_then(|s| s.get(i)).map(pgn::parse_position).transpose();
            self.starts = (0..self.block.info().games).map(one).collect::<Result<_>>()?;
            self.moves = Some(self.block.moves()?);
        }
        Ok(())
    }
    /// Tests the games that are still `live`.
    fn games(&mut self, live: &[bool], not: bool, test: impl Fn(Option<&Board>, &[Move]) -> Result<bool>) -> Result<Vec<bool>> {
        self.load()?;
        let moves = self.moves.as_ref().unwrap();
        (0..live.len()).map(|i| Ok(live[i] && test(self.starts[i].as_ref(), moves.game(i))? != not)).collect()
    }
    /// Whether `test` holds at some point and for `last` more half-moves.
    fn reaches(&mut self, live: &[bool], not: bool, last: usize, test: impl Fn(&Pieces) -> bool) -> Result<Vec<bool>> {
        let standard = Pieces::new(&Board::default());
        self.games(live, not, |start, moves| {
            let mut p = start.map_or_else(|| standard.clone(), Pieces::new);
            let mut run = 0;
            let mut enough = |p: &Pieces| {
                run = if test(p) { run + 1 } else { 0 };
                run > last
            };
            Ok(enough(&p)
                || moves.iter().any(|m| {
                    p.play(*m);
                    enough(&p)
                }))
        })
    }
    fn eval(&mut self, node: &Node, live: Vec<bool>) -> Result<Vec<bool>> {
        if !live.contains(&true) {
            return Ok(live);
        }
        match node {
            Node::All(v) => v.iter().try_fold(live, |live, n| self.eval(n, live)),
            Node::Any(v) => {
                let mut found = vec![false; live.len()];
                for n in v {
                    let rest = live.iter().zip(&found).map(|(l, f)| *l && !f).collect();
                    self.eval(n, rest)?.iter().zip(&mut found).for_each(|(new, f)| *f |= new);
                }
                Ok(found)
            }
            Node::Field(name, op, value, range) => {
                let mut found = field(self.block, name, *op, value, *range)?;
                found.iter_mut().zip(&live).for_each(|(f, l)| *f &= l);
                Ok(found)
            }
            Node::Present(name, not) => Ok(self.block.present(name)?.iter().zip(&live).map(|(p, l)| *l && p != not).collect()),
            Node::Opening(line, not) => self.games(&live, *not, |start, moves| Ok(start.is_none() && moves.starts_with(line))),
            Node::Position(p, not) => self.reaches(&live, *not, 0, |b| p.matches(b)),
            Node::Material(n, last, not) => {
                self.reaches(&live, *not, *last, |b| b.by.iter().zip(n).all(|(b, n)| (n.0..=n.1).contains(&b.count_ones())))
            }
            Node::End(check, not) => self.games(&live, *not, |start, moves| {
                let b = moves.iter().try_fold(start.cloned().unwrap_or_default(), |b, m| pgn::play(&b, *m))?;
                Ok(b.checkers().is_empty() != *check && !b.generate_moves(|_| true))
            }),
        }
    }
}

fn field(block: &Block, name: &str, op: Op, value: &str, range: Option<(i64, i64)>) -> Result<Vec<bool>> {
    let mut found = vec![false; block.info().games];
    let Some(section) = block.info().sections.iter().find(|s| s.name == name) else { return Ok(found) };
    if section.encoding == Some(Encoding::Ints) {
        let Some((lo, hi)) = range.filter(|_| !matches!(op, Has | Lacks)) else {
            return bad(format!("{name} is a number, which {value:?} is not"));
        };
        let is_date = kind_of(name) == Some(Kind::Date);
        // An incomplete date passes only if every day it may be passes.
        let test = |v: i64| {
            let end = if is_date { last(v) } else { v };
            match op {
                Eq => lo <= v && end <= hi,
                Ne => end < lo || v > hi,
                Lt => end < lo,
                Le => end <= hi,
                Gt => v > hi,
                Ge => v >= lo,
                Has | Lacks => false,
            }
        };
        // The directory often tells that no game of the block can pass.
        let (min, max) = section.range.unwrap_or((i64::MIN, i64::MAX));
        let hopeless = match op {
            Eq => max < lo || min > hi,
            Ne => lo <= min && max <= hi,
            Lt => min >= lo,
            Le => min > hi,
            Gt => max <= hi,
            Ge => max < lo,
            Has | Lacks => false,
        };
        if !hopeless && let Some(v) = block.ints(name)? {
            found.iter_mut().zip(v.0).for_each(|(f, v)| *f = v.is_some_and(test));
        }
    } else if let Some(texts) = block.texts(name)? {
        let small = value.to_lowercase();
        let hits = texts.matching(|s| match op {
            Eq => s == value,
            Ne => s != value,
            Lt => s < value,
            Le => s <= value,
            Gt => s > value,
            Ge => s >= value,
            Has => s.to_lowercase().contains(&small),
            Lacks => !s.to_lowercase().contains(&small),
        });
        hits.into_iter().for_each(|i| found[i] = true);
    }
    Ok(found)
}

impl Query {
    /// See [`HELP`] for the language.
    pub fn parse(text: &str) -> Result<Query> {
        let mut p = Parser(tokens(text)?.into_iter().peekable());
        let node = p.any(false, 0)?;
        match p.0.next() {
            None => Ok(Query(node)),
            Some(Token::Word(w) | Token::Quoted(w) | Token::Sign(w)) => bad(format!("expected `and` or `or` before {w}")),
        }
    }
    /// The games of a block that match, counted from its start. Reads only the sections involved.
    pub fn find(&self, block: &Block) -> Result<Vec<usize>> {
        let mut data = Data { block, moves: None, starts: vec![] };
        let found = data.eval(&self.0, vec![true; block.info().games])?;
        Ok((0..found.len()).filter(|i| found[*i]).collect())
    }
}
