//! Where an [`Archive`](crate::Archive) gets its volumes.

use std::io::{self, Read, Seek};

use crate::crypto::{KeyCache, Password};
use crate::error::{CorruptReason, RarError, Unsupported};
use crate::set::volume_number;

/// The volumes of one archive, handed over one at a time as the archive reaches them.
///
/// An archive asks for volume 0 when it opens, and for volume `n + 1` only when it needs it: when
/// an entry's data runs on past the end of volume `n`, or when it looks for the entry after the
/// last one of volume `n`. A source may make the archive wait by not returning until the volume
/// is there, which is what lets a caller unpack a set while the rest of it is still arriving.
///
/// Within a volume the archive reads each header when it reaches it, and the data after a header
/// before the header after that data. So a reader may also make the archive wait, by not
/// returning from a read until the bytes it asks for are there: the archive then reads a volume
/// as it is written. Such a reader must say the volume's final length when asked to seek to its
/// end.
pub trait VolumeSource {
    /// What the archive reads a volume through.
    type Reader: Read + Seek;

    /// Volume `number`, where the first volume is 0.
    ///
    /// The archive may ask for a volume again, in any order, and moves the reader to where it
    /// wants to read each time, so a source need not keep a volume open between calls.
    /// `Ok(None)` says the set has no such volume and never will, which ends the archive with
    /// [`RarError::MissingVolume`].
    ///
    /// # Errors
    ///
    /// Whatever stops the source from producing the volume; it comes back as [`RarError::Io`].
    fn volume(&mut self, number: u32) -> io::Result<Option<&mut Self::Reader>>;

    /// The keys the source derived while it read the volumes' headers, which the archive goes
    /// on with so that it derives none of them again. Only [`VolumeSet`] reads headers.
    #[doc(hidden)]
    fn keys(&mut self) -> KeyCache {
        KeyCache::default()
    }
}

/// Volumes that are all at hand, put in order by what their headers say.
///
/// Posters obfuscate file names, so the order of a set comes from the volume numbers in the
/// headers and never from names. A single archive is a set of one.
#[derive(Debug)]
pub struct VolumeSet<R> {
    volumes: Vec<R>,
    keys: KeyCache,
}

impl<R: Read + Seek> VolumeSet<R> {
    /// Reads the volume number of every reader, in any order, and orders them by it. Encrypted
    /// headers are opened with `password`.
    ///
    /// # Errors
    ///
    /// The volumes' own failures: a volume that is not RAR, is truncated or corrupt, or holds
    /// encrypted headers that the password does not open; [`RarError::Corrupt`] with
    /// [`CorruptReason::MixedFormats`] when the volumes are not all RAR 4 or all RAR 5, and with
    /// [`CorruptReason::DuplicateVolume`] when two volumes carry the same number;
    /// [`RarError::MissingVolume`] when the numbers do not run from 0 without a gap, which
    /// includes a set of no volumes at all. [`RarError::Truncated`], [`RarError::Corrupt`] and
    /// [`RarError::Io`] carry the index of the reader in `volumes`.
    pub fn new(mut volumes: Vec<R>, password: Option<&str>) -> Result<Self, RarError> {
        let password = password.map(Password::new);
        let mut keys = KeyCache::default();
        let mut numbered = Vec::with_capacity(volumes.len());
        let mut format = None;
        for (index, reader) in volumes.iter_mut().enumerate() {
            let (volume_format, number) =
                volume_number(reader, password.as_ref(), &mut keys).map_err(|f| f.at(index))?;
            if *format.get_or_insert(volume_format) != volume_format {
                return Err(RarError::Corrupt {
                    volume: index,
                    reason: CorruptReason::MixedFormats,
                });
            }
            let number = number.ok_or(RarError::UnsupportedArchive {
                reason: Unsupported::Rar4VolumeNumberMissing,
            })?;
            numbered.push((number, index));
        }
        numbered.sort_unstable();
        for pair in numbered.windows(2) {
            if pair[0].0 == pair[1].0 {
                return Err(RarError::Corrupt {
                    volume: pair[1].1,
                    reason: CorruptReason::DuplicateVolume,
                });
            }
        }
        for (expected, &(number, _)) in (0u32..).zip(&numbered) {
            if number != expected {
                return Err(RarError::MissingVolume { index: expected });
            }
        }
        if numbered.is_empty() {
            return Err(RarError::MissingVolume { index: 0 });
        }
        let mut slots: Vec<Option<R>> = volumes.into_iter().map(Some).collect();
        let volumes = numbered
            .iter()
            .filter_map(|&(_, index)| slots[index].take())
            .collect();
        Ok(Self { volumes, keys })
    }
}

impl<R: Read + Seek> VolumeSource for VolumeSet<R> {
    type Reader = R;

    fn volume(&mut self, number: u32) -> io::Result<Option<&mut R>> {
        Ok(self.volumes.get_mut(number as usize))
    }

    fn keys(&mut self) -> KeyCache {
        std::mem::take(&mut self.keys)
    }
}
