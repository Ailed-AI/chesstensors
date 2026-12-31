use chesstensors::{Error, Game, Query, Reader, Result, Writer, pgn, query};
use rayon::prelude::*;
use std::collections::HashSet;
use std::fs::File;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{Write, stdin, stdout};
use std::process::ExitCode;

const USAGE: &str = "\
Compact, typed, seekable storage for chess games.

  chesstensors pack [--exact] <in.pgn|in.pgn.zst|-> <out.chesst>   convert from PGN
  chesstensors unpack <in.chesst> [out.pgn]                        convert to PGN
  chesstensors find [--unique] <search> <in.chesst> [out]          the games that match, as PGN or .chesst
  chesstensors count [--unique] <search> <in.chesst>               how many games match
  chesstensors info <in.chesst>                                    totals and fields
  chesstensors check <in.chesst>                                   verify every byte, field and move

--exact keeps the original bytes of games that would not come back identical.
Games that cannot be read are reported and skipped, and the exit code is 2.
--unique keeps the first of the games with the same moves, whoever played them.
'chesstensors help find' explains searches. An empty search, \"\", matches every game.";

fn pack(from: &str, to: &str, exact: bool) -> Result<bool> {
    let input = if from == "-" { pgn::input(stdin())? } else { pgn::open(from)? };
    let mut shown = 0;
    let (good, bad) = pgn::pack(input, to, exact, |line, e| {
        shown += 1;
        if shown <= 10 {
            eprintln!("line {line}: {e}");
        }
    })?;
    eprintln!("{good} games packed, {bad} unreadable{}", if bad > 0 && exact { " (original text kept)" } else { "" });
    Ok(bad == 0)
}

fn unpack(from: &str, to: Option<&str>) -> Result<()> {
    let r = Reader::open(from)?;
    let mut o: Box<dyn Write> = match to {
        Some(p) => Box::new(File::create(p)?),
        None => Box::new(stdout()),
    };
    let all: Vec<usize> = (0..r.blocks().len()).collect();
    for some in all.chunks(rayon::current_num_threads()) {
        let text = |&i: &usize| r.block(i).games()?.par_iter().map(pgn::export).collect::<Result<Vec<_>>>().map(|v| v.concat());
        for t in some.par_iter().map(text).collect::<Result<Vec<_>>>()? {
            o.write_all(&t)?;
        }
    }
    Ok(o.flush()?)
}

/// Two games are the same if they start from the same position and have the same moves.
fn identity(g: &Game) -> u128 {
    let half = |salt: u8| {
        let mut h = DefaultHasher::new();
        (salt, g.text("start_position"), &g.moves).hash(&mut h);
        h.finish() as u128
    };
    half(0) << 64 | half(1)
}

fn parse(query: &str) -> Result<Option<Query>> {
    if query.trim().is_empty() { Ok(None) } else { Query::parse(query).map(Some) }
}

/// Visits the games that match, in order, and returns how many there are. `load` is needed to receive the games.
fn search(query: &Option<Query>, r: &Reader, unique: bool, load: bool, mut visit: impl FnMut(Vec<Game>) -> Result<()>) -> Result<u64> {
    let all: Vec<usize> = (0..r.blocks().len()).collect();
    let (mut seen, mut total) = (HashSet::new(), 0);
    for some in all.chunks(rayon::current_num_threads() * 2) {
        let found = some.par_iter().map(|&i| {
            let block = r.block(i);
            let hits = query.as_ref().map_or_else(|| Ok((0..block.info().games).collect()), |q| q.find(&block))?;
            if hits.is_empty() || !(load || unique) {
                return Ok((hits.len(), vec![], vec![]));
            }
            let mut games = block.games()?.into_iter().map(Some).collect::<Vec<_>>();
            let games: Vec<Game> = hits.iter().filter_map(|h| games[*h].take()).collect();
            let same = if unique { games.iter().map(identity).collect() } else { vec![] };
            Ok((hits.len(), if load { games } else { vec![] }, same))
        });
        for (n, mut games, same) in found.collect::<Result<Vec<_>>>()? {
            if unique {
                let new: Vec<bool> = same.into_iter().map(|s| seen.insert(s)).collect();
                total += new.iter().filter(|n| **n).count() as u64;
                let mut new = new.iter();
                games.retain(|_| *new.next().unwrap());
            } else {
                total += n as u64;
            }
            visit(games)?;
        }
    }
    Ok(total)
}

fn find(query: &str, from: &str, to: Option<&str>, unique: bool) -> Result<()> {
    // Before touching the output: a typo must not empty a file.
    let (query, r) = (parse(query)?, Reader::open(from)?);
    if let Some(to) = to.filter(|t| t.ends_with(".chesst")) {
        let mut w = Writer::create(to)?;
        let n = search(&query, &r, unique, true, |games| games.into_iter().try_for_each(|g| w.push(g)))?;
        w.close()?;
        eprintln!("{n} games found");
        return Ok(());
    }
    let mut o: Box<dyn Write> = match to {
        Some(p) => Box::new(File::create(p)?),
        None => Box::new(stdout()),
    };
    let n = search(&query, &r, unique, true, |games| {
        let text = games.par_iter().map(pgn::export).collect::<Result<Vec<_>>>()?.concat();
        Ok(o.write_all(&text)?)
    })?;
    o.flush()?;
    eprintln!("{n} games found");
    Ok(())
}

fn count(query: &str, from: &str, unique: bool) -> Result<()> {
    println!("{}", search(&parse(query)?, &Reader::open(from)?, unique, false, |_| Ok(()))?);
    Ok(())
}

fn info(from: &str) -> Result<()> {
    let r = Reader::open(from)?;
    println!("{} games, {} plies, {} blocks\n\n{:<32} {:>12}  range", r.games(), r.plies(), r.blocks().len(), "section", "bytes");
    let mut all = std::collections::BTreeMap::<&str, (usize, Option<(i64, i64)>)>::new();
    for s in r.blocks().iter().flat_map(|b| &b.sections) {
        let e = all.entry(&s.name).or_default();
        e.0 += s.compressed;
        e.1 = match (e.1, s.range) {
            (Some(a), Some(b)) => Some((a.0.min(b.0), a.1.max(b.1))),
            (a, b) => a.or(b),
        };
    }
    for (name, (bytes, range)) in all {
        println!("{name:<32} {bytes:>12}  {}", range.map_or(String::new(), |r| format!("{} to {}", r.0, r.1)));
    }
    Ok(())
}

fn check(from: &str) -> Result<()> {
    let r = Reader::open(from)?;
    (0..r.blocks().len()).into_par_iter().try_for_each(|i| {
        let first = r.blocks()[i].first_game;
        r.block(i).games()?.par_iter().enumerate().try_for_each(|(k, g)| {
            g.validate().and_then(|_| pgn::check_legal(g)).map_err(|e| Error::Invalid(format!("game {}: {e}", first + k as u64)))
        })
    })?;
    println!("ok: {} games", r.games());
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let done = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["pack", "--exact", from, to] => pack(from, to, true),
        ["pack", from, to] => pack(from, to, false),
        ["unpack", from] => unpack(from, None).map(|_| true),
        ["unpack", from, to] => unpack(from, Some(to)).map(|_| true),
        ["help", "find"] => {
            println!("{}", query::HELP);
            return ExitCode::SUCCESS;
        }
        ["find", "--unique", query, from] => find(query, from, None, true).map(|_| true),
        ["find", "--unique", query, from, to] => find(query, from, Some(to), true).map(|_| true),
        ["find", query, from] => find(query, from, None, false).map(|_| true),
        ["find", query, from, to] => find(query, from, Some(to), false).map(|_| true),
        ["count", "--unique", query, from] => count(query, from, true).map(|_| true),
        ["count", query, from] => count(query, from, false).map(|_| true),
        ["info", from] => info(from).map(|_| true),
        ["check", from] => check(from).map(|_| true),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(1);
        }
    };
    match done {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(2),
        Err(e) => {
            eprintln!("chesstensors: {e}");
            ExitCode::from(1)
        }
    }
}
