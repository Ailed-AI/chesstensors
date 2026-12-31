//! The container: `MAGIC | block... | directory | footer`.

use crate::fields::{Item, RESERVED};
use crate::moves::{Decoder, Encoder};
use crate::wire::{self, Cur, put_varint, zigzag};
use crate::{Error, Game, Ints, Move, Result, Texts, Value, pgn};
use rayon::prelude::*;
use std::borrow::Cow;
use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub const MAGIC: &[u8; 8] = b"CHESSTNS";
const BLOCK_MAGIC: &[u8; 4] = b"CBLK";
const VERSION: u32 = 0;
const FOOTER: usize = 48;
/// Games per block: the unit of parallel work.
pub const BLOCK_GAMES: usize = 4096;
/// No section or directory may claim to be larger than this once decompressed.
const MAX_RAW: usize = 1 << 30;
const LEVEL: i32 = 9;

#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(u8)]
pub enum Encoding {
    Ints = 1,
    Texts = 2,
    Series = 3,
    Moves = 4,
    Notes = 5,
    Blobs = 6,
}
impl Encoding {
    fn from(b: u8) -> Option<Encoding> {
        use Encoding::*;
        [Ints, Texts, Series, Moves, Notes, Blobs].into_iter().find(|e| *e as u8 == b)
    }
}

#[derive(Clone, Debug)]
pub struct Section {
    pub name: String,
    /// `None` when written by a newer version. Such sections are skipped unless marked critical.
    pub encoding: Option<Encoding>,
    /// Smallest and largest value of an integer field.
    pub range: Option<(i64, i64)>,
    pub compressed: usize,
    raw: usize,
    offset: u64,
}

#[derive(Clone, Debug)]
pub struct BlockInfo {
    pub games: usize,
    pub plies: u64,
    /// Number of the block's first game in the file.
    pub first_game: u64,
    pub sections: Vec<Section>,
}

fn compress(raw: &[u8]) -> Result<Vec<u8>> {
    if raw.len() > MAX_RAW {
        return Err(Error::Invalid("section larger than 1 GiB".into()));
    }
    let mut c = zstd::bulk::Compressor::new(LEVEL)?;
    c.include_checksum(true)?;
    Ok(c.compress(raw)?)
}
fn decompress(data: &[u8], raw: usize) -> Result<Vec<u8>> {
    if raw > MAX_RAW {
        return Err(Error::Corrupt("section too large"));
    }
    let v = zstd::bulk::decompress(data, raw).map_err(|_| Error::Corrupt("checksum or compression error"))?;
    if v.len() == raw { Ok(v) } else { Err(Error::Corrupt("wrong section size")) }
}

fn start_of(position: Option<&str>) -> Result<Option<cozy_chess::Board>> {
    position.map(pgn::parse_position).transpose()
}

fn encode_notes(games: &[Game], starts: &[Option<cozy_chess::Board>]) -> Vec<u8> {
    let mut o: Vec<u8> = games.iter().map(|g| !g.notes.is_empty() as u8).collect();
    let (mut ops, mut line, mut lens, mut text) = (vec![], vec![], vec![], vec![]);
    let standard = cozy_chess::Board::default();
    for (g, start) in games.iter().zip(starts).filter(|(g, _)| !g.notes.is_empty()) {
        let mut now = Encoder::new(start.as_ref().unwrap_or(&standard));
        let (mut before, mut stack, mut main, mut unused) = (now.clone(), vec![], g.moves.iter(), vec![]);
        let mut run = 0u64;
        let flush = |run: &mut u64, ops: &mut Vec<u8>| {
            if *run > 0 {
                ops.push(6);
                put_varint(ops, std::mem::take(run));
            }
        };
        for item in &g.notes {
            if let Item::Move(m) = item {
                before = now.clone();
                now.put(*m, &mut line);
                run += 1;
                continue;
            }
            flush(&mut run, &mut ops);
            match item {
                Item::Main(n) => {
                    ops.push(5);
                    put_varint(&mut ops, *n as u64);
                    for m in main.by_ref().take(*n as usize) {
                        before = now.clone();
                        now.put(*m, &mut unused);
                    }
                }
                Item::Comment(s) => {
                    ops.push(1);
                    put_varint(&mut lens, s.len() as u64);
                    text.extend(s.as_bytes());
                }
                Item::Nag(n) => ops.extend([2, *n]),
                Item::Open => {
                    ops.push(3);
                    stack.push((now.clone(), before.clone()));
                    now = before.clone();
                }
                Item::Close => {
                    ops.push(4);
                    if let Some(s) = stack.pop() {
                        (now, before) = s;
                    }
                }
                Item::Move(_) => {}
            }
        }
        flush(&mut run, &mut ops);
        ops.push(0);
    }
    for part in [&ops, &line, &lens] {
        put_varint(&mut o, part.len() as u64);
    }
    [ops, line, lens, text].iter().for_each(|p| o.extend(p));
    o
}

fn decode_notes(raw: &[u8], moves: &Moves, start: impl Fn(usize) -> Result<Option<cozy_chess::Board>>) -> Result<Vec<Vec<Item>>> {
    let mut c = Cur(raw);
    let n = moves.len();
    let has = c.take(n)?;
    let (a, b, d) = (c.varint()? as usize, c.varint()? as usize, c.varint()? as usize);
    let (mut ops, mut line, mut lens, mut text) = (Cur(c.take(a)?), Cur(c.take(b)?), Cur(c.take(d)?), c);
    let mut out = vec![vec![]; n];
    for (i, out) in out.iter_mut().enumerate().filter(|(i, _)| has[*i] != 0) {
        let start = start(i)?.unwrap_or_default();
        let mut now = Decoder::new(&start);
        // Re-reading the main line keeps the decoder's view of the board up to date.
        let (mut e, mut main) = (Encoder::new(&start), vec![]);
        moves.game(i).iter().for_each(|m| e.put(*m, &mut main));
        let (mut codes, mut before, mut stack) = (Cur(&main), now.clone(), vec![]);
        loop {
            match ops.u8()? {
                0 => break,
                1 => {
                    let len = lens.varint()? as usize;
                    let s = std::str::from_utf8(text.take(len)?).map_err(|_| Error::Corrupt("comment is not UTF-8"))?;
                    out.push(Item::Comment(s.to_owned()));
                }
                2 => out.push(Item::Nag(ops.u8()?)),
                3 => {
                    stack.push((now.clone(), before.clone()));
                    now = before.clone();
                    out.push(Item::Open);
                }
                4 => {
                    (now, before) = stack.pop().ok_or(Error::Corrupt("variation closed twice"))?;
                    out.push(Item::Close);
                }
                op @ (5 | 6) => {
                    let count = u32::try_from(ops.varint()?).map_err(|_| Error::Corrupt("run too long"))?;
                    if (op == 5) != stack.is_empty() {
                        return Err(Error::Corrupt("notes do not match the moves"));
                    }
                    for _ in 0..count {
                        before = now.clone();
                        let m = if op == 5 { now.get(&mut codes)? } else { now.get(&mut line)? };
                        if op == 6 {
                            out.push(Item::Move(m));
                        }
                    }
                    if op == 5 {
                        out.push(Item::Main(count));
                    }
                }
                _ => return Err(Error::Corrupt("unknown note")),
            }
        }
        if !stack.is_empty() {
            return Err(Error::Corrupt("variation left open"));
        }
    }
    [ops, line, lens, text].iter().try_for_each(Cur::end)?;
    Ok(out)
}

type Raw = (String, Encoding, Option<(i64, i64)>, Vec<u8>);

fn encode_block(games: &[Game]) -> Result<(Vec<u8>, BlockInfo)> {
    games.par_iter().try_for_each(Game::validate)?;
    let mut raw: Vec<Raw> = vec![];
    let ints = |name: &str, v: Vec<Option<i64>>| {
        let range = v.iter().flatten().min().copied().zip(v.iter().flatten().max().copied());
        (name.to_owned(), Encoding::Ints, range, Ints::encode(&v))
    };
    let mut names: Vec<&str> = vec![];
    for g in games {
        for (name, _) in &g.fields {
            if !names.contains(&name.as_ref()) {
                names.push(name);
            }
        }
    }
    names.sort();
    for name in names {
        let v: Vec<Option<&Value>> = games.iter().map(|g| g.get(name)).collect();
        let texts: Vec<Option<&str>> = v.iter().map(|v| if let Some(Value::Text(s)) = v { Some(s.as_str()) } else { None }).collect();
        let numbers: Vec<Option<i64>> = v.iter().map(|v| if let Some(Value::Int(i)) = v { Some(*i) } else { None }).collect();
        match (texts.iter().any(Option::is_some), numbers.iter().any(Option::is_some)) {
            (true, true) => return Err(Error::Invalid(format!("field {name:?} mixes numbers and text"))),
            (true, _) => raw.push((name.to_owned(), Encoding::Texts, None, Texts::encode(&texts))),
            _ => raw.push(ints(name, numbers)),
        }
    }
    let plies: u64 = games.iter().map(|g| g.moves.len() as u64).sum();
    raw.push(ints("plies", games.iter().map(|g| Some(g.moves.len() as i64)).collect()));
    let starts = games.par_iter().map(|g| start_of(g.text("start_position"))).collect::<Result<Vec<_>>>()?;
    let (standard, mut codes) = (cozy_chess::Board::default(), vec![]);
    for (g, s) in games.iter().zip(&starts) {
        let mut e = Encoder::new(s.as_ref().unwrap_or(&standard));
        g.moves.iter().for_each(|m| e.put(*m, &mut codes));
    }
    raw.push(("moves".into(), Encoding::Moves, None, codes));
    for (name, pick) in [("clock", (|g| &g.clock[..]) as fn(&Game) -> &[Option<i32>]), ("eval", |g| &g.eval[..])] {
        if games.iter().any(|g| !pick(g).is_empty()) {
            raw.push((name.into(), Encoding::Series, None, wire::encode_series(games.iter().map(pick))));
        }
    }
    if games.iter().any(|g| !g.notes.is_empty()) {
        raw.push(("notes".into(), Encoding::Notes, None, encode_notes(games, &starts)));
    }
    if games.iter().any(|g| g.source.is_some()) {
        raw.push((
            "source".into(),
            Encoding::Blobs,
            None,
            wire::encode_blobs(&games.iter().map(|g| g.source.as_deref()).collect::<Vec<_>>()),
        ));
    }

    let packed = raw.par_iter().map(|r| compress(&r.3)).collect::<Result<Vec<_>>>()?;
    let sections = raw.iter().zip(&packed).map(|((name, enc, range, raw), data)| Section {
        name: name.clone(),
        encoding: Some(*enc),
        range: *range,
        compressed: data.len(),
        raw: raw.len(),
        offset: 0,
    });
    let mut h = vec![];
    put_header(&mut h, &BlockInfo { games: games.len(), plies, first_game: 0, sections: sections.collect() });
    let header = compress(&h)?;
    let mut o = BLOCK_MAGIC.to_vec();
    o.extend((header.len() as u32).to_le_bytes());
    o.extend((h.len() as u32).to_le_bytes());
    o.extend(header);
    let info = parse_header(&mut Cur(&h), o.len() as u64)?;
    packed.iter().for_each(|p| o.extend(p));
    Ok((o, info))
}

/// Header flags: 1 = critical (refuse the file if unknown), 2 = has a range.
fn parse_header(c: &mut Cur, mut offset: u64) -> Result<BlockInfo> {
    let (games, plies) = (c.varint()?, c.varint()?);
    if games > 1 << 24 || plies > MAX_RAW as u64 {
        return Err(Error::Corrupt("block too large"));
    }
    let mut sections = vec![];
    for _ in 0..c.count()? {
        let len = c.count()?;
        let name = std::str::from_utf8(c.take(len)?).map_err(|_| Error::Corrupt("section name"))?.to_owned();
        let (encoding, flags) = (Encoding::from(c.u8()?), c.u8()?);
        if encoding.is_none() && flags & 1 == 1 {
            return Err(Error::Unsupported(format!("section {name:?} needs a newer version")));
        }
        let range = if flags & 2 > 0 { Some((c.signed()?, c.signed()?)) } else { None };
        let (raw, compressed) = (c.varint()? as usize, c.varint()? as usize);
        sections.push(Section { name, encoding, range, compressed, raw, offset });
        offset = offset.checked_add(compressed as u64).ok_or(Error::Corrupt("section size"))?;
    }
    Ok(BlockInfo { games: games as usize, plies, first_game: 0, sections })
}

fn put_header(o: &mut Vec<u8>, b: &BlockInfo) {
    for v in [b.games as u64, b.plies, b.sections.len() as u64] {
        put_varint(o, v);
    }
    for s in &b.sections {
        put_varint(o, s.name.len() as u64);
        o.extend(s.name.as_bytes());
        o.push(s.encoding.map_or(0, |e| e as u8));
        o.push(s.range.is_some() as u8 * 2);
        if let Some((lo, hi)) = s.range {
            put_varint(o, zigzag(lo));
            put_varint(o, zigzag(hi));
        }
        put_varint(o, s.raw as u64);
        put_varint(o, s.compressed as u64);
    }
}

/// Where [`Writer::create`] writes until the file is complete.
pub struct Partial {
    out: BufWriter<File>,
    temporary: PathBuf,
    path: PathBuf,
}
impl Write for Partial {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.out.write(b)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.out.flush()
    }
}

pub struct Writer<W: Write> {
    out: W,
    at: u64,
    pending: Vec<Game>,
    blocks: Vec<BlockInfo>,
}

impl<W: Write> Writer<W> {
    pub fn new(mut out: W) -> Result<Writer<W>> {
        out.write_all(MAGIC)?;
        Ok(Writer { out, at: MAGIC.len() as u64, pending: vec![], blocks: vec![] })
    }
    pub fn push(&mut self, game: Game) -> Result<()> {
        self.pending.push(game);
        if self.pending.len() >= BLOCK_GAMES * rayon::current_num_threads() { self.flush() } else { Ok(()) }
    }
    /// Writes the games received so far, even if the last block is not full.
    pub fn flush(&mut self) -> Result<()> {
        let games = std::mem::take(&mut self.pending);
        for (bytes, mut info) in games.par_chunks(BLOCK_GAMES).map(encode_block).collect::<Result<Vec<_>>>()? {
            info.sections.iter_mut().for_each(|s| s.offset += self.at);
            self.out.write_all(&bytes)?;
            self.at += bytes.len() as u64;
            self.blocks.push(info);
        }
        Ok(())
    }
    /// Writes the directory and footer. Without this call only [`Reader::recover`] can read the file.
    pub fn finish(mut self) -> Result<W> {
        self.flush()?;
        let mut d = vec![];
        put_varint(&mut d, self.blocks.len() as u64);
        for b in &self.blocks {
            put_varint(&mut d, b.sections.first().map_or(0, |s| s.offset));
            put_header(&mut d, b);
        }
        let packed = compress(&d)?;
        self.out.write_all(&packed)?;
        for v in [self.blocks.iter().map(|b| b.games as u64).sum(), self.blocks.iter().map(|b| b.plies).sum(), self.at] {
            self.out.write_all(&u64::to_le_bytes(v))?;
        }
        for v in [packed.len() as u32, d.len() as u32, VERSION, 0] {
            self.out.write_all(&v.to_le_bytes())?;
        }
        self.out.write_all(MAGIC)?;
        self.out.flush()?;
        Ok(self.out)
    }
}

impl Writer<Partial> {
    /// A file that appears under its name only when [`Writer::close`] succeeds.
    pub fn create(path: impl AsRef<Path>) -> Result<Writer<Partial>> {
        let path = path.as_ref().to_owned();
        let mut temporary = path.as_os_str().to_owned();
        temporary.push(".partial");
        let out = BufWriter::with_capacity(1 << 20, File::create(&temporary)?);
        Writer::new(Partial { out, temporary: temporary.into(), path })
    }
    pub fn close(self) -> Result<()> {
        let p = self.finish()?;
        p.out.get_ref().sync_all()?;
        Ok(std::fs::rename(p.temporary, p.path)?)
    }
}

impl Writer<File> {
    /// Continues an existing file. Its blocks are not rewritten; an interrupted append can be recovered.
    pub fn append(path: impl AsRef<Path>) -> Result<Writer<File>> {
        let r = Reader::open(&path)?;
        let mut out = File::options().write(true).open(path)?;
        out.set_len(r.data_end)?;
        out.seek(SeekFrom::Start(r.data_end))?;
        Ok(Writer { out, at: r.data_end, pending: vec![], blocks: r.blocks })
    }
}

pub struct Reader {
    file: File,
    data_end: u64,
    blocks: Vec<BlockInfo>,
}

fn read_at(f: &File, offset: u64, len: usize) -> Result<Vec<u8>> {
    let mut v = vec![0; len];
    #[cfg(unix)]
    std::os::unix::fs::FileExt::read_exact_at(f, &mut v, offset)?;
    #[cfg(windows)]
    {
        let mut done = 0;
        while done < len {
            match std::os::windows::fs::FileExt::seek_read(f, &mut v[done..], offset + done as u64)? {
                0 => return Err(Error::Corrupt("file ends early")),
                n => done += n,
            }
        }
    }
    Ok(v)
}

impl Reader {
    /// Reads the footer and the directory, not the games.
    pub fn open(path: impl AsRef<Path>) -> Result<Reader> {
        let mut file = File::open(path)?;
        let size = file.metadata()?.len();
        if size < (MAGIC.len() + FOOTER) as u64 {
            return Err(Error::Corrupt("not a chesstensors file"));
        }
        let mut magic = [0; 8];
        file.read_exact(&mut magic)?;
        if &magic != MAGIC {
            return Err(Error::Corrupt("not a chesstensors file"));
        }
        let f = read_at(&file, size - FOOTER as u64, FOOTER)?;
        if &f[40..] != MAGIC {
            return Err(Error::Corrupt("no footer; the file was not finished"));
        }
        let long = |i: usize| u64::from_le_bytes(f[i..i + 8].try_into().unwrap());
        let word = |i: usize| u32::from_le_bytes(f[i..i + 4].try_into().unwrap());
        let (games, plies, data_end, packed, raw) = (long(0), long(8), long(16), word(24), word(28));
        if word(32) != VERSION || word(36) != 0 {
            return Err(Error::Unsupported(format!("format version {}", word(32))));
        }
        if data_end.checked_add(packed as u64 + FOOTER as u64) != Some(size) {
            return Err(Error::Corrupt("directory position"));
        }
        let d = decompress(&read_at(&file, data_end, packed as usize)?, raw as usize)?;
        let mut c = Cur(&d);
        let blocks = (0..c.count()?)
            .map(|_| {
                let at = c.varint()?;
                parse_header(&mut c, at)
            })
            .collect::<Result<Vec<_>>>()?;
        c.end()?;
        let r = Reader { file, data_end, blocks }.numbered()?;
        if r.games() != games || r.plies() != plies {
            return Err(Error::Corrupt("totals do not match"));
        }
        Ok(r)
    }
    /// Reads a file that was cut short, by walking its blocks. Returns every complete block.
    pub fn recover(path: impl AsRef<Path>) -> Result<Reader> {
        let file = File::open(path)?;
        let size = file.metadata()?.len();
        if size < 8 || read_at(&file, 0, 8)? != MAGIC {
            return Err(Error::Corrupt("not a chesstensors file"));
        }
        let (mut at, mut blocks) = (8, vec![]);
        while let Some((info, end)) = Self::block_at(&file, at, size) {
            blocks.push(info);
            at = end;
        }
        Reader { file, data_end: at, blocks }.numbered()
    }
    fn block_at(file: &File, at: u64, size: u64) -> Option<(BlockInfo, u64)> {
        let head = (at + 12 <= size).then(|| read_at(file, at, 12).ok()).flatten()?;
        let word = |i: usize| u32::from_le_bytes(head[i..i + 4].try_into().unwrap());
        let data = at + 12 + word(4) as u64;
        if &head[..4] != BLOCK_MAGIC || data > size {
            return None;
        }
        let h = decompress(&read_at(file, at + 12, word(4) as usize).ok()?, word(8) as usize).ok()?;
        let info = parse_header(&mut Cur(&h), data).ok()?;
        let end = info.sections.last().map_or(data, |s| s.offset + s.compressed as u64);
        (end <= size).then_some((info, end))
    }
    fn numbered(mut self) -> Result<Reader> {
        let mut n = 0;
        for b in &mut self.blocks {
            b.first_game = n;
            n += b.games as u64;
            if b.sections.iter().any(|s| s.offset + s.compressed as u64 > self.data_end) {
                return Err(Error::Corrupt("section outside the file"));
            }
        }
        Ok(self)
    }
    pub fn games(&self) -> u64 {
        self.blocks.iter().map(|b| b.games as u64).sum()
    }
    pub fn plies(&self) -> u64 {
        self.blocks.iter().map(|b| b.plies).sum()
    }
    pub fn blocks(&self) -> &[BlockInfo] {
        &self.blocks
    }
    pub fn block(&self, index: usize) -> Block<'_> {
        Block { file: &self.file, info: &self.blocks[index] }
    }
    /// One game by number. Decodes its whole block: to read many games, go block by block.
    pub fn game(&self, number: u64) -> Result<Option<Game>> {
        let k = self.blocks.partition_point(|b| b.first_game + b.games as u64 <= number);
        let Some(b) = self.blocks.get(k) else { return Ok(None) };
        Ok(Some(self.block(k).games()?.swap_remove((number - b.first_game) as usize)))
    }
}

/// The main lines of a block, back to back.
pub struct Moves {
    pub moves: Vec<Move>,
    /// Game `i` owns `moves[offsets[i]..offsets[i + 1]]`.
    pub offsets: Vec<usize>,
}
impl Moves {
    pub fn len(&self) -> usize {
        self.offsets.len() - 1
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn game(&self, i: usize) -> &[Move] {
        &self.moves[self.offsets[i]..self.offsets[i + 1]]
    }
}

/// Reads only the sections you ask for. Absent sections give `None`.
pub struct Block<'a> {
    file: &'a File,
    info: &'a BlockInfo,
}

impl Block<'_> {
    pub fn info(&self) -> &BlockInfo {
        self.info
    }
    fn section(&self, name: &str, want: Encoding) -> Result<Option<Vec<u8>>> {
        let Some(s) = self.info.sections.iter().find(|s| s.name == name) else { return Ok(None) };
        if s.encoding != Some(want) {
            return Err(Error::Unsupported(format!("section {name:?} is not {want:?}")));
        }
        decompress(&read_at(self.file, s.offset, s.compressed)?, s.raw).map(Some)
    }
    /// Which games have a field, or `clock`, `eval` or `notes`.
    pub fn present(&self, name: &str) -> Result<Vec<bool>> {
        let n = self.info.games;
        let Some(s) = self.info.sections.iter().find(|s| s.name == name) else { return Ok(vec![false; n]) };
        match s.encoding {
            Some(Encoding::Ints) => Ok(self.ints(name)?.map_or(vec![], |v| v.0.iter().map(Option::is_some).collect())),
            Some(Encoding::Texts) => Ok(self.texts(name)?.map_or(vec![], |v| (0..n).map(|i| v.get(i).is_some()).collect())),
            // Both start with one byte per game.
            Some(e @ (Encoding::Series | Encoding::Notes)) => {
                let raw = self.section(name, e)?.unwrap_or_default();
                Ok(Cur(&raw).take(n)?.iter().map(|b| *b != 0).collect())
            }
            _ => Err(Error::Unsupported(format!("section {name:?}"))),
        }
    }
    pub fn ints(&self, name: &str) -> Result<Option<Ints>> {
        self.section(name, Encoding::Ints)?.map(|s| Ints::decode(&s, self.info.games)).transpose()
    }
    pub fn texts(&self, name: &str) -> Result<Option<Texts>> {
        self.section(name, Encoding::Texts)?.map(|s| Texts::decode(&s, self.info.games)).transpose()
    }
    pub fn moves(&self) -> Result<Moves> {
        let lens = self.ints("plies")?.ok_or(Error::Corrupt("no plies"))?;
        let (mut offsets, mut end) = (vec![0usize], 0u64);
        for n in &lens.0 {
            end = end.saturating_add(n.and_then(|n| u64::try_from(n).ok()).ok_or(Error::Corrupt("ply count"))?);
            offsets.push(end as usize);
        }
        if end != self.info.plies {
            return Err(Error::Corrupt("ply count"));
        }
        let raw = self.section("moves", Encoding::Moves)?.ok_or(Error::Corrupt("no moves"))?;
        if end > raw.len() as u64 {
            return Err(Error::Corrupt("ply count"));
        }
        let starts = self.texts("start_position")?;
        let (mut c, mut moves) = (Cur(&raw), Vec::with_capacity(end as usize));
        for i in 0..self.info.games {
            let start = start_of(starts.as_ref().and_then(|s| s.get(i)))?;
            let mut d = start.as_ref().map_or_else(Decoder::standard, Decoder::new);
            for _ in offsets[i]..offsets[i + 1] {
                moves.push(d.get(&mut c)?);
            }
        }
        c.end()?;
        Ok(Moves { moves, offsets })
    }
    fn series(&self, name: &str, moves: &Moves) -> Result<Vec<Vec<Option<i32>>>> {
        let plies: Vec<usize> = moves.offsets.windows(2).map(|w| w[1] - w[0]).collect();
        match self.section(name, Encoding::Series)? {
            Some(s) => wire::decode_series(&s, &plies),
            None => Ok(vec![vec![]; plies.len()]),
        }
    }
    /// Milliseconds left after each move; empty for games without clocks.
    pub fn clocks(&self, moves: &Moves) -> Result<Vec<Vec<Option<i32>>>> {
        self.series("clock", moves)
    }
    /// Evaluation after each move, see [`crate::MATE`]; empty for games without them.
    pub fn evals(&self, moves: &Moves) -> Result<Vec<Vec<Option<i32>>>> {
        self.series("eval", moves)
    }
    pub fn notes(&self, moves: &Moves) -> Result<Vec<Vec<Item>>> {
        let Some(s) = self.section("notes", Encoding::Notes)? else { return Ok(vec![vec![]; moves.len()]) };
        let starts = self.texts("start_position")?;
        decode_notes(&s, moves, |i| start_of(starts.as_ref().and_then(|s| s.get(i))))
    }
    /// Every game, with everything this version understands.
    pub fn games(&self) -> Result<Vec<Game>> {
        let n = self.info.games;
        let moves = self.moves()?;
        let (clocks, evals, notes) = (self.clocks(&moves)?, self.evals(&moves)?, self.notes(&moves)?);
        let sources = match self.section("source", Encoding::Blobs)? {
            Some(s) => wire::decode_blobs(&s, n)?,
            None => vec![None; n],
        };
        let rest = clocks.into_iter().zip(evals).zip(notes).zip(sources).enumerate();
        let mut games: Vec<Game> = rest
            .map(|(i, (((clock, eval), notes), source))| Game { fields: vec![], moves: moves.game(i).to_vec(), clock, eval, notes, source })
            .collect();
        for s in self.info.sections.iter().filter(|s| !RESERVED.contains(&s.name.as_str())) {
            let name: Cow<'static, str> =
                crate::fields::REGISTRY.iter().find(|f| f.0 == s.name).map_or_else(|| s.name.clone().into(), |f| f.0.into());
            match s.encoding {
                Some(Encoding::Ints) => {
                    let v = self.ints(&s.name)?.unwrap_or(Ints(vec![]));
                    games.iter_mut().zip(v.0).for_each(|(g, v)| {
                        if let Some(v) = v {
                            g.set(name.clone(), Value::Int(v))
                        }
                    });
                }
                Some(Encoding::Texts) => {
                    let Some(v) = self.texts(&s.name)? else { continue };
                    games.iter_mut().enumerate().for_each(|(i, g)| {
                        if let Some(v) = v.get(i) {
                            g.set(name.clone(), Value::Text(v.to_owned()))
                        }
                    });
                }
                _ => {}
            }
        }
        Ok(games)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checksums catch accidents. This covers input built to pass them.
    #[test]
    fn hostile_sections_are_errors_not_panics() {
        let text = "[White \"A\"]\n[Black \"B\"]\n[WhiteElo \"1500\"]\n\n1. e4 { [%clk 0:01:00] } 1... e5 (1... c5 {x} 2. Nf3) 2. Nf3 $1 Nc6 3. Bb5 a6 4. O-O *\n\n";
        let game = pgn::parse(text.as_bytes(), false).unwrap();
        let moves = Moves { offsets: vec![0, game.moves.len()], moves: game.moves.clone() };
        let mut codes = vec![];
        let mut e = Encoder::new(&cozy_chess::Board::default());
        game.moves.iter().for_each(|m| e.put(*m, &mut codes));
        let sections = [
            codes,
            encode_notes(std::slice::from_ref(&game), &[None]),
            wire::encode_series([&game.clock[..]].into_iter()),
            Texts::encode(&[Some("abc"), None, Some("abc")]),
            Ints::encode(&[Some(1500), None, Some(-3)]),
        ];
        for s in &sections {
            for i in 0..s.len() {
                for b in 0..=255u8 {
                    let mut s = s.clone();
                    s[i] = b;
                    let mut c = Cur(&s);
                    let mut d = Decoder::standard();
                    while d.get(&mut c).is_ok() {}
                    let _ = decode_notes(&s, &moves, |_| Ok(None));
                    let _ = wire::decode_series(&s, &[game.moves.len()]);
                    let _ = Ints::decode(&s, 3);
                    let _ = wire::decode_blobs(&s, 3);
                    let _ = parse_header(&mut Cur(&s), 0);
                    if let Ok(t) = Texts::decode(&s, 3) {
                        (0..3).for_each(|i| {
                            let _ = t.get(i).map(str::len);
                        });
                    }
                }
            }
        }
    }
}
