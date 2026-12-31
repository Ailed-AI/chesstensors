//! Names of openings, from the Lichess table (public domain, see `data/openings.tsv`).

use crate::pgn;
use crate::{Game, Value};
use std::collections::HashMap;
use std::sync::LazyLock;

/// ECO code and name by the hash of the position.
static TABLE: LazyLock<HashMap<u64, (&str, &str)>> = LazyLock::new(|| {
    let lines = include_str!("../data/openings.tsv").lines().filter(|l| !l.starts_with('#'));
    let entry = |l: &'static str| {
        let mut p = l.split('\t');
        let (eco, name, moves) = (p.next()?, p.next()?, p.next()?);
        let g = pgn::parse(format!("{moves} *").as_bytes(), false).ok()?;
        let end = g.moves.iter().try_fold(cozy_chess::Board::default(), |b, m| pgn::play(&b, *m)).ok()?;
        Some((key(&end), (eco, name)))
    };
    lines.filter_map(entry).collect()
});
/// The same for equal positions, whatever moves led to them.
fn key(b: &cozy_chess::Board) -> u64 {
    if pgn::en_passant(b).is_some() { b.hash() } else { b.hash_without_ep() }
}
/// No opening in the table is longer than this.
const DEPTH: usize = 40;

/// ECO code and name of the last known position in the opening, by any order of moves. Only for the standard start.
pub fn classify(g: &Game) -> Option<(&'static str, &'static str)> {
    if g.get("start_position").is_some() {
        return None;
    }
    let (mut b, mut found) = (cozy_chess::Board::default(), None);
    for m in g.moves.iter().take(DEPTH) {
        b = pgn::play(&b, *m).ok()?;
        found = TABLE.get(&key(&b)).or(found);
    }
    found.copied()
}

/// Adds `eco`, and `opening` if missing, to a game without `eco`. The game stops being an exact copy of its PGN.
pub fn fill(g: &mut Game) {
    if g.get("eco").is_none()
        && let Some((eco, name)) = classify(g)
    {
        pgn::forget_original(g);
        g.set("eco", Value::Text(eco.into()));
        if g.get("opening").is_none() {
            g.set("opening", Value::Text(name.into()));
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_whole_table_is_understood() {
        let lines = include_str!("../data/openings.tsv").lines().count() - 1;
        assert_eq!(super::TABLE.len(), lines);
        let longest = include_str!("../data/openings.tsv").lines().skip(1).map(|l| {
            let moves = l.rsplit('\t').next().unwrap();
            moves.split(' ').filter(|w| !w.ends_with('.')).count()
        });
        assert!(longest.max().unwrap() <= super::DEPTH);
    }
}
