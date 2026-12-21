//! Wire encodings shared by federation and the server.

/// Decode one standard Base64 value with RFC 4648 padding.
/// `data-encoding` also accepts concatenated padded blocks. Only the last
/// two positions of a single value may contain padding.
#[must_use]
pub fn decode_base64(value: &str) -> Option<Vec<u8>> {
    let bytes = value.as_bytes();
    if bytes[..bytes.len().saturating_sub(2)].contains(&b'=') {
        return None;
    }
    data_encoding::BASE64.decode(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::decode_base64;

    #[test]
    fn accepts_single_standard_base64_values() {
        for (text, bytes) in [
            ("", &b""[..]),
            ("Zg==", b"f"),
            ("Zm8=", b"fo"),
            ("Zm9v", b"foo"),
            ("+/8=", &[251, 255]),
        ] {
            assert_eq!(decode_base64(text).as_deref(), Some(bytes));
        }
    }

    #[test]
    fn rejects_concatenated_padding_and_malformed_values() {
        for input in [
            "Zg==Zg==", "Zm8=Zm9v", "Zg", "Zg=", "Zg===", "Zh==", "Zm9v\n", "-_8=", "éx",
        ] {
            assert!(decode_base64(input).is_none(), "{input:?}");
        }
    }
}
