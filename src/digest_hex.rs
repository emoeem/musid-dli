//! Lowercase hex of a hash output, std only. Why it exists: the
//! `digest_hex` note next to `pub(crate) mod digest_hex` in `lib.rs`.

/// Two lowercase hex characters per byte, the string `hex::encode` returns
/// for the same bytes.
pub(crate) fn lower(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        hex.push(char::from_digit((byte >> 4).into(), 16).unwrap_or('0'));
        hex.push(char::from_digit((byte & 0x0f).into(), 16).unwrap_or('0'));
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::lower;

    #[test]
    fn lower_is_two_hex_characters_per_byte() {
        assert_eq!(lower(&[]), "");
        assert_eq!(lower(&[0x00]), "00");
        assert_eq!(lower(&[0x0f, 0x10, 0xa5, 0xff]), "0f10a5ff");
    }
}
