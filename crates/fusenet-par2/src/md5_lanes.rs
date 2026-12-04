//! MD5 of several messages of one length at once.
//!
//! One MD5 is a chain: each of its 64 steps needs the step before, so a core runs it at a small
//! fraction of its width. Independent messages are independent chains, which vector code runs
//! side by side, one message per 32-bit lane: 8 on any machine, 16 with AVX2, 32 with AVX-512
//! (see [`kernel`]). Lanes past the messages given hash zeros, and their digests are dropped.

mod kernel;

use kernel::{Blocks, Kernel, MAX_LANES, State};

const INIT: [u32; 4] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];

/// The messages this machine's fastest kernel hashes at once.
pub(crate) fn lanes() -> usize {
    Kernel::selected().lanes()
}

/// The digests of up to [`lanes`] messages that are fed the same number of bytes at a time.
#[derive(Debug, Clone)]
pub(crate) struct Md5Lanes {
    kernel: Kernel,
    messages: usize,
    state: State,
    /// Bytes of each message so far.
    len: u64,
    /// The first `len % 64` bytes of each message's unfinished block.
    partial: [[u8; 64]; MAX_LANES],
}

/// What the lanes past the messages hash.
static ZERO_BLOCK: [u8; 64] = [0; 64];

impl Md5Lanes {
    /// For `messages` messages, at most [`lanes`].
    pub(crate) fn new(messages: usize) -> Self {
        Self::with(Kernel::selected(), messages)
    }

    fn with(kernel: Kernel, messages: usize) -> Self {
        Self {
            kernel,
            messages: messages.min(kernel.lanes()),
            state: INIT.map(|word| [word; MAX_LANES]),
            len: 0,
            partial: [[0; 64]; MAX_LANES],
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
        let mut tails = [[0u8; 128]; MAX_LANES];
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

    /// Runs one 64-byte block of each message through the state; lanes past the messages hash
    /// zeros.
    fn compress<'a>(&mut self, blocks: impl Iterator<Item = &'a [u8]>) {
        let mut lanes: Blocks = [&ZERO_BLOCK; MAX_LANES];
        for (lane, block) in lanes.iter_mut().zip(blocks.take(self.messages)) {
            if let Some(block) = block.first_chunk::<64>() {
                *lane = block;
            }
        }
        self.kernel.compress(&mut self.state, &lanes);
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

    /// Hashes `messages` (all of one length) with `kernel`, fed in pieces of the lengths `cuts`
    /// gives, and checks every digest against the md-5 crate's.
    fn agrees(kernel: Kernel, messages: &[Vec<u8>], cuts: &[usize]) {
        let len = messages.first().map_or(0, Vec::len);
        let mut lanes = Md5Lanes::with(kernel, messages.len());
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
                "{kernel:?}: lane {lane} of {}, {len} bytes, cuts {cuts:?}",
                messages.len()
            );
        }
    }

    #[test]
    fn this_machine_has_a_vector_kernel_and_the_fastest_is_used() {
        let available = Kernel::available();
        assert_eq!(available.first().map(|k| k.lanes()), Some(8));
        assert_eq!(lanes(), available.last().map_or(0, |k| k.lanes()));
        #[cfg(target_arch = "x86_64")]
        if std::is_x86_feature_detected!("avx512f") && std::is_x86_feature_detected!("avx512vl") {
            assert_eq!(lanes(), 32);
        }
    }

    #[test]
    fn every_kernel_every_lane_count_and_every_length_around_the_padding_matches_md5() {
        for &kernel in Kernel::available() {
            for count in 1..=kernel.lanes() {
                for len in (0..=130).chain([1000, 4096, 65_535, 65_536, 65_537]) {
                    let messages: Vec<Vec<u8>> = (0..count)
                        .map(|lane| bytes((lane * 1000 + len) as u64, len))
                        .collect();
                    agrees(kernel, &messages, &[]);
                }
            }
        }
    }

    #[test]
    fn the_known_answers_of_rfc_1321_hold_in_every_lane_of_every_kernel() {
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
        for &kernel in Kernel::available() {
            for (message, hex) in vectors {
                let mut lanes = Md5Lanes::with(kernel, kernel.lanes());
                lanes.update(&vec![message; kernel.lanes()]);
                for digest in lanes.finish() {
                    let got: String = digest.iter().map(|b| format!("{b:02x}")).collect();
                    assert_eq!(
                        got,
                        hex,
                        "{kernel:?} {:?}",
                        String::from_utf8_lossy(message)
                    );
                }
            }
        }
    }

    #[test]
    fn lanes_past_the_messages_change_nothing_and_extra_chunks_are_ignored() {
        for &kernel in Kernel::available() {
            let messages: Vec<Vec<u8>> = (0..3).map(|lane| bytes(lane, 777)).collect();
            let mut lanes = Md5Lanes::with(kernel, 3);
            let extra = bytes(99, 777);
            let mut chunks: Vec<&[u8]> = messages.iter().map(Vec::as_slice).collect();
            chunks.push(&extra);
            lanes.update(&chunks);
            let want: Vec<[u8; 16]> = messages.iter().map(|m| Md5::digest(m).into()).collect();
            assert_eq!(lanes.finish(), want, "{kernel:?}");
        }
    }

    proptest! {
        #[test]
        fn any_messages_fed_in_any_pieces_match_md5(
            which in any::<prop::sample::Index>(),
            count in 1..=MAX_LANES,
            len in 0usize..3000,
            seed in any::<u64>(),
            cuts in proptest::collection::vec(0usize..300, 0..12),
        ) {
            let kernel = *which.get(Kernel::available());
            let messages: Vec<Vec<u8>> = (0..count.min(kernel.lanes()))
                .map(|lane| bytes(seed ^ lane as u64, len))
                .collect();
            agrees(kernel, &messages, &cuts);
        }
    }
}
