//! Games for other programs: UCI, FEN and JSON. For PGN see [`crate::pgn`].

use crate::fields::{Date, Item, Kind, Value, kind_of};
use crate::{Game, Move, Result, pgn};
use cozy_chess::{Board, Color, File, Square};
use std::fmt::Write;

/// Whether castling must be written as "king takes rook", because the king's own move could be ambiguous.
fn chess960(g: &Game, start: &Board) -> bool {
    let named = g.text("variant").is_some_and(|v| v.contains("960") || v.to_lowercase().contains("fischer"));
    named
        || [Color::White, Color::Black].into_iter().any(|c| {
            let r = start.castle_rights(c);
            (r.short.is_some() || r.long.is_some()) && start.king(c).file() != File::E
                || r.short.is_some_and(|f| f != File::H)
                || r.long.is_some_and(|f| f != File::A)
        })
}
fn uci(m: Move, chess960: bool) -> String {
    if m == Move::NULL {
        return "0000".into();
    }
    let (from, mut to) = (m.from(), m.to());
    if m.is_castling() && !chess960 {
        to = from & 56 | if to > from { 6 } else { 2 };
    }
    let square = |s: u8| Square::index(s as usize);
    format!("{}{}{}", square(from), square(to), ["", "n", "b", "r", "q"].get(m.promotion() as usize).unwrap_or(&""))
}
/// `quiet` is the number of half-moves without captures or pawn moves; the board stops counting at 100.
fn fen(b: &Board, quiet: u32, chess960: bool) -> String {
    let o = if chess960 { format!("{b:#}") } else { b.to_string() };
    let mut part: Vec<&str> = o.split(' ').collect();
    let quiet = quiet.to_string();
    part[4] = &quiet;
    if pgn::en_passant(b).is_none() {
        part[3] = "-";
    }
    part.join(" ")
}

/// The main line in UCI, such as `e2e4 e7e5`. Castling is the king's own move, or king takes rook in Chess960.
pub fn moves(g: &Game) -> Result<String> {
    let special = chess960(g, &pgn::start(g)?);
    Ok(g.moves.iter().map(|m| uci(*m, special)).collect::<Vec<_>>().join(" "))
}

/// The main line as a UCI command, such as `position startpos moves e2e4 e7e5`.
pub fn to_uci(g: &Game) -> Result<String> {
    let start = pgn::start(g)?;
    let special = chess960(g, &start);
    let mut o = String::from("position ");
    if g.get("start_position").is_some() {
        o.extend(["fen ", &fen(&start, start.halfmove_clock().into(), special)]);
    } else {
        o += "startpos";
    }
    if !g.moves.is_empty() {
        o.extend([" moves ", &moves(g)?]);
    }
    o.push('\n');
    Ok(o)
}

/// Every position of the main line, one per line, and an empty line.
pub fn to_fen(g: &Game) -> Result<String> {
    let mut b = pgn::start(g)?;
    let special = chess960(g, &b);
    let mut quiet = b.halfmove_clock().into();
    let mut o = fen(&b, quiet, special) + "\n";
    for m in &g.moves {
        b = pgn::play(&b, *m)?;
        quiet = if b.halfmove_clock() == 100 { quiet + 1 } else { b.halfmove_clock().into() };
        o.extend([&fen(&b, quiet, special), "\n"]);
    }
    o.push('\n');
    Ok(o)
}

fn quote(o: &mut String, s: &str) {
    o.push('"');
    for c in s.chars() {
        match c {
            '"' | '\\' => o.extend(['\\', c]),
            '\0'..='\x1f' => {
                let _ = write!(o, "\\u{:04x}", c as u32);
            }
            _ => o.push(c),
        }
    }
    o.push('"');
}
fn list<T>(o: &mut String, name: &str, items: &[T], mut each: impl FnMut(&mut String, &T)) {
    if items.is_empty() {
        return;
    }
    let _ = write!(o, ",\"{name}\":[");
    for (i, x) in items.iter().enumerate() {
        if i > 0 {
            o.push(',');
        }
        each(o, x);
    }
    o.push(']');
}

/// One line with a JSON object: the fields under their own names, then `moves` in UCI and, if the game has them,
/// `clock` (milliseconds), `eval` (centipawns, see [`crate::MATE`]) and `notes`. Unknown facts are left out.
pub fn to_json(g: &Game) -> Result<String> {
    let special = chess960(g, &pgn::start(g)?);
    let mut o = String::from("{");
    for (name, value) in g.fields.iter().filter(|f| f.0 != pgn::LAYOUT) {
        quote(&mut o, name);
        o.push(':');
        match (kind_of(name), value) {
            (_, Value::Text(s)) => quote(&mut o, s),
            (Some(Kind::Date), Value::Int(v)) => {
                let Date { year, month, day } = Date::unpack(*v).unwrap_or(Date { year: 0, month: 0, day: 0 });
                let _ = write!(o, "\"{year:04}");
                [month, day].iter().filter(|p| **p > 0).for_each(|p| {
                    let _ = write!(o, "-{p:02}");
                });
                o.push('"');
            }
            (Some(Kind::Instant), Value::Int(v)) => quote(&mut o, &pgn::show_instant(*v)),
            (Some(Kind::Result), v) => quote(&mut o, &pgn::untyped(name, v)),
            (_, Value::Int(v)) => {
                let _ = write!(o, "{v}");
            }
        }
        o.push(',');
    }
    o += "\"moves\":[";
    o += &g.moves.iter().map(|m| format!("\"{}\"", uci(*m, special))).collect::<Vec<_>>().join(",");
    o.push(']');
    let number = |o: &mut String, v: &Option<i32>| {
        *o += &v.map_or("null".into(), |v| v.to_string());
    };
    list(&mut o, "clock", &g.clock, number);
    list(&mut o, "eval", &g.eval, number);
    list(&mut o, "notes", &g.notes, |o, item| {
        let _ = match item {
            Item::Main(n) => write!(o, "{{\"advance\":{n}}}"),
            Item::Move(m) => write!(o, "{{\"move\":\"{}\"}}", uci(*m, special)),
            Item::Nag(n) => write!(o, "{{\"nag\":{n}}}"),
            Item::Open => write!(o, "\"(\""),
            Item::Close => write!(o, "\")\""),
            Item::Comment(s) => {
                *o += "{\"comment\":";
                quote(o, s);
                o.push('}');
                Ok(())
            }
        };
    });
    o += "}\n";
    Ok(o)
}
