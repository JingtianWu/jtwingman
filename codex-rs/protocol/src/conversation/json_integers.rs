//! Preserve large integer tool arguments across JSON consumers with double-precision numbers.

/// Quotes integer literals outside JavaScript's exact integer range, without changing strings,
/// fractions or exponents. The caller still validates the resulting JSON.
pub fn quote_unsafe_integer_literals(input: &str) -> String {
    const MAX_SAFE_INTEGER: &str = "9007199254740991";
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut copied = 0;
    let mut index = 0;
    let mut in_string = false;
    let mut escaped = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if byte == b'"' {
            in_string = true;
        }
        if byte != b'-' && !byte.is_ascii_digit() {
            index += 1;
            continue;
        }

        let start = index;
        index += usize::from(byte == b'-');
        let digits_start = index;
        if bytes.get(index) == Some(&b'0') {
            index += 1;
        } else {
            while bytes.get(index).is_some_and(u8::is_ascii_digit) {
                index += 1;
            }
        }
        if index == digits_start {
            continue;
        }
        let digits_end = index;
        let mut integer = true;
        if bytes.get(index) == Some(&b'.') {
            integer = false;
            index += 1;
            while bytes.get(index).is_some_and(u8::is_ascii_digit) {
                index += 1;
            }
        }
        if matches!(bytes.get(index), Some(b'e' | b'E')) {
            integer = false;
            index += 1;
            if matches!(bytes.get(index), Some(b'+' | b'-')) {
                index += 1;
            }
            while bytes.get(index).is_some_and(u8::is_ascii_digit) {
                index += 1;
            }
        }
        let digits = &input[digits_start..digits_end];
        if integer
            && (digits.len() > MAX_SAFE_INTEGER.len()
                || (digits.len() == MAX_SAFE_INTEGER.len() && digits > MAX_SAFE_INTEGER))
        {
            output.push_str(&input[copied..start]);
            output.push('"');
            output.push_str(&input[start..index]);
            output.push('"');
            copied = index;
        }
    }
    output.push_str(&input[copied..]);
    output
}
