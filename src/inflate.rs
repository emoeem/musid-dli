//! Bounded decompression, shared by every provider that inflates a lyric or
//! container payload (kugou KRC, kuwo lyrics, migu MRC, qianqian gzip).
//!
//! The transport caps a response body; what that body expands to is another
//! matter. Deflate can turn a few kilobytes into gigabytes, and a lyric is a
//! few hundred kilobytes at most, so every decompression step in the crate
//! reads at most [`MAX_DECOMPRESSED_BYTES`].
use std::io::Read;

/// Most bytes one decompression step yields.
pub(crate) const MAX_DECOMPRESSED_BYTES: usize = 8 * 1024 * 1024;

/// Why a bounded read stopped before yielding its bytes.
#[derive(Debug)]
pub(crate) enum InflateError {
    /// The stream is not a valid compressed payload, or ended early.
    Io(std::io::Error),
    /// The stream expands past [`MAX_DECOMPRESSED_BYTES`].
    TooLarge,
}

impl std::fmt::Display for InflateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::TooLarge => write!(
                f,
                "decompressed payload exceeds the {MAX_DECOMPRESSED_BYTES} byte limit"
            ),
        }
    }
}

/// Read a decompressed stream whole, up to [`MAX_DECOMPRESSED_BYTES`].
pub(crate) fn read_bounded(reader: impl Read) -> Result<Vec<u8>, InflateError> {
    let mut decoded = Vec::new();
    // One byte past the limit tells "at the limit" from "past it".
    reader
        .take(MAX_DECOMPRESSED_BYTES as u64 + 1)
        .read_to_end(&mut decoded)
        .map_err(InflateError::Io)?;
    if decoded.len() > MAX_DECOMPRESSED_BYTES {
        return Err(InflateError::TooLarge);
    }
    Ok(decoded)
}

/// Compressed payloads for the tests of every decompression site.
#[cfg(test)]
pub(crate) mod test_support {
    use flate2::{Compression, write::GzEncoder, write::ZlibEncoder};
    use std::io::Write;

    /// A zlib stream of `megabytes` zero bytes, written in 1 MiB steps so a
    /// test never holds the plain size. At the fast level deflate expands it
    /// about 220-fold, so 64 MiB arrive as roughly 300 KiB.
    pub fn zlib_of_zeros(megabytes: usize) -> Vec<u8> {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
        zeros(&mut encoder, megabytes);
        encoder.finish().unwrap()
    }

    /// The same stream in a gzip frame.
    pub fn gz_of_zeros(megabytes: usize) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        zeros(&mut encoder, megabytes);
        encoder.finish().unwrap()
    }

    fn zeros(encoder: &mut impl Write, megabytes: usize) {
        let block = [0u8; 1024 * 1024];
        for _ in 0..megabytes {
            encoder.write_all(&block).unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::zlib_of_zeros;
    use super::*;
    use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
    use std::io::Write;

    fn zlib_of(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    /// Counts how much of the compressed input a decoder consumed.
    struct Consumed<'a> {
        input: &'a [u8],
        bytes: usize,
    }
    impl Read for Consumed<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            let read = self.input.read(buffer)?;
            self.bytes += read;
            Ok(read)
        }
    }

    /// A stream that expands far past the limit is refused at the limit: the
    /// decoder stops reading the compressed input there, so the stream is
    /// never expanded to its full size in memory.
    #[test]
    fn a_stream_past_the_limit_is_refused_where_the_limit_is_reached() {
        let compressed = zlib_of_zeros(64);
        assert!(
            128 * 1024 < compressed.len() && compressed.len() < 1024 * 1024,
            "{} compressed bytes",
            compressed.len()
        );
        let mut source = Consumed {
            input: &compressed,
            bytes: 0,
        };
        let error = read_bounded(ZlibDecoder::new(&mut source)).unwrap_err();
        assert!(matches!(error, InflateError::TooLarge), "{error:?}");
        assert_eq!(
            error.to_string(),
            "decompressed payload exceeds the 8388608 byte limit"
        );
        assert!(
            source.bytes < compressed.len() / 2,
            "read {} of {} compressed bytes: the stream was expanded first",
            source.bytes,
            compressed.len()
        );
    }

    #[test]
    fn a_stream_at_or_under_the_limit_decodes_whole() {
        assert_eq!(
            read_bounded(ZlibDecoder::new(&zlib_of(&[])[..]))
                .unwrap()
                .len(),
            0
        );
        assert_eq!(
            read_bounded(ZlibDecoder::new(&zlib_of(b"lyric")[..])).unwrap(),
            b"lyric"
        );
        assert_eq!(
            read_bounded(ZlibDecoder::new(
                &zlib_of(&vec![7u8; MAX_DECOMPRESSED_BYTES])[..]
            ))
            .unwrap()
            .len(),
            MAX_DECOMPRESSED_BYTES
        );
    }

    #[test]
    fn a_broken_stream_reports_the_decoder_error() {
        let error = read_bounded(ZlibDecoder::new(&[0x78, 0x9c, 0xff, 0xff, 0xff][..]))
            .expect_err("a truncated stream does not decode");
        assert!(matches!(error, InflateError::Io(_)), "{error:?}");
        // A plain reader has nothing to break: the bytes come back as they are.
        assert_eq!(
            read_bounded(&b"not compressed at all"[..]).unwrap(),
            b"not compressed at all"
        );
    }
}
