//! Byte-level encodings. Decoders never trust their input: damage is an error, not a panic.

use crate::{Error, Result};
use std::collections::HashMap;

pub(crate) struct Cur<'a>(pub &'a [u8]);

impl<'a> Cur<'a> {
    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n).ok_or(Error::Corrupt("section ends early"))?;
        self.0 = b;
        Ok(a)
    }
    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    pub fn varint(&mut self) -> Result<u64> {
        let mut v = 0;
        for shift in (0..64).step_by(7) {
            let b = self.u8()?;
            v |= ((b & 127) as u64) << shift;
            if b < 128 {
                return Ok(v);
            }
        }
        Err(Error::Corrupt("number too long"))
    }
    /// A count of things that each take at least one byte of what is left.
    pub fn count(&mut self) -> Result<usize> {
        let n = self.varint()?;
        if n > self.0.len() as u64 { Err(Error::Corrupt("count too large")) } else { Ok(n as usize) }
    }
    pub fn signed(&mut self) -> Result<i64> {
        self.varint().map(unzigzag)
    }
    pub fn end(&self) -> Result<()> {
        if self.0.is_empty() { Ok(()) } else { Err(Error::Corrupt("trailing bytes in section")) }
    }
}

pub(crate) fn put_varint(o: &mut Vec<u8>, mut v: u64) {
    while v > 127 {
        o.push(v as u8 | 128);
        v >>= 7;
    }
    o.push(v as u8);
}
pub(crate) fn zigzag(v: i64) -> u64 {
    ((v << 1) ^ (v >> 63)) as u64
}
fn unzigzag(v: u64) -> i64 {
    (v >> 1) as i64 ^ -((v & 1) as i64)
}

/// Byte planes: all lowest bytes, then all second bytes... similar bytes end up together.
fn put_planes(o: &mut Vec<u8>, v: &[u64]) {
    let width = (64 - v.iter().max().map_or(0, |m| m.leading_zeros() as usize).min(64)).div_ceil(8);
    let width = if v.iter().all(|x| *x == 0) { 0 } else { width };
    o.push(width as u8);
    for p in 0..width {
        o.extend(v.iter().map(|x| (x >> (8 * p)) as u8));
    }
}
fn planes(c: &mut Cur, n: usize) -> Result<Vec<u64>> {
    let width = c.u8()? as usize;
    if width > 8 {
        return Err(Error::Corrupt("integer too wide"));
    }
    let mut v = vec![0u64; n];
    for p in 0..width {
        for (x, b) in v.iter_mut().zip(c.take(n)?) {
            *x |= (*b as u64) << (8 * p);
        }
    }
    Ok(v)
}

/// One optional integer per game.
#[derive(Debug, Clone, PartialEq)]
pub struct Ints(pub Vec<Option<i64>>);

/// Integers must stay within this range, so that differences never overflow.
pub(crate) const INT_LIMIT: i64 = 1 << 62;

impl Ints {
    pub(crate) fn encode(v: &[Option<i64>]) -> Vec<u8> {
        let lo = v.iter().flatten().min().copied().unwrap_or(0);
        let mut o = vec![];
        put_varint(&mut o, zigzag(lo));
        put_planes(&mut o, &v.iter().map(|x| x.map_or(0, |x| (x - lo) as u64 + 1)).collect::<Vec<_>>());
        o
    }
    pub(crate) fn decode(raw: &[u8], n: usize) -> Result<Ints> {
        let mut c = Cur(raw);
        let lo = c.signed()?;
        let v = planes(&mut c, n)?;
        c.end()?;
        Ok(Ints(v.into_iter().map(|x| (x > 0).then(|| lo.wrapping_add((x - 1) as i64))).collect()))
    }
}

/// One optional string per game. Repeated strings are stored once.
#[derive(Debug, Clone)]
pub struct Texts {
    data: String,
    ends: Vec<u32>,
    /// 0 is absent, k is string k-1. Without it, game i has string i.
    ids: Option<Vec<u32>>,
}

impl Texts {
    pub(crate) fn encode(v: &[Option<&str>]) -> Vec<u8> {
        let mut seen: HashMap<&str, u64> = HashMap::new();
        let mut dict = vec![];
        let ids: Vec<u64> = v
            .iter()
            .map(|s| {
                s.map_or(0, |s| {
                    *seen.entry(s).or_insert_with(|| {
                        dict.push(s);
                        dict.len() as u64
                    })
                })
            })
            .collect();
        let direct = dict.len() * 2 > v.len() && v.iter().all(|s| s.is_some());
        let all: Vec<&str> = if direct { v.iter().flatten().copied().collect() } else { dict };
        let mut o = vec![direct as u8];
        put_varint(&mut o, all.len() as u64);
        all.iter().for_each(|s| put_varint(&mut o, s.len() as u64));
        all.iter().for_each(|s| o.extend(s.as_bytes()));
        if !direct {
            put_planes(&mut o, &ids);
        }
        o
    }
    pub(crate) fn decode(raw: &[u8], n: usize) -> Result<Texts> {
        let mut c = Cur(raw);
        let direct = c.u8()? == 1;
        let count = c.count()?;
        let (mut ends, mut end) = (Vec::with_capacity(count), 0u64);
        for _ in 0..count {
            end = end.saturating_add(c.varint()?);
            ends.push(u32::try_from(end).map_err(|_| Error::Corrupt("text too long"))?);
        }
        let data = std::str::from_utf8(c.take(end as usize)?).map_err(|_| Error::Corrupt("text is not UTF-8"))?.to_owned();
        if !ends.iter().all(|e| data.is_char_boundary(*e as usize)) {
            return Err(Error::Corrupt("text cut inside a character"));
        }
        let ids = if direct {
            if count != n {
                return Err(Error::Corrupt("wrong number of texts"));
            }
            None
        } else {
            let ids = planes(&mut c, n)?;
            if ids.iter().any(|i| *i > count as u64) {
                return Err(Error::Corrupt("unknown text"));
            }
            Some(ids.into_iter().map(|i| i as u32).collect())
        };
        c.end()?;
        Ok(Texts { data, ends, ids })
    }
    fn entry(&self, k: usize) -> &str {
        let start = if k == 0 { 0 } else { self.ends[k - 1] as usize };
        &self.data[start..self.ends[k] as usize]
    }
    pub fn get(&self, game: usize) -> Option<&str> {
        match &self.ids {
            None => Some(self.entry(game)),
            Some(ids) => (ids[game] as usize).checked_sub(1).map(|k| self.entry(k)),
        }
    }
    /// For each game the position of its text in [`Texts::values`], or `None`.
    pub fn codes(&self) -> Vec<Option<usize>> {
        match &self.ids {
            None => (0..self.ends.len()).map(Some).collect(),
            Some(ids) => ids.iter().map(|i| (*i as usize).checked_sub(1)).collect(),
        }
    }
    /// The stored strings. Mostly distinct, but not always.
    pub fn values(&self) -> impl Iterator<Item = &str> {
        (0..self.ends.len()).map(|k| self.entry(k))
    }
    /// Games whose text passes `test`, which runs once per distinct string.
    pub fn matching(&self, test: impl Fn(&str) -> bool) -> Vec<usize> {
        let hit: Vec<bool> = (0..self.ends.len()).map(|k| test(self.entry(k))).collect();
        match &self.ids {
            None => (0..hit.len()).filter(|&i| hit[i]).collect(),
            Some(ids) => (0..ids.len()).filter(|&i| ids[i] > 0 && hit[ids[i] as usize - 1]).collect(),
        }
    }
}

/// One optional number per ply, stored as the change since the same side's previous value.
pub(crate) fn encode_series<'a>(games: impl Iterator<Item = &'a [Option<i32>]> + Clone) -> Vec<u8> {
    let mut o: Vec<u8> = games.clone().map(|g| !g.is_empty() as u8).collect();
    // Clocks are in milliseconds but usually whole seconds: factor that out.
    let unit = if games.clone().flatten().flatten().all(|v| v % 1000 == 0) { 1000 } else { 1 };
    put_varint(&mut o, unit as u64);
    for g in games {
        for side in 0..2 {
            let mut last = 0i64;
            for v in g.iter().skip(side).step_by(2) {
                match v {
                    None => o.push(0),
                    Some(v) => {
                        let v = (v / unit) as i64;
                        put_varint(&mut o, zigzag(v - last) + 1);
                        last = v;
                    }
                }
            }
        }
    }
    o
}
pub(crate) fn decode_series(raw: &[u8], plies: &[usize]) -> Result<Vec<Vec<Option<i32>>>> {
    let mut c = Cur(raw);
    let has = c.take(plies.len())?;
    let unit = c.varint()? as i64;
    let out = plies.iter().zip(has).map(|(&n, &has)| {
        if has == 0 {
            return Ok(vec![]);
        }
        let mut g = vec![None; n];
        for side in 0..2 {
            let mut last = 0i64;
            for v in g.iter_mut().skip(side).step_by(2) {
                let x = c.varint()?;
                if x > 0 {
                    last = last.wrapping_add(unzigzag(x - 1));
                    *v = Some(i32::try_from(last.wrapping_mul(unit)).map_err(|_| Error::Corrupt("number out of range"))?);
                }
            }
        }
        Ok(g)
    });
    let out = out.collect::<Result<_>>()?;
    c.end()?;
    Ok(out)
}

pub(crate) fn encode_blobs(v: &[Option<&[u8]>]) -> Vec<u8> {
    let mut o = vec![];
    v.iter().for_each(|b| put_varint(&mut o, b.map_or(0, |b| b.len() as u64 + 1)));
    v.iter().flatten().for_each(|b| o.extend(*b));
    o
}
pub(crate) fn decode_blobs(raw: &[u8], n: usize) -> Result<Vec<Option<Vec<u8>>>> {
    let mut c = Cur(raw);
    let lens = (0..n).map(|_| c.varint()).collect::<Result<Vec<_>>>()?;
    let out =
        lens.into_iter().map(|l| if l == 0 { Ok(None) } else { Ok(Some(c.take(l as usize - 1)?.to_vec())) }).collect::<Result<_>>()?;
    c.end()?;
    Ok(out)
}
