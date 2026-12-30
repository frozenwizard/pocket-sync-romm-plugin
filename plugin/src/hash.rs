//! MD5s, as the manifest records them and as downloads are checked against RomM's: one way to write
//! them, and one way to compare them. With a file's size, an MD5 makes its `Fingerprint`, which a
//! `Fingerprinter` makes as a file is downloaded or unzipped.

use std::io::{self, Read};

use md5::{Digest, Md5};

/// The MD5 of `bytes`, in lowercase hex, as the manifest records it. Only saves, which are small,
/// and tests hold a whole file in memory to hash it.
pub fn md5(bytes: &[u8]) -> String {
    hex(Md5::new_with_prefix(bytes))
}

/// The MD5 of everything `reader` gives, in lowercase hex, as the manifest records it. It's read a
/// piece at a time, so a game read back from the card is never held in memory whole.
pub fn md5_of(mut reader: impl Read) -> io::Result<String> {
    let mut hasher = Md5::new();
    io::copy(&mut reader, &mut hasher)?;
    Ok(hex(hasher))
}

/// The MD5 `hasher` has made, in lowercase hex: the one way an MD5 is written.
fn hex(hasher: Md5) -> String {
    format!("{:x}", hasher.finalize())
}

/// A file's `Fingerprint`, made a piece at a time as the file is downloaded or unzipped, so it's
/// never read again to check it.
#[derive(Default)]
pub struct Fingerprinter {
    hasher: Md5,
    size: u64,
}

impl Fingerprinter {
    /// Adds the file's next `bytes`.
    pub fn add(&mut self, bytes: &[u8]) {
        self.hasher.update(bytes);
        self.size += bytes.len() as u64;
    }

    /// How many bytes have been added.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// The fingerprint of every byte added, its MD5 written as `md5` writes it.
    pub fn finish(self) -> Fingerprint {
        Fingerprint {
            size: self.size,
            md5: hex(self.hasher),
        }
    }
}

/// A file's size and MD5: enough to tell whether a file on the card is the one the manifest
/// records, or the one RomM's would make, without comparing their bytes.
#[derive(Clone, Debug)]
pub struct Fingerprint {
    pub size: u64,
    /// In hex, either case.
    pub md5: String,
}

impl PartialEq for Fingerprint {
    fn eq(&self, other: &Self) -> bool {
        self.size == other.size && same_md5(&self.md5, &other.md5)
    }
}

/// Whether the MD5s `md5` and `other`, in hex, are the same, whichever case each is written in:
/// RomM's can be either.
pub fn same_md5(md5: &str, other: &str) -> bool {
    md5.eq_ignore_ascii_case(other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_md5_is_lowercase_hex_and_either_case_matches() {
        let md5 = md5(b"the game");
        assert_eq!(md5, "51fa1db0ec7c4af52d93a6f5d0e86bc5");
        assert!(same_md5(&md5, &md5.to_uppercase()));
        assert!(!same_md5(&md5, &"0".repeat(32)));
    }

    #[test]
    fn fingerprints_are_the_same_whichever_case_their_md5_is_in() {
        let fingerprint = |size, md5: String| Fingerprint { size, md5 };
        let game = fingerprint(8, md5(b"the game"));
        assert_eq!(game, fingerprint(8, md5(b"the game").to_uppercase()));
        assert_ne!(game, fingerprint(9, md5(b"the game")));
        assert_ne!(game, fingerprint(8, md5(b"a hack!!")));
    }

    #[test]
    fn a_file_read_a_piece_at_a_time_has_the_same_md5() {
        let game = vec![7; 100_000];
        assert_eq!(md5_of(game.as_slice()).unwrap(), md5(&game));
    }

    #[test]
    fn a_file_added_a_piece_at_a_time_has_its_size_and_md5() {
        let mut fingerprinter = Fingerprinter::default();
        fingerprinter.add(b"the ");
        fingerprinter.add(b"game");
        assert_eq!(fingerprinter.size(), 8);
        let fingerprint = Fingerprint {
            size: 8,
            md5: md5(b"the game"),
        };
        assert_eq!(fingerprinter.finish(), fingerprint);
    }
}
