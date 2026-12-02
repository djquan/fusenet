//! Post-processing filters: delta, x86 call/jump and ARM branch conversion.
//!
//! The compressor rewrites ranges of the data into a form that compresses better; the
//! decoder undoes that on the decoded range before it is written out. Each filter works on one
//! range of the entry's output, identified by its offset from the start of the entry.

/// What a filter does to its range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// Bytes are stored per channel as differences from the previous byte of that channel;
    /// the channels are stored one after another.
    Delta { channels: u8 },
    /// x86 `CALL` (0xE8) operands turned from absolute into relative addresses.
    X86,
    /// Like [`Kind::X86`], and also `JMP` (0xE9).
    X86WithJumps,
    /// ARM `BL` branch offsets turned from absolute into relative.
    Arm,
}

/// A filter waiting for its range to be decoded.
#[derive(Debug, Clone, Copy)]
pub(super) struct Filter {
    pub(super) kind: Kind,
    /// Offset of the range from the start of the entry.
    pub(super) start: u64,
    pub(super) len: usize,
}

/// Undoes the filter on `data`, which is the decoded range that starts `start` bytes into the
/// entry. `scratch` is working space for the filters that cannot run in place.
pub(super) fn apply(kind: Kind, start: u64, data: &mut [u8], scratch: &mut Vec<u8>) {
    match kind {
        Kind::Delta { channels } => delta(usize::from(channels), data, scratch),
        Kind::X86 => x86(data, start, false),
        Kind::X86WithJumps => x86(data, start, true),
        Kind::Arm => arm(data, start),
    }
}

fn delta(channels: usize, data: &mut [u8], scratch: &mut Vec<u8>) {
    scratch.clear();
    scratch.resize(data.len(), 0);
    let mut source = data.iter();
    for channel in 0..channels {
        let mut previous = 0u8;
        for slot in scratch.iter_mut().skip(channel).step_by(channels) {
            let Some(&byte) = source.next() else {
                break;
            };
            previous = previous.wrapping_sub(byte);
            *slot = previous;
        }
    }
    data.copy_from_slice(scratch);
}

/// The operand is relative to the position of the instruction in a 16 MiB window.
const X86_WINDOW: u32 = 0x100_0000;

fn x86(data: &mut [u8], start: u64, jumps: bool) {
    let mut i = 0usize;
    while i + 4 < data.len() {
        let opcode = data[i];
        i += 1;
        if opcode != 0xE8 && !(jumps && opcode == 0xE9) {
            continue;
        }
        let offset = ((i as u64 + start) % u64::from(X86_WINDOW)) as u32;
        let operand = u32::from_le_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]);
        let fixed = if operand & 0x8000_0000 != 0 {
            (operand.wrapping_add(offset) & 0x8000_0000 == 0)
                .then(|| operand.wrapping_add(X86_WINDOW))
        } else {
            (operand.wrapping_sub(X86_WINDOW) & 0x8000_0000 != 0)
                .then(|| operand.wrapping_sub(offset))
        };
        if let Some(value) = fixed {
            data[i..i + 4].copy_from_slice(&value.to_le_bytes());
        }
        i += 4;
    }
}

fn arm(data: &mut [u8], start: u64) {
    let mut i = 0usize;
    while i + 3 < data.len() {
        if data[i + 3] == 0xEB {
            let word = u32::from_le_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]);
            let position = ((i as u64 + start) / 4) as u32;
            let value = ((word & 0x00FF_FFFF).wrapping_sub(position) & 0x00FF_FFFF) | 0xEB00_0000;
            data[i..i + 4].copy_from_slice(&value.to_le_bytes());
        }
        i += 4;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(kind: Kind, start: u64, data: &[u8]) -> Vec<u8> {
        let mut out = data.to_vec();
        apply(kind, start, &mut out, &mut Vec::new());
        out
    }

    #[test]
    fn delta_with_one_channel_is_a_running_difference() {
        // Encoder stored d[i] = x[i-1] - x[i], so the decoder subtracts.
        let encoded = [0xFF, 0xFF, 0xFF, 0xFD];
        // previous = 0 - 0xFF = 1; 1 - 0xFF = 2; 3; 3 - 0xFD = 6.
        assert_eq!(run(Kind::Delta { channels: 1 }, 0, &encoded), [1, 2, 3, 6]);
    }

    #[test]
    fn delta_interleaves_channels() {
        // Two channels: first half is channel 0, second half is channel 1.
        let encoded = [0xFF, 0xFF, 0xFE, 0xFE];
        // channel 0: 1, 2 -> positions 0, 2; channel 1: 2, 4 -> positions 1, 3.
        assert_eq!(run(Kind::Delta { channels: 2 }, 0, &encoded), [1, 2, 2, 4]);
    }

    #[test]
    fn delta_handles_lengths_that_are_not_a_multiple_of_the_channels() {
        // Three channels over seven bytes: channel 0 has 3 bytes, channels 1 and 2 have 2.
        let encoded = [0xFF, 0xFF, 0xFF, 0xFE, 0xFE, 0xFD, 0xFD];
        assert_eq!(
            run(Kind::Delta { channels: 3 }, 0, &encoded),
            [1, 2, 3, 2, 4, 6, 3]
        );
    }

    #[test]
    fn delta_is_the_inverse_of_a_straightforward_encoder() {
        let original: Vec<u8> = (0..1000u32).map(|i| (i * i / 7 + i) as u8).collect();
        for channels in 1..=7u8 {
            let mut encoded = Vec::new();
            for channel in 0..usize::from(channels) {
                let mut previous = 0u8;
                for &byte in original.iter().skip(channel).step_by(usize::from(channels)) {
                    encoded.push(previous.wrapping_sub(byte));
                    previous = byte;
                }
            }
            assert_eq!(
                run(Kind::Delta { channels }, 0, &encoded),
                original,
                "{channels}"
            );
        }
    }

    #[test]
    fn x86_turns_absolute_call_targets_back_into_relative_ones() {
        // A call at offset 0x10 whose absolute target 0x1000 was stored: after the opcode the
        // position is 0x11, so the relative operand is 0x1000 - 0x11.
        let mut data = vec![0x90; 0x20];
        data[0x10] = 0xE8;
        data[0x11..0x15].copy_from_slice(&0x1000u32.to_le_bytes());
        let out = run(Kind::X86, 0, &data);
        assert_eq!(&out[0x11..0x15], &(0x1000u32 - 0x11).to_le_bytes());
        assert_eq!(&out[..0x11], &data[..0x11]);
        assert_eq!(&out[0x15..], &data[0x15..]);
    }

    #[test]
    fn x86_uses_the_offset_of_the_range_in_the_entry() {
        let mut data = vec![0x90; 16];
        data[0] = 0xE8;
        data[1..5].copy_from_slice(&0x2000u32.to_le_bytes());
        let out = run(Kind::X86, 0x100, &data);
        assert_eq!(&out[1..5], &(0x2000u32 - 0x101).to_le_bytes());
    }

    #[test]
    fn x86_leaves_operands_outside_the_window_alone() {
        let mut data = vec![0x90; 16];
        data[0] = 0xE8;
        // Positive operand at or above 16 MiB is not an absolute address.
        data[1..5].copy_from_slice(&0x0200_0000u32.to_le_bytes());
        assert_eq!(run(Kind::X86, 0, &data), data);
    }

    #[test]
    fn x86_converts_negative_relative_operands() {
        let mut data = vec![0x90; 16];
        data[0] = 0xE8;
        // A negative stored value that stays negative after adding the offset gets the window
        // size added.
        let stored = 0xFFFF_FF00u32;
        data[1..5].copy_from_slice(&stored.to_le_bytes());
        let out = run(Kind::X86, 0, &data);
        // offset = 1; stored + 1 is still negative, so the value is left alone.
        assert_eq!(out, data);
        let stored = 0xFFFF_FFFFu32;
        data[1..5].copy_from_slice(&stored.to_le_bytes());
        let out = run(Kind::X86, 0, &data);
        // 0xFFFFFFFF + 1 wraps to 0, which is non-negative, so 16 MiB is added.
        assert_eq!(&out[1..5], &stored.wrapping_add(X86_WINDOW).to_le_bytes());
    }

    #[test]
    fn jumps_are_only_converted_by_the_extended_filter() {
        let mut data = vec![0x90; 16];
        data[3] = 0xE9;
        data[4..8].copy_from_slice(&0x1000u32.to_le_bytes());
        assert_eq!(run(Kind::X86, 0, &data), data);
        let out = run(Kind::X86WithJumps, 0, &data);
        assert_eq!(&out[4..8], &(0x1000u32 - 4).to_le_bytes());
    }

    #[test]
    fn x86_skips_the_operand_it_just_converted() {
        // The operand's own bytes look like E8; they must not start another call.
        let mut data = vec![0x90; 16];
        data[0] = 0xE8;
        data[1..5].copy_from_slice(&0x0000_E8E8u32.to_le_bytes());
        let out = run(Kind::X86, 0, &data);
        assert_eq!(&out[1..5], &(0xE8E8u32 - 1).to_le_bytes());
        assert_eq!(&out[5..], &data[5..]);
    }

    #[test]
    fn x86_ignores_an_opcode_too_close_to_the_end() {
        for len in 0..5usize {
            let mut data = vec![0xE8; len];
            let before = data.clone();
            apply(Kind::X86, 0, &mut data, &mut Vec::new());
            assert_eq!(data, before, "len {len}");
        }
        // Five bytes is the shortest range the filter can change: opcode plus four.
        let mut data = vec![0xE8, 0x00, 0x10, 0x00, 0x00];
        apply(Kind::X86, 0, &mut data, &mut Vec::new());
        assert_eq!(&data[1..5], &(0x1000u32 - 1).to_le_bytes());
    }

    #[test]
    fn arm_converts_bl_offsets() {
        // BL with absolute word target 0x100 at byte offset 0x40, which is word 0x10.
        let mut data = vec![0u8; 0x80];
        data[0x40..0x44].copy_from_slice(&0xEB00_0100u32.to_le_bytes());
        let out = run(Kind::Arm, 0, &data);
        assert_eq!(&out[0x40..0x44], &0xEB00_00F0u32.to_le_bytes());
        // The range offset shifts the position: start 0x1000 adds 0x400 words.
        let out = run(Kind::Arm, 0x1000, &data);
        assert_eq!(
            &out[0x40..0x44],
            &(0xEB00_0000u32 | (0x100u32.wrapping_sub(0x410) & 0xFF_FFFF)).to_le_bytes()
        );
    }

    #[test]
    fn arm_ignores_other_instructions_and_trailing_bytes() {
        let mut data = vec![0u8; 11];
        data[3] = 0xEA;
        data[7] = 0xEB;
        data[10] = 0xEB;
        let out = run(Kind::Arm, 0, &data);
        assert_eq!(out[3], 0xEA);
        // Word at 4 is converted: 0 - 1 = 0xFFFFFF.
        assert_eq!(&out[4..8], &0xEBFF_FFFFu32.to_le_bytes());
        // Bytes 8..11 are an incomplete word.
        assert_eq!(&out[8..], &data[8..]);
    }
}
