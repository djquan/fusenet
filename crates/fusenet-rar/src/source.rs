//! Where an [`Archive`](crate::Archive) gets its volumes.

use std::io::{self, Read, Seek};

use crate::archive::{Archive, OpenOptions};
use crate::crypto::{KeyCache, Password};
use crate::error::{CorruptReason, RarError, Unsupported};
use crate::model::Format;
use crate::set::volume_label;
use crate::volume::Fail;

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

    /// The keys the source derived while it read the volumes' labels, which the archive goes on
    /// with so that it derives none of them again. Only [`VolumeSet`] reads labels; a caller
    /// that reads them itself opens the archive with [`LabelReader::open`].
    #[doc(hidden)]
    fn keys(&mut self) -> KeyCache {
        KeyCache::default()
    }
}

/// What a volume's headers say about its place in a set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VolumeLabel {
    pub format: Format,
    /// The volume's number, where the first volume is 0. `None` for a RAR 4 volume that does
    /// not say it.
    pub number: Option<u32>,
    /// The volume's end header says another volume follows.
    pub has_next: bool,
}

/// Reads the labels of volumes, one reader at a time. Encrypted headers are opened with the
/// password, and the volumes of one set derive its key once.
pub struct LabelReader {
    password: Option<Password>,
    keys: KeyCache,
}

impl LabelReader {
    pub fn new(password: Option<&str>) -> Self {
        Self {
            password: password.map(Password::new),
            keys: KeyCache::default(),
        }
    }

    /// Reads every header of `reader`, a whole volume, to learn its label.
    ///
    /// # Errors
    ///
    /// The volume's own failures: it is not RAR, is truncated or corrupt, or holds encrypted
    /// headers that the password does not open. [`RarError::Truncated`] and
    /// [`RarError::Corrupt`] name volume 0.
    pub fn read<R: Read + Seek>(&mut self, reader: &mut R) -> Result<VolumeLabel, RarError> {
        self.label(reader).map_err(|f| f.at(0))
    }

    /// Opens the archive that `source` holds, as [`Archive::open`] does, going on with the keys
    /// this reader derived for the labels. Every archive opened through one reader shares them,
    /// and with them the one limit on key derivation,
    /// [`Unsupported::KdfBudget`](crate::Unsupported::KdfBudget).
    ///
    /// # Errors
    ///
    /// As [`Archive::open`].
    pub fn open<S: VolumeSource>(
        &self,
        source: S,
        options: &OpenOptions,
    ) -> Result<Archive<S>, RarError> {
        Archive::open_with_keys(source, options, self.keys.clone())
    }

    fn label<R: Read + Seek>(&mut self, reader: &mut R) -> Result<VolumeLabel, Fail> {
        volume_label(reader, self.password.as_ref(), &mut self.keys)
    }
}

/// The positions in `labels` in volume order, when the volumes they label make one set.
///
/// # Errors
///
/// [`RarError::Corrupt`] with [`CorruptReason::MixedFormats`] when the volumes are not all RAR 4
/// or all RAR 5, and with [`CorruptReason::DuplicateVolume`] when two volumes carry the same
/// number; [`RarError::UnsupportedArchive`] for a volume that does not say its number;
/// [`RarError::MissingVolume`] when the numbers do not run from 0 without a gap, which includes
/// no volumes at all. [`RarError::Corrupt`] carries the position in `labels`.
pub fn volume_order(labels: &[VolumeLabel]) -> Result<Vec<usize>, RarError> {
    let mut numbered = Vec::with_capacity(labels.len());
    let mut format = None;
    for (index, label) in labels.iter().enumerate() {
        if *format.get_or_insert(label.format) != label.format {
            return Err(RarError::Corrupt {
                volume: index,
                reason: CorruptReason::MixedFormats,
            });
        }
        let number = label.number.ok_or(RarError::UnsupportedArchive {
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
    Ok(numbered.into_iter().map(|(_, index)| index).collect())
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
    /// Reads the label of every reader, in any order, and orders them by it. Encrypted headers
    /// are opened with `password`.
    ///
    /// # Errors
    ///
    /// The volumes' own failures, as [`LabelReader::read`] gives them, and those of
    /// [`volume_order`]. [`RarError::Truncated`], [`RarError::Corrupt`] and [`RarError::Io`]
    /// carry the index of the reader in `volumes`.
    pub fn new(mut volumes: Vec<R>, password: Option<&str>) -> Result<Self, RarError> {
        let mut reader = LabelReader::new(password);
        let labels = volumes
            .iter_mut()
            .enumerate()
            .map(|(index, volume)| reader.label(volume).map_err(|f| f.at(index)))
            .collect::<Result<Vec<_>, _>>()?;
        let order = volume_order(&labels)?;
        let mut slots: Vec<Option<R>> = volumes.into_iter().map(Some).collect();
        let volumes = order
            .into_iter()
            .filter_map(|index| slots[index].take())
            .collect();
        Ok(Self {
            volumes,
            keys: reader.keys,
        })
    }
}

impl<R: Read + Seek> VolumeSource for VolumeSet<R> {
    type Reader = R;

    fn volume(&mut self, number: u32) -> io::Result<Option<&mut R>> {
        Ok(self.volumes.get_mut(number as usize))
    }

    fn keys(&mut self) -> KeyCache {
        self.keys.clone()
    }
}
