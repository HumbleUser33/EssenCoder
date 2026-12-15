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

use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;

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

/// The 32-byte IVF header, validated. The message is unlabelled on purpose:
/// callers prefix it with what they were reading.
fn dkif_header<R: Read>(r: &mut R) -> Result<[u8; IVF_HEADER_LEN], String> {
    let mut h = [0u8; IVF_HEADER_LEN];
    r.read_exact(&mut h)
        .map_err(|e| format!("reading the IVF header: {e}"))?;
    if &h[0..4] != IVF_MAGIC {
        return Err(format!("not an IVF file (magic is {:?})", &h[0..4]));
    }
    if u16le(&h[6..8]) as usize != IVF_HEADER_LEN {
        return Err(format!("IVF header length {} is not 32", u16le(&h[6..8])));
    }
    Ok(h)
}

fn read_header<R: Read>(r: &mut R, segment: usize) -> Result<[u8; IVF_HEADER_LEN], String> {
    dkif_header(r).map_err(|e| format!("segment {segment}: {e}"))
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

/// What the Auto-Boost stages need out of a fast-pass IVF: the **frame index
/// of every keyframe** (the scene list the encoder itself produced, upstream
/// `ranges`) and the total **frame count**.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IvfScenes {
    /// Keyframe frame indices, ascending; a real encode always starts at 0.
    pub keyframes: Vec<u64>,
    /// Frames in the file (the walk's own count, not the header's claim).
    pub frames: u64,
}

/// AV1 OBU types (4-bit field of the OBU header byte).
const OBU_FRAME: u8 = 3;
const OBU_FRAME_HEADER: u8 = 6;

/// Reads the keyframe list and the frame count of an AV1 IVF **from the
/// bitstream itself** - the way upstream Auto-Boost-Essential v2.1 parses
/// `fastpass.ivf` (`parse_ivf_info`), re-implemented in Rust.
///
/// Why not ffprobe: the app would spawn a decoder over the whole multi-GB
/// fast pass to ask the same question, and the answer only needs the OBU
/// header bits. The payload bytes are skipped with a seek, so the cost is
/// one sequential read of the file plus a handful of bytes per OBU.
///
/// Per frame the OBU walk mirrors upstream exactly: header byte (type, the
/// extension bit, the has-size bit), an optional extension byte, a 7-bit
/// varint payload length when present (`size - pos` when not), and for a
/// FRAME / FRAME_HEADER OBU the first payload byte: bit 7
/// `show_existing_frame`, bits 6-5 `frame_type`, and `frame_type == 0` is a
/// keyframe. Frame numbers come from the walk's own counter (upstream
/// behaviour, and the fast pass always carries consecutive pts).
pub fn ivf_scenes(path: &Path) -> Result<IvfScenes, String> {
    let file = File::open(path).map_err(|e| format!("opening {}: {e}", path.display()))?;
    let mut rdr = BufReader::with_capacity(256 * 1024, file);
    let header = dkif_header(&mut rdr).map_err(|e| format!("{}: {e}", path.display()))?;
    let declared = u32le(&header[FRAMES_OFFSET..FRAMES_OFFSET + 4]) as u64;

    let mut keyframes: Vec<u64> = Vec::new();
    let mut frames: u64 = 0;
    let mut one = [0u8; 1];
    loop {
        // End of file exactly at a frame boundary is the normal stop (the
        // same trick the merge uses); one stray byte means a truncated file.
        match rdr.read_exact(&mut one) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(format!("{}: reading a frame header: {e}", path.display())),
        }
        let mut rest = [0u8; FRAME_HEADER_LEN - 1];
        rdr.read_exact(&mut rest).map_err(|e| {
            format!(
                "{}: truncated frame header after {frames} frames: {e}",
                path.display()
            )
        })?;
        let size = u32le(&[one[0], rest[0], rest[1], rest[2]]) as usize;
        if size == 0 {
            return Err(format!(
                "{}: frame {frames} has a zero-length payload",
                path.display()
            ));
        }
        let key = frame_is_keyframe(&mut rdr, size).map_err(|e| {
            format!(
                "{}: frame {frames} truncated ({size} bytes expected): {e}",
                path.display()
            )
        })?;
        if key {
            keyframes.push(frames);
        }
        frames += 1;
    }

    if frames == 0 {
        return Err(format!("{} contains no frames", path.display()));
    }
    if declared != frames {
        // The encoder rewrites this field when it closes the file, so a
        // difference means a truncated or hand-edited stream: better a loud
        // failure than zones built on a frame count nothing agrees with.
        return Err(format!(
            "{}: header declares {declared} frames but {frames} are complete",
            path.display()
        ));
    }
    Ok(IvfScenes { keyframes, frames })
}

/// True when one IVF frame payload carries a keyframe. See [`ivf_scenes`]
/// True when one IVF frame's OBU sequence carries a keyframe. See
/// [`ivf_scenes`] for the syntax. Only the OBU headers are read: each
/// OBU's length is in the stream, so its content is skipped with a seek,
/// and on `Ok` the reader is ALWAYS left at the payload's end - a malformed
/// OBU ends the walk (keeping the flag found so far, as upstream) but never
/// desynchronises the next frame. A stream with no FRAME / FRAME_HEADER OBU
/// at all (or a broken varint) reads as "not a keyframe", never as a key.
fn frame_is_keyframe<R: Read + Seek>(r: &mut R, size: usize) -> Result<bool, io::Error> {
    let mut pos = 0usize; // payload bytes consumed
                          // Last frame OBU wins, as upstream: a packet should hold exactly one,
                          // so the choice never matters for our own files.
    let mut key = false;
    let mut b = [0u8; 1];
    while pos < size {
        r.read_exact(&mut b)?;
        pos += 1;
        let b0 = b[0];
        let obu_type = (b0 >> 3) & 0x0F;
        if (b0 >> 2) & 1 == 1 {
            // obu_extension_flag
            if pos >= size {
                break;
            }
            r.read_exact(&mut b)?;
            pos += 1;
        }
        let obu_size: usize = if (b0 >> 1) & 1 == 1 {
            // obu_has_size_field: a 7-bit varint
            let mut value = 0usize;
            let mut shift = 0u32;
            loop {
                if pos >= size {
                    break; // the varint runs past the payload: end the walk
                }
                r.read_exact(&mut b)?;
                pos += 1;
                value |= ((b[0] & 0x7F) as usize)
                    .checked_shl(shift)
                    .unwrap_or(usize::MAX);
                if b[0] & 0x80 == 0 {
                    break;
                }
                shift += 7;
                if shift > 28 {
                    value = usize::MAX; // absurd length: end the walk
                    break;
                }
            }
            value
        } else {
            size - pos // unsized OBU: everything up to the frame's end
        };
        let data_start = pos;
        if (obu_type == OBU_FRAME || obu_type == OBU_FRAME_HEADER) && obu_size > 0 && pos < size {
            r.read_exact(&mut b)?;
            pos += 1;
            let show_existing_frame = (b[0] >> 7) & 0x01;
            if show_existing_frame == 0 {
                let frame_type = (b[0] >> 5) & 0x03;
                key = frame_type == 0;
            }
        }
        // Skip to the next OBU by its length - the content is never copied.
        let end = data_start.saturating_add(obu_size);
        if end > size {
            break; // the OBU claims more bytes than the frame payload has
        }
        if end > pos {
            r.seek(SeekFrom::Current((end - pos) as i64))?;
            pos = end;
        }
    }
    // A walk that ended early (malformed OBU) still leaves the reader where
    // the next frame header starts.
    if pos < size {
        r.seek(SeekFrom::Current((size - pos) as i64))?;
    }
    Ok(key)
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

    // --- keyframe reading (the Auto-Boost scene list) ---------------------

    /// Writes one AV1 OBU: header byte (type / extension / has-size), the
    /// extension byte when flagged, a 7-bit varint length when has-size,
    /// then the body. SVT always writes sized OBUs; the unsized path is the
    /// spec's and costs one branch.
    fn obu(obu_type: u8, body: &[u8], ext: bool, sized: bool) -> Vec<u8> {
        let mut v = vec![(obu_type << 3) | (u8::from(ext) * 4) | (u8::from(sized) * 2)];
        if ext {
            v.push(0b0100_0000); // temporal_id = 1, spatial_id = 0
        }
        if sized {
            let mut n = body.len();
            loop {
                let b = (n & 0x7F) as u8;
                n >>= 7;
                v.push(if n > 0 { b | 0x80 } else { b });
                if n == 0 {
                    break;
                }
            }
        }
        v.extend_from_slice(body);
        v
    }

    /// One IVF frame payload shaped like the encoder's: a temporal delimiter,
    /// optionally a sequence header, then the FRAME (or FRAME_HEADER) OBU
    /// whose first payload byte is `show_existing_frame` (bit 7) followed by
    /// `frame_type` (bits 6-5, 0 = key).
    fn frame_payload(first_byte: u8, obu_type: u8, ext: bool, sized: bool, seq: bool) -> Vec<u8> {
        let mut v = obu(1, &[], false, true); // OBU_TEMPORAL_DELIMITER
        if seq {
            v.extend(obu(2, &[0x0a, 0x05, 0x05], false, true)); // OBU_SEQUENCE_HEADER
        }
        v.extend(obu(obu_type, &[first_byte, 0x11, 0x22, 0x33], ext, sized));
        v
    }

    /// A unique temp folder per call (deleted when the test ends - a test
    /// fixture, not a user file).
    struct TmpDir(std::path::PathBuf);
    impl TmpDir {
        fn new(name: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "essencoder-ivf-{name}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
        fn file(&self, name: &str, bytes: &[u8]) -> std::path::PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        }
    }
    impl Drop for TmpDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn scenes_of(payloads: &[Vec<u8>]) -> IvfScenes {
        let refs: Vec<&[u8]> = payloads.iter().map(|p| p.as_slice()).collect();
        let bytes = ivf(3840, 2160, &refs, 0);
        let tmp = TmpDir::new("scenes");
        let path = tmp.file("fastpass.ivf", &bytes);
        ivf_scenes(&path).unwrap()
    }

    #[test]
    fn reads_the_keyframes_from_the_obu_stream() {
        let key = |ext: bool| frame_payload(0b0000_0000, OBU_FRAME, ext, true, false);
        // Frame 0 key (with the sequence header a real keyframe packet
        // carries), 1 inter, 2 key with an extension byte, 3 inter written as
        // a FRAME_HEADER OBU, 4 key with an unsized (rest-of-packet) OBU.
        let payloads = vec![
            {
                let mut v = obu(1, &[], false, true);
                v.extend(obu(2, &[0x0a, 0x05, 0x05], false, true));
                v.extend(obu(OBU_FRAME, &[0x00, 0x11], false, true));
                v
            },
            frame_payload(0b0010_0000, OBU_FRAME, false, true, false),
            key(true),
            frame_payload(0b0010_0000, OBU_FRAME_HEADER, false, true, false),
            frame_payload(0b0000_0000, OBU_FRAME, false, false, false),
        ];
        let scenes = scenes_of(&payloads);
        assert_eq!(scenes.frames, 5);
        assert_eq!(scenes.keyframes, vec![0, 2, 4]);
    }

    #[test]
    fn a_show_existing_frame_is_not_a_keyframe() {
        // Bit 7 set: the frame reuses a buffered one, so the frame_type bits
        // that follow mean nothing - reading them anyway would report a key.
        let payloads = vec![
            frame_payload(0b1000_0000, OBU_FRAME, false, true, false),
            frame_payload(0b1110_0000, OBU_FRAME, false, true, false),
        ];
        let scenes = scenes_of(&payloads);
        assert!(scenes.keyframes.is_empty(), "{scenes:?}");
    }

    #[test]
    fn a_payload_without_a_frame_obu_is_not_a_keyframe() {
        // Padding and metadata only: no FRAME / FRAME_HEADER OBU to read.
        let payloads = vec![
            obu(1, &[], false, true),
            obu(8, &[0; 16], false, true),      // OBU_PADDING
            obu(5, &[0x04, 0x01], false, true), // OBU_METADATA
        ];
        let scenes = scenes_of(&payloads);
        assert_eq!(scenes.frames, 3);
        assert!(scenes.keyframes.is_empty(), "{scenes:?}");
    }

    #[test]
    fn a_truncated_file_is_an_error_not_a_short_answer() {
        let key = frame_payload(0x00, OBU_FRAME, false, true, false);
        let inter = frame_payload(0x20, OBU_FRAME, false, true, false);
        let mut bytes = ivf(1920, 800, &[&key, &inter], 0);
        // Cut the last frame in half: the header still claims 2 frames, so a
        // silent "1 frame" would be a wrong frame count and a wrong zone end.
        let keep = bytes.len() - inter.len() / 2;
        bytes.truncate(keep);
        let tmp = TmpDir::new("cut");
        let path = tmp.file("cut.ivf", &bytes);
        let err = ivf_scenes(&path).unwrap_err();
        assert!(err.contains("truncated"), "{err}");
    }

    #[test]
    fn a_frame_count_that_disagrees_is_an_error() {
        // Two complete frames behind a header that claims three: the encoder
        // rewrites that field, so a difference means the file is not what the
        // stages think it is.
        let key = frame_payload(0x00, OBU_FRAME, false, true, false);
        let mut bytes = ivf(1920, 800, &[&key, &key], 0);
        bytes[FRAMES_OFFSET] = 3;
        let tmp = TmpDir::new("count");
        let path = tmp.file("count.ivf", &bytes);
        let err = ivf_scenes(&path).unwrap_err();
        assert!(err.contains("declares 3 frames but 2"), "{err}");
    }

    #[test]
    fn a_broken_varint_does_not_loop_or_claim_a_key() {
        // has-size set, the length varint never terminates.
        let payloads = vec![vec![
            (OBU_FRAME << 3) | 2, // FRAME, has_size
            0x80,
            0x80,
            0x80,
            0x80,
            0x80,
            0x80,
            0x00,
        ]];
        let scenes = scenes_of(&payloads);
        assert_eq!(scenes.frames, 1);
        assert!(scenes.keyframes.is_empty(), "{scenes:?}");
    }
}
