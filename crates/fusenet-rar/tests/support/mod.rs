//! Byte-level builders for small RAR archives, so tests can state exactly which header bytes
//! they feed to the parser. The output is real RAR bytes; the code under test reads them the
//! same way it reads a file from disk.

#![allow(dead_code, clippy::unwrap_used, clippy::panic)]

use std::io::{Read, Seek};

use fusenet_rar::{Archive, OpenOptions, RarError, VolumeSet};

/// Opens a set of volumes, given in any order, and reads the headers of every one of them, as
/// the all-volumes-up-front open did.
pub fn open_set<R: Read + Seek>(
    volumes: Vec<R>,
    options: &OpenOptions,
) -> Result<Archive<VolumeSet<R>>, RarError> {
    let set = VolumeSet::new(volumes, options.password.as_deref())?;
    let mut archive = Archive::open(set, options)?;
    archive.list_all()?;
    Ok(archive)
}

pub const SIG5: [u8; 8] = *b"Rar!\x1A\x07\x01\x00";
pub const SIG4: [u8; 7] = *b"Rar!\x1A\x07\x00";

pub fn vint(mut value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let byte = (value & 0x7F) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return out;
        }
        out.push(byte | 0x80);
    }
}

/// One RAR 5.0 block: `CRC32 | size | type | flags | [extra size] | [data size] | fields |
/// extra`, then the data area.
pub fn block5(kind: u64, flags: u64, fields: &[u8], extra: &[u8], data: Option<&[u8]>) -> Vec<u8> {
    let mut flags = flags;
    if !extra.is_empty() {
        flags |= 0x01;
    }
    if data.is_some() {
        flags |= 0x02;
    }
    let mut body = vint(kind);
    body.extend(vint(flags));
    if !extra.is_empty() {
        body.extend(vint(extra.len() as u64));
    }
    if let Some(data) = data {
        body.extend(vint(data.len() as u64));
    }
    body.extend_from_slice(fields);
    body.extend_from_slice(extra);
    assemble5(&body, data.unwrap_or(&[]))
}

/// Adds the size and CRC32 around a header body.
pub fn assemble5(body: &[u8], data: &[u8]) -> Vec<u8> {
    let mut sized = vint(body.len() as u64);
    sized.extend_from_slice(body);
    let mut out = crc32fast::hash(&sized).to_le_bytes().to_vec();
    out.extend(sized);
    out.extend_from_slice(data);
    out
}

pub struct File5<'a> {
    pub name: &'a [u8],
    pub data: &'a [u8],
    pub unpacked: Option<u64>,
    pub crc: Option<u32>,
    pub compression: u64,
    pub file_flags: u64,
    pub block_flags: u64,
    pub extra: Vec<u8>,
}

impl<'a> File5<'a> {
    pub fn new(name: &'a str, data: &'a [u8]) -> Self {
        Self {
            name: name.as_bytes(),
            data,
            unpacked: None,
            crc: Some(crc32fast::hash(data)),
            compression: 0,
            file_flags: 0,
            block_flags: 0,
            extra: Vec::new(),
        }
    }

    pub fn build(&self) -> Vec<u8> {
        let mut file_flags = self.file_flags;
        if self.crc.is_some() {
            file_flags |= 0x04;
        }
        let mut fields = vint(file_flags);
        fields.extend(vint(self.unpacked.unwrap_or(self.data.len() as u64)));
        fields.extend(vint(0o644));
        if let Some(crc) = self.crc {
            fields.extend(crc.to_le_bytes());
        }
        fields.extend(vint(self.compression));
        fields.extend(vint(1));
        fields.extend(vint(self.name.len() as u64));
        fields.extend_from_slice(self.name);
        block5(2, self.block_flags, &fields, &self.extra, Some(self.data))
    }
}

pub fn main5(volume: Option<u64>) -> Vec<u8> {
    let mut fields = match volume {
        Some(n) => {
            let mut f = vint(0x03);
            f.extend(vint(n));
            f
        }
        None => vint(0),
    };
    if volume.is_none() {
        fields = vint(0);
    }
    block5(1, 0, &fields, &[], None)
}

pub fn end5(next_volume: bool) -> Vec<u8> {
    block5(5, 0, &vint(u64::from(next_volume)), &[], None)
}

pub fn archive5(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut out = SIG5.to_vec();
    for part in parts {
        out.extend_from_slice(part);
    }
    out
}

/// A one-volume stored archive with the given files.
pub fn simple5(files: &[File5<'_>]) -> Vec<u8> {
    let mut parts = vec![main5(None)];
    parts.extend(files.iter().map(File5::build));
    parts.push(end5(false));
    archive5(&parts)
}

/// An extra-area record: `size | type | data`.
pub fn record5(kind: u64, data: &[u8]) -> Vec<u8> {
    let mut body = vint(kind);
    body.extend_from_slice(data);
    let mut out = vint(body.len() as u64);
    out.extend(body);
    out
}

// ---- RAR 4.x --------------------------------------------------------------------------------

pub struct File4<'a> {
    pub name: &'a [u8],
    pub data: &'a [u8],
    pub flags: u16,
    pub crc: Option<u32>,
    pub unpacked: Option<u32>,
    pub method: u8,
    pub host_os: u8,
    pub attributes: u32,
    pub high: Option<(u32, u32)>,
}

impl<'a> File4<'a> {
    pub fn new(name: &'a str, data: &'a [u8]) -> Self {
        Self {
            name: name.as_bytes(),
            data,
            flags: 0,
            crc: None,
            unpacked: None,
            method: 0x30,
            host_os: 2,
            attributes: 0x20,
            high: None,
        }
    }

    pub fn build(&self) -> Vec<u8> {
        let mut flags = self.flags | 0x8000;
        if self.high.is_some() {
            flags |= 0x0100;
        }
        let mut header = Vec::new();
        header.push(0x74);
        header.extend(flags.to_le_bytes());
        let size_pos = header.len();
        header.extend([0, 0]);
        header.extend((self.data.len() as u32).to_le_bytes());
        header.extend(
            self.unpacked
                .unwrap_or(self.data.len() as u32)
                .to_le_bytes(),
        );
        header.push(self.host_os);
        header.extend(
            self.crc
                .unwrap_or_else(|| crc32fast::hash(self.data))
                .to_le_bytes(),
        );
        header.extend(0u32.to_le_bytes());
        header.push(29);
        header.push(self.method);
        header.extend((self.name.len() as u16).to_le_bytes());
        header.extend(self.attributes.to_le_bytes());
        if let Some((pack, unp)) = self.high {
            header.extend(pack.to_le_bytes());
            header.extend(unp.to_le_bytes());
        }
        header.extend_from_slice(self.name);
        let total = (header.len() + 2) as u16;
        header[size_pos..size_pos + 2].copy_from_slice(&total.to_le_bytes());
        let mut out = finish4(&header);
        out.extend_from_slice(self.data);
        out
    }
}

/// Prepends the CRC16 to a header that starts at its type byte.
pub fn finish4(header: &[u8]) -> Vec<u8> {
    let crc = crc32fast::hash(header) as u16;
    let mut out = crc.to_le_bytes().to_vec();
    out.extend_from_slice(header);
    out
}

pub fn main4(flags: u16) -> Vec<u8> {
    let mut header = vec![0x73];
    header.extend(flags.to_le_bytes());
    header.extend(13u16.to_le_bytes());
    header.extend([0u8; 6]);
    finish4(&header)
}

/// An end-of-archive block. `volume` adds the volume number field.
pub fn end4(next_volume: bool, volume: Option<u16>) -> Vec<u8> {
    let mut flags = 0x4000u16;
    if next_volume {
        flags |= 0x0001;
    }
    let mut tail = Vec::new();
    if let Some(n) = volume {
        flags |= 0x0008;
        tail.extend(n.to_le_bytes());
    }
    let mut header = vec![0x7B];
    header.extend(flags.to_le_bytes());
    header.extend(((7 + tail.len()) as u16).to_le_bytes());
    header.extend(tail);
    finish4(&header)
}

pub fn archive4(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut out = SIG4.to_vec();
    for part in parts {
        out.extend_from_slice(part);
    }
    out
}

pub fn simple4(files: &[File4<'_>]) -> Vec<u8> {
    let mut parts = vec![main4(0)];
    parts.extend(files.iter().map(File4::build));
    parts.push(end4(false, None));
    archive4(&parts)
}

/// Splits a RAR 5 archive into its blocks, each with its data area.
pub fn blocks5(bytes: &[u8]) -> Vec<(u64, Vec<u8>)> {
    fn vint(bytes: &[u8], at: &mut usize) -> u64 {
        let mut value = 0u64;
        let mut shift = 0;
        loop {
            let byte = bytes[*at];
            *at += 1;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return value;
            }
            shift += 7;
        }
    }
    let mut blocks = Vec::new();
    let mut pos = SIG5.len();
    while pos < bytes.len() {
        let start = pos;
        let mut at = pos + 4;
        let size = vint(bytes, &mut at) as usize;
        let body_start = at;
        let kind = vint(bytes, &mut at);
        let flags = vint(bytes, &mut at);
        if flags & 1 != 0 {
            vint(bytes, &mut at);
        }
        let data = if flags & 2 != 0 {
            vint(bytes, &mut at) as usize
        } else {
            0
        };
        pos = body_start + size + data;
        blocks.push((kind, bytes[start..pos].to_vec()));
    }
    blocks
}
