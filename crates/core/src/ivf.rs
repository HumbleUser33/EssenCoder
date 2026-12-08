//! Minimal IVF handling for the parallel Auto-Boost fast pass: merging
//! segment files written by separate encoder runs back into one IVF.
//!
//! Layout as written by the bundled SvtAv1EncApp (verified byte-for-byte
//! against a real fast-pass file on 2026-12-08): a 32-byte header
//! (`DKIF`, version u16, header length u16 = 32, fourcc, width/height u16,
//! timebase denominator/numerator u32 - 24000/1001 for 23.976 fps, frame
//! count u32, reserved u32); then per frame a 12-byte header (payload
//! size u32, pts u64 - SVT writes consecutive integers from 0) and the
//! payload.
//!
//! Only what merging needs is parsed. Segments must agree on the stream
//! shape, their pts must be consecutive (they are renumbered globally),
//! and anything truncated or inconsistent is a hard error - silently
//! dropping frames would corrupt the zones built from the result.

use std::io::{self, Read, Seek, SeekFrom, Write};

const IVF_MAGIC: &[u8; 4] = b"DKIF";
const IVF_HEADER_LEN: usize = 32;
/// The frame-count field of the header.
const FRAMES_OFFSET: usize = 24;
const FRAME_HEADER_LEN: usize = 12;

fn u16le(b: &[u8]) -> u16 {
    u16::from_le_bytes([b[0], b[1]])
}

fn u32le(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn u64le(b: &[u8]) -> u64 {
    u64::from_le_bytes(b[..8].try_into().expect("8 bytes"))
}

fn read_header<R: Read>(r: &mut R, segment: usize) -> Result<[u8; IVF_HEADER_LEN], String> {
    let mut h = [0u8; IVF_HEADER_LEN];
    r.read_exact(&mut h)
        .map_err(|e| format!("segment {segment}: reading the IVF header: {e}"))?;
    if &h[0..4] != IVF_MAGIC {
        return Err(format!(
            "segment {segment}: not an IVF file (magic is {:?})",
            &h[0..4]
        ));
    }
    if u16le(&h[6..8]) as usize != IVF_HEADER_LEN {
        return Err(format!(
            "segment {segment}: IVF header length {} is not 32",
            u16le(&h[6..8])
        ));
    }
    Ok(h)
}

/// Everything in a header except the frame count: fourcc, dimensions,
/// timebase and version must match between segments of one encode.
fn shape(h: &[u8; IVF_HEADER_LEN]) -> Vec<u8> {
    let mut s = h[4..FRAMES_OFFSET].to_vec();
    s.extend_from_slice(&h[FRAMES_OFFSET + 4..IVF_HEADER_LEN]);
    s
}

/// Concatenates frame-ordered IVF segments into one stream, rewriting the
/// frame-count header and the per-frame pts so the result is exactly what
/// a single encoder run of the same frames would have written (modulo
/// encoder internals). Returns the total frame count.
pub fn concat_ivf_segments<R: Read, W: Write + Seek>(
    segments: &mut [R],
    out: &mut W,
) -> Result<u64, String> {
    if segments.is_empty() {
        return Err("no IVF segments to concatenate".to_string());
    }
    let first = read_header(&mut segments[0], 0)?;
    out.write_all(&first)
        .map_err(|e| format!("writing the merged IVF header: {e}"))?;

    let mut total: u64 = 0;
    for (i, seg) in segments.iter_mut().enumerate() {
        // Segment 0's header is already read (it seeds the output); the
        // others must at least agree on the stream shape.
        let header = if i == 0 {
            first
        } else {
            let h = read_header(seg, i)?;
            if shape(&h) != shape(&first) {
                return Err(format!(
                    "segment {i}: stream shape (fourcc, size or timebase) differs from segment 0"
                ));
            }
            h
        };
        // The header's own count is a cheap sanity check (a segment cut
        // short mid-flush shows up here before the frame walk does).
        let declared = u32le(&header[FRAMES_OFFSET..FRAMES_OFFSET + 4]) as u64;
        let mut frames: u64 = 0;
        loop {
            let mut one = [0u8; 1];
            match seg.read_exact(&mut one) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
                Err(e) => return Err(format!("segment {i}: reading a frame header: {e}")),
            }
            // A partial frame header is a truncated file: reading the
            // remaining 11 bytes strictly turns it into an error.
            let mut rest = [0u8; FRAME_HEADER_LEN - 1];
            seg.read_exact(&mut rest).map_err(|e| {
                format!("segment {i}: truncated frame header after {frames} frames: {e}")
            })?;
            let size = u32le(&[one[0], rest[0], rest[1], rest[2]]);
            let pts = u64le(&rest[3..]);
            if size == 0 {
                return Err(format!("segment {i}: frame {frames} has zero payload"));
            }
            if pts != frames {
                return Err(format!(
                    "segment {i}: frame {frames} carries pts {pts}, expected consecutive pts"
                ));
            }
            let mut out_hdr = [0u8; FRAME_HEADER_LEN];
            out_hdr[0..4].copy_from_slice(&size.to_le_bytes());
            out_hdr[4..12].copy_from_slice(&(total + frames).to_le_bytes());
            out.write_all(&out_hdr)
                .map_err(|e| format!("writing a frame header: {e}"))?;
            let copied = io::copy(&mut seg.by_ref().take(size as u64), out)
                .map_err(|e| format!("segment {i}: copying frame {frames}: {e}"))?;
            if copied != size as u64 {
                return Err(format!(
                    "segment {i}: frame {frames} truncated at {copied} of {size} bytes"
                ));
            }
            frames += 1;
        }
        if frames == 0 {
            return Err(format!("segment {i} contains no frames"));
        }
        if declared != frames {
            return Err(format!(
                "segment {i}: header declares {declared} frames but {frames} are complete"
            ));
        }
        if total + frames > u32::MAX as u64 {
            return Err("more than 4 billion merged frames".to_string());
        }
        total += frames;
    }

    out.seek(SeekFrom::Start(FRAMES_OFFSET as u64))
        .map_err(|e| format!("seeking to the merged frame count: {e}"))?;
    out.write_all(&(total as u32).to_le_bytes())
        .map_err(|e| format!("writing the merged frame count: {e}"))?;
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a minimal IVF stream: `payloads` as one frame each with
    /// consecutive pts starting at 0 (or from `pts_base`).
    fn ivf(width: u16, height: u16, payloads: &[&[u8]], pts_base: u64) -> Vec<u8> {
        let mut v = Vec::new();
        let mut h = [0u8; IVF_HEADER_LEN];
        h[0..4].copy_from_slice(IVF_MAGIC);
        h[4..6].copy_from_slice(&0u16.to_le_bytes()); // version (SVT writes 0)
        h[6..8].copy_from_slice(&(IVF_HEADER_LEN as u16).to_le_bytes());
        h[8..12].copy_from_slice(b"AV01");
        h[12..14].copy_from_slice(&width.to_le_bytes());
        h[14..16].copy_from_slice(&height.to_le_bytes());
        h[16..20].copy_from_slice(&24000u32.to_le_bytes());
        h[20..24].copy_from_slice(&1001u32.to_le_bytes());
        h[24..28].copy_from_slice(&(payloads.len() as u32).to_le_bytes());
        v.extend_from_slice(&h);
        for (i, p) in payloads.iter().enumerate() {
            v.extend_from_slice(&(p.len() as u32).to_le_bytes());
            v.extend_from_slice(&(pts_base + i as u64).to_le_bytes());
            v.extend_from_slice(p);
        }
        v
    }

    /// Returns (width, frame_count_header, [(size, pts)], trailing).
    fn parse(v: &[u8]) -> (u16, u32, Vec<(u32, u64)>) {
        assert_eq!(&v[0..4], IVF_MAGIC);
        let width = u16le(&v[12..14]);
        let count = u32le(&v[FRAMES_OFFSET..FRAMES_OFFSET + 4]);
        let mut frames = Vec::new();
        let mut off = IVF_HEADER_LEN;
        while off + FRAME_HEADER_LEN <= v.len() {
            let size = u32le(&v[off..off + 4]);
            let pts = u64le(&v[off + 4..off + 12]);
            frames.push((size, pts));
            off += FRAME_HEADER_LEN + size as usize;
        }
        assert_eq!(off, v.len(), "trailing bytes");
        (width, count, frames)
    }

    #[test]
    fn merges_two_segments_with_global_pts() {
        let a = ivf(1920, 800, &[b"aa", b"bbbb"], 0);
        let b = ivf(1920, 800, &[b"c"], 0);
        let mut srcs: Vec<&[u8]> = vec![&a, &b];
        let mut out = io::Cursor::new(Vec::new());
        let total = concat_ivf_segments(&mut srcs, &mut out).unwrap();
        assert_eq!(total, 3);
        let (_, count, frames) = parse(out.get_ref());
        assert_eq!(count, 3);
        assert_eq!(
            frames,
            vec![(2, 0), (4, 1), (1, 2)],
            "payloads and renumbered pts in segment order"
        );
    }

    #[test]
    fn keeps_header_shape_from_segment_zero() {
        let a = ivf(1920, 800, &[b"x"], 0);
        let b = ivf(1920, 808, &[b"y"], 0);
        let mut srcs: Vec<&[u8]> = vec![&a, &b];
        let mut out = io::Cursor::new(Vec::new());
        let err = concat_ivf_segments(&mut srcs, &mut out).unwrap_err();
        assert!(err.contains("differs from segment 0"), "{err}");
    }

    #[test]
    fn rejects_non_consecutive_pts() {
        let a = ivf(1920, 800, &[b"x", b"y"], 3);
        let mut srcs: Vec<&[u8]> = vec![&a];
        let mut out = io::Cursor::new(Vec::new());
        let err = concat_ivf_segments(&mut srcs, &mut out).unwrap_err();
        assert!(err.contains("consecutive pts"), "{err}");
    }

    #[test]
    fn rejects_truncated_payload() {
        let mut a = ivf(1920, 800, &[b"xxxx"], 0);
        a.truncate(a.len() - 2); // cut the payload of the only frame
        let mut srcs: Vec<&[u8]> = vec![&a];
        let mut out = io::Cursor::new(Vec::new());
        let err = concat_ivf_segments(&mut srcs, &mut out).unwrap_err();
        assert!(err.contains("truncated"), "{err}");
    }

    #[test]
    fn rejects_empty_segment() {
        let a = ivf(1920, 800, &[b"x"], 0);
        let e = ivf(1920, 800, &[], 0);
        let mut srcs: Vec<&[u8]> = vec![&a, &e];
        let mut out = io::Cursor::new(Vec::new());
        let err = concat_ivf_segments(&mut srcs, &mut out).unwrap_err();
        assert!(err.contains("no frames"), "{err}");
    }

    #[test]
    fn rejects_short_segment_vs_header_count() {
        // A worker that died mid-flush: header says 2 frames, only 1 is present.
        let full = ivf(1920, 800, &[b"aaaa", b"bbbb"], 0);
        let cut = full[..IVF_HEADER_LEN + FRAME_HEADER_LEN + 4].to_vec();
        let mut srcs: Vec<&[u8]> = vec![&cut];
        let mut out = io::Cursor::new(Vec::new());
        let err = concat_ivf_segments(&mut srcs, &mut out).unwrap_err();
        assert!(err.contains("header declares 2 frames"), "{err}");
    }

    #[test]
    fn rejects_foreign_magic() {
        let a = ivf(1920, 800, &[b"x"], 0);
        let mut f = b"MATROSKABABY".to_vec();
        f.extend_from_slice(&a);
        let mut srcs: Vec<&[u8]> = vec![&f];
        let mut out = io::Cursor::new(Vec::new());
        let err = concat_ivf_segments(&mut srcs, &mut out).unwrap_err();
        assert!(err.contains("not an IVF"), "{err}");
    }
}
