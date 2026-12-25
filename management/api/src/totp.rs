//! Time-based one-time codes (RFC 6238) with SHA-1, six digits and 30 seconds.

use aws_lc_rs::hmac;

use crate::secrets;

pub const STEP_SECONDS: i64 = 30;
pub const DIGITS: usize = 6;
const MODULUS: u32 = 1_000_000;
/// The clock of a phone may differ by this many steps.
const TOLERANCE: i64 = 1;

/// The code of one time step.
pub fn code(key: &[u8], step: i64) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, key);
    let tag = hmac::sign(&key, &step.to_be_bytes());
    let bytes = tag.as_ref();
    let offset = usize::from(bytes[bytes.len() - 1] & 0xf);
    let number = bytes[offset..offset + 4].iter().fold(0u32, |number, byte| number << 8 | u32::from(*byte)) & 0x7fff_ffff;
    format!("{:0DIGITS$}", number % MODULUS)
}

/// The time step of a code that is valid now and newer than the last accepted one.
pub fn accept(key: &[u8], sent: &str, now: i64, last: i64) -> Option<i64> {
    let current = now / STEP_SECONDS;
    // Comparing digests keeps the timing independent of the expected value.
    let sent = secrets::digest(sent);
    (current - TOLERANCE..=current + TOLERANCE).find(|&step| step > last && secrets::digest(&code(key, step)) == sent)
}

#[cfg(test)]
mod tests {
    use super::code;

    /// RFC 6238, appendix B, the last six of the eight digits.
    #[test]
    fn codes_match_the_standard() {
        let key = b"12345678901234567890";
        let expected = [
            (59, "287082"),
            (1_111_111_109, "081804"),
            (1_111_111_111, "050471"),
            (1_234_567_890, "005924"),
            (2_000_000_000, "279037"),
            (20_000_000_000, "353130"),
        ];
        for (seconds, digits) in expected {
            assert_eq!(code(key, seconds / super::STEP_SECONDS), digits, "{seconds}");
        }
    }
}
