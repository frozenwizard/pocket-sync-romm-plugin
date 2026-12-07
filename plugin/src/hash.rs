//! MD5s, as the manifest records them and as downloads are checked against RomM's: one way to write
//! them, and one way to compare them.

use md5::{Digest, Md5};

/// The MD5 of `bytes`, in lowercase hex, as the manifest records it.
pub fn md5(bytes: &[u8]) -> String {
    format!("{:x}", Md5::digest(bytes))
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
}
