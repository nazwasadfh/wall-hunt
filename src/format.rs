//! The `.lwall` binary container.
//!
//! ```text
//! file   := magic "LWAL" | version u16 | chunk_count u16 | chunk*
//! chunk  := tag [u8; 4] | flags u32 | stored_len u32 | raw_len u32 | crc32 u32 | data
//! ```
//!
//! All integers are little-endian. `crc32` covers the raw (uncompressed) bytes.
//! Flag bit 0 marks a deflate-compressed chunk. Readers skip chunks with tags
//! they do not know, so newer files stay readable by older players.
//!
//! Known chunks:
//! - `SCNE`: the scene as MessagePack (named fields), see `scene.rs`.

use std::io::{Read, Write};

use anyhow::{ensure, Context, Result};
use flate2::{read::DeflateDecoder, write::DeflateEncoder, Compression};

use crate::scene::Scene;

pub const MAGIC: &[u8; 4] = b"LWAL";
pub const VERSION: u16 = 1;
const FLAG_DEFLATE: u32 = 1;
const TAG_SCENE: &[u8; 4] = b"SCNE";
const MAX_CHUNK: usize = 64 << 20;

pub struct ChunkInfo {
    pub tag: [u8; 4],
    pub flags: u32,
    pub stored_len: u32,
    pub raw_len: u32,
    pub crc: u32,
}

pub fn encode(scene: &Scene) -> Result<Vec<u8>> {
    let raw = rmp_serde::to_vec_named(scene).context("encoding scene")?;
    let mut enc = DeflateEncoder::new(Vec::new(), Compression::best());
    enc.write_all(&raw)?;
    let packed = enc.finish()?;

    let mut out = Vec::with_capacity(packed.len() + 32);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(TAG_SCENE);
    out.extend_from_slice(&FLAG_DEFLATE.to_le_bytes());
    out.extend_from_slice(&(packed.len() as u32).to_le_bytes());
    out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
    out.extend_from_slice(&crc32fast::hash(&raw).to_le_bytes());
    out.extend_from_slice(&packed);
    Ok(out)
}

pub fn decode(bytes: &[u8]) -> Result<Scene> {
    let mut scene = None;
    for (info, data) in chunks(bytes)? {
        if &info.tag == TAG_SCENE {
            let raw = unpack(&info, data)?;
            scene = Some(rmp_serde::from_slice(&raw).context("decoding scene chunk")?);
        }
    }
    scene.context("file has no SCNE chunk")
}

/// Walks the chunk table and returns every chunk with its stored bytes.
pub fn chunks(bytes: &[u8]) -> Result<Vec<(ChunkInfo, &[u8])>> {
    ensure!(bytes.len() >= 8 && &bytes[0..4] == MAGIC, "not a .lwall file (bad magic)");
    let version = u16::from_le_bytes([bytes[4], bytes[5]]);
    ensure!(version <= VERSION, "unsupported .lwall version {version}, this player reads up to {VERSION}");
    let count = u16::from_le_bytes([bytes[6], bytes[7]]);

    let u32_at = |o: usize| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap());
    let mut pos = 8;
    let mut out = Vec::new();
    for i in 0..count {
        ensure!(bytes.len() >= pos + 20, "chunk {i}: truncated header");
        let tag: [u8; 4] = bytes[pos..pos + 4].try_into().unwrap();
        let info = ChunkInfo { tag, flags: u32_at(pos + 4), stored_len: u32_at(pos + 8), raw_len: u32_at(pos + 12), crc: u32_at(pos + 16) };
        let start = pos + 20;
        let end = start + info.stored_len as usize;
        ensure!(end <= bytes.len(), "chunk {i}: truncated data");
        out.push((info, &bytes[start..end]));
        pos = end;
    }
    Ok(out)
}

fn unpack(info: &ChunkInfo, data: &[u8]) -> Result<Vec<u8>> {
    let raw_len = info.raw_len as usize;
    ensure!(raw_len <= MAX_CHUNK, "chunk too large ({raw_len} bytes)");
    let raw = if info.flags & FLAG_DEFLATE != 0 {
        let mut raw = Vec::with_capacity(raw_len);
        DeflateDecoder::new(data).take(raw_len as u64 + 1).read_to_end(&mut raw)?;
        raw
    } else {
        data.to_vec()
    };
    ensure!(raw.len() == raw_len, "chunk length mismatch");
    ensure!(crc32fast::hash(&raw) == info.crc, "chunk {} failed its checksum", String::from_utf8_lossy(&info.tag));
    Ok(raw)
}

/// Verifies checksums of every chunk, including ones this player ignores.
pub fn verify(bytes: &[u8]) -> Result<()> {
    for (info, data) in chunks(bytes)? {
        unpack(&info, data)?;
    }
    Ok(())
}
