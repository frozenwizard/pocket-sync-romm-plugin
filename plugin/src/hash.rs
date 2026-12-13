//! MD5s, as the manifest records them and as downloads are checked against RomM's: one way to write
//! them, and one way to compare them. With a file's size, an MD5 makes its `Fingerprint`.

use std::io::{self, Read};

use md5::{Digest, Md5};

/// The MD5 of `bytes`, in lowercase hex, as the manifest records it.
pub fn md5(bytes: &[u8]) -> String {
    hex(Md5::new_with_prefix(bytes))
}

/// The MD5 of everything `reader` gives, as `md5` writes it. It's read a piece at a time, so a
/// game read back from the card is never held in memory whole.
pub fn md5_of(mut reader: impl Read) -> io::Result<String> {
    let mut hasher = Md5::new();
    io::copy(&mut reader, &mut hasher)?;
    Ok(hex(hasher))
}

/// The MD5 `hasher` has made, in lowercase hex: the one way an MD5 is written.
fn hex(hasher: Md5) -> String {
    format!("{:x}", hasher.finalize())
}

/// A file's size and MD5: enough to tell whether a file on the card is the one the manifest
/// records, or the one RomM's would make, without comparing their bytes.
#[derive(Clone, Debug, PartialEq)]
pub struct Fingerprint {
    pub size: u64,
    /// In hex, either case.
    pub md5: String,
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
    fn a_file_read_a_piece_at_a_time_has_the_same_md5() {
        let game = vec![7; 100_000];
        assert_eq!(md5_of(game.as_slice()).unwrap(), md5(&game));
    }
}
