use std::io::{self, Read, Write};

use nd_types::BatchRecord;

pub fn write_record<W: Write>(w: &mut W, rec: &BatchRecord) -> io::Result<()> {
    let bytes = borsh::to_vec(rec)?;
    w.write_all(&(bytes.len() as u32).to_le_bytes())?;
    w.write_all(&bytes)
}

pub fn read_records<R: Read>(r: &mut R) -> io::Result<Vec<BatchRecord>> {
    let mut out = Vec::new();
    let mut len = [0u8; 4];
    loop {
        match r.read_exact(&mut len) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(out),
            Err(e) => return Err(e),
        }
        let mut buf = vec![0u8; u32::from_le_bytes(len) as usize];
        r.read_exact(&mut buf)?;
        out.push(borsh::from_slice(&buf)?);
    }
}
