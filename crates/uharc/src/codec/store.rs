//! Method 0x00: stored data (`0x40b4bb`).

use super::DecodeError;

pub fn decode(input: &[u8], out_len: usize) -> Result<Vec<u8>, DecodeError> {
    if input.len() < out_len {
        return Err(DecodeError::InputExhausted);
    }
    Ok(input[..out_len].to_vec())
}
