//! The text of numbers and strings (SPEC 10.4).
//!
//! Both backends use this file, so that a program prints the same bytes
//! under the interpreter and as a native executable: the interpreter as part
//! of this crate, the native runtime by including the file. It therefore
//! uses `core` only and writes into a [`Sink`] instead of building strings.

use core::fmt::Write;

/// Something bytes can be appended to.
pub trait Sink {
    fn put(&mut self, bytes: &[u8]);
}

struct Adapter<'a, S: Sink>(&'a mut S);

impl<S: Sink> Write for Adapter<'_, S> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        self.0.put(s.as_bytes());
        Ok(())
    }
}

/// A buffer on the stack, large enough for any number.
struct Small {
    bytes: [u8; 40],
    len: usize,
}

impl Write for Small {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let end = self.len + s.len();
        if end > self.bytes.len() {
            return Err(core::fmt::Error);
        }
        self.bytes[self.len..end].copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

pub fn int(value: i64, out: &mut impl Sink) {
    let mut digits = [0u8; 20];
    let mut at = digits.len();
    let mut rest = value.unsigned_abs();
    loop {
        at -= 1;
        digits[at] = b'0' + (rest % 10) as u8;
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    if value < 0 {
        out.put(b"-");
    }
    out.put(&digits[at..]);
}

/// The shortest decimal that reads back as the same value, always with a
/// fraction or an exponent: `1.0`, `0.1`, `1e21`, `1.5e-7`.
pub fn float(value: f64, out: &mut impl Sink) {
    if value.is_nan() {
        return out.put(b"NaN");
    }
    if value.is_infinite() {
        return out.put(if value > 0.0 { b"inf" } else { b"-inf" });
    }
    if value == 0.0 {
        return out.put(if value.is_sign_negative() {
            b"-0.0"
        } else {
            b"0.0"
        });
    }
    // The standard formatter finds the shortest digits; the layout is ours.
    let mut buf = Small {
        bytes: [0; 40],
        len: 0,
    };
    let _ = write!(buf, "{:e}", value.abs());
    let text = &buf.bytes[..buf.len];
    let split = text.iter().position(|&b| b == b'e').unwrap_or(text.len());
    let (mantissa, exponent) = (&text[..split], &text[(split + 1).min(text.len())..]);
    let mut exp: i32 = 0;
    let mut negative = false;
    for &b in exponent {
        match b {
            b'-' => negative = true,
            b'0'..=b'9' => exp = exp * 10 + i32::from(b - b'0'),
            _ => {}
        }
    }
    if negative {
        exp = -exp;
    }
    let mut digits = [0u8; 20];
    let mut count = 0;
    for &b in mantissa {
        if b.is_ascii_digit() && count < digits.len() {
            digits[count] = b;
            count += 1;
        }
    }
    let digits = &digits[..count];

    if value < 0.0 {
        out.put(b"-");
    }
    if !(-4..16).contains(&exp) {
        out.put(mantissa);
        out.put(b"e");
        int(i64::from(exp), out);
    } else if exp >= 0 {
        let whole = exp as usize + 1;
        for i in 0..whole {
            out.put(&[digits.get(i).copied().unwrap_or(b'0')]);
        }
        out.put(b".");
        if digits.len() > whole {
            out.put(&digits[whole..]);
        } else {
            out.put(b"0");
        }
    } else {
        out.put(b"0.");
        for _ in 0..(-exp - 1) {
            out.put(b"0");
        }
        out.put(digits);
    }
}

/// `value` with exactly `digits` digits after the point.
pub fn fixed(value: f64, digits: usize, out: &mut impl Sink) {
    let _ = write!(Adapter(out), "{value:.digits$}");
}

/// The value of text that is a decimal number; 0 for anything else.
pub fn parse_float(text: &[u8]) -> f64 {
    core::str::from_utf8(text)
        .ok()
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0)
}

/// A string as it is written inside another value: in quotes, with `"`,
/// `\` and control bytes escaped.
pub fn quoted(bytes: &[u8], out: &mut impl Sink) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.put(b"\"");
    let mut plain = 0;
    for (i, &b) in bytes.iter().enumerate() {
        let escape: Option<&[u8]> = match b {
            b'"' => Some(b"\\\""),
            b'\\' => Some(b"\\\\"),
            b'\n' => Some(b"\\n"),
            b'\r' => Some(b"\\r"),
            b'\t' => Some(b"\\t"),
            0 => Some(b"\\0"),
            _ => None,
        };
        let control = b < 0x20 || b == 0x7f;
        if escape.is_none() && !control {
            continue;
        }
        out.put(&bytes[plain..i]);
        plain = i + 1;
        match escape {
            Some(e) => out.put(e),
            None => out.put(&[b'\\', b'x', HEX[(b >> 4) as usize], HEX[(b & 15) as usize]]),
        }
    }
    out.put(&bytes[plain..]);
    out.put(b"\"");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(x: f64) -> String {
        let mut out = Vec::new();
        float(x, &mut out);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn floats_always_show_that_they_are_floats() {
        assert_eq!(f(1.0), "1.0");
        assert_eq!(f(-2.0), "-2.0");
        assert_eq!(f(0.1), "0.1");
        assert_eq!(f(0.0), "0.0");
        assert_eq!(f(-0.0), "-0.0");
        assert_eq!(f(123.456), "123.456");
        assert_eq!(f(1e15), "1000000000000000.0");
        assert_eq!(f(0.0001), "0.0001");
        assert_eq!(f(0.1 + 0.2), "0.30000000000000004");
        assert_eq!(f(f64::MAX), "1.7976931348623157e308");
    }

    #[test]
    fn very_large_and_very_small_floats_use_an_exponent() {
        assert_eq!(f(1e16), "1e16");
        assert_eq!(f(1e21), "1e21");
        assert_eq!(f(1.5e-7), "1.5e-7");
        assert_eq!(f(0.00001), "1e-5");
        assert_eq!(f(-2.5e300), "-2.5e300");
        assert_eq!(f(5e-324), "5e-324");
    }

    #[test]
    fn special_floats_have_names() {
        assert_eq!(f(f64::NAN), "NaN");
        assert_eq!(f(f64::INFINITY), "inf");
        assert_eq!(f(f64::NEG_INFINITY), "-inf");
    }

    #[test]
    fn every_float_reads_back() {
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        for _ in 0..20_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let value = f64::from_bits(x);
            if value.is_finite() {
                let text = f(value);
                assert_eq!(
                    text.parse::<f64>().unwrap().to_bits(),
                    value.to_bits(),
                    "{text}"
                );
                assert!(text.contains('.') || text.contains('e'), "{text}");
            }
        }
    }

    #[test]
    fn integers() {
        let show = |v: i64| {
            let mut out = Vec::new();
            int(v, &mut out);
            String::from_utf8(out).unwrap()
        };
        assert_eq!(show(0), "0");
        assert_eq!(show(-7), "-7");
        assert_eq!(show(i64::MAX), "9223372036854775807");
        assert_eq!(show(i64::MIN), "-9223372036854775808");
    }

    #[test]
    fn fixed_digits() {
        let show = |v: f64, d: usize| {
            let mut out = Vec::new();
            fixed(v, d, &mut out);
            String::from_utf8(out).unwrap()
        };
        assert_eq!(show(2.71875, 2), "2.72");
        assert_eq!(show(2.5, 0), "2");
        assert_eq!(show(-0.5, 3), "-0.500");
        assert_eq!(show(1e21, 1), "1000000000000000000000.0");
    }

    #[test]
    fn quoting() {
        let show = |s: &[u8]| {
            let mut out = Vec::new();
            quoted(s, &mut out);
            out
        };
        assert_eq!(show(b"a"), b"\"a\"");
        assert_eq!(show(b"a\"b\\c"), b"\"a\\\"b\\\\c\"");
        assert_eq!(show(b"\n\t\r\0\x1b\x7f"), b"\"\\n\\t\\r\\0\\x1b\\x7f\"");
        assert_eq!(show("é{}".as_bytes()), "\"é{}\"".as_bytes());
    }
}
