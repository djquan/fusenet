//! The packed bytes of one entry as a single stream, across the volumes that hold them.

use std::io::{self, Read, Seek, SeekFrom};

use crate::crypto::Decryptor;
use crate::error::{CorruptReason, RarError};
use crate::set::Set;
use crate::source::VolumeSource;

/// Bytes read from a volume at a time while extracting.
pub(crate) const CHUNK: usize = 64 * 1024;

/// Every part of an entry in order, decrypted if the entry is encrypted.
///
/// When the last part read so far is used up and the entry goes on, the headers up to its next
/// part are read here, which may mean waiting for them.
///
/// Encrypted data is one CBC stream across all parts, and a part can end in the middle of an
/// AES block, so up to 15 bytes carry from one read to the next.
pub(crate) struct PackedReader<'a, S: VolumeSource> {
    set: &'a mut Set<S>,
    index: usize,
    next_part: usize,
    /// The volume of the part being read, where the next byte of it is, and how many bytes of
    /// it are still unread.
    volume: u32,
    position: u64,
    left: u64,
    decryptor: Option<Decryptor>,
    buf: Vec<u8>,
    /// `buf[ready..end]` is plaintext not yet handed out; `buf[end..end + carry]` is
    /// ciphertext waiting for the rest of its AES block.
    ready: usize,
    end: usize,
    carry: usize,
}

impl<'a, S: VolumeSource> PackedReader<'a, S> {
    pub(crate) fn new(set: &'a mut Set<S>, index: usize, decryptor: Option<Decryptor>) -> Self {
        Self {
            set,
            index,
            next_part: 0,
            volume: 0,
            position: 0,
            left: 0,
            decryptor,
            buf: vec![0u8; CHUNK + 16],
            ready: 0,
            end: 0,
            carry: 0,
        }
    }

    /// Loads and decrypts the next run of bytes. False when every part has been read.
    fn refill(&mut self) -> Result<bool, RarError> {
        self.buf.copy_within(self.end..self.end + self.carry, 0);
        let mut have = self.carry;
        self.carry = 0;
        self.ready = 0;
        self.end = 0;
        loop {
            if self.left == 0 {
                let part = loop {
                    if let Some(part) = self.set.part(self.index, self.next_part) {
                        break part;
                    }
                    if !self.set.is_open(self.index) {
                        return Ok(false);
                    }
                    self.set.step()?;
                };
                self.next_part += 1;
                self.volume = part.volume;
                self.position = part.data_offset;
                self.left = part.packed_size;
                continue;
            }
            let want = usize::try_from(self.left).map_or(CHUNK, |l| l.min(CHUNK));
            let reader = self.set.reader(self.volume)?;
            reader.seek(SeekFrom::Start(self.position))?;
            let got = read_part(reader, &mut self.buf[have..have + want], self.volume)?;
            self.position += got as u64;
            self.left -= got as u64;
            have += got;
            let Some(decryptor) = &mut self.decryptor else {
                self.end = have;
                return Ok(true);
            };
            let whole = have - have % 16;
            if whole == 0 {
                continue;
            }
            if !decryptor.decrypt(&mut self.buf[..whole]) {
                return Err(RarError::Corrupt {
                    volume: self.volume as usize,
                    reason: CorruptReason::EncryptedBlockSize,
                });
            }
            self.end = whole;
            self.carry = have - whole;
            return Ok(true);
        }
    }
}

impl<S: VolumeSource> Read for PackedReader<'_, S> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if self.ready == self.end {
            match self.refill() {
                Ok(true) => {}
                Ok(false) => return Ok(0),
                // The `RarError` rides in the `io::Error`; see [`read_failure`].
                Err(e) => return Err(io::Error::other(e)),
            }
        }
        let n = out.len().min(self.end - self.ready);
        out[..n].copy_from_slice(&self.buf[self.ready..self.ready + n]);
        self.ready += n;
        Ok(n)
    }
}

/// The error a read of the packed data failed with, if `error` is one: [`PackedReader`] says
/// why a read failed in the terms of [`RarError`], inside the `io::Error` its `Read` returns.
pub(crate) fn read_failure(error: RarError) -> RarError {
    match error {
        RarError::Io(e) => e.downcast::<RarError>().unwrap_or_else(RarError::Io),
        other => other,
    }
}

/// Reads as much of `buf` as the volume gives at once, which is at least a byte: a volume being
/// written hands out what it has, so the data is used as it arrives.
fn read_part<R: Read>(reader: &mut R, buf: &mut [u8], volume: u32) -> Result<usize, RarError> {
    loop {
        match reader.read(buf) {
            Ok(0) => {
                return Err(RarError::Truncated {
                    volume: volume as usize,
                });
            }
            Ok(got) => return Ok(got),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(RarError::Io(e)),
        }
    }
}
