//! Enough of the y4m format to count frames while streaming them through.
//!
//! The grain-table analysis reads its frames from a pipe, and neither of its
//! two possible producers can be trusted for progress: `SvtFgEssential`
//! prints nothing before its final summary, and the frame counters of
//! `vspipe -p` / ffmpeg `-stats` sit in a block-buffered stderr that only
//! flushes in bursts (minutes apart on a GPU-filtered pipeline - the exact
//! reason the Auto-Boost scoring pass reads `props.json` instead). Counting
//! the stream itself is exact and cannot be buffered away: the frames have
//! to flow for the analysis to advance.

use std::io::{BufReader, BufWriter, Read, Write};

/// Bytes of one frame's plane data (excluding its `FRAME` line) according to
/// a y4m header line, `None` for anything this function does not know
/// (see the unit tests for worked examples).
pub(crate) fn frame_bytes(header: &str) -> Option<usize> {
    let (mut w, mut h, mut chroma, mut bytes_per_sample) = (None, None, None, None);
    for field in header.split_whitespace() {
        // Header tags are one ASCII letter plus a value; unknown letters (X...,
        // Ia…) are skipped, a broken W/H means the frame size cannot be computed.
        if !field.is_ascii() {
            continue;
        }
        let (tag, value) = field.split_at(1);
        match tag {
            "W" => w = Some(value.parse::<usize>().ok()?),
            "H" => h = Some(value.parse::<usize>().ok()?),
            "C" => {
                // "420", "420p10le", "mono", "mono10" ...: the digits after
                // the prefix are the bit depth, and 8-bit samples are one
                // byte, 10/12/16-bit two.
                let (subs, rest) = match value.strip_prefix("mono") {
                    Some(rest) => ("mono", rest),
                    None if value.starts_with("420") => ("420", &value[3..]),
                    None if value.starts_with("422") => ("422", &value[3..]),
                    None if value.starts_with("444") => ("444", &value[3..]),
                    _ => return None,
                };
                let bits: u32 = rest
                    .chars()
                    .skip_while(|c| !c.is_ascii_digit())
                    .take_while(|c| c.is_ascii_digit())
                    .collect::<String>()
                    .parse()
                    .unwrap_or(8);
                chroma = Some(subs);
                bytes_per_sample = Some(if bits > 8 { 2 } else { 1 });
            }
            _ => {}
        }
    }
    let (w, h, chroma, s) = (w?, h?, chroma?, bytes_per_sample?);
    let plane = |pw: usize, ph: usize| pw * ph * s;
    Some(match chroma {
        "mono" => plane(w, h),
        "420" => plane(w, h) + 2 * plane(w.div_ceil(2), h.div_ceil(2)),
        "422" => plane(w, h) + 2 * plane(w.div_ceil(2), h),
        _ => plane(w, h) * 3,
    })
}

/// What [`pump_frames`] saw: how many frames went through, and whether they
/// could be counted at all (an unknown header cannot be framed).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Pumped {
    pub frames: u64,
    pub counted: bool,
}

/// Copies a y4m stream from `src` to `dst`, framing it so `on_frame` runs
/// after every frame with the frames forwarded so far. Used to feed an
/// analysis tool while reporting real progress.
pub fn pump_frames<R: Read, W: Write>(
    src: &mut R,
    dst: &mut W,
    mut on_frame: impl FnMut(u64),
) -> std::io::Result<Pumped> {
    let mut src = BufReader::with_capacity(1 << 20, src);
    let mut dst = BufWriter::with_capacity(1 << 20, dst);
    let header = match read_line(&mut src)? {
        Some(line) => line,
        // Nothing at all: an empty feed, not an error (the tool reports it).
        None => return Ok(Pumped::default()),
    };
    dst.write_all(&header)?;
    let frame_len = match frame_bytes(&String::from_utf8_lossy(&header)) {
        Some(len) => len,
        None => {
            // Cannot frame the stream: pass the rest through uncounted.
            let mut sink = Vec::new();
            src.read_to_end(&mut sink)?;
            dst.write_all(&sink)?;
            dst.flush()?;
            return Ok(Pumped {
                frames: 0,
                counted: false,
            });
        }
    };
    let mut data = vec![0u8; frame_len];
    let mut frames = 0u64;
    while let Some(line) = read_line(&mut src)? {
        dst.write_all(&line)?;
        let mut read = 0usize;
        while read < frame_len {
            match src.read(&mut data[read..])? {
                0 => break, // truncated tail: let the tool notice it
                n => read += n,
            }
        }
        dst.write_all(&data[..read])?;
        if read < frame_len {
            break;
        }
        frames += 1;
        on_frame(frames);
    }
    dst.flush()?;
    Ok(Pumped {
        frames,
        counted: true,
    })
}

/// One `\n`-terminated line, bytes included; `None` on a clean EOF before
/// any byte of the line.
fn read_line<R: Read>(src: &mut R) -> std::io::Result<Option<Vec<u8>>> {
    let mut out = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        match src.read(&mut byte)? {
            0 => {
                return Ok(if out.is_empty() {
                    None
                } else {
                    out.push(b'\n');
                    Some(out)
                })
            }
            _ => {
                out.push(byte[0]);
                if byte[0] == b'\n' {
                    return Ok(Some(out));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_bytes_reads_the_header_tags() {
        // Formerly a doctest: kept as a unit test now that the function is
        // crate-internal. Real headers, byte-exact sizes.
        assert_eq!(
            frame_bytes("YUV4MPEG2 W1920 H1080 F24:1 Ip A1:1 C420p8"),
            Some(3_110_400)
        );
        assert_eq!(
            frame_bytes("YUV4MPEG2 W3840 H2160 F24000:1001 Ip A1:1 C420p10"),
            Some(24_883_200)
        );
        assert_eq!(
            frame_bytes("YUV4MPEG2 W640 H480 F25:1 Ip Cmono10"),
            Some(614_400)
        );
        assert_eq!(frame_bytes("not a y4m header"), None);
    }

    fn stream(header: &str, frames: usize, frame_len: usize) -> Vec<u8> {
        let mut out = format!("{header}\n").into_bytes();
        for frame in 0..frames {
            out.extend_from_slice(b"FRAME\n");
            // Content that nearly looks like a frame marker of its own: the
            // framing is by size, so it must not be fooled.
            out.extend_from_slice(b"FRAME\nFRAME");
            out.resize(out.len() + frame_len - 11, (frame % 251) as u8);
        }
        out
    }

    #[test]
    fn counts_every_frame_and_copies_the_stream_byte_for_byte() {
        let len = frame_bytes("YUV4MPEG2 W64 H32 F24:1 Ip C420p10").unwrap();
        let input = stream("YUV4MPEG2 W64 H32 F24:1 Ip C420p10", 5, len);
        let mut output = Vec::new();
        let mut seen = Vec::new();
        let got = pump_frames(&mut std::io::Cursor::new(&input), &mut output, |n| {
            seen.push(n)
        })
        .unwrap();
        assert_eq!(
            got,
            Pumped {
                frames: 5,
                counted: true
            }
        );
        assert_eq!(seen, vec![1, 2, 3, 4, 5]);
        assert_eq!(output, input);
    }

    #[test]
    fn an_unknown_header_still_streams_but_says_so() {
        let input = b"SOMEOTHERFORMAT\nFRAME\ndata".to_vec();
        let mut output = Vec::new();
        let got = pump_frames(&mut std::io::Cursor::new(&input), &mut output, |_| {
            unreachable!("nothing to count")
        })
        .unwrap();
        assert_eq!(
            got,
            Pumped {
                frames: 0,
                counted: false
            }
        );
        assert_eq!(output, input);
    }

    #[test]
    fn an_empty_feed_is_not_an_error() {
        let mut output = Vec::new();
        let got = pump_frames(
            &mut std::io::Cursor::new(Vec::<u8>::new()),
            &mut output,
            |_| unreachable!("nothing to count"),
        )
        .unwrap();
        assert_eq!(got, Pumped::default());
        assert!(output.is_empty());
    }

    #[test]
    fn a_truncated_last_frame_is_forwarded_but_not_counted() {
        let len = frame_bytes("YUV4MPEG2 W64 H32 F24:1 Ip C420p8").unwrap();
        let mut input = stream("YUV4MPEG2 W64 H32 F24:1 Ip C420p8", 2, len);
        input.truncate(input.len() - 7);
        let mut output = Vec::new();
        let got = pump_frames(&mut std::io::Cursor::new(&input), &mut output, |_| {}).unwrap();
        // Frame 2 is incomplete: forwarded, not counted.
        assert_eq!(
            got,
            Pumped {
                frames: 1,
                counted: true
            }
        );
        assert_eq!(output, input);
    }
}
