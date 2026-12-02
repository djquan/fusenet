//! The byte stream behind synthetic files.
//!
//! Each file is a counter-based splitmix64 stream: word `i` of a file is the `i`-th output of
//! splitmix64 started from the file's key, and the file is those words as little-endian bytes.
//! The key mixes the post's seed with the file index. Because word `i` depends only on `i`,
//! any byte range costs time proportional to its length, wherever it starts.

const GAMMA: u64 = 0x9E37_79B9_7F4A_7C15;

/// The splitmix64 output function.
fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

pub(crate) fn file_key(seed: u64, file: usize) -> u64 {
    mix(seed ^ mix((file as u64).wrapping_add(GAMMA)))
}

fn word(key: u64, index: u64) -> u64 {
    mix(key.wrapping_add(index.wrapping_add(1).wrapping_mul(GAMMA)))
}

/// Writes bytes `offset..offset + out.len()` of the stream for `key`.
pub(crate) fn fill(key: u64, offset: u64, out: &mut [u8]) {
    let mut index = offset / 8;
    let skip = (offset % 8) as usize;
    let mut rest = out;
    if skip != 0 {
        let head = rest.len().min(8 - skip);
        let (now, later) = rest.split_at_mut(head);
        now.copy_from_slice(&word(key, index).to_le_bytes()[skip..skip + head]);
        index += 1;
        rest = later;
    }
    let (words, tail) = rest.as_chunks_mut::<8>();
    for chunk in words {
        *chunk = word(key, index).to_le_bytes();
        index += 1;
    }
    let tail_len = tail.len();
    tail.copy_from_slice(&word(key, index).to_le_bytes()[..tail_len]);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first outputs of the reference splitmix64 generator (Vigna, public domain) seeded
    /// with 0, whose state advances by `GAMMA` before each output.
    #[test]
    fn matches_the_reference_splitmix64_outputs() {
        let expected = [
            0xE220_A839_7B1D_CDAF_u64,
            0x6E78_9E6A_A1B9_65F4,
            0x06C4_5D18_8009_454F,
            0xF88B_B8A8_724C_81EC,
        ];
        for (index, want) in expected.iter().enumerate() {
            assert_eq!(word(0, index as u64), *want, "word {index}");
        }
    }

    #[test]
    fn every_range_matches_the_same_bytes_cut_from_the_whole_stream() {
        let key = file_key(7, 3);
        let mut whole = vec![0u8; 200];
        fill(key, 0, &mut whole);
        for start in 0..40 {
            for len in 0..60 {
                let mut part = vec![0u8; len];
                fill(key, start as u64, &mut part);
                assert_eq!(part, whole[start..start + len], "start {start} len {len}");
            }
        }
    }

    #[test]
    fn files_and_seeds_give_different_streams() {
        let read = |seed, file| {
            let mut bytes = [0u8; 64];
            fill(file_key(seed, file), 0, &mut bytes);
            bytes
        };
        assert_ne!(read(1, 0), read(1, 1));
        assert_ne!(read(1, 0), read(2, 0));
        assert_eq!(read(1, 0), read(1, 0));
    }

    #[test]
    fn a_range_far_into_a_huge_file_costs_only_its_length() {
        let key = file_key(1, 0);
        let offset = 49_000_000_000u64;
        let mut a = vec![0u8; 700_000];
        fill(key, offset, &mut a);
        let mut b = vec![0u8; 700_000 + 5];
        fill(key, offset - 5, &mut b);
        assert_eq!(a, b[5..]);
    }
}
