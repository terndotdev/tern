//! URI decoding shared by links the client opens.

/// Undoes percent-encoding. `None` when it leaves something that is not text.
pub fn decode(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut input = text.bytes();
    while let Some(byte) = input.next() {
        if byte == b'%' {
            let high = input.next()?;
            let low = input.next()?;
            let hex = |b: u8| (b as char).to_digit(16);
            bytes.push((hex(high)? * 16 + hex(low)?) as u8);
        } else {
            bytes.push(byte);
        }
    }
    String::from_utf8(bytes).ok()
}
