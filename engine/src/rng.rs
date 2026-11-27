//! The random generator of a battle arena.
//!
//! It gives the same numbers as `random.Random(seed)` of CPython 3.13, call for call,
//! because a battle journal and a saved battle hold the generator state of the Python
//! server. The algorithms follow `Modules/_randommodule.c` and `Lib/random.py`.
//!
//! `gauss` and `sample` use `sin`, `cos` and `ln` of the platform. They agree with
//! CPython when the two use the same C library, which is true on Linux with glibc.

const N: usize = 624;
const M: usize = 397;
const UPPER_MASK: u32 = 0x8000_0000;
const LOWER_MASK: u32 = 0x7fff_ffff;
const TWO_PI: f64 = 2.0 * std::f64::consts::PI;

/// The generator state in the layout of `random.Random.getstate()`.
#[derive(Clone, Debug, PartialEq)]
pub struct State {
    pub words: [u32; N],
    pub index: usize,
    pub gauss_next: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RngError {
    /// `choice` from an empty sequence.
    EmptySequence,
    /// `randrange` or `randint` with no value in the range.
    EmptyRange,
    /// `sample` with more items than the population has.
    SampleTooLarge,
    /// A state that `random.Random.setstate()` also refuses.
    InvalidState,
}

#[derive(Clone)]
pub struct Rng {
    words: [u32; N],
    index: usize,
    gauss_next: Option<f64>,
}

impl Rng {
    /// `random.Random(n)` for an integer `n`, given as the 32-bit words of `abs(n)`,
    /// least significant word first. An empty key is the seed 0.
    pub fn from_key(key: &[u32]) -> Self {
        let zero = [0u32];
        let key = if key.is_empty() { &zero[..] } else { key };
        let mut words = [0u32; N];
        words[0] = 19_650_218;
        for i in 1..N {
            let previous = words[i - 1];
            words[i] = 1_812_433_253u32
                .wrapping_mul(previous ^ (previous >> 30))
                .wrapping_add(i as u32);
        }
        let (mut i, mut j) = (1usize, 0usize);
        for _ in 0..N.max(key.len()) {
            let previous = words[i - 1];
            words[i] = (words[i] ^ (previous ^ (previous >> 30)).wrapping_mul(1_664_525))
                .wrapping_add(key[j])
                .wrapping_add(j as u32);
            i += 1;
            j += 1;
            if i >= N {
                words[0] = words[N - 1];
                i = 1;
            }
            if j >= key.len() {
                j = 0;
            }
        }
        for _ in 0..N - 1 {
            let previous = words[i - 1];
            words[i] = (words[i] ^ (previous ^ (previous >> 30)).wrapping_mul(1_566_083_941)).wrapping_sub(i as u32);
            i += 1;
            if i >= N {
                words[0] = words[N - 1];
                i = 1;
            }
        }
        words[0] = 0x8000_0000;
        Rng {
            words,
            index: N,
            gauss_next: None,
        }
    }

    /// `random.Random(n)`, with `abs(n)` given as bytes, least significant byte first.
    pub fn from_seed_bytes(magnitude: &[u8]) -> Self {
        let mut end = magnitude.len();
        while end > 0 && magnitude[end - 1] == 0 {
            end -= 1;
        }
        let key: Vec<u32> = magnitude[..end]
            .chunks(4)
            .map(|chunk| {
                chunk
                    .iter()
                    .rev()
                    .fold(0u32, |word, byte| (word << 8) | u32::from(*byte))
            })
            .collect();
        Self::from_key(&key)
    }

    /// `random.Random(int(hex, 16))`. This is how the server makes the arena generator
    /// from the seed of a match. `None` when `hex` is not a hexadecimal number.
    pub fn from_seed_hex(hex: &str) -> Option<Self> {
        if hex.is_empty() {
            return None;
        }
        let mut nibbles = Vec::with_capacity(hex.len());
        for character in hex.chars() {
            nibbles.push(character.to_digit(16)? as u8);
        }
        let bytes: Vec<u8> = nibbles
            .rchunks(2)
            .map(|pair| pair.iter().fold(0u8, |byte, nibble| (byte << 4) | nibble))
            .collect();
        Some(Self::from_seed_bytes(&bytes))
    }

    pub fn from_seed(seed: u64) -> Self {
        Self::from_seed_bytes(&seed.to_le_bytes())
    }

    pub fn next_u32(&mut self) -> u32 {
        if self.index >= N {
            self.refill();
        }
        let mut y = self.words[self.index];
        self.index += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c_5680;
        y ^= (y << 15) & 0xefc6_0000;
        y ^ (y >> 18)
    }

    fn refill(&mut self) {
        let words = &mut self.words;
        let twist = |upper: u32, lower: u32| {
            let y = (upper & UPPER_MASK) | (lower & LOWER_MASK);
            (y >> 1) ^ if y & 1 == 1 { 0x9908_b0df } else { 0 }
        };
        for k in 0..N - M {
            words[k] = words[k + M] ^ twist(words[k], words[k + 1]);
        }
        for k in N - M..N - 1 {
            words[k] = words[k + M - N] ^ twist(words[k], words[k + 1]);
        }
        words[N - 1] = words[M - 1] ^ twist(words[N - 1], words[0]);
        self.index = 0;
    }

    /// `random()`: a float in [0, 1) with 53 random bits.
    pub fn random(&mut self) -> f64 {
        let a = f64::from(self.next_u32() >> 5);
        let b = f64::from(self.next_u32() >> 6);
        (a * 67_108_864.0 + b) * (1.0 / 9_007_199_254_740_992.0)
    }

    /// `getrandbits(bits)` for at most 64 bits.
    pub fn getrandbits(&mut self, bits: u32) -> u64 {
        assert!(bits <= 64, "getrandbits is limited to 64 bits");
        match bits {
            0 => 0,
            1..=32 => u64::from(self.next_u32() >> (32 - bits)),
            _ => {
                let low = u64::from(self.next_u32());
                let high = u64::from(self.next_u32() >> (64 - bits));
                (high << 32) | low
            }
        }
    }

    /// `_randbelow(n)`: an integer in [0, n). `n` must not be 0.
    pub fn randbelow(&mut self, n: u64) -> u64 {
        assert!(n > 0, "randbelow needs a positive limit");
        let bits = 64 - n.leading_zeros();
        loop {
            let value = self.getrandbits(bits);
            if value < n {
                return value;
            }
        }
    }

    /// The index that `choice(seq)` reads for a sequence of `len` items.
    pub fn choice_index(&mut self, len: usize) -> Result<usize, RngError> {
        if len == 0 {
            return Err(RngError::EmptySequence);
        }
        Ok(self.randbelow(len as u64) as usize)
    }

    pub fn choice<'a, T>(&mut self, items: &'a [T]) -> Result<&'a T, RngError> {
        Ok(&items[self.choice_index(items.len())?])
    }

    pub fn uniform(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.random()
    }

    pub fn gauss(&mut self, mu: f64, sigma: f64) -> f64 {
        let z = match self.gauss_next.take() {
            Some(z) => z,
            None => {
                let x2pi = self.random() * TWO_PI;
                let g2rad = (-2.0 * (1.0 - self.random()).ln()).sqrt();
                self.gauss_next = Some(x2pi.sin() * g2rad);
                x2pi.cos() * g2rad
            }
        };
        mu + z * sigma
    }

    /// The indexes that `sample(population, k)` reads, in selection order, for a
    /// population of `n` items.
    pub fn sample_indices(&mut self, n: usize, k: usize) -> Result<Vec<usize>, RngError> {
        if k > n {
            return Err(RngError::SampleTooLarge);
        }
        // CPython selects from a copied pool when the population is small, and
        // remembers the selected indexes when it is large. The two methods use the
        // generator differently, so the limit must be the same as in CPython.
        let mut set_size = 21u64;
        if k > 5 {
            let exponent = ((k as f64 * 3.0).ln() / 4f64.ln()).ceil();
            set_size = set_size.saturating_add(4f64.powf(exponent) as u64);
        }
        let mut result = Vec::with_capacity(k);
        if n as u64 <= set_size {
            let mut pool: Vec<usize> = (0..n).collect();
            for i in 0..k {
                let j = self.randbelow((n - i) as u64) as usize;
                result.push(pool[j]);
                pool[j] = pool[n - i - 1];
            }
        } else {
            let mut selected = std::collections::HashSet::with_capacity(k);
            for _ in 0..k {
                let mut j = self.randbelow(n as u64) as usize;
                while !selected.insert(j) {
                    j = self.randbelow(n as u64) as usize;
                }
                result.push(j);
            }
        }
        Ok(result)
    }

    /// `randrange(start, stop)`: an integer in [start, stop).
    pub fn randrange(&mut self, start: i64, stop: i64) -> Result<i64, RngError> {
        let width = i128::from(stop) - i128::from(start);
        if width <= 0 {
            return Err(RngError::EmptyRange);
        }
        Ok((i128::from(start) + i128::from(self.randbelow(width as u64))) as i64)
    }

    /// `randrange(start, stop, step)`.
    pub fn randrange_step(&mut self, start: i64, stop: i64, step: i64) -> Result<i64, RngError> {
        if step == 1 {
            return self.randrange(start, stop);
        }
        let width = i128::from(stop) - i128::from(start);
        let step_wide = i128::from(step);
        let count = match step {
            0 => return Err(RngError::EmptyRange),
            1.. => floor_div(width + step_wide - 1, step_wide),
            _ => floor_div(width + step_wide + 1, step_wide),
        };
        if count <= 0 {
            return Err(RngError::EmptyRange);
        }
        Ok((i128::from(start) + step_wide * i128::from(self.randbelow(count as u64))) as i64)
    }

    /// `randint(a, b)`: an integer in [a, b].
    pub fn randint(&mut self, a: i64, b: i64) -> Result<i64, RngError> {
        let width = i128::from(b) + 1 - i128::from(a);
        if width <= 0 {
            return Err(RngError::EmptyRange);
        }
        Ok((i128::from(a) + i128::from(self.randbelow(width as u64))) as i64)
    }

    pub fn state(&self) -> State {
        State {
            words: self.words,
            index: self.index,
            gauss_next: self.gauss_next,
        }
    }

    pub fn set_state(&mut self, state: &State) -> Result<(), RngError> {
        if state.index > N {
            return Err(RngError::InvalidState);
        }
        self.words = state.words;
        self.index = state.index;
        self.gauss_next = state.gauss_next;
        Ok(())
    }
}

/// Python `a // b`.
fn floor_div(a: i128, b: i128) -> i128 {
    let quotient = a / b;
    if a % b != 0 && (a < 0) != (b < 0) {
        quotient - 1
    } else {
        quotient
    }
}

#[cfg(feature = "python")]
pub mod py {
    use super::{RngError, State, N};
    use pyo3::exceptions::{PyIndexError, PyValueError};
    use pyo3::prelude::*;
    use pyo3::types::{PyList, PyTuple};

    fn error(error: RngError) -> PyErr {
        match error {
            RngError::EmptySequence => PyIndexError::new_err("Cannot choose from an empty sequence"),
            RngError::EmptyRange => PyValueError::new_err("empty range"),
            RngError::SampleTooLarge => PyValueError::new_err("Sample larger than population or is negative"),
            RngError::InvalidState => PyValueError::new_err("invalid state"),
        }
    }

    /// The arena random generator, with the interface of `random.Random`.
    #[pyclass(name = "Rng", module = "bb_engine")]
    pub struct PyRng {
        inner: super::Rng,
    }

    #[pymethods]
    impl PyRng {
        #[new]
        fn new(seed: &Bound<'_, PyAny>) -> PyResult<Self> {
            let magnitude = seed.call_method0("__abs__")?;
            let bits: usize = magnitude.call_method0("bit_length")?.extract()?;
            let bytes: Vec<u8> = magnitude
                .call_method1("to_bytes", (bits.div_ceil(8).max(1), "little"))?
                .extract()?;
            Ok(PyRng {
                inner: super::Rng::from_seed_bytes(&bytes),
            })
        }

        #[staticmethod]
        fn from_seed_hex(hex: &str) -> PyResult<Self> {
            super::Rng::from_seed_hex(hex)
                .map(|inner| PyRng { inner })
                .ok_or_else(|| PyValueError::new_err("the seed is not a hexadecimal number"))
        }

        fn random(&mut self) -> f64 {
            self.inner.random()
        }

        fn getrandbits(&mut self, bits: u32) -> PyResult<u64> {
            if bits > 64 {
                return Err(PyValueError::new_err("getrandbits is limited to 64 bits"));
            }
            Ok(self.inner.getrandbits(bits))
        }

        fn randbelow(&mut self, n: u64) -> PyResult<u64> {
            if n == 0 {
                return Err(PyValueError::new_err("randbelow needs a positive limit"));
            }
            Ok(self.inner.randbelow(n))
        }

        fn choice<'py>(&mut self, items: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
            let index = self.inner.choice_index(items.len()?).map_err(error)?;
            items.get_item(index)
        }

        fn uniform(&mut self, a: f64, b: f64) -> f64 {
            self.inner.uniform(a, b)
        }

        #[pyo3(signature = (mu=0.0, sigma=1.0))]
        fn gauss(&mut self, mu: f64, sigma: f64) -> f64 {
            self.inner.gauss(mu, sigma)
        }

        fn sample<'py>(
            &mut self,
            py: Python<'py>,
            population: &Bound<'py, PyAny>,
            k: usize,
        ) -> PyResult<Bound<'py, PyList>> {
            let indices = self.inner.sample_indices(population.len()?, k).map_err(error)?;
            let items = indices
                .into_iter()
                .map(|index| population.get_item(index))
                .collect::<PyResult<Vec<_>>>()?;
            PyList::new(py, items)
        }

        #[pyo3(signature = (start, stop=None, step=1))]
        fn randrange(&mut self, start: i64, stop: Option<i64>, step: i64) -> PyResult<i64> {
            match stop {
                None => self.inner.randrange(0, start),
                Some(stop) => self.inner.randrange_step(start, stop, step),
            }
            .map_err(error)
        }

        fn randint(&mut self, a: i64, b: i64) -> PyResult<i64> {
            self.inner.randint(a, b).map_err(error)
        }

        /// The same tuple as `random.Random.getstate()`.
        fn getstate<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyTuple>> {
            let state = self.inner.state();
            let mut words: Vec<u64> = state.words.iter().map(|word| u64::from(*word)).collect();
            words.push(state.index as u64);
            let internal = PyTuple::new(py, words)?;
            (3, internal, state.gauss_next).into_pyobject(py)
        }

        /// Accepts the tuple of `random.Random.getstate()`.
        fn setstate(&mut self, state: (u32, Vec<u32>, Option<f64>)) -> PyResult<()> {
            let (version, internal, gauss_next) = state;
            if version != 3 || internal.len() != N + 1 {
                return Err(error(RngError::InvalidState));
            }
            let mut words = [0u32; N];
            words.copy_from_slice(&internal[..N]);
            let state = State {
                words,
                index: internal[N] as usize,
                gauss_next,
            };
            self.inner.set_state(&state).map_err(error)
        }
    }

    pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
        m.add_class::<PyRng>()
    }
}
