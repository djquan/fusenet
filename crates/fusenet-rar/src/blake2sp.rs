//! BLAKE2sp, the unkeyed 8-way tree hash that RAR 5.0 uses for file checksums.
//!
//! Written from RFC 7693 (BLAKE2s) and the parameter and tree layout in the BLAKE2 paper:
//! eight BLAKE2s leaves take the input in round-robin 64-byte blocks, and one BLAKE2s root
//! hashes the eight leaf digests. Scalar only.

const IV: [u32; 8] = [
    0x6A09_E667,
    0xBB67_AE85,
    0x3C6E_F372,
    0xA54F_F53A,
    0x510E_527F,
    0x9B05_688C,
    0x1F83_D9AB,
    0x5BE0_CD19,
];

const SIGMA: [[u8; 16]; 10] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
    [11, 8, 12, 0, 5, 2, 15, 13, 10, 14, 3, 6, 7, 1, 9, 4],
    [7, 9, 3, 1, 13, 12, 11, 14, 2, 6, 5, 10, 4, 0, 15, 8],
    [9, 0, 5, 7, 2, 4, 10, 15, 14, 1, 11, 12, 6, 8, 3, 13],
    [2, 12, 6, 10, 0, 11, 8, 3, 4, 13, 7, 5, 15, 14, 1, 9],
    [12, 5, 1, 15, 14, 13, 4, 10, 0, 7, 6, 3, 9, 2, 8, 11],
    [13, 11, 7, 14, 12, 1, 3, 9, 5, 0, 15, 4, 8, 6, 2, 10],
    [6, 15, 14, 9, 11, 3, 0, 8, 12, 2, 13, 7, 1, 4, 10, 5],
    [10, 2, 8, 4, 7, 6, 1, 5, 15, 11, 9, 14, 3, 12, 13, 0],
];

const BLOCK: usize = 64;
const LEAVES: usize = 8;
const DIGEST: usize = 32;

/// One BLAKE2s instance with tree parameters, fed through the usual streaming rule: a full
/// block is only compressed once more input arrives, so the last block can carry the final flags.
#[derive(Clone)]
struct Node {
    h: [u32; 8],
    t: u64,
    buf: [u8; BLOCK],
    buf_len: usize,
    last_node: bool,
}

impl Node {
    fn new(node_offset: u32, node_depth: u8, last_node: bool) -> Self {
        let mut h = IV;
        // Parameter block words: digest length 32, no key, fanout 8, depth 2, leaf length 0,
        // node offset, node depth, inner length 32, no salt, no personalisation.
        h[0] ^= u32::from_le_bytes([DIGEST as u8, 0, LEAVES as u8, 2]);
        h[2] ^= node_offset;
        h[3] ^= u32::from_le_bytes([0, 0, node_depth, DIGEST as u8]);
        Self {
            h,
            t: 0,
            buf: [0; BLOCK],
            buf_len: 0,
            last_node,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        if data.is_empty() {
            return;
        }
        let fill = BLOCK - self.buf_len;
        if data.len() > fill {
            self.buf[self.buf_len..].copy_from_slice(&data[..fill]);
            self.t += BLOCK as u64;
            let block = self.buf;
            self.compress(&block, false);
            self.buf_len = 0;
            data = &data[fill..];
            while data.len() > BLOCK {
                self.t += BLOCK as u64;
                let mut block = [0u8; BLOCK];
                block.copy_from_slice(&data[..BLOCK]);
                self.compress(&block, false);
                data = &data[BLOCK..];
            }
        }
        self.buf[self.buf_len..self.buf_len + data.len()].copy_from_slice(data);
        self.buf_len += data.len();
    }

    fn finalize(mut self) -> [u8; DIGEST] {
        self.t += self.buf_len as u64;
        self.buf[self.buf_len..].fill(0);
        let block = self.buf;
        self.compress(&block, true);
        let mut out = [0u8; DIGEST];
        for (chunk, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(self.h) {
            chunk.copy_from_slice(&word.to_le_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; BLOCK], last: bool) {
        let mut m = [0u32; 16];
        for (word, chunk) in m.iter_mut().zip(block.as_chunks::<4>().0) {
            *word = u32::from_le_bytes(*chunk);
        }
        let mut v = [0u32; 16];
        v[..8].copy_from_slice(&self.h);
        v[8..].copy_from_slice(&IV);
        v[12] ^= self.t as u32;
        v[13] ^= (self.t >> 32) as u32;
        if last {
            v[14] = !v[14];
            if self.last_node {
                v[15] = !v[15];
            }
        }
        for s in &SIGMA {
            let s = s.map(usize::from);
            mix(&mut v, [0, 4, 8, 12], m[s[0]], m[s[1]]);
            mix(&mut v, [1, 5, 9, 13], m[s[2]], m[s[3]]);
            mix(&mut v, [2, 6, 10, 14], m[s[4]], m[s[5]]);
            mix(&mut v, [3, 7, 11, 15], m[s[6]], m[s[7]]);
            mix(&mut v, [0, 5, 10, 15], m[s[8]], m[s[9]]);
            mix(&mut v, [1, 6, 11, 12], m[s[10]], m[s[11]]);
            mix(&mut v, [2, 7, 8, 13], m[s[12]], m[s[13]]);
            mix(&mut v, [3, 4, 9, 14], m[s[14]], m[s[15]]);
        }
        for i in 0..8 {
            self.h[i] ^= v[i] ^ v[i + 8];
        }
    }
}

#[inline(always)]
fn mix(v: &mut [u32; 16], [a, b, c, d]: [usize; 4], x: u32, y: u32) {
    v[a] = v[a].wrapping_add(v[b]).wrapping_add(x);
    v[d] = (v[d] ^ v[a]).rotate_right(16);
    v[c] = v[c].wrapping_add(v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(12);
    v[a] = v[a].wrapping_add(v[b]).wrapping_add(y);
    v[d] = (v[d] ^ v[a]).rotate_right(8);
    v[c] = v[c].wrapping_add(v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(7);
}

/// Streaming BLAKE2sp with a 32-byte digest and no key.
#[derive(Clone)]
pub struct Blake2sp {
    leaves: [Node; LEAVES],
    stage: [u8; BLOCK],
    stage_len: usize,
    next_leaf: usize,
}

impl Default for Blake2sp {
    fn default() -> Self {
        Self::new()
    }
}

impl Blake2sp {
    /// Starts an empty hash.
    #[must_use]
    pub fn new() -> Self {
        Self {
            leaves: std::array::from_fn(|i| Node::new(i as u32, 0, i == LEAVES - 1)),
            stage: [0; BLOCK],
            stage_len: 0,
            next_leaf: 0,
        }
    }

    /// Feeds more input.
    pub fn update(&mut self, mut data: &[u8]) {
        if self.stage_len > 0 {
            let take = (BLOCK - self.stage_len).min(data.len());
            self.stage[self.stage_len..self.stage_len + take].copy_from_slice(&data[..take]);
            self.stage_len += take;
            data = &data[take..];
            if self.stage_len < BLOCK {
                return;
            }
            let block = self.stage;
            self.feed(&block);
            self.stage_len = 0;
        }
        let (blocks, rest) = data.as_chunks::<BLOCK>();
        for block in blocks {
            self.feed(block);
        }
        self.stage[..rest.len()].copy_from_slice(rest);
        self.stage_len = rest.len();
    }

    fn feed(&mut self, block: &[u8]) {
        self.leaves[self.next_leaf].update(block);
        self.next_leaf = (self.next_leaf + 1) % LEAVES;
    }

    /// Ends the hash and returns the digest.
    #[must_use]
    pub fn finalize(mut self) -> [u8; DIGEST] {
        if self.stage_len > 0 {
            let stage = self.stage;
            self.leaves[self.next_leaf].update(&stage[..self.stage_len]);
        }
        let mut root = Node::new(0, 1, true);
        for leaf in self.leaves {
            root.update(&leaf.finalize());
        }
        root.finalize()
    }
}

/// One-shot BLAKE2sp of `data`.
#[must_use]
pub fn blake2sp(data: &[u8]) -> [u8; 32] {
    let mut hasher = Blake2sp::new();
    hasher.update(data);
    hasher.finalize()
}

#[cfg(test)]
mod tests {
    use super::*;

    const VECTORS: &str = include_str!("../../../fixtures/rar/blake2sp-vectors/vectors.txt");

    fn input(kind: &str, len: usize) -> Vec<u8> {
        match kind {
            "seq" => (0..len).map(|i| i as u8).collect(),
            "pat" => (0..len).map(|i| ((i * 7 + 3) % 251) as u8).collect(),
            other => panic!("unknown vector kind {other}"),
        }
    }

    fn vectors() -> impl Iterator<Item = (Vec<u8>, String)> {
        VECTORS
            .lines()
            .filter(|l| !l.starts_with('#') && !l.is_empty())
            .map(|line| {
                let mut fields = line.split(' ');
                let kind = fields.next().unwrap();
                let len = fields.next().unwrap().parse().unwrap();
                let digest = fields.next().unwrap().to_owned();
                (input(kind, len), digest)
            })
    }

    fn hex(digest: [u8; 32]) -> String {
        digest.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn matches_every_published_vector() {
        let mut count = 0;
        for (data, expected) in vectors() {
            assert_eq!(hex(blake2sp(&data)), expected, "length {}", data.len());
            count += 1;
        }
        assert_eq!(count, 256 + 6);
    }

    #[test]
    fn streaming_in_any_split_matches_one_shot() {
        for (data, expected) in vectors().filter(|(d, _)| (60..=700).contains(&d.len())) {
            for step in [1, 7, 63, 64, 65, 100, 511, 512, 513] {
                let mut hasher = Blake2sp::new();
                for chunk in data.chunks(step) {
                    hasher.update(chunk);
                }
                assert_eq!(
                    hex(hasher.finalize()),
                    expected,
                    "len {} step {step}",
                    data.len()
                );
            }
        }
    }

    #[test]
    fn empty_updates_change_nothing() {
        let data = input("pat", 1000);
        let mut hasher = Blake2sp::new();
        hasher.update(&[]);
        hasher.update(&data[..500]);
        hasher.update(&[]);
        hasher.update(&data[500..]);
        hasher.update(&[]);
        assert_eq!(hasher.finalize(), blake2sp(&data));
    }

    #[test]
    fn clone_forks_the_state() {
        let data = input("pat", 700);
        let mut hasher = Blake2sp::new();
        hasher.update(&data[..300]);
        let mut fork = hasher.clone();
        hasher.update(&data[300..]);
        fork.update(&data[300..]);
        assert_eq!(hasher.finalize(), fork.finalize());
    }
}
