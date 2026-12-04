//! Stream line splitting on CR *or* LF.
//!
//! When SVT-AV1 writes progress to a redirected stderr (a pipe, as in this
//! app) it rewrites its status with bare `\r` and does not emit `\n` between
//! updates. Rust's `BufRead::lines()` only splits on `\n`, which would merge
//! every update into one huge line the parser rejects. This reader ends a
//! line at `\r` or `\n` and skips the empty fragment of `\r\n` pairs.
use std::io::{BufRead, Read};

pub fn for_each_line<R: Read, F: FnMut(&str)>(reader: R, mut on_line: F) {
    let mut reader = std::io::BufReader::new(reader);
    let mut pending: Vec<u8> = Vec::new();
    loop {
        // Drain whole completed lines out of the current buffer, then
        // hand ownership of each finished line to the callback.
        let (consumed, mut lines) = {
            let buf = match reader.fill_buf() {
                Ok(buf) if !buf.is_empty() => buf,
                _ => break,
            };
            let mut lines: Vec<Vec<u8>> = Vec::new();
            let mut consumed = 0;
            for &b in buf.iter() {
                consumed += 1;
                if b == b'\n' || b == b'\r' {
                    if !pending.is_empty() {
                        lines.push(std::mem::take(&mut pending));
                    }
                } else {
                    pending.push(b);
                }
            }
            (consumed, lines)
        };
        for line in lines.drain(..) {
            on_line(&String::from_utf8_lossy(&line));
        }
        if consumed == 0 {
            break;
        }
        reader.consume(consumed);
    }
    if !pending.is_empty() {
        on_line(&String::from_utf8_lossy(&pending));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(data: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        for_each_line(data, |line| out.push(line.to_string()));
        out
    }

    #[test]
    fn splits_on_bare_cr() {
        let data = b"Encoding: 1/2 a\rEncoding: 2/2 b\rSUMMARY";
        assert_eq!(
            collect(data),
            vec!["Encoding: 1/2 a", "Encoding: 2/2 b", "SUMMARY"]
        );
    }

    #[test]
    fn crlf_yields_no_empty_lines() {
        let data = b"one\r\ntwo\r\n";
        assert_eq!(collect(data), vec!["one", "two"]);
    }

    #[test]
    fn mixed_and_unterminated() {
        let data = b"a\nb\rc\r";
        assert_eq!(collect(data), vec!["a", "b", "c"]);
        assert_eq!(collect(b"tail"), vec!["tail"]);
        assert_eq!(collect(b""), Vec::<String>::new());
    }
}
