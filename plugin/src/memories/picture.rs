//! The picture at the end of a Memory. See docs/developer/research/memories.md, "The picture".

use std::io::Write;

use flate2::write::ZlibEncoder;
use flate2::{Compression, Crc};

use super::HEADER_SIZE;

/// The picture's size in pixels.
const WIDTH: usize = 120;
const HEIGHT: usize = 109;

/// How many bytes a pixel takes: its blue, green and red, and one more.
const PIXEL: usize = 4;

/// How many bytes a column of pixels takes.
const COLUMN: usize = HEIGHT * PIXEL;

/// How many bytes the picture takes: its columns, and one more that isn't shown.
const SIZE: usize = (WIDTH + 1) * COLUMN;

/// What every PNG starts with.
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// The rest of a PNG's `IHDR` after its size: 8 bits a channel, in red, green and blue.
const PNG_FORMAT: [u8; 5] = [8, 2, 0, 0, 0];

/// `memory`'s picture as a PNG, or `None` when it's too short to hold one.
pub fn png(memory: &[u8]) -> Option<Vec<u8>> {
    let start = memory.len().checked_sub(SIZE)?;
    if start < HEADER_SIZE {
        return None;
    }
    let picture = &memory[start..];
    let mut rows = Vec::with_capacity(HEIGHT * (1 + 3 * WIDTH));
    for y in 0..HEIGHT {
        // A PNG's rows each start with how they're filtered: here, not at all.
        rows.push(0);
        for x in 0..WIDTH {
            // The columns go from the right edge to the left, after the one that isn't shown.
            let at = COLUMN * (WIDTH - x) + PIXEL * y;
            let [blue, green, red] = picture.get(at..at + 3)?.try_into().ok()?;
            rows.extend([red, green, blue]);
        }
    }
    let mut header = Vec::new();
    header.extend((WIDTH as u32).to_be_bytes());
    header.extend((HEIGHT as u32).to_be_bytes());
    header.extend(PNG_FORMAT);
    let mut png = PNG_SIGNATURE.to_vec();
    add_chunk(&mut png, b"IHDR", &header);
    add_chunk(&mut png, b"IDAT", &compressed(&rows)?);
    add_chunk(&mut png, b"IEND", b"");
    Some(png)
}

/// `bytes` as a zlib stream, which a PNG's pixels are.
fn compressed(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).ok()?;
    encoder.finish().ok()
}

/// Adds a chunk of `kind` holding `contents` to `png`: its size, kind, contents and CRC32.
fn add_chunk(png: &mut Vec<u8>, kind: &[u8; 4], contents: &[u8]) {
    let mut crc = Crc::new();
    crc.update(kind);
    crc.update(contents);
    png.extend((contents.len() as u32).to_be_bytes());
    png.extend(kind);
    png.extend(contents);
    png.extend(crc.sum().to_be_bytes());
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use flate2::read::ZlibDecoder;

    use super::*;

    /// A Memory with `pixels`, each its place in the picture and its red, green and blue.
    fn memory(pixels: &[((usize, usize), [u8; 3])]) -> Vec<u8> {
        let mut memory = vec![0; HEADER_SIZE + 1000 + SIZE];
        for &((x, y), [red, green, blue]) in pixels {
            let at = HEADER_SIZE + 1000 + COLUMN * (WIDTH - x) + PIXEL * y;
            memory[at..at + 3].copy_from_slice(&[blue, green, red]);
        }
        memory
    }

    /// The red, green and blue of `png`'s pixel at `(x, y)`.
    fn pixel(png: &[u8], (x, y): (usize, usize)) -> [u8; 3] {
        // The signature, then `IHDR`: 13 bytes with 12 around them. Then `IDAT`'s size and kind.
        let idat = 8 + 25;
        let size = u32::from_be_bytes(png[idat..idat + 4].try_into().unwrap()) as usize;
        let mut rows = Vec::new();
        let stream = &png[idat + 8..idat + 8 + size];
        ZlibDecoder::new(stream).read_to_end(&mut rows).unwrap();
        assert_eq!(rows.len(), HEIGHT * (1 + 3 * WIDTH));
        let at = y * (1 + 3 * WIDTH) + 1 + 3 * x;
        rows[at..at + 3].try_into().unwrap()
    }

    #[test]
    fn a_memorys_picture_is_upright_and_in_its_colours() {
        let corners = [
            ((0, 0), [1, 2, 3]),
            ((119, 0), [4, 5, 6]),
            ((0, 108), [7, 8, 9]),
            ((119, 108), [10, 11, 12]),
            ((60, 3), [13, 14, 15]),
            ((60, 4), [16, 17, 18]),
        ];
        let png = png(&memory(&corners)).unwrap();
        for (place, colour) in corners {
            assert_eq!(pixel(&png, place), colour, "{place:?}");
        }
        assert_eq!(pixel(&png, (60, 70)), [0, 0, 0]);
    }

    #[test]
    fn the_picture_is_a_whole_png() {
        let png = png(&memory(&[])).unwrap();
        // The size and format `IHDR` gives, with the CRC32 Python's `zlib.crc32` makes of them.
        let start = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x78\0\0\0\x6d\x08\x02\0\0\0";
        assert!(png.starts_with(start));
        assert_eq!(png[start.len()..][..4], [0xe5, 0x1d, 0x32, 0xad]);
        assert!(png.ends_with(b"\0\0\0\0IEND\xae\x42\x60\x82"));
    }

    #[test]
    fn a_memory_too_short_for_a_picture_has_none() {
        assert_eq!(png(&[0; HEADER_SIZE + SIZE - 1]), None);
        assert_eq!(png(b""), None);
    }
}
