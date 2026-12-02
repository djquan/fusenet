//! Writes PAR2 packets byte by byte, straight from the spec's tables, so tests can build exactly
//! the sets and damage they need. `Built::recovery` writes filler data; `encoder` computes real
//! recovery data, and `storage` lays a set out on disk for repair.

#![allow(dead_code, clippy::unwrap_used, clippy::panic)]

pub mod encoder;
pub mod storage;

use fusenet_par2::{FileDescription, FileId, SetId, SliceChecksum};
use md5::{Digest, Md5};

pub const MAGIC: [u8; 8] = *b"PAR2\0PKT";
pub const TYPE_MAIN: [u8; 16] = *b"PAR 2.0\0Main\0\0\0\0";
pub const TYPE_FILE_DESC: [u8; 16] = *b"PAR 2.0\0FileDesc";
pub const TYPE_IFSC: [u8; 16] = *b"PAR 2.0\0IFSC\0\0\0\0";
pub const TYPE_RECOVERY: [u8; 16] = *b"PAR 2.0\0RecvSlic";
pub const TYPE_CREATOR: [u8; 16] = *b"PAR 2.0\0Creator\0";
pub const TYPE_APPLICATION: [u8; 16] = *b"NewsPostUsenet\0\0";

pub fn md5(data: &[u8]) -> [u8; 16] {
    Md5::digest(data).into()
}

/// Deterministic pseudo-random bytes: an xorshift stream keyed by `seed`.
pub fn bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

/// A whole packet: header, then the body.
pub fn packet(set: [u8; 16], ty: &[u8; 16], body: &[u8]) -> Vec<u8> {
    assert!(body.len().is_multiple_of(4), "bodies are 4-byte aligned");
    let mut hashed = Vec::new();
    hashed.extend_from_slice(&set);
    hashed.extend_from_slice(ty);
    hashed.extend_from_slice(body);
    let mut out = Vec::new();
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&(64 + body.len() as u64).to_le_bytes());
    out.extend_from_slice(&md5(&hashed));
    out.extend_from_slice(&hashed);
    out
}

pub fn padded_name(name: &str) -> Vec<u8> {
    let mut v = name.as_bytes().to_vec();
    while !v.len().is_multiple_of(4) {
        v.push(0);
    }
    v
}

pub fn file_id(hash_16k: [u8; 16], length: u64, name: &str) -> [u8; 16] {
    let mut v = hash_16k.to_vec();
    v.extend_from_slice(&length.to_le_bytes());
    v.extend_from_slice(name.as_bytes());
    md5(&v)
}

pub struct BuiltFile {
    pub name: String,
    pub data: Vec<u8>,
    pub id: [u8; 16],
}

impl BuiltFile {
    pub fn file_id(&self) -> FileId {
        FileId::new(self.id)
    }
}

/// A recovery set as a creator would describe it.
pub struct Built {
    pub slice_size: u64,
    /// In Main-packet order: ascending file id, read as a little-endian integer.
    pub files: Vec<BuiltFile>,
    pub main_body: Vec<u8>,
    pub set: [u8; 16],
}

impl Built {
    pub fn new(slice_size: u64, files: &[(&str, Vec<u8>)]) -> Self {
        Self::with_non_recovery(slice_size, files, &[])
    }

    /// `non_recovery` file ids are listed after the recoverable ones in the Main packet.
    pub fn with_non_recovery(
        slice_size: u64,
        files: &[(&str, Vec<u8>)],
        non_recovery: &[[u8; 16]],
    ) -> Self {
        let mut files: Vec<BuiltFile> = files
            .iter()
            .map(|(name, data)| {
                let head = &data[..data.len().min(16 * 1024)];
                BuiltFile {
                    name: (*name).to_owned(),
                    data: data.clone(),
                    id: file_id(md5(head), data.len() as u64, name),
                }
            })
            .collect();
        // The spec sorts ids as 16-byte little-endian integers, as real clients write them.
        files.sort_by_key(|f| std::array::from_fn::<u8, 16, _>(|i| f.id[15 - i]));
        let mut main_body = slice_size.to_le_bytes().to_vec();
        main_body.extend_from_slice(&(files.len() as u32).to_le_bytes());
        for f in &files {
            main_body.extend_from_slice(&f.id);
        }
        for id in non_recovery {
            main_body.extend_from_slice(id);
        }
        let set = md5(&main_body);
        Self {
            slice_size,
            files,
            main_body,
            set,
        }
    }

    pub fn set_id(&self) -> SetId {
        SetId::new(self.set)
    }

    pub fn file(&self, name: &str) -> &BuiltFile {
        self.files.iter().find(|f| f.name == name).unwrap()
    }

    pub fn main(&self) -> Vec<u8> {
        packet(self.set, &TYPE_MAIN, &self.main_body)
    }

    pub fn description(&self, f: &BuiltFile) -> Vec<u8> {
        let head = &f.data[..f.data.len().min(16 * 1024)];
        let mut body = f.id.to_vec();
        body.extend_from_slice(&md5(&f.data));
        body.extend_from_slice(&md5(head));
        body.extend_from_slice(&(f.data.len() as u64).to_le_bytes());
        body.extend_from_slice(&padded_name(&f.name));
        packet(self.set, &TYPE_FILE_DESC, &body)
    }

    pub fn ifsc_body(&self, f: &BuiltFile) -> Vec<u8> {
        let size = usize::try_from(self.slice_size).unwrap();
        let mut body = f.id.to_vec();
        for chunk in f.data.chunks(size) {
            let mut padded = chunk.to_vec();
            padded.resize(size, 0);
            body.extend_from_slice(&md5(&padded));
            body.extend_from_slice(&crc32fast::hash(&padded).to_le_bytes());
        }
        body
    }

    pub fn ifsc(&self, f: &BuiltFile) -> Vec<u8> {
        packet(self.set, &TYPE_IFSC, &self.ifsc_body(f))
    }

    pub fn creator(&self, text: &str) -> Vec<u8> {
        packet(self.set, &TYPE_CREATOR, &padded_name(text))
    }

    /// Recovery slice filled with `fill`-derived bytes.
    pub fn recovery(&self, exponent: u32, fill: u8) -> Vec<u8> {
        let mut body = exponent.to_le_bytes().to_vec();
        body.resize(4 + usize::try_from(self.slice_size).unwrap(), fill);
        packet(self.set, &TYPE_RECOVERY, &body)
    }

    /// What `RecoverySet::files` should hold for this set.
    pub fn expected_files(&self) -> Vec<FileDescription> {
        let size = usize::try_from(self.slice_size).unwrap();
        self.files
            .iter()
            .map(|f| FileDescription {
                id: f.file_id(),
                name: f.name.clone(),
                length: f.data.len() as u64,
                hash_16k: md5(&f.data[..f.data.len().min(16 * 1024)]),
                hash: md5(&f.data),
                slices: f
                    .data
                    .chunks(size)
                    .map(|chunk| {
                        let mut padded = chunk.to_vec();
                        padded.resize(size, 0);
                        SliceChecksum {
                            md5: md5(&padded),
                            crc32: crc32fast::hash(&padded),
                        }
                    })
                    .collect(),
            })
            .collect()
    }

    /// Main, every description and every checksum packet, then a creator.
    pub fn index(&self) -> Vec<u8> {
        let mut out = self.main();
        for f in &self.files {
            out.extend(self.description(f));
            out.extend(self.ifsc(f));
        }
        out.extend(self.creator("fusenet-par2 tests"));
        out
    }

    /// A recovery slice with real data, as `encoder::recovery_data` computes it.
    pub fn recovery_with_data(&self, exponent: u32, data: &[u8]) -> Vec<u8> {
        let mut body = exponent.to_le_bytes().to_vec();
        body.extend_from_slice(data);
        packet(self.set, &TYPE_RECOVERY, &body)
    }

    /// An index followed by recovery packets, one per exponent, with filler data.
    pub fn volume_of(&self, exponents: &[u32]) -> Vec<u8> {
        let mut out = self.index();
        for &e in exponents {
            out.extend(self.recovery(e, e as u8));
        }
        out
    }

    /// An index followed by `count` recovery packets with exponents `first..first + count`.
    pub fn volume(&self, first: u32, count: u32) -> Vec<u8> {
        let mut out = self.index();
        for e in first..first + count {
            out.extend(self.recovery(e, e as u8));
        }
        out
    }
}
