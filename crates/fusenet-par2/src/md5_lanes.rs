//! MD5 of up to [`LANES`] messages of one length at once.
//!
//! One MD5 is a chain: each of its 64 steps needs the step before, so a core runs it at a small
//! fraction of its width. Independent messages are independent chains. The compression below is
//! a loop over lanes whose iterations share nothing, which the compiler turns into vector code
//! by itself (SSE2 on x86-64, NEON on aarch64), so it needs no `unsafe` and no per-machine
//! dispatch. Each iteration runs [`CHAINS`] lanes side by side, so the vector code has that many
//! chains to overlap; a loop of single lanes is vectorised too, but waits on one chain.
//!
//! ```text
//!   m[j][l]      word j of lane l's block      (a block is transposed into this)
//!   state[w][l]  word w of lane l's state
//!   iteration i of the loop: lanes i and i + SPAN, through all 64 steps
//! ```
//!
//! Lanes past the messages given hash zeros, and their digests are dropped.

/// Messages hashed at once: two chains of four 32-bit lanes, one 128-bit vector each.
pub(crate) const LANES: usize = 8;
/// Lanes each iteration of the compression loop runs side by side.
const CHAINS: usize = 2;
const SPAN: usize = LANES / CHAINS;

type State = [[u32; LANES]; 4];
type Block = [[u32; LANES]; 16];

const INIT: [u32; 4] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];

#[rustfmt::skip]
const K: [u32; 64] = [
    0xd76a_a478, 0xe8c7_b756, 0x2420_70db, 0xc1bd_ceee, 0xf57c_0faf, 0x4787_c62a, 0xa830_4613,
    0xfd46_9501, 0x6980_98d8, 0x8b44_f7af, 0xffff_5bb1, 0x895c_d7be, 0x6b90_1122, 0xfd98_7193,
    0xa679_438e, 0x49b4_0821, 0xf61e_2562, 0xc040_b340, 0x265e_5a51, 0xe9b6_c7aa, 0xd62f_105d,
    0x0244_1453, 0xd8a1_e681, 0xe7d3_fbc8, 0x21e1_cde6, 0xc337_07d6, 0xf4d5_0d87, 0x455a_14ed,
    0xa9e3_e905, 0xfcef_a3f8, 0x676f_02d9, 0x8d2a_4c8a, 0xfffa_3942, 0x8771_f681, 0x6d9d_6122,
    0xfde5_380c, 0xa4be_ea44, 0x4bde_cfa9, 0xf6bb_4b60, 0xbebf_bc70, 0x289b_7ec6, 0xeaa1_27fa,
    0xd4ef_3085, 0x0488_1d05, 0xd9d4_d039, 0xe6db_99e5, 0x1fa2_7cf8, 0xc4ac_5665, 0xf429_2244,
    0x432a_ff97, 0xab94_23a7, 0xfc93_a039, 0x655b_59c3, 0x8f0c_cc92, 0xffef_f47d, 0x8584_5dd1,
    0x6fa8_7e4f, 0xfe2c_e6e0, 0xa301_4314, 0x4e08_11a1, 0xf753_7e82, 0xbd3a_f235, 0x2ad7_d2bb,
    0xeb86_d391,
];

/// The digests of up to [`LANES`] messages that are fed the same number of bytes at a time.
#[derive(Debug, Clone)]
pub(crate) struct Md5Lanes {
    messages: usize,
    state: State,
    /// Bytes of each message so far.
    len: u64,
    /// The first `len % 64` bytes of each message's unfinished block.
    partial: [[u8; 64]; LANES],
    /// Reused for every block, so lanes past `messages` stay zero.
    words: Block,
}

impl Md5Lanes {
    /// For `messages` messages, at most [`LANES`].
    pub(crate) fn new(messages: usize) -> Self {
        Self {
            messages: messages.min(LANES),
            state: INIT.map(|word| [word; LANES]),
            len: 0,
            partial: [[0; 64]; LANES],
            words: [[0; LANES]; 16],
        }
    }

    /// Adds the next bytes of every message: one chunk per message, all of one length.
    pub(crate) fn update(&mut self, chunks: &[&[u8]]) {
        let chunks = &chunks[..self.messages.min(chunks.len())];
        let Some(n) = chunks.first().map(|chunk| chunk.len()) else {
            return;
        };
        debug_assert!(chunks.iter().all(|chunk| chunk.len() == n));
        let filled = (self.len % 64) as usize;
        self.len += n as u64;
        let mut at = 0;
        if filled > 0 {
            let take = n.min(64 - filled);
            for (partial, chunk) in self.partial.iter_mut().zip(chunks) {
                partial[filled..filled + take].copy_from_slice(&chunk[..take]);
            }
            if filled + take < 64 {
                return;
            }
            at = take;
            let partial = self.partial;
            self.compress(partial.iter().map(|block| &block[..]));
        }
        while n - at >= 64 {
            self.compress(chunks.iter().map(|chunk| &chunk[at..at + 64]));
            at += 64;
        }
        for (partial, chunk) in self.partial.iter_mut().zip(chunks) {
            partial[..n - at].copy_from_slice(&chunk[at..]);
        }
    }

    /// The digest of each message.
    pub(crate) fn finish(mut self) -> Vec<[u8; 16]> {
        let filled = (self.len % 64) as usize;
        let mut tails = [[0u8; 128]; LANES];
        let end = if filled < 56 { 64 } else { 128 };
        for (tail, partial) in tails.iter_mut().zip(&self.partial).take(self.messages) {
            tail[..filled].copy_from_slice(&partial[..filled]);
            tail[filled] = 0x80;
            tail[end - 8..end].copy_from_slice(&self.len.wrapping_mul(8).to_le_bytes());
        }
        for at in (0..end).step_by(64) {
            self.compress(tails.iter().map(|tail| &tail[at..at + 64]));
        }
        (0..self.messages)
            .map(|lane| {
                let mut digest = [0u8; 16];
                for (out, word) in digest.as_chunks_mut::<4>().0.iter_mut().zip(&self.state) {
                    out.copy_from_slice(&word[lane].to_le_bytes());
                }
                digest
            })
            .collect()
    }

    /// Runs one 64-byte block of each message through the state.
    fn compress<'a>(&mut self, blocks: impl Iterator<Item = &'a [u8]>) {
        for (lane, block) in blocks.take(self.messages).enumerate() {
            for (j, &word) in block.as_chunks::<4>().0.iter().enumerate() {
                self.words[j][lane] = u32::from_le_bytes(word);
            }
        }
        compress(&mut self.state, &self.words);
    }
}

#[inline(always)]
fn step(a: u32, b: u32, mixed: u32, word: u32, k: u32, shift: u32) -> u32 {
    b.wrapping_add(
        a.wrapping_add(mixed)
            .wrapping_add(word)
            .wrapping_add(k)
            .rotate_left(shift),
    )
}

/// The MD5 compression of one block per lane, RFC 1321 section 3.4.
#[inline(never)]
fn compress(state: &mut State, m: &Block) {
    for i in 0..SPAN {
        let lane = |x: usize| i + x * SPAN;
        let [mut a, mut b, mut c, mut d]: [[u32; CHAINS]; 4] =
            std::array::from_fn(|w| std::array::from_fn(|x| state[w][lane(x)]));
        macro_rules! round {
            ($mix:expr, $first:expr, $word:expr, $shifts:expr) => {
                for quad in 0..4 {
                    let n = $first + 4 * quad;
                    for x in 0..CHAINS {
                        a[x] = step(
                            a[x],
                            b[x],
                            $mix(b[x], c[x], d[x]),
                            m[$word(n)][lane(x)],
                            K[n],
                            $shifts[0],
                        );
                    }
                    for x in 0..CHAINS {
                        d[x] = step(
                            d[x],
                            a[x],
                            $mix(a[x], b[x], c[x]),
                            m[$word(n + 1)][lane(x)],
                            K[n + 1],
                            $shifts[1],
                        );
                    }
                    for x in 0..CHAINS {
                        c[x] = step(
                            c[x],
                            d[x],
                            $mix(d[x], a[x], b[x]),
                            m[$word(n + 2)][lane(x)],
                            K[n + 2],
                            $shifts[2],
                        );
                    }
                    for x in 0..CHAINS {
                        b[x] = step(
                            b[x],
                            c[x],
                            $mix(c[x], d[x], a[x]),
                            m[$word(n + 3)][lane(x)],
                            K[n + 3],
                            $shifts[3],
                        );
                    }
                }
            };
        }
        round!(
            |x: u32, y: u32, z: u32| z ^ (x & (y ^ z)),
            0,
            |n: usize| n,
            [7, 12, 17, 22]
        );
        round!(
            |x: u32, y: u32, z: u32| y ^ (z & (x ^ y)),
            16,
            |n: usize| (5 * n + 1) % 16,
            [5, 9, 14, 20]
        );
        round!(
            |x: u32, y: u32, z: u32| x ^ y ^ z,
            32,
            |n: usize| (3 * n + 5) % 16,
            [4, 11, 16, 23]
        );
        round!(
            |x: u32, y: u32, z: u32| y ^ (x | !z),
            48,
            |n: usize| (7 * n) % 16,
            [6, 10, 15, 21]
        );
        for (w, value) in [a, b, c, d].iter().enumerate() {
            for x in 0..CHAINS {
                state[w][lane(x)] = state[w][lane(x)].wrapping_add(value[x]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use md5::{Digest, Md5};
    use proptest::prelude::*;

    use super::*;

    fn bytes(seed: u64, len: usize) -> Vec<u8> {
        let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        (0..len)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect()
    }

    /// Hashes `messages` (all of one length) fed in pieces of the lengths `cuts` gives, and
    /// checks every digest against the md-5 crate's.
    fn agrees(messages: &[Vec<u8>], cuts: &[usize]) {
        let len = messages.first().map_or(0, Vec::len);
        let mut lanes = Md5Lanes::new(messages.len());
        let mut at = 0;
        for &cut in cuts.iter().chain(std::iter::once(&len)) {
            let to = (at + cut).min(len);
            let chunks: Vec<&[u8]> = messages.iter().map(|m| &m[at..to]).collect();
            lanes.update(&chunks);
            at = to;
        }
        let digests = lanes.finish();
        assert_eq!(digests.len(), messages.len());
        for (lane, (digest, message)) in digests.iter().zip(messages).enumerate() {
            let want: [u8; 16] = Md5::digest(message).into();
            assert_eq!(
                *digest,
                want,
                "lane {lane} of {}, {len} bytes, cuts {cuts:?}",
                messages.len()
            );
        }
    }

    #[test]
    fn every_lane_count_and_every_length_around_the_padding_matches_md5() {
        for count in 1..=LANES {
            for len in (0..=200).chain([1000, 4096, 65_535, 65_536, 65_537]) {
                let messages: Vec<Vec<u8>> = (0..count)
                    .map(|lane| bytes((lane * 1000 + len) as u64, len))
                    .collect();
                agrees(&messages, &[]);
            }
        }
    }

    #[test]
    fn the_known_answers_of_rfc_1321_hold_in_every_lane() {
        let vectors: [(&[u8], &str); 7] = [
            (b"", "d41d8cd98f00b204e9800998ecf8427e"),
            (b"a", "0cc175b9c0f1b6a831c399e269772661"),
            (b"abc", "900150983cd24fb0d6963f7d28e17f72"),
            (b"message digest", "f96b697d7cb7938d525a2f31aaf161d0"),
            (
                b"abcdefghijklmnopqrstuvwxyz",
                "c3fcd3d76192e4007dfb496cca67e13b",
            ),
            (
                b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789",
                "d174ab98d277d9f5a5611c2c9f419d9f",
            ),
            (
                b"12345678901234567890123456789012345678901234567890123456789012345678901234567890",
                "57edf4a22be3c955ac49da2e2107b67a",
            ),
        ];
        for (message, hex) in vectors {
            let mut lanes = Md5Lanes::new(LANES);
            lanes.update(&[message; LANES]);
            for digest in lanes.finish() {
                let got: String = digest.iter().map(|b| format!("{b:02x}")).collect();
                assert_eq!(got, hex, "{:?}", String::from_utf8_lossy(message));
            }
        }
    }

    #[test]
    fn lanes_past_the_messages_change_nothing_and_extra_chunks_are_ignored() {
        let messages: Vec<Vec<u8>> = (0..3).map(|lane| bytes(lane, 777)).collect();
        let mut lanes = Md5Lanes::new(3);
        let extra = bytes(99, 777);
        let mut chunks: Vec<&[u8]> = messages.iter().map(Vec::as_slice).collect();
        chunks.push(&extra);
        lanes.update(&chunks);
        let want: Vec<[u8; 16]> = messages.iter().map(|m| Md5::digest(m).into()).collect();
        assert_eq!(lanes.finish(), want);
    }

    proptest! {
        #[test]
        fn any_messages_fed_in_any_pieces_match_md5(
            count in 1..=LANES,
            len in 0usize..3000,
            seed in any::<u64>(),
            cuts in proptest::collection::vec(0usize..300, 0..12),
        ) {
            let messages: Vec<Vec<u8>> =
                (0..count).map(|lane| bytes(seed ^ lane as u64, len)).collect();
            agrees(&messages, &cuts);
        }
    }
}
