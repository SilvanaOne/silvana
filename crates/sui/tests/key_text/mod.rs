//! Writes the text form of Sui keys without the library under test.

pub const BECH32: u32 = 1;

/// Encodes a secret key as `suiprivkey1...`.
pub fn key_text(secret: &[u8; 32]) -> String {
    encode("suiprivkey", &[&[0], &secret[..]].concat(), BECH32)
}

pub fn encode(prefix: &str, bytes: &[u8], checksum: u32) -> String {
    const LETTERS: &[u8; 32] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
    let (mut bits, mut count, mut data) = (0u32, 0, Vec::new());
    for byte in bytes {
        bits = (bits << 8 | u32::from(*byte)) & 0xffff;
        count += 8;
        while count >= 5 {
            count -= 5;
            data.push((bits >> count) as u8 & 31);
        }
    }
    if count > 0 {
        data.push((bits << (5 - count)) as u8 & 31);
    }

    let mut input: Vec<u8> = prefix.bytes().map(|b| b >> 5).collect();
    input.push(0);
    input.extend(prefix.bytes().map(|b| b & 31));
    input.extend(&data);
    input.extend([0; 6]);
    let mut sum = 1u32;
    for value in input {
        let top = sum >> 25;
        sum = (sum & 0x1ff_ffff) << 5 ^ u32::from(value);
        for (i, step) in [
            0x3b6a57b2u32,
            0x26508e6d,
            0x1ea119fa,
            0x3d4233dd,
            0x2a1462b3,
        ]
        .iter()
        .enumerate()
        {
            if top >> i & 1 == 1 {
                sum ^= step;
            }
        }
    }
    sum ^= checksum;
    data.extend((0..6).map(|i| (sum >> (5 * (5 - i))) as u8 & 31));
    let letters: String = data
        .iter()
        .map(|&value| LETTERS[usize::from(value)] as char)
        .collect();
    format!("{prefix}1{letters}")
}
