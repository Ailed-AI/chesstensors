//! Thin bindings: arrays in, arrays out. The Python side gives them a friendly shape.
//!
//! Nothing here but `pack` uses rayon, whose threads do not survive the fork of a DataLoader worker.

use chesstensors::file::Moves;
use chesstensors::positions::Vocabulary;
use chesstensors::{Error, Query, Reader, export, pgn};
use numpy::{IntoPyArray, PyArray1, PyReadonlyArray1};
use pyo3::exceptions::{PyIndexError, PyOSError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::PyDict;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

fn error(e: Error) -> PyErr {
    match e {
        Error::Io(e) => PyOSError::new_err(e),
        e => PyValueError::new_err(e.to_string()),
    }
}
type Array<'py, T> = Bound<'py, PyArray1<T>>;

#[pyclass(frozen)]
struct File(Arc<Reader>);

#[pymethods]
impl File {
    #[new]
    fn new(path: PathBuf) -> PyResult<File> {
        Reader::open(path).map(|r| File(Arc::new(r))).map_err(error)
    }
    fn games(&self) -> u64 {
        self.0.games()
    }
    fn plies(&self) -> u64 {
        self.0.plies()
    }
    fn blocks(&self) -> usize {
        self.0.blocks().len()
    }
    fn block(&self, index: usize) -> PyResult<Block> {
        if index >= self.0.blocks().len() {
            return Err(PyIndexError::new_err("block out of range"));
        }
        Ok(Block { file: self.0.clone(), index, moves: OnceLock::new() })
    }
    fn pgn(&self, py: Python, game: u64) -> PyResult<Option<Vec<u8>>> {
        py.detach(|| self.0.game(game)?.map(|g| pgn::export(&g)).transpose()).map_err(error)
    }
}

#[pyclass(frozen)]
struct Block {
    file: Arc<Reader>,
    index: usize,
    moves: OnceLock<Moves>,
}
impl Block {
    fn block(&self) -> chesstensors::Block<'_> {
        self.file.block(self.index)
    }
    fn line(&self) -> chesstensors::Result<&Moves> {
        if self.moves.get().is_none() {
            let _ = self.moves.set(self.block().moves()?);
        }
        Ok(self.moves.get().unwrap())
    }
    #[allow(clippy::type_complexity)]
    fn series<'py>(
        &self,
        py: Python<'py>,
        read: fn(&chesstensors::Block, &Moves) -> chesstensors::Result<Vec<Vec<Option<i32>>>>,
    ) -> PyResult<Array<'py, f64>> {
        let flat = py.detach(|| {
            let line = self.line()?;
            let mut o = Vec::with_capacity(line.moves.len());
            for (i, game) in read(&self.block(), line)?.iter().enumerate() {
                o.extend(game.iter().map(|v| v.map_or(f64::NAN, f64::from)));
                o.resize(line.offsets[i + 1], f64::NAN);
            }
            Ok(o)
        });
        Ok(flat.map_err(error)?.into_pyarray(py))
    }
}

#[pymethods]
impl Block {
    fn games(&self) -> usize {
        self.block().info().games
    }
    fn plies(&self) -> u64 {
        self.block().info().plies
    }
    fn first_game(&self) -> u64 {
        self.block().info().first_game
    }
    /// Name and range of each section.
    fn sections(&self) -> Vec<(String, Option<(i64, i64)>)> {
        self.block().info().sections.iter().map(|s| (s.name.clone(), s.range)).collect()
    }
    fn numbers<'py>(&self, py: Python<'py>, name: &str) -> PyResult<Option<Array<'py, f64>>> {
        let Some(v) = py.detach(|| self.block().ints(name)).map_err(error)? else { return Ok(None) };
        if v.0.iter().flatten().any(|v| v.abs() > 1 << 53) {
            return Err(PyValueError::new_err(format!("{name} has integers too large for a float")));
        }
        let v: Vec<f64> = v.0.iter().map(|v| v.map_or(f64::NAN, |v| v as f64)).collect();
        Ok(Some(v.into_pyarray(py)))
    }
    #[allow(clippy::type_complexity)]
    fn texts<'py>(&self, py: Python<'py>, name: &str) -> PyResult<Option<(Array<'py, i32>, Vec<String>)>> {
        let Some(t) = py.detach(|| self.block().texts(name)).map_err(error)? else { return Ok(None) };
        let codes: Vec<i32> = t.codes().iter().map(|c| c.map_or(-1, |c| c as i32)).collect();
        Ok(Some((codes.into_pyarray(py), t.values().map(str::to_owned).collect())))
    }
    fn find<'py>(&self, py: Python<'py>, search: &str) -> PyResult<Array<'py, i64>> {
        let found = py.detach(|| Query::parse(search)?.find(&self.block())).map_err(error)?;
        Ok(found.into_iter().map(|i| i as i64).collect::<Vec<_>>().into_pyarray(py))
    }
    fn offsets<'py>(&self, py: Python<'py>) -> PyResult<Array<'py, i64>> {
        let line = py.detach(|| self.line()).map_err(error)?;
        Ok(line.offsets.iter().map(|o| *o as i64).collect::<Vec<_>>().into_pyarray(py))
    }
    fn moves<'py>(&self, py: Python<'py>) -> PyResult<Array<'py, u16>> {
        let line = py.detach(|| self.line()).map_err(error)?;
        Ok(line.moves.iter().map(|m| m.0).collect::<Vec<_>>().into_pyarray(py))
    }
    /// The main line of each game in UCI.
    fn uci(&self, py: Python) -> PyResult<Vec<String>> {
        py.detach(|| self.block().games()?.iter().map(export::moves).collect::<chesstensors::Result<_>>()).map_err(error)
    }
    fn clock<'py>(&self, py: Python<'py>) -> PyResult<Array<'py, f64>> {
        self.series(py, |b, m| b.clocks(m))
    }
    fn eval<'py>(&self, py: Python<'py>) -> PyResult<Array<'py, f64>> {
        self.series(py, |b, m| b.evals(m))
    }
    fn positions<'py>(&self, py: Python<'py>, plies: PyReadonlyArray1<i64>, vocabulary: Option<&Moveset>) -> PyResult<Bound<'py, PyDict>> {
        let plies = plies.as_array().iter().map(|p| usize::try_from(*p)).collect::<Result<Vec<_>, _>>();
        let plies = plies.map_err(|_| PyValueError::new_err("negative ply"))?;
        let p = py.detach(|| self.block().positions(self.line()?, &plies, vocabulary.map(|v| &v.0))).map_err(error)?;
        // One byte per rank, lowest bit on the a-file, whatever the machine's byte order.
        let bytes = |v: Vec<u64>| v.into_iter().flat_map(u64::to_le_bytes).collect::<Vec<u8>>().into_pyarray(py);
        let d = PyDict::new(py);
        d.set_item("pieces", bytes(p.pieces.concat()))?;
        d.set_item("castling", p.castling.into_pyarray(py))?;
        d.set_item("en_passant", bytes(p.en_passant))?;
        d.set_item("moves", p.moves.into_pyarray(py))?;
        d.set_item("moved", p.moved.into_pyarray(py))?;
        d.set_item("captured", p.captured.into_pyarray(py))?;
        d.set_item("check", p.check.into_pyarray(py))?;
        d.set_item("legal", bytes(p.legal))?;
        Ok(d)
    }
}

#[pyclass(frozen)]
struct Moveset(Vocabulary);

#[pymethods]
impl Moveset {
    #[new]
    fn new(codes: Vec<u16>) -> PyResult<Moveset> {
        Vocabulary::new(&codes).map(Moveset).map_err(error)
    }
}

/// Games read, games that could not be, and the first reasons why.
#[pyfunction]
fn pack(py: Python, source: PathBuf, target: PathBuf, exact: bool) -> PyResult<(u64, u64, Vec<String>)> {
    py.detach(|| {
        let mut why = vec![];
        let report = |line: u64, e: &Error| {
            if why.len() < 10 {
                why.push(format!("line {line}: {e}"));
            }
        };
        let (good, bad) = pgn::pack(pgn::open(source)?, target, exact, report)?;
        Ok((good, bad, why))
    })
    .map_err(error)
}

#[pyfunction]
fn is_registered(name: &str) -> bool {
    chesstensors::fields::kind_of(name).is_some()
}

#[pymodule]
fn _native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<File>()?;
    m.add_class::<Block>()?;
    m.add_class::<Moveset>()?;
    m.add_function(wrap_pyfunction!(pack, m)?)?;
    m.add_function(wrap_pyfunction!(is_registered, m)?)
}
