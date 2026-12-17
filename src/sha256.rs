//! Streaming SHA-256 following FIPS 180-4.
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

/// Incremental SHA-256 state.
pub struct Sha256 {
    state: [u32; 8],
    block: [u8; 64],
    len: u64,
}
impl Default for Sha256 {
    fn default() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            block: [0; 64],
            len: 0,
        }
    }
}
impl Sha256 {
    /// Append arbitrary bytes.
    pub fn update(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            let pos = self.len as usize % 64;
            let n = data.len().min(64 - pos);
            self.block[pos..pos + n].copy_from_slice(&data[..n]);
            self.len = self.len.wrapping_add(n as u64);
            if pos + n == 64 {
                self.compress()
            }
            data = &data[n..];
        }
    }
    /// Pad the message and return its digest in big-endian order.
    pub fn finish(mut self) -> [u8; 32] {
        let bits = self.len.wrapping_mul(8);
        let mut padding = [0; 64];
        padding[0] = 128;
        self.update(&padding[..1 + (119 - self.len as usize % 64) % 64]);
        self.update(&bits.to_be_bytes());
        let mut result = [0; 32];
        for (out, v) in result.chunks_exact_mut(4).zip(self.state) {
            out.copy_from_slice(&v.to_be_bytes())
        }
        result
    }
    fn compress(&mut self) {
        const K: [u32; 64] = [
            0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
            0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
            0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0xfc19dc6, 0x240ca1cc, 0x2de92c6f,
            0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
            0xc6e00bf3, 0xd5a79147, 0x6ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
            0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
            0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
            0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
            0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
            0xc67178f2,
        ];
        let mut w = [0u32; 64];
        for (v, chunk) in w.iter_mut().zip(self.block.chunks_exact(4)) {
            *v = u32::from_be_bytes(chunk.try_into().unwrap())
        }
        for i in 16..64 {
            let x = w[i - 15];
            let y = w[i - 2];
            let s0 = x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3);
            let s1 = y.rotate_right(17) ^ y.rotate_right(19) ^ (y >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for (k, v) in K.into_iter().zip(w) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add((e & f) ^ (!e & g))
                .wrapping_add(k)
                .wrapping_add(v);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let t2 = s0.wrapping_add((a & b) ^ (a & c) ^ (b & c));
            [a, b, c, d, e, f, g, h] = [t1.wrapping_add(t2), a, b, c, d.wrapping_add(t1), e, f, g];
        }
        for (v, x) in self.state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *v = v.wrapping_add(x)
        }
    }
}
/// Hash up to 4 KiB at each end, reading overlapping bytes only once.
pub fn partial(path: &Path) -> io::Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let mut hash = Sha256::default();
    let mut buf = [0; 4096];
    let first = len.min(4096);
    let last = (len - first).min(4096);
    for (start, n) in [(0, first), (len - last, last)] {
        file.seek(SeekFrom::Start(start))?;
        let slice = &mut buf[..n as usize];
        file.read_exact(slice)?;
        hash.update(slice);
    }
    Ok(hash.finish())
}
/// Hash an entire file using a 64 KiB buffer.
pub fn full(path: &Path) -> io::Result<[u8; 32]> {
    let mut f = File::open(path)?;
    let mut buf = [0; 65536];
    let mut hash = Sha256::default();
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            return Ok(hash.finish());
        }
        hash.update(&buf[..n])
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nist() {
        for (data, expected) in [
            (
                "",
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            (
                "abc",
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ),
            (
                "abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
                "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
            ),
            (
                &"a".repeat(1000000),
                "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0",
            ),
        ] {
            let mut hash = Sha256::default();
            for chunk in data.as_bytes().chunks(17) {
                hash.update(chunk)
            }
            use std::fmt::Write;
            let mut actual = String::new();
            for byte in hash.finish() {
                write!(actual, "{byte:02x}").unwrap();
            }
            assert_eq!(actual, expected);
        }
    }
}
