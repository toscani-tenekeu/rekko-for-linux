//! Reads the length of an MP4 or M4A file from its `mvhd` box, without decoding.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

fn read_u32(f: &mut File) -> Option<u32> {
    let mut b = [0u8; 4];
    f.read_exact(&mut b).ok()?;
    Some(u32::from_be_bytes(b))
}

fn read_u64(f: &mut File) -> Option<u64> {
    let mut b = [0u8; 8];
    f.read_exact(&mut b).ok()?;
    Some(u64::from_be_bytes(b))
}

/// Finds the box named `name` between `start` and `end`; returns its content range.
fn find(f: &mut File, start: u64, end: u64, name: &[u8; 4]) -> Option<(u64, u64)> {
    let mut pos = start;
    while pos + 8 <= end {
        f.seek(SeekFrom::Start(pos)).ok()?;
        let size32 = read_u32(f)?;
        let mut kind = [0u8; 4];
        f.read_exact(&mut kind).ok()?;
        let (size, header) = match size32 {
            1 => (read_u64(f)?, 16),
            0 => (end - pos, 8),
            n => (n as u64, 8),
        };
        if size < header {
            return None;
        }
        if &kind == name {
            return Some((pos + header, pos + size));
        }
        pos += size;
    }
    None
}

/// The length in milliseconds, or None when the file isn't a finished MP4.
pub fn duration_ms(path: &Path) -> Option<u64> {
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let (ms, me) = find(&mut f, 0, len, b"moov")?;
    let (hs, _) = find(&mut f, ms, me, b"mvhd")?;
    f.seek(SeekFrom::Start(hs)).ok()?;
    let version = read_u32(&mut f)? >> 24;
    let (scale, duration) = if version == 1 {
        read_u64(&mut f)?;
        read_u64(&mut f)?;
        (read_u32(&mut f)? as u64, read_u64(&mut f)?)
    } else {
        read_u32(&mut f)?;
        read_u32(&mut f)?;
        (read_u32(&mut f)? as u64, read_u32(&mut f)? as u64)
    };
    (scale > 0).then(|| duration * 1000 / scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        v.extend_from_slice(kind);
        v.extend_from_slice(body);
        v
    }

    #[test]
    fn reads_mvhd_after_other_boxes() {
        let mut mvhd = vec![0u8; 4 + 8];
        mvhd.extend_from_slice(&1000u32.to_be_bytes());
        mvhd.extend_from_slice(&65_500u32.to_be_bytes());
        mvhd.extend_from_slice(&[0u8; 20]);
        let mut file = boxed(b"ftyp", b"isom0000");
        file.extend(boxed(b"mdat", &[1, 2, 3]));
        file.extend(boxed(b"moov", &boxed(b"mvhd", &mvhd)));
        let p = std::env::temp_dir().join(format!("rekko-mp4-{}.mp4", std::process::id()));
        std::fs::write(&p, file).unwrap();
        assert_eq!(duration_ms(&p), Some(65_500));
        std::fs::write(&p, b"nope").unwrap();
        assert_eq!(duration_ms(&p), None);
        let _ = std::fs::remove_file(&p);
    }
}
