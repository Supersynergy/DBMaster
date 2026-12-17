//! A strict, streaming reader shared by the grid and the lead lookup.
use std::io::{self, BufRead, Read};

const BUFFER_BYTES: usize = 8 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TextEncoding {
    Utf8,
    Utf16Le,
    Utf16Be,
}

impl TextEncoding {
    pub(super) fn probe(input: &mut impl Read) -> io::Result<Self> {
        let mut buffer = [0; 4];
        let mut len = 0;
        while len < buffer.len() {
            match input.read(&mut buffer[len..]) {
                Ok(0) => break,
                Ok(n) => len += n,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(match &buffer[..len] {
            [0xff, 0xfe, 0, 0] | [0, 0, 0xfe, 0xff] => return Err(io::Error::new(io::ErrorKind::InvalidData, "UTF-32 delimited files are not supported")),
            [0xff, 0xfe, ..] => Self::Utf16Le,
            [0xfe, 0xff, ..] => Self::Utf16Be,
            _ => Self::Utf8,
        })
    }
}

/// Decode marked UTF-16 strictly, including scalars split by input boundaries.
/// Emit bounded UTF-8 chunks so the CSV reader never sees replacement text.
pub(super) struct Utf16Reader<R, C> {
    input: io::BufReader<R>,
    decoder: encoding_rs::Decoder,
    output: [u8; BUFFER_BYTES],
    pending: std::ops::Range<usize>,
    done: bool,
    cancelled: C,
}

impl<R: Read, C: Fn() -> bool> Utf16Reader<R, C> {
    pub(super) fn new(mut input: R, encoding: TextEncoding, cancelled: C) -> io::Result<Self> {
        let (expected, codec) = match encoding {
            TextEncoding::Utf16Le => ([0xff, 0xfe], encoding_rs::UTF_16LE),
            TextEncoding::Utf16Be => ([0xfe, 0xff], encoding_rs::UTF_16BE),
            TextEncoding::Utf8 => return Err(io::Error::other("UTF-16 encoding expected")),
        };
        let mut bom = [0; 2];
        input.read_exact(&mut bom)?;
        if bom != expected {
            return Err(io::Error::other("UTF-16 marker changed"));
        }
        Ok(Self {
            input: io::BufReader::new(input),
            decoder: codec.new_decoder_without_bom_handling(),
            output: [0; BUFFER_BYTES],
            pending: 0..0,
            done: false,
            cancelled,
        })
    }
}

impl<R: Read, C: Fn() -> bool> Read for Utf16Reader<R, C> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while self.pending.is_empty() && !self.done {
            if (self.cancelled)() {
                return Err(io::Error::other("Delimited source search stopped"));
            }
            let input = self.input.fill_buf()?;
            let last = input.is_empty();
            let (result, used, written) = self.decoder.decode_to_utf8_without_replacement(
                input, &mut self.output, last,
            );
            self.input.consume(used);
            match result {
                encoding_rs::DecoderResult::Malformed(..) => {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid UTF-16 delimited text"));
                }
                encoding_rs::DecoderResult::InputEmpty => self.done = last,
                encoding_rs::DecoderResult::OutputFull => {}
            }
            self.pending = 0..written;
        }
        let count = buf.len().min(self.pending.len());
        let next = self.pending.start + count;
        buf[..count].copy_from_slice(&self.output[self.pending.start..next]);
        self.pending.start = next;
        Ok(count)
    }
}
