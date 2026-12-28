//! The floppy controllers' check (CRC-16/CCITT, from all ones).

pub fn ccitt(data: &[u8]) -> u16 {
    ccitt_from(0xFFFF, data)
}

/// Carries on a check over more bytes.
pub fn ccitt_from(mut crc: u16, data: &[u8]) -> u16 {
    for &b in data {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 };
        }
    }
    crc
}
