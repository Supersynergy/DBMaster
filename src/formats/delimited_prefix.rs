//! A bounded reader for a spreadsheet CSV separator declaration.
//! It is metadata only when it is the entire first, unquoted line.

use std::io::{self, Read};

pub(super) fn split_prefix(bytes: &[u8]) -> Option<(u8, u64)> {
    let tail = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let bom = bytes.len() - tail.len();
    let (name, rest) = tail.split_at_checked(4)?;
    if !name.eq_ignore_ascii_case(b"sep=") {
        return None;
    }
    let (&delimiter, ending) = rest.split_first()?;
    if !matches!(delimiter, b',' | b';' | b'\t' | b'|') {
        return None;
    }
    let newline_len = match ending {
        [b'\r', b'\n', ..] => 2,
        [b'\n' | b'\r', ..] => 1,
        _ => return None,
    };
    Some((delimiter, (bom + 5 + newline_len) as u64))
}

pub(super) fn read_prefix(input: &mut impl Read) -> io::Result<Option<(u8, u64)>> {
    // At most BOM + sep= + delimiter + CRLF.
    let mut buffer = [0; 10];
    let mut read = 0;
    while read < buffer.len() {
        match input.read(&mut buffer[read..]) {
            Ok(0) => break,
            Ok(n) => read += n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(split_prefix(&buffer[..read]))
}
