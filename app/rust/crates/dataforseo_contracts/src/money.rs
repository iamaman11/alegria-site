//! Exact nonnegative decimal USD conversion shared by DataForSEO endpoints.
pub fn usd_micros(raw: &str) -> Option<u64> {
    if raw.starts_with('-') {
        return None;
    }
    let (mantissa, exponent) = match raw.find(|ch| ch == 'e' || ch == 'E') {
        Some(index) => (&raw[..index], raw[index + 1..].parse::<i32>().ok()?),
        None => (raw, 0),
    };
    if !(-256..=15).contains(&exponent) {
        return None;
    }
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if whole.is_empty()
        || !whole.bytes().all(|byte| byte.is_ascii_digit())
        || !fraction.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let digits = format!("{whole}{fraction}").parse::<u128>().ok()?;
    let decimal_shift = exponent + 6 - i32::try_from(fraction.len()).ok()?;
    let micros = if decimal_shift >= 0 {
        if decimal_shift > 38 {
            return None;
        }
        digits.checked_mul(10_u128.pow(u32::try_from(decimal_shift).ok()?))?
    } else if decimal_shift < -38 {
        u128::from(digits > 0)
    } else {
        let divisor = 10_u128.pow(u32::try_from(-decimal_shift).ok()?);
        digits / divisor + u128::from(digits % divisor != 0)
    };
    u64::try_from(micros).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_decimal_rounds_up_and_refuses_overflow() {
        for (raw, expected) in [
            ("0", 0),
            ("0.06", 60000),
            ("0.000000001", 1),
            ("1.2345671", 1234568),
            ("2e-6", 2),
        ] {
            assert_eq!(usd_micros(raw), Some(expected));
        }
        for raw in ["-1", "1e999", "1e-2147483648", "a", "1.2.3"] {
            assert_eq!(usd_micros(raw), None);
        }
    }
}
