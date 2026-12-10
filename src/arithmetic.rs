//! Integer arithmetic coding. All model decisions use integers, including Wasm.
use crate::{Error, ErrorKind, Result};

const HALF: u64 = 1 << 31;
const QUARTER: u64 = HALF / 2;
const TOP: u64 = (1 << 32) - 1;

pub(crate) struct Distribution(pub [u32; 257]);

impl Distribution {
    pub fn new(allowed: &[bool; 256], strict: bool) -> Self {
        let count = allowed.iter().filter(|&&bit| bit).count() as u32;
        let weight = if strict {
            1
        } else {
            (32768u32 - (256 - count)).checked_div(count).unwrap_or(0)
        };
        let mut cumulative = [0; 257];
        for i in 0..256 {
            let frequency = if allowed[i] {
                weight
            } else {
                u32::from(!strict)
            };
            cumulative[i + 1] = cumulative[i] + frequency;
        }
        Self(cumulative)
    }

    pub fn total(&self) -> u64 {
        u64::from(self.0[256])
    }
}

#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    len: usize,
}
impl Bits {
    fn push(&mut self, bit: bool) {
        if self.len.is_multiple_of(8) {
            self.bytes.push(0);
        }
        if bit {
            let last = self.bytes.len() - 1;
            self.bytes[last] |= 1 << (7 - self.len % 8);
        }
        self.len += 1;
    }
}

pub(crate) struct Encoder {
    low: u64,
    high: u64,
    pending: usize,
    bits: Bits,
}
impl Encoder {
    pub fn new() -> Self {
        Self {
            low: 0,
            high: TOP,
            pending: 0,
            bits: Bits::default(),
        }
    }
    fn emit(&mut self, bit: bool) {
        self.bits.push(bit);
        for _ in 0..self.pending {
            self.bits.push(!bit);
        }
        self.pending = 0;
    }
    pub fn write(&mut self, byte: u8, distribution: &Distribution) -> Result<()> {
        let i = usize::from(byte);
        if distribution.0[i] == distribution.0[i + 1] {
            return Err(Error::new(
                ErrorKind::SchemaViolation,
                "input byte is disallowed by the compiled constraint",
            ));
        }
        let range = self.high - self.low + 1;
        self.high = self.low + range * u64::from(distribution.0[i + 1]) / distribution.total() - 1;
        self.low += range * u64::from(distribution.0[i]) / distribution.total();
        loop {
            if self.high < HALF {
                self.emit(false);
            } else if self.low >= HALF {
                self.emit(true);
                self.low -= HALF;
                self.high -= HALF;
            } else if self.low >= QUARTER && self.high < 3 * QUARTER {
                self.pending += 1;
                self.low -= QUARTER;
                self.high -= QUARTER;
            } else {
                break;
            }
            self.low *= 2;
            self.high = self.high * 2 + 1;
        }
        Ok(())
    }
    pub fn finish(mut self) -> Vec<u8> {
        self.pending += 1;
        self.emit(self.low >= QUARTER);
        // Explicit zero lookahead permits bounded decoder reads, never an infinite zero stream.
        for _ in 0..32 {
            self.bits.push(false);
        }
        self.bits.bytes
    }
}

pub(crate) struct Decoder<'a> {
    low: u64,
    high: u64,
    code: u64,
    bytes: &'a [u8],
    pos: usize,
}
impl<'a> Decoder<'a> {
    pub fn new(bytes: &'a [u8]) -> Result<Self> {
        let mut result = Self {
            low: 0,
            high: TOP,
            code: 0,
            bytes,
            pos: 0,
        };
        for _ in 0..32 {
            result.code = result.code * 2 + result.bit()?;
        }
        Ok(result)
    }
    fn bit(&mut self) -> Result<u64> {
        let byte = self
            .bytes
            .get(self.pos / 8)
            .ok_or_else(|| Error::new(ErrorKind::CorruptData, "truncated arithmetic stream"))?;
        let bit = u64::from((byte >> (7 - self.pos % 8)) & 1);
        self.pos += 1;
        Ok(bit)
    }
    pub fn read(&mut self, distribution: &Distribution) -> Result<u8> {
        let total = distribution.total();
        if total == 0 || self.code < self.low || self.code > self.high {
            return Err(Error::new(
                ErrorKind::CorruptData,
                "invalid arithmetic interval",
            ));
        }
        let range = self.high - self.low + 1;
        let value = ((self.code - self.low + 1) * total - 1) / range;
        let symbol = distribution.0.partition_point(|&c| u64::from(c) <= value) - 1;
        if symbol >= 256 {
            return Err(Error::new(ErrorKind::CorruptData, "invalid symbol"));
        }
        self.high = self.low + range * u64::from(distribution.0[symbol + 1]) / total - 1;
        self.low += range * u64::from(distribution.0[symbol]) / total;
        loop {
            if self.high < HALF { /* No offset needed. */
            } else if self.low >= HALF {
                self.low -= HALF;
                self.high -= HALF;
                self.code -= HALF;
            } else if self.low >= QUARTER && self.high < 3 * QUARTER {
                self.low -= QUARTER;
                self.high -= QUARTER;
                self.code -= QUARTER;
            } else {
                break;
            }
            self.low *= 2;
            self.high = self.high * 2 + 1;
            self.code = self.code * 2 + self.bit()?;
        }
        Ok(symbol as u8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn probabilities_are_equal_and_forgiving_never_has_zeros() {
        for count in 0..=256 {
            let mut allowed = [false; 256];
            allowed[..count].fill(true);
            let soft = Distribution::new(&allowed, false);
            let hard = Distribution::new(&allowed, true);
            for i in 0..256 {
                assert!(soft.0[i + 1] > soft.0[i]);
                assert_eq!(hard.0[i + 1] - hard.0[i], u32::from(i < count));
                if i > 0 && i < count {
                    assert_eq!(soft.0[i + 1] - soft.0[i], soft.0[1]);
                }
            }
        }
        let mut only_a = [false; 256];
        only_a[97] = true;
        let distribution = Distribution::new(&only_a, true);
        let mut encoder = Encoder::new();
        for _ in 0..1000 {
            encoder.write(b'a', &distribution).unwrap();
        }
        let bytes = encoder.finish();
        assert!(bytes.len() <= 5);
        let mut decoder = Decoder::new(&bytes).unwrap();
        for _ in 0..1000 {
            assert_eq!(decoder.read(&distribution).unwrap(), b'a');
        }
    }

    #[test]
    fn round_trip_adversarial_distributions() {
        for strict in [false, true] {
            let mut encoder = Encoder::new();
            let mut cases = Vec::new();
            let mut seed = 123u32;
            for i in 0..10000 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let byte = (seed >> 24) as u8;
                let mut allowed = [false; 256];
                for (j, bit) in allowed.iter_mut().enumerate() {
                    *bit = (j + i) % 7 == 0;
                }
                if strict {
                    allowed[usize::from(byte)] = true;
                }
                let distribution = Distribution::new(&allowed, strict);
                encoder.write(byte, &distribution).unwrap();
                cases.push((byte, distribution));
            }
            let data = encoder.finish();
            let mut decoder = Decoder::new(&data).unwrap();
            for (byte, distribution) in cases {
                assert_eq!(decoder.read(&distribution).unwrap(), byte);
            }
        }
    }
}
