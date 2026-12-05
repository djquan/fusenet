//! Posts built in the test: a stored RAR 5 archive and a PAR2 set with real recovery data,
//! large enough that verifying, repairing and unpacking each take a while.

use md5::{Digest, Md5};

#[path = "../../../fusenet-par2/tests/support/encoder.rs"]
mod encoder;

pub fn md5(data: &[u8]) -> [u8; 16] {
    Md5::digest(data).into()
}

/// A PAR2 packet of `kind` in the recovery set `set`.
pub fn packet(set: [u8; 16], kind: &[u8; 16], body: &[u8]) -> Vec<u8> {
    let mut hashed = set.to_vec();
    hashed.extend_from_slice(kind);
    hashed.extend_from_slice(body);
    let mut out = b"PAR2\0PKT".to_vec();
    out.extend_from_slice(&(64 + body.len() as u64).to_le_bytes());
    out.extend_from_slice(&md5(&hashed));
    out.extend(hashed);
    out
}

/// A PAR2 set over `files`, in slices of `slice` bytes, every file recoverable.
pub struct Par2Set<'a> {
    slice: usize,
    set: [u8; 16],
    /// In the Main packet's order, which is the order of the file ids.
    files: Vec<([u8; 16], &'a str, &'a [u8])>,
    main: Vec<u8>,
}

impl<'a> Par2Set<'a> {
    pub fn new(slice: usize, files: &[(&'a str, &'a [u8])]) -> Self {
        let mut described: Vec<([u8; 16], &str, &[u8])> = files
            .iter()
            .map(|&(name, data)| {
                let mut id = md5(&data[..data.len().min(16 * 1024)]).to_vec();
                id.extend_from_slice(&(data.len() as u64).to_le_bytes());
                id.extend_from_slice(name.as_bytes());
                (md5(&id), name, data)
            })
            .collect();
        described.sort_by_key(|&(id, _, _)| u128::from_le_bytes(id));
        let mut main = (slice as u64).to_le_bytes().to_vec();
        main.extend_from_slice(&(described.len() as u32).to_le_bytes());
        for (id, _, _) in &described {
            main.extend_from_slice(id);
        }
        Self {
            slice,
            set: md5(&main),
            files: described,
            main,
        }
    }

    /// The index file: the Main packet, and each file's description and slice checksums.
    pub fn index(&self) -> Vec<u8> {
        let mut out = packet(self.set, b"PAR 2.0\0Main\0\0\0\0", &self.main);
        for &(id, name, data) in &self.files {
            let mut body = id.to_vec();
            body.extend_from_slice(&md5(data));
            body.extend_from_slice(&md5(&data[..data.len().min(16 * 1024)]));
            body.extend_from_slice(&(data.len() as u64).to_le_bytes());
            body.extend_from_slice(name.as_bytes());
            body.resize(body.len().next_multiple_of(4), 0);
            out.extend(packet(self.set, b"PAR 2.0\0FileDesc", &body));
            if !data.is_empty() {
                let mut body = id.to_vec();
                for chunk in data.chunks(self.slice) {
                    let mut slice = chunk.to_vec();
                    slice.resize(self.slice, 0);
                    body.extend_from_slice(&md5(&slice));
                    body.extend_from_slice(&crc32fast::hash(&slice).to_le_bytes());
                }
                out.extend(packet(self.set, b"PAR 2.0\0IFSC\0\0\0\0", &body));
            }
        }
        out
    }

    /// A recovery volume: the index, then a recovery slice for each exponent, with the data
    /// `par2` would compute for it.
    pub fn volume(&self, exponents: std::ops::Range<u32>) -> Vec<u8> {
        let mut out = self.index();
        let files: Vec<&[u8]> = self.files.iter().map(|&(_, _, data)| data).collect();
        for exponent in exponents {
            let mut body = exponent.to_le_bytes().to_vec();
            body.extend(encoder::recovery_data(self.slice, &files, exponent));
            out.extend(packet(self.set, b"PAR 2.0\0RecvSlic", &body));
        }
        out
    }
}

fn vint(mut value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return out;
        }
        out.push(byte | 0x80);
    }
}

/// A RAR 5 header: its CRC32 and size around the type, the flags, the size of the data that
/// follows it if any, and the fields.
fn rar5_block(kind: u64, fields: &[u8], data: Option<&[u8]>) -> Vec<u8> {
    let mut body = vint(kind);
    body.extend(vint(if data.is_some() { 0x02 } else { 0 }));
    if let Some(data) = data {
        body.extend(vint(data.len() as u64));
    }
    body.extend_from_slice(fields);
    let mut sized = vint(body.len() as u64);
    sized.extend(body);
    let mut out = crc32fast::hash(&sized).to_le_bytes().to_vec();
    out.extend(sized);
    out.extend_from_slice(data.unwrap_or_default());
    out
}

/// A one-volume RAR 5 archive that stores `name` with `data`, and its CRC32.
pub fn stored_rar5(name: &str, data: &[u8]) -> Vec<u8> {
    let mut out = b"Rar!\x1a\x07\x01\x00".to_vec();
    out.extend(rar5_block(1, &vint(0), None));
    let mut fields = vint(0x04);
    fields.extend(vint(data.len() as u64));
    fields.extend(vint(0o644));
    fields.extend(crc32fast::hash(data).to_le_bytes());
    fields.extend(vint(0));
    fields.extend(vint(1));
    fields.extend(vint(name.len() as u64));
    fields.extend_from_slice(name.as_bytes());
    out.extend(rar5_block(2, &fields, Some(data)));
    out.extend(rar5_block(5, &vint(0), None));
    out
}

/// A post of `post.rar`, which stores `payload.bin`, and its PAR2 set: the index `post.par2`
/// and `post.vol00+N.par2` with `recovery` slices. Articles are `slice` bytes, so an article of
/// the archive is a slice of it, and each lost article costs one recovery slice.
pub struct RarPar2Post {
    pub files: Vec<(String, Vec<u8>)>,
    pub payload: Vec<u8>,
    pub slice: usize,
}

impl RarPar2Post {
    pub fn new(payload: Vec<u8>, slice: usize, recovery: u32) -> Self {
        let rar = stored_rar5("payload.bin", &payload);
        let set = Par2Set::new(slice, &[("post.rar", &rar)]);
        let index = set.index();
        let volume = set.volume(0..recovery);
        Self {
            files: vec![
                ("post.rar".to_owned(), rar),
                ("post.par2".to_owned(), index),
                (format!("post.vol00+{recovery:02}.par2"), volume),
            ],
            payload,
            slice,
        }
    }

    pub fn source(&self) -> fusenet_testserver::ArticleSource {
        fusenet_testserver::ArticleSource::Files {
            files: self.files.clone(),
            part_size: self.slice,
        }
    }
}
