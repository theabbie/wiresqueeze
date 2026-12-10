//! Version byte + canonical unsigned LEB128 original length + arithmetic payload.
use crate::{Error, ErrorKind, Result};

const VERSION: u8 = 2;

pub(crate) fn encode(mut size: u32, payload: &[u8]) -> Vec<u8> {
    let mut data = Vec::with_capacity(6 + payload.len());
    data.push(VERSION);
    loop {
        let byte = (size & 0x7f) as u8;
        size >>= 7;
        data.push(byte | if size == 0 { 0 } else { 0x80 });
        if size == 0 {
            break;
        }
    }
    data.extend_from_slice(payload);
    data
}

pub(crate) fn decode(data: &[u8]) -> Result<(u32, &[u8])> {
    if data.first() != Some(&VERSION) {
        return Err(invalid("unsupported or missing frame version"));
    }
    let mut size = 0u32;
    for index in 0..5 {
        let byte = *data
            .get(index + 1)
            .ok_or_else(|| invalid("truncated original length"))?;
        if index == 4 && byte > 0x0f {
            return Err(invalid("original length exceeds u32"));
        }
        size |= u32::from(byte & 0x7f) << (index * 7);
        if byte & 0x80 == 0 {
            if index > 0 && byte == 0 {
                return Err(invalid("noncanonical original length"));
            }
            let payload = &data[index + 2..];
            if payload.len() < 4 {
                return Err(invalid("truncated arithmetic payload"));
            }
            return Ok((size, payload));
        }
    }
    Err(invalid("unterminated original length"))
}

fn invalid(message: &str) -> Error {
    Error::new(ErrorKind::CorruptData, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_length_boundaries() {
        for (size, expected) in [
            (0, vec![0]),
            (127, vec![0x7f]),
            (128, vec![0x80, 1]),
            (16_383, vec![0xff, 0x7f]),
            (16_384, vec![0x80, 0x80, 1]),
            (2_097_151, vec![0xff, 0xff, 0x7f]),
            (2_097_152, vec![0x80, 0x80, 0x80, 1]),
            (268_435_455, vec![0xff, 0xff, 0xff, 0x7f]),
            (268_435_456, vec![0x80, 0x80, 0x80, 0x80, 1]),
            (u32::MAX, vec![0xff, 0xff, 0xff, 0xff, 0x0f]),
        ] {
            let payload = [0x40, 0, 0, 0, 0];
            let data = encode(size, &payload);
            assert_eq!(data[0], 2);
            assert_eq!(&data[1..1 + expected.len()], expected);
            assert_eq!(data.len(), 1 + expected.len() + payload.len());
            assert_eq!(decode(&data).unwrap(), (size, payload.as_slice()));
        }
    }

    #[test]
    fn rejects_malformed_headers_and_old_format() {
        for data in [
            &b"WSQ1"[..],
            &[],
            &[1, 0, 0, 0, 0, 0],
            &[2],
            &[2, 0x80],
            &[2, 0x80, 0, 0, 0, 0, 0],
            &[2, 0xff, 0xff, 0xff, 0xff, 0x10, 0, 0, 0, 0],
            &[2, 0x80, 0x80, 0x80, 0x80, 0x80, 0, 0, 0, 0],
            &[2, 0, 0, 0, 0],
        ] {
            assert_eq!(decode(data).unwrap_err().kind, ErrorKind::CorruptData);
        }
    }
}
