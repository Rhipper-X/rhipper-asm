//! The arithmetic of the console's float units, which is not IEEE 754's: the numbers have no
//! infinity and no NaN (the largest exponent is a number like the others), a denormal is zero, a
//! result is cut off and not rounded, and one out of range is the largest number there is.
//!
//! The values are the registers' bits. A 64-bit float holds each of them exactly, and the exact
//! product of two.

/// The largest magnitude.
const LARGEST: u32 = 0x7fff_ffff;
const SIGN: u32 = 0x8000_0000;

/// What an operation gives, and whether the result was cut to the range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Result {
    pub value: u32,
    pub overflow: bool,
    pub underflow: bool,
}

pub(super) fn zero(value: u32) -> bool {
    value & 0x7f80_0000 == 0
}

fn widen(value: u32) -> f64 {
    let sign = u64::from(value >> 31) << 63;
    if zero(value) {
        return f64::from_bits(sign);
    }
    let exponent = u64::from(value >> 23 & 0xff) + 1023 - 127;
    f64::from_bits(sign | exponent << 52 | u64::from(value & 0x7f_ffff) << 29)
}

fn narrow(value: f64) -> Result {
    let bits = value.to_bits();
    let sign = (bits >> 63) as u32 * SIGN;
    let exponent = (bits >> 52 & 0x7ff) as i32 - 1023 + 127;
    let result = |value, overflow, underflow| Result { value, overflow, underflow };
    if value == 0.0 {
        result(sign, false, false)
    } else if exponent > 255 {
        result(sign | LARGEST, true, false)
    } else if exponent <= 0 {
        result(sign, false, true)
    } else {
        result(sign | (exponent as u32) << 23 | (bits >> 29) as u32 & 0x7f_ffff, false, false)
    }
}

pub(super) fn add(a: u32, b: u32) -> Result {
    let (x, y) = (widen(a), widen(b));
    // A number too small to reach the other's last place leaves it as it is, where a 64-bit sum
    // cut off would step below it.
    let far = (a >> 23 & 0xff).abs_diff(b >> 23 & 0xff) > 25;
    if far && !zero(a) && !zero(b) { narrow(if x.abs() > y.abs() { x } else { y }) } else { narrow(x + y) }
}

pub(super) fn sub(a: u32, b: u32) -> Result {
    add(a, b ^ SIGN)
}

pub(super) fn mul(a: u32, b: u32) -> Result {
    narrow(widen(a) * widen(b))
}

/// The quotient; by zero, the largest number with the quotient's sign.
pub(super) fn div(a: u32, b: u32) -> u32 {
    if zero(b) { (a ^ b) & SIGN | LARGEST } else { narrow(widen(a) / widen(b)).value }
}

/// The root of the magnitude.
pub(super) fn sqrt(value: u32) -> u32 {
    narrow(widen(value).abs().sqrt()).value
}

pub(super) fn rsqrt(a: u32, b: u32) -> u32 {
    if zero(b) { (a ^ b) & SIGN | LARGEST } else { narrow(widen(a) / widen(b).abs().sqrt()).value }
}

/// The bits as an integer that orders as the numbers do, both zeros the same.
pub(super) fn ordered(value: u32) -> i64 {
    let magnitude = if zero(value) { 0 } else { i64::from(value & LARGEST) };
    if value & SIGN != 0 { -magnitude } else { magnitude }
}

pub(super) fn max(a: u32, b: u32) -> u32 {
    if pattern(a) >= pattern(b) { a } else { b }
}

pub(super) fn min(a: u32, b: u32) -> u32 {
    if pattern(a) <= pattern(b) { a } else { b }
}

/// The order `max` and `min` see: the bits as sign and magnitude, denormals among them.
fn pattern(value: u32) -> i64 {
    let magnitude = i64::from(value & LARGEST);
    if value & SIGN != 0 { -magnitude - 1 } else { magnitude }
}

/// The integer in `bits`, with `fraction` bits below its point, as a number.
pub(super) fn from_int(bits: u32, fraction: i32) -> u32 {
    narrow(f64::from(bits.cast_signed()) / f64::from(1 << fraction)).value
}

/// The number as an integer with `fraction` bits below its point, held to an integer's range.
pub(super) fn to_int(value: u32, fraction: i32) -> u32 {
    ((widen(value) * f64::from(1 << fraction)) as i32).cast_unsigned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: u32 = 0x3f80_0000;

    #[test]
    fn a_result_is_cut_off_and_stays_in_range() {
        // A third, whose next bit would round it up.
        assert_eq!(div(ONE, 0x4040_0000), 0x3eaa_aaaa);
        assert_eq!(mul(LARGEST, 0x4000_0000), Result { value: LARGEST, overflow: true, underflow: false });
        assert_eq!(mul(0x0080_0000, 0x3f00_0000), Result { value: 0, overflow: false, underflow: true });
        assert_eq!(div(ONE, SIGN), SIGN | LARGEST);
    }

    #[test]
    fn the_largest_exponent_is_a_number() {
        assert_eq!(mul(0x7f80_0000, 0x3f00_0000).value, 0x7f00_0000);
        assert_eq!(add(1, ONE).value, ONE, "a denormal is zero");
        assert_eq!(sub(ONE, 0x0080_0000).value, ONE, "a number out of reach changes nothing");
    }

    #[test]
    fn integers_convert_with_their_point() {
        assert_eq!(from_int(24, 4), 0x3fc0_0000);
        assert_eq!(to_int(0x3fc0_0000, 4), 24);
        assert_eq!(to_int(LARGEST, 0), 0x7fff_ffff);
        assert_eq!(to_int(0xbfc0_0000, 0), (-1i32).cast_unsigned());
    }

    #[test]
    fn the_greater_is_told_by_the_bits() {
        assert_eq!((max(ONE, SIGN | ONE), min(ONE, SIGN | ONE)), (ONE, SIGN | ONE));
        assert_eq!(max(SIGN | ONE, SIGN | 0x4000_0000), SIGN | ONE);
        assert_eq!(ordered(0), ordered(SIGN));
    }
}
