//! PKWare Data Compression Library "implode" decompression (storm.dll's explode, used by MPQ
//! sectors, replays and saves). Ours: the same format as the `explode` crate decodes, read
//! with lookup tables instead of a bit at a time; the game loads most of its data through
//! it, which matters on slow machines (DOS).

use std::sync::OnceLock;

/// The canonical Huffman codes of the format: the number of codes of each length (from 0)
/// and the symbols in code order (as zlib's contrib/blast and the `explode` crate have them).
const LIT_COUNTS: [u8; 14] = [0, 0, 0, 0, 1, 11, 20, 21, 16, 7, 5, 10, 91, 74];
const LIT_SYMBOLS: [u8; 256] = [
    0x20, 0x45, 0x61, 0x65, 0x69, 0x6c, 0x6e, 0x6f, 0x72, 0x73, 0x74, 0x75, 0x2d, 0x31, 0x41, 0x43, 0x44, 0x49, 0x4c, 0x4e, 0x4f, 0x52, 0x53, 0x54, 0x62, 0x63,
    0x64, 0x66, 0x67, 0x68, 0x6d, 0x70, 0x0a, 0x0d, 0x28, 0x29, 0x2c, 0x2e, 0x30, 0x32, 0x33, 0x34, 0x35, 0x37, 0x38, 0x3d, 0x42, 0x46, 0x4d, 0x50, 0x55, 0x6b,
    0x77, 0x09, 0x22, 0x27, 0x2a, 0x2f, 0x36, 0x39, 0x3a, 0x47, 0x48, 0x57, 0x5b, 0x5f, 0x76, 0x78, 0x79, 0x2b, 0x3e, 0x4b, 0x56, 0x58, 0x59, 0x5d, 0x21, 0x24,
    0x26, 0x71, 0x7a, 0x00, 0x3c, 0x3f, 0x4a, 0x51, 0x5a, 0x5c, 0x6a, 0x7b, 0x7c, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x0b, 0x0c, 0x0e, 0x0f, 0x10,
    0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1b, 0x1c, 0x1d, 0x1e, 0x1f, 0x23, 0x25, 0x3b, 0x40, 0x5e, 0x60, 0x7d, 0x7e, 0x7f, 0xb0, 0xb1, 0xb2,
    0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xbb, 0xbc, 0xbd, 0xbe, 0xbf, 0xc0, 0xc1, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xcb, 0xcc,
    0xcd, 0xce, 0xcf, 0xd0, 0xd1, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xdb, 0xdc, 0xdd, 0xde, 0xdf, 0xe1, 0xe5, 0xe9, 0xee, 0xf2, 0xf3, 0xf4,
    0x1a, 0x80, 0x81, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x8b, 0x8c, 0x8d, 0x8e, 0x8f, 0x90, 0x91, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98,
    0x99, 0x9a, 0x9b, 0x9c, 0x9d, 0x9e, 0x9f, 0xa0, 0xa1, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xab, 0xac, 0xad, 0xae, 0xaf, 0xe0, 0xe2, 0xe3,
    0xe4, 0xe6, 0xe7, 0xe8, 0xea, 0xeb, 0xec, 0xed, 0xef, 0xf0, 0xf1, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa, 0xfb, 0xfc, 0xfd, 0xfe, 0xff,
];
const LEN_COUNTS: [u8; 8] = [0, 0, 1, 3, 3, 4, 3, 2];
const DIST_COUNTS: [u8; 9] = [0, 0, 1, 0, 2, 4, 15, 26, 16];
/// Lengths: base and extra bits of each length symbol; 519 ends the data.
const LEN_BASE: [u16; 16] = [3, 2, 4, 5, 6, 7, 8, 9, 10, 12, 16, 24, 40, 72, 136, 264];
const LEN_EXTRA: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8];

/// A code as a table indexed by the next `bits` input bits (first bit lowest): each entry is
/// the symbol and, above it, the length of its code.
struct Table {
    bits: u32,
    entries: Vec<u16>,
}

impl Table {
    /// The format sends each code inverted, first bit the code's highest.
    fn new(counts: &[u8], symbols: &[u8]) -> Table {
        let bits = counts.len() as u32 - 1;
        let mut entries = vec![0u16; 1 << bits];
        let (mut code, mut next) = (0u32, 0usize);
        for (len, &n) in counts.iter().enumerate().skip(1) {
            for _ in 0..n {
                let mut idx = 0usize;
                for i in 0..len {
                    let bit = (code >> (len - 1 - i)) & 1;
                    idx |= ((bit ^ 1) as usize) << i;
                }
                let e = symbols[next] as u16 | (len as u16) << 8;
                for k in (idx..1 << bits).step_by(1 << len) {
                    entries[k] = e;
                }
                code += 1;
                next += 1;
            }
            code <<= 1;
        }
        Table { bits, entries }
    }
}

struct Tables {
    lit: Table,
    len: Table,
    dist: Table,
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| {
        let ident: Vec<u8> = (0..=255).collect();
        Tables { lit: Table::new(&LIT_COUNTS, &LIT_SYMBOLS), len: Table::new(&LEN_COUNTS, &ident), dist: Table::new(&DIST_COUNTS, &ident) }
    })
}

/// The input as bits, first bit the lowest of each byte. Past the end it reads zeros, and
/// `overrun` tells whether a code took any of them.
struct Bits<'a> {
    src: &'a [u8],
    pos: usize,
    buf: u64,
    n: u32,
}

impl Bits<'_> {
    #[inline]
    fn fill(&mut self, k: u32) {
        if self.n >= k {
            return;
        }
        // Whole bytes up to 56 bits at once while the input lasts.
        if let Some(b) = self.src.get(self.pos..self.pos + 8) {
            let take = (63 - self.n) / 8;
            let v = u64::from_le_bytes(b.try_into().unwrap());
            self.buf |= (v & ((1u64 << (take * 8)) - 1)) << self.n;
            self.pos += take as usize;
            self.n += take * 8;
            return;
        }
        while self.n < k {
            let b = self.src.get(self.pos).copied().unwrap_or(0);
            self.pos += 1;
            self.buf |= (b as u64) << self.n;
            self.n += 8;
        }
    }

    #[inline]
    fn take(&mut self, k: u32) -> u32 {
        self.fill(k);
        let v = (self.buf & ((1u64 << k) - 1)) as u32;
        self.buf >>= k;
        self.n -= k;
        v
    }

    #[inline]
    fn decode(&mut self, t: &Table) -> u32 {
        self.fill(t.bits);
        let e = t.entries[(self.buf & ((1u64 << t.bits) - 1)) as usize];
        let len = (e >> 8) as u32;
        self.buf >>= len;
        self.n -= len;
        (e & 0xff) as u32
    }

    fn overrun(&self) -> bool {
        self.pos * 8 - self.n as usize > self.src.len() * 8
    }
}

#[derive(Debug)]
pub enum Error {
    /// The header's literal flag is not 0 or 1, or its dictionary size not 4..=6.
    BadHeader,
    /// A copy reaches before the start of the data.
    BadDistance,
    /// The data ended before its end code.
    Incomplete,
}

/// Decompresses one block of PKWare DCL data (it ends with its end code).
pub fn explode(src: &[u8]) -> Result<Vec<u8>, Error> {
    explode_sized(src, src.len() * 3)
}

/// `explode` with room made for `size` bytes of output (an MPQ sector's size).
pub fn explode_sized(src: &[u8], size: usize) -> Result<Vec<u8>, Error> {
    let (&lit, &dict) = (src.first().ok_or(Error::Incomplete)?, src.get(1).ok_or(Error::Incomplete)?);
    if lit > 1 || !(4..=6).contains(&dict) {
        return Err(Error::BadHeader);
    }
    let t = tables();
    let mut b = Bits { src: &src[2..], pos: 0, buf: 0, n: 0 };
    let mut out: Vec<u8> = Vec::with_capacity(size);
    loop {
        if b.take(1) != 0 {
            let s = b.decode(&t.len) as usize;
            let len = LEN_BASE[s] as usize + b.take(LEN_EXTRA[s] as u32) as usize;
            if len == 519 {
                if b.overrun() {
                    return Err(Error::Incomplete);
                }
                return Ok(out);
            }
            let extra = if len == 2 { 2 } else { dict as u32 };
            let dist = ((b.decode(&t.dist) << extra) | b.take(extra)) as usize + 1;
            if b.overrun() {
                return Err(Error::Incomplete);
            }
            if dist > out.len() {
                return Err(Error::BadDistance);
            }
            let start = out.len() - dist;
            if dist >= len {
                out.extend_from_within(start..start + len);
            } else {
                for i in 0..len {
                    let v = out[start + i];
                    out.push(v);
                }
            }
        } else {
            let v = if lit != 0 { b.decode(&t.lit) } else { b.take(8) };
            if b.overrun() {
                return Err(Error::Incomplete);
            }
            out.push(v as u8);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn small_example() {
        // The `explode` crate's doc example.
        let out = super::explode(&[0x00, 0x04, 0x82, 0x24, 0x25, 0x8f, 0x80, 0x7f]).unwrap();
        assert_eq!(out, b"AIAIAIAIAIAIA");
    }
}
