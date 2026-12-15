use flate2::read::ZlibDecoder;
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::io::Read;

pub type Res<T> = Result<T, String>;
pub type Guid = [u32; 4];

pub struct Chunk {
    pub sha: [u8; 20],
    pub path: String,
    pub compressed: u64,
}

pub struct Part {
    pub chunk: usize,
    pub chunk_offset: u32,
    pub size: u32,
    pub file_offset: u64,
}

pub struct FileEntry {
    pub name: String,
    pub sha: [u8; 20],
    pub tags: Vec<String>,
    pub parts: Vec<Part>,
    pub size: u64,
}

pub struct Manifest {
    pub chunks: Vec<Chunk>,
    pub files: Vec<FileEntry>,
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Res<&'a [u8]> {
        let end = self.pos.checked_add(n).filter(|e| *e <= self.data.len());
        let end = end.ok_or("truncated data")?;
        let out = &self.data[self.pos..end];
        self.pos = end;
        Ok(out)
    }
    fn u8(&mut self) -> Res<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Res<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Res<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn sha(&mut self) -> Res<[u8; 20]> {
        Ok(self.take(20)?.try_into().unwrap())
    }
    fn guid(&mut self) -> Res<Guid> {
        Ok([self.u32()?, self.u32()?, self.u32()?, self.u32()?])
    }
    fn string(&mut self) -> Res<String> {
        let n = self.u32()? as i32;
        if n >= 0 {
            let b = self.take(n as usize)?;
            Ok(String::from_utf8_lossy(b).trim_end_matches('\0').into())
        } else {
            let b = self.take(n.unsigned_abs() as usize * 2)?;
            let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            Ok(String::from_utf16_lossy(&w).trim_end_matches('\0').into())
        }
    }
}

fn chunk_dir(level: u32) -> &'static str {
    match level {
        22.. => "ChunksV5",
        15.. => "ChunksV4",
        6.. => "ChunksV3",
        3.. => "ChunksV2",
        _ => "Chunks",
    }
}

fn check_name(name: &str) -> Res<()> {
    let bad = name.contains([':', '\\']) || name.split('/').any(|p| p.is_empty() || p == "." || p == "..");
    if bad {
        Err(format!("refused file name: {name}"))
    } else {
        Ok(())
    }
}

pub fn parse(raw: &[u8]) -> Res<Manifest> {
    let mut h = Reader { data: raw, pos: 0 };
    if h.u32()? != 0x44BEC00C {
        return Err("not a binary Epic manifest".into());
    }
    let header_size = h.u32()? as usize;
    h.u32()?;
    h.u32()?;
    let sha = h.sha()?;
    let stored = h.u8()?;
    if stored & 2 != 0 {
        return Err("encrypted manifest".into());
    }
    let payload = raw.get(header_size..).ok_or("truncated manifest")?;
    let mut body = Vec::new();
    if stored & 1 != 0 {
        ZlibDecoder::new(payload).read_to_end(&mut body).map_err(|e| e.to_string())?;
    } else {
        body.extend_from_slice(payload);
    }
    if Sha1::digest(&body)[..] != sha {
        return Err("damaged manifest (SHA-1)".into());
    }

    let mut r = Reader { data: &body, pos: 0 };
    let meta = r.u32()? as usize;
    r.u8()?;
    let level = r.u32()?;
    r.pos = meta;

    let start = r.pos;
    let size = r.u32()? as usize;
    r.u8()?;
    let n = r.u32()? as usize;
    let guids = (0..n).map(|_| r.guid()).collect::<Res<Vec<_>>>()?;
    let hashes = (0..n).map(|_| r.u64()).collect::<Res<Vec<_>>>()?;
    let shas = (0..n).map(|_| r.sha()).collect::<Res<Vec<_>>>()?;
    let groups = r.take(n)?.to_vec();
    r.take(4 * n)?;
    let sizes = (0..n).map(|_| r.u64()).collect::<Res<Vec<_>>>()?;
    r.pos = start + size;

    let index: HashMap<Guid, usize> = guids.iter().enumerate().map(|(i, g)| (*g, i)).collect();
    let chunks = (0..n)
        .map(|i| {
            let g = guids[i];
            Chunk {
                sha: shas[i],
                compressed: sizes[i],
                path: format!(
                    "{}/{:02}/{:016X}_{:08X}{:08X}{:08X}{:08X}.chunk",
                    chunk_dir(level), groups[i], hashes[i], g[0], g[1], g[2], g[3]
                ),
            }
        })
        .collect();

    r.u32()?;
    r.u8()?;
    let n = r.u32()? as usize;
    let names = (0..n).map(|_| r.string()).collect::<Res<Vec<_>>>()?;
    for _ in 0..n {
        r.string()?;
    }
    let shas = (0..n).map(|_| r.sha()).collect::<Res<Vec<_>>>()?;
    r.take(n)?;
    let mut tags = Vec::with_capacity(n);
    for _ in 0..n {
        let count = r.u32()?;
        tags.push((0..count).map(|_| r.string()).collect::<Res<Vec<_>>>()?);
    }
    let mut files = Vec::with_capacity(n);
    for (i, (name, tags)) in names.into_iter().zip(tags).enumerate() {
        check_name(&name)?;
        let count = r.u32()?;
        let mut parts = Vec::new();
        let mut size = 0u64;
        for _ in 0..count {
            let at = r.pos;
            let len = r.u32()? as usize;
            let guid = r.guid()?;
            let chunk_offset = r.u32()?;
            let part = r.u32()?;
            let chunk = *index.get(&guid).ok_or("unknown chunk in the manifest")?;
            parts.push(Part { chunk, chunk_offset, size: part, file_offset: size });
            size += part as u64;
            r.pos = at + len;
        }
        files.push(FileEntry { name, sha: shas[i], tags, parts, size });
    }
    Ok(Manifest { chunks, files })
}

pub fn unpack_chunk(raw: &[u8], sha: &[u8; 20]) -> Res<Vec<u8>> {
    let mut r = Reader { data: raw, pos: 0 };
    if r.u32()? != 0xB1FE3AA2 {
        return Err("invalid CDN response".into());
    }
    r.u32()?;
    let header = r.u32()? as usize;
    let compressed = r.u32()? as usize;
    r.pos = 40;
    let stored = r.u8()?;
    if stored & 2 != 0 {
        return Err("encrypted chunk".into());
    }
    let payload = raw.get(header..header.saturating_add(compressed)).ok_or("truncated chunk")?;
    let mut data = Vec::with_capacity(1 << 20);
    if stored & 1 != 0 {
        ZlibDecoder::new(payload).read_to_end(&mut data).map_err(|e| e.to_string())?;
    } else {
        data.extend_from_slice(payload);
    }
    if Sha1::digest(&data)[..] != sha[..] {
        return Err("damaged chunk (SHA-1)".into());
    }
    Ok(data)
}
