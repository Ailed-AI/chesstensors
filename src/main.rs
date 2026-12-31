use chesstensors::file::Partial;
use chesstensors::{Error, Game, Query, Reader, Result, Writer, eco, export, pgn, query};
use rayon::prelude::*;
use std::collections::HashSet;
use std::fs::File;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{Write, stdin, stdout};
use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = "\
Compact, typed, seekable storage for chess games.

  chesstensors pack [--exact] <in.pgn|in.pgn.zst|-> <out.chesst>   convert from PGN
  chesstensors unpack <in.chesst> [out.pgn]                        convert to PGN
  chesstensors find [options] <search> <in.chesst> [out]           the games that match, as PGN or .chesst
  chesstensors count [options] <search> <in.chesst>                how many games match
  chesstensors info <in.chesst>                                    totals and fields
  chesstensors check <in.chesst>                                   verify every byte, field and move

--exact keeps the original bytes of games that would not come back identical.
Games that cannot be read are reported and skipped, and the exit code is 2.

Options of find; count takes the first two:
  --unique                    keep the first of the games with the same moves, whoever played them
  --not-in <other.chesst>     leave out games whose moves are in another file
  --eco                       add ECO code and opening name to games without them
  --format pgn|uci|fen|json   uci: one command per game; fen: one position per line; json: one object per line
  --split <n>                 write files of n games: out-0001.pgn, out-0002.pgn...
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
        // A game that could not be read has no moves to compare, only its text.
        let unread = g.source.as_ref().filter(|_| g.moves.is_empty());
        (salt, g.text("start_position"), &g.moves, unread).hash(&mut h);
        h.finish() as u128
    };
    half(0) << 64 | half(1)
}

type Format = fn(&Game) -> Result<Vec<u8>>;

#[derive(Default)]
struct Options {
    unique: bool,
    not_in: Vec<String>,
    eco: bool,
    format: Option<Format>,
    split: Option<u64>,
}

/// Separates the options, which may be anywhere, from the rest.
fn options(args: &[String]) -> Option<(Options, Vec<&str>)> {
    let (mut o, mut rest, mut args) = (Options::default(), vec![], args.iter());
    while let Some(a) = args.next() {
        match a.as_str() {
            "--unique" => o.unique = true,
            "--eco" => o.eco = true,
            "--not-in" => o.not_in.push(args.next()?.clone()),
            "--split" => o.split = Some(args.next()?.parse().ok().filter(|n| *n > 0)?),
            "--format" => {
                o.format = Some(match args.next()?.as_str() {
                    "pgn" => pgn::export,
                    "uci" => |g| export::to_uci(g).map(String::into_bytes),
                    "fen" => |g| export::to_fen(g).map(String::into_bytes),
                    "json" => |g| export::to_json(g).map(String::into_bytes),
                    _ => return None,
                })
            }
            a if a.starts_with("--") => return None,
            a => rest.push(a),
        }
    }
    Some((o, rest))
}

fn parse(query: &str) -> Result<Option<Query>> {
    if query.trim().is_empty() { Ok(None) } else { Query::parse(query).map(Some) }
}

/// Visits the games that match, in order, and returns how many there are. `load` is needed to receive the games.
fn search(query: &Option<Query>, r: &Reader, o: &Options, load: bool, mut visit: impl FnMut(Vec<Game>) -> Result<()>) -> Result<u64> {
    let mut seen = HashSet::new();
    for other in &o.not_in {
        let r = Reader::open(other)?;
        let block = |i| Ok(r.block(i).games()?.iter().map(identity).collect::<Vec<_>>());
        seen.extend((0..r.blocks().len()).into_par_iter().map(block).collect::<Result<Vec<_>>>()?.into_iter().flatten());
    }
    let compare = o.unique || !o.not_in.is_empty();
    let all: Vec<usize> = (0..r.blocks().len()).collect();
    let mut total = 0;
    for some in all.chunks(rayon::current_num_threads() * 2) {
        let found = some.par_iter().map(|&i| {
            let block = r.block(i);
            let hits = query.as_ref().map_or_else(|| Ok((0..block.info().games).collect()), |q| q.find(&block))?;
            if hits.is_empty() || !(load || compare) {
                return Ok((hits.len(), vec![], vec![]));
            }
            let mut games = block.games()?.into_iter().map(Some).collect::<Vec<_>>();
            let games: Vec<Game> = hits.iter().filter_map(|h| games[*h].take()).collect();
            let same = if compare { games.iter().map(identity).collect() } else { vec![] };
            Ok((hits.len(), if load { games } else { vec![] }, same))
        });
        for (n, mut games, same) in found.collect::<Result<Vec<_>>>()? {
            if compare {
                let new: Vec<bool> = same.into_iter().map(|s| if o.unique { seen.insert(s) } else { !seen.contains(&s) }).collect();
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

enum Output {
    Chesst(Writer<Partial>),
    Text(Box<dyn Write>, Format),
}
impl Output {
    fn new(to: Option<&str>, format: Option<Format>) -> Result<Output> {
        Ok(match (to, format) {
            (Some(to), None) if to.ends_with(".chesst") => Output::Chesst(Writer::create(to)?),
            (to, format) => {
                let out: Box<dyn Write> = to.map_or_else(|| Ok(Box::new(stdout()) as _), |p| File::create(p).map(|f| Box::new(f) as _))?;
                Output::Text(out, format.unwrap_or(pgn::export))
            }
        })
    }
    fn write(&mut self, games: Vec<Game>) -> Result<()> {
        match self {
            Output::Chesst(w) => games.into_iter().try_for_each(|g| w.push(g)),
            Output::Text(o, format) => Ok(o.write_all(&games.par_iter().map(*format).collect::<Result<Vec<_>>>()?.concat())?),
        }
    }
    fn close(self) -> Result<()> {
        match self {
            Output::Chesst(w) => w.close(),
            Output::Text(mut o, _) => Ok(o.flush()?),
        }
    }
}
/// `games.pgn` becomes `games-0001.pgn`.
fn numbered(to: &str, n: u64) -> String {
    let p = Path::new(to);
    let name = |s: Option<&std::ffi::OsStr>| s.unwrap_or_default().to_string_lossy().into_owned();
    let extension = p.extension().map_or(String::new(), |e| format!(".{}", e.to_string_lossy()));
    p.with_file_name(format!("{}-{n:04}{extension}", name(p.file_stem()))).to_string_lossy().into_owned()
}

fn find(query: &str, from: &str, to: Option<&str>, o: &Options) -> Result<()> {
    // Before touching the output: a typo must not empty a file.
    let (query, r) = (parse(query)?, Reader::open(from)?);
    let size = to.and(o.split).unwrap_or(u64::MAX);
    let open = |file: u64| match to {
        Some(to) if o.split.is_some() => Output::new(Some(&numbered(to, file)), o.format),
        to => Output::new(to, o.format),
    };
    let (mut out, mut file, mut room) = (open(1)?, 1, size);
    let n = search(&query, &r, o, true, |mut games| {
        if o.eco {
            games.par_iter_mut().for_each(eco::fill);
        }
        while !games.is_empty() {
            if room == 0 {
                (file, room) = (file + 1, size);
                std::mem::replace(&mut out, open(file)?).close()?;
            }
            let rest = games.split_off((games.len() as u64).min(room) as usize);
            room -= games.len() as u64;
            out.write(std::mem::replace(&mut games, rest))?;
        }
        Ok(())
    })?;
    out.close()?;
    eprintln!("{n} games found{}", if file > 1 { format!(", in {file} files") } else { String::new() });
    Ok(())
}

fn count(query: &str, from: &str, o: &Options) -> Result<()> {
    println!("{}", search(&parse(query)?, &Reader::open(from)?, o, false, |_| Ok(()))?);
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
        ["find" | "count", ..] => match options(&args[1..]) {
            Some((o, rest)) if args[0] == "find" && matches!(rest.len(), 2 | 3) && (o.split.is_none() || rest.len() == 3) => {
                find(rest[0], rest[1], rest.get(2).copied(), &o).map(|_| true)
            }
            Some((o, rest)) if args[0] == "count" && rest.len() == 2 && !o.eco && o.format.is_none() && o.split.is_none() => {
                count(rest[0], rest[1], &o).map(|_| true)
            }
            _ => {
                eprintln!("{USAGE}");
                return ExitCode::from(1);
            }
        },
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
