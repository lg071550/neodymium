use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use nd_types::{IngestEntry, Seq};

pub struct LogFile {
    file: File,
    pub path: PathBuf,
}

pub const MAX_FRAME: usize = 64 << 20;
const HEADER: u64 = 8;

pub fn frame(entry: &IngestEntry, out: &mut Vec<u8>) {
    frame_bytes(&nd_crypto::encode(entry), out);
}

pub fn frame_bytes(payload: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&crc32fast::hash(payload).to_le_bytes());
    out.extend_from_slice(payload);
}

fn invalid(msg: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

#[derive(Clone, Debug, Default)]
pub struct SparseIndex {
    offsets: Vec<u64>,
}

impl SparseIndex {
    pub const EVERY: u64 = 1_024;

    pub fn note(&mut self, n: u64, offset: u64) {
        if n.is_multiple_of(Self::EVERY) && n / Self::EVERY == self.offsets.len() as u64 {
            self.offsets.push(offset);
        }
    }

    pub fn seek(&self, n: u64) -> (u64, u64) {
        let k = (n / Self::EVERY).min(self.offsets.len().saturating_sub(1) as u64);
        match self.offsets.get(k as usize) {
            Some(&at) => (k * Self::EVERY, at),
            None => (0, 0),
        }
    }
}

#[derive(Debug, Default)]
pub struct Scan {
    pub valid_len: u64,
    pub last_seq: Seq,

    pub index: SparseIndex,
}

fn read_frame(r: &mut impl Read, pos: u64, len: u64, payload: &mut Vec<u8>) -> io::Result<Option<u64>> {
    if len - pos < HEADER {
        return Ok(None);
    }
    let mut header = [0u8; HEADER as usize];
    r.read_exact(&mut header)?;
    let n = u32::from_le_bytes(header[..4].try_into().expect("4 bytes")) as u64;
    let crc = u32::from_le_bytes(header[4..].try_into().expect("4 bytes"));
    if n == 0 || n > MAX_FRAME as u64 || len - pos - HEADER < n {
        return Ok(None);
    }
    payload.resize(n as usize, 0);
    r.read_exact(payload)?;
    Ok((crc32fast::hash(payload) == crc).then_some(n))
}

fn intact_frame_after(path: &Path, from: u64) -> io::Result<Option<u64>> {
    let mut f = File::open(path)?;
    f.seek(SeekFrom::Start(from))?;
    let mut rest = Vec::new();
    f.read_to_end(&mut rest)?;
    for i in 0..rest.len().saturating_sub(HEADER as usize) {
        let n = u32::from_le_bytes(rest[i..i + 4].try_into().expect("4 bytes")) as usize;
        if n == 0 || n > MAX_FRAME || i + HEADER as usize + n > rest.len() {
            continue;
        }
        let crc = u32::from_le_bytes(rest[i + 4..i + 8].try_into().expect("4 bytes"));
        if crc32fast::hash(&rest[i + HEADER as usize..i + HEADER as usize + n]) == crc {
            return Ok(Some(from + i as u64));
        }
    }
    Ok(None)
}

pub fn scan(path: &Path, mut each: impl FnMut(u64, &[u8], IngestEntry) -> io::Result<()>) -> io::Result<Scan> {
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Scan::default()),
        Err(e) => return Err(e),
    };
    let len = file.metadata()?.len();
    let mut r = BufReader::with_capacity(1 << 20, file);
    let mut scan = Scan::default();
    let mut payload = Vec::new();
    let mut pos = 0u64;
    while pos < len {
        let Some(n) = read_frame(&mut r, pos, len, &mut payload)? else {
            if let Some(at) = intact_frame_after(path, pos + 1)? {
                return Err(invalid(format!(
                    "{}: the frame at byte {pos} is damaged but an intact frame follows at byte {at}; \
                     refusing to truncate acknowledged entries (restore the log from a backup or a replica)",
                    path.display()
                )));
            }
            break;
        };
        let entry: IngestEntry = borsh::from_slice(&payload).map_err(|e| {
            invalid(format!(
                "{}: the frame at byte {pos} passes its checksum but does not decode ({e}); \
                 refusing to start (was the log written by a different version?)",
                path.display()
            ))
        })?;
        if entry.seq != scan.last_seq + 1 {
            return Err(invalid(format!(
                "{}: entry {} follows entry {} at byte {pos}",
                path.display(),
                entry.seq,
                scan.last_seq
            )));
        }
        scan.index.note(entry.seq - 1, pos);
        scan.last_seq = entry.seq;
        each(pos, &payload, entry)?;
        pos += HEADER + n;
    }
    scan.valid_len = pos;
    Ok(scan)
}

pub fn read_all(path: &Path) -> io::Result<(Vec<IngestEntry>, u64)> {
    let mut entries = Vec::new();
    let scan = scan(path, |_, _, e| {
        entries.push(e);
        Ok(())
    })?;
    Ok((entries, scan.valid_len))
}

pub fn read_range(path: &Path, index: &SparseIndex, from: Seq, to: Seq, max: usize) -> io::Result<Vec<Vec<u8>>> {
    read_range_at(path, index.seek(from.max(1) - 1), from, to, max)
}

pub fn read_range_at(path: &Path, (n, at): (u64, u64), from: Seq, to: Seq, max: usize) -> io::Result<Vec<Vec<u8>>> {
    let mut out = Vec::new();
    if from == 0 || from > to || max == 0 || n >= from {
        return Ok(out);
    }
    let mut f = File::open(path)?;
    let len = f.metadata()?.len();
    f.seek(SeekFrom::Start(at))?;
    let mut r = BufReader::with_capacity(1 << 16, f);
    let (mut seq, mut pos) = (n + 1, at);
    while seq <= to && out.len() < max {
        let mut payload = Vec::new();
        let Some(n) = read_frame(&mut r, pos, len, &mut payload)? else {
            return Err(invalid(format!("{}: no intact frame for entry {seq}", path.display())));
        };
        let on_disk = payload
            .get(..8)
            .map(|b| u64::from_le_bytes(b.try_into().expect("8 bytes")));
        if on_disk != Some(seq) {
            return Err(invalid(format!(
                "{}: expected entry {seq} at byte {pos}",
                path.display()
            )));
        }
        if seq >= from {
            out.push(payload);
        }
        seq += 1;
        pos += HEADER + n;
    }
    Ok(out)
}

impl LogFile {
    pub fn open(path: &Path, valid_len: u64) -> io::Result<Self> {
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(path)?;
        let len = file.metadata()?.len();
        if len < valid_len {
            return Err(invalid(format!(
                "{} holds {len} bytes, {valid_len} expected",
                path.display()
            )));
        }
        if len > valid_len {
            file.set_len(valid_len)?;
        }
        file.seek(SeekFrom::End(0))?;
        Ok(Self {
            file,
            path: path.to_path_buf(),
        })
    }

    pub fn append(&mut self, frames: &[u8]) -> io::Result<()> {
        self.file.write_all(frames)
    }

    pub fn sync(&mut self) -> io::Result<()> {
        self.file.sync_data()
    }

    pub fn len(&self) -> io::Result<u64> {
        Ok(self.file.metadata()?.len())
    }

    pub fn is_empty(&self) -> io::Result<bool> {
        Ok(self.len()? == 0)
    }
}
