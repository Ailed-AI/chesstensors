use chesstensors::{Error, Game, Reader, Result, Writer, pgn};
use rayon::prelude::*;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Read, Write, stdin, stdout};
use std::process::ExitCode;

const USAGE: &str = "\
Compact, typed, seekable storage for chess games.

  chesstensors pack [--exact] <in.pgn|in.pgn.zst|-> <out.chesst>   convert from PGN
  chesstensors unpack <in.chesst> [out.pgn]                        convert to PGN
  chesstensors info <in.chesst>                                    totals and fields
  chesstensors check <in.chesst>                                   verify every byte, field and move

--exact keeps the original bytes of games that would not come back identical.
Games that cannot be read are reported and skipped, and the exit code is 2.";

/// Raw games parsed per round; bounds memory use.
const BATCH: usize = 32768;

fn input(path: &str) -> Result<Box<dyn BufRead>> {
    let f: Box<dyn Read> = if path == "-" { Box::new(stdin()) } else { Box::new(File::open(path)?) };
    let mut f = BufReader::with_capacity(1 << 20, f);
    if f.fill_buf()?.starts_with(&[0x28, 0xB5, 0x2F, 0xFD]) || path.ends_with(".zst") {
        return Ok(Box::new(BufReader::with_capacity(1 << 20, zstd::Decoder::with_buffer(f)?)));
    }
    Ok(Box::new(f))
}

fn pack(from: &str, to: &str, exact: bool) -> Result<bool> {
    let temporary = format!("{to}.partial");
    let mut w = Writer::new(BufWriter::with_capacity(1 << 20, File::create(&temporary)?))?;
    let mut games = pgn::RawGames::new(input(from)?);
    let (mut good, mut bad) = (0u64, 0u64);
    loop {
        let raw = games.by_ref().take(BATCH).collect::<std::io::Result<Vec<_>>>()?;
        if raw.is_empty() {
            break;
        }
        #[allow(clippy::type_complexity)]
        let parsed: Vec<(u64, std::result::Result<Game, (Error, Vec<u8>)>)> =
            raw.into_par_iter().map(|r| (r.line, pgn::parse(&r.bytes, exact).map_err(|e| (e, r.bytes)))).collect();
        for (line, game) in parsed {
            match game {
                Ok(g) => {
                    good += 1;
                    w.push(g)?;
                }
                Err((e, bytes)) => {
                    bad += 1;
                    if bad <= 10 {
                        eprintln!("line {line}: {e}");
                    }
                    if exact {
                        w.push(pgn::unreadable(bytes, &e))?;
                    }
                }
            }
        }
    }
    w.finish()?.into_inner().map_err(|e| e.into_error())?.sync_all()?;
    std::fs::rename(&temporary, to)?;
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
