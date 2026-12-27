//! JSON text exactly as Python's `json` module writes it, and Python's `==` on parsed JSON.
//!
//! The files this tool writes are shared with the Python tool, and Claude reads what it
//! prints, so the text matches `json.dumps` byte for byte: its separators, its key order and
//! its habit of escaping everything outside printable ASCII.

use serde_json::Value;

/// `json.dumps(v, indent=2)`: keys in the order they were added.
pub fn pretty(v: &Value) -> String {
    let mut out = String::new();
    write(&mut out, v, Some(0), false);
    out
}

/// `json.dumps(v, indent=2, sort_keys=True)`.
pub fn pretty_sorted(v: &Value) -> String {
    let mut out = String::new();
    write(&mut out, v, Some(0), true);
    out
}

/// `json.dumps(v)`: one line, with `, ` and `: ` between items.
pub fn compact(v: &Value) -> String {
    let mut out = String::new();
    write(&mut out, v, None, false);
    out
}

/// `json.dumps(s)[1:-1]`: the text of a string as it appears inside JSON.
pub fn escaped(s: &str) -> String {
    let mut out = String::new();
    write_str(&mut out, s);
    out[1..out.len() - 1].to_string()
}

/// `depth` is the nesting level when indenting, or `None` for one line.
fn write(out: &mut String, v: &Value, depth: Option<usize>, sort: bool) {
    let inner = depth.map(|d| d + 1);
    let item_start = |out: &mut String, first: bool| {
        if !first {
            out.push_str(if depth.is_some() { "," } else { ", " });
        }
        new_line(out, inner);
    };
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&number_text(&n.to_string())),
        Value::String(s) => write_str(out, s),
        Value::Array(a) if a.is_empty() => out.push_str("[]"),
        Value::Object(m) if m.is_empty() => out.push_str("{}"),
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                item_start(out, i == 0);
                write(out, x, inner, sort);
            }
            new_line(out, depth);
            out.push(']');
        }
        Value::Object(m) => {
            let mut items: Vec<(&String, &Value)> = m.iter().collect();
            if sort {
                items.sort_by(|a, b| a.0.cmp(b.0)); // by code point, as Python sorts str
            }
            out.push('{');
            for (i, (k, x)) in items.into_iter().enumerate() {
                item_start(out, i == 0);
                write_str(out, k);
                out.push_str(": ");
                write(out, x, inner, sort);
            }
            new_line(out, depth);
            out.push('}');
        }
    }
}

fn new_line(out: &mut String, depth: Option<usize>) {
    if let Some(d) = depth {
        out.push('\n');
        out.push_str(&"  ".repeat(d));
    }
}

/// A string as `json.dumps` writes it with `ensure_ascii` on: only printable ASCII is left
/// as it is, and a character beyond U+FFFF becomes a surrogate pair.
fn write_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ' '..='~' => out.push(c),
            _ => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    out.push('"');
}

/// A number as `json.dumps` writes it after `json.loads` read it.
///
/// Python keeps an integer exactly, whatever its size, and turns anything with a fraction
/// or an exponent into a float, which it writes in its own shortest form: `1.50` comes
/// back as `1.5` and `1E5` as `100000.0`.
fn number_text(text: &str) -> String {
    if !text.contains(['.', 'e', 'E']) {
        return if text == "-0" { "0" } else { text }.to_string();
    }
    match text.parse::<f64>() {
        Ok(x) if x.is_finite() => float_repr(x),
        // Too large for a float. Python writes `Infinity`, which is not JSON, so the
        // number stays as it was written.
        _ => text.to_string(),
    }
}

/// Python's `repr` of a float: the fewest digits that give the same float back, with an
/// exponent only below 0.0001 and from 1e16 up.
fn float_repr(x: f64) -> String {
    let sign = if x.is_sign_negative() { "-" } else { "" };
    if x == 0.0 {
        return format!("{sign}0.0");
    }
    // Rust finds the same shortest digits; only the layout differs.
    let shortest = format!("{:e}", x.abs());
    let (mantissa, exponent) = shortest.split_once('e').unwrap_or((&shortest, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let digits = mantissa.replace('.', "");
    if !(-4..16).contains(&exponent) {
        let fraction = if digits.len() > 1 {
            format!(".{}", &digits[1..])
        } else {
            String::new()
        };
        let direction = if exponent < 0 { '-' } else { '+' };
        return format!(
            "{sign}{}{fraction}e{direction}{:02}",
            &digits[..1],
            exponent.abs()
        );
    }
    if exponent < 0 {
        return format!("{sign}0.{}{digits}", "0".repeat((-exponent - 1) as usize));
    }
    let whole = exponent as usize + 1; // how many digits come before the point
    if digits.len() <= whole {
        format!("{sign}{digits}{}.0", "0".repeat(whole - digits.len()))
    } else {
        format!("{sign}{}.{}", &digits[..whole], &digits[whole..])
    }
}

/// Python's `==` on two values that `json.loads` returned.
///
/// It differs from comparing the JSON text in two ways that matter when a manifest was
/// edited by hand: the order of keys is ignored, and numbers compare by value, so `1`
/// equals `1.0` and, because Python's `True` is the integer 1, also `true`.
pub fn eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| eq(p, q))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, p)| y.get(k).is_some_and(|q| eq(p, q)))
        }
        _ => match (number(a), number(b)) {
            (Some(x), Some(y)) => x == y,
            _ => false,
        },
    }
}

/// A JSON number or boolean as Python sees it: an integer of any size, or a float.
#[derive(Debug, PartialEq)]
enum Num {
    /// Sign and digits, with no leading zeros. Zero is never negative.
    Int(bool, String),
    Float(f64),
}

fn number(v: &Value) -> Option<Num> {
    let text = match v {
        Value::Bool(b) => return Some(Num::Int(false, if *b { "1" } else { "0" }.to_string())),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    if text.contains(['.', 'e', 'E']) {
        let f: f64 = text.parse().ok()?;
        // A float with no fraction equals the integer of the same value, as in Python.
        if f.is_finite() && f.fract() == 0.0 {
            let digits = format!("{:.0}", f.abs());
            return Some(Num::Int(f < 0.0 && digits != "0", digits));
        }
        return Some(Num::Float(f));
    }
    let (negative, digits) = match text.strip_prefix('-') {
        Some(d) => (true, d),
        None => (false, text.as_str()),
    };
    let digits = digits.trim_start_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    Some(Num::Int(negative && digits != "0", digits.to_string()))
}

/// `str.splitlines()`: the lines of a text, split at every line boundary Python knows.
pub fn splitlines(s: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let boundary = matches!(
            c,
            '\n' | '\r'
                | '\u{b}'
                | '\u{c}'
                | '\u{1c}'
                | '\u{1d}'
                | '\u{1e}'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        );
        if !boundary {
            continue;
        }
        lines.push(&s[start..i]);
        start = i + c.len_utf8();
        if c == '\r' && chars.peek().is_some_and(|(_, next)| *next == '\n') {
            chars.next();
            start += 1;
        }
    }
    if start < s.len() {
        lines.push(&s[start..]);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pretty_matches_python() {
        let v = json!({"b": [1, {"x": null}], "a": {}, "c": [], "d": true});
        assert_eq!(
            pretty(&v),
            "{\n  \"b\": [\n    1,\n    {\n      \"x\": null\n    }\n  ],\n  \"a\": {},\n  \"c\": [],\n  \"d\": true\n}"
        );
        assert_eq!(pretty(&json!([])), "[]");
        assert_eq!(pretty(&json!("x")), "\"x\"");
    }

    #[test]
    fn sorted_sorts_keys_at_every_level() {
        let v = json!({"b": {"z": 1, "a": 2}, "a": [{"d": 1, "c": 2}], "B": 0});
        assert_eq!(
            pretty_sorted(&v),
            "{\n  \"B\": 0,\n  \"a\": [\n    {\n      \"c\": 2,\n      \"d\": 1\n    }\n  ],\n  \"b\": {\n    \"a\": 2,\n    \"z\": 1\n  }\n}"
        );
    }

    #[test]
    fn compact_uses_pythons_separators() {
        let v = json!({"a": [1, 2, "x"], "b": {"c": null}});
        assert_eq!(compact(&v), r#"{"a": [1, 2, "x"], "b": {"c": null}}"#);
    }

    #[test]
    fn strings_are_escaped_to_ascii() {
        assert_eq!(escaped("a\"b\\c/d"), r#"a\"b\\c/d"#);
        assert_eq!(
            escaped("\n\r\t\u{8}\u{c}\u{1}\u{1f}"),
            r"\n\r\t\b\f\u0001\u001f"
        );
        assert_eq!(escaped("caf\u{e9} \u{7f}"), r"caf\u00e9 \u007f");
        assert_eq!(escaped("\u{1f600}"), r"\ud83d\ude00");
        assert_eq!(escaped("C:\\Users\\me"), r"C:\\Users\\me");
        assert_eq!(escaped(""), "");
    }

    #[test]
    fn numbers_are_written_as_python_writes_them() {
        let v: Value =
            serde_json::from_str("[1, -7, 12345678901234567890123, -0, 1.50, 1E5, 1e400]").unwrap();
        assert_eq!(
            compact(&v),
            "[1, -7, 12345678901234567890123, 0, 1.5, 100000.0, 1e+400]"
        );
    }

    #[test]
    fn floats_are_written_as_pythons_repr() {
        // (the float as JSON text, `repr(float(text))` from Python 3.12)
        for (text, repr) in PYTHON_FLOATS {
            assert_eq!(number_text(text), *repr, "{text}");
        }
    }

    const PYTHON_FLOATS: &[(&str, &str)] = &[
        ("0.0", "0.0"),
        ("-0.0", "-0.0"),
        ("0e0", "0.0"),
        ("-0E5", "-0.0"),
        ("1.0", "1.0"),
        ("-1.0", "-1.0"),
        ("1.50", "1.5"),
        ("0.1", "0.1"),
        ("0.5", "0.5"),
        ("2.5", "2.5"),
        ("3.14159", "3.14159"),
        ("100.0", "100.0"),
        ("1e2", "100.0"),
        ("1E5", "100000.0"),
        ("1e+5", "100000.0"),
        ("123456.789", "123456.789"),
        ("0.001", "0.001"),
        ("0.0001", "0.0001"),
        ("0.00001", "1e-05"),
        ("1e-4", "0.0001"),
        ("1e-5", "1e-05"),
        ("1.5e-5", "1.5e-05"),
        ("1e-7", "1e-07"),
        ("1.234e-10", "1.234e-10"),
        ("5e-324", "5e-324"),
        ("2.2250738585072014e-308", "2.2250738585072014e-308"),
        ("1e15", "1000000000000000.0"),
        ("1e16", "1e+16"),
        ("1e17", "1e+17"),
        ("1.5e16", "1.5e+16"),
        ("1e21", "1e+21"),
        ("1e22", "1e+22"),
        ("1e23", "1e+23"),
        ("123456789012345.6", "123456789012345.6"),
        ("1234567890123456.0", "1234567890123456.0"),
        ("12345678901234567.0", "1.2345678901234568e+16"),
        ("123456789012345678.0", "1.2345678901234568e+17"),
        ("9007199254740993.0", "9007199254740992.0"),
        ("0.30000000000000004", "0.30000000000000004"),
        ("1.7976931348623157e308", "1.7976931348623157e+308"),
        ("4.35", "4.35"),
        ("1e100", "1e+100"),
        ("-2.5e-8", "-2.5e-08"),
        ("999999999999999.9", "999999999999999.9"),
        ("9999999999999998.0", "9999999999999998.0"),
        ("99999999999999990.0", "9.999999999999998e+16"),
        ("0.000123", "0.000123"),
        ("0.0000123", "1.23e-05"),
        ("12.0", "12.0"),
        ("1.0e0", "1.0"),
        ("10.0e-1", "1.0"),
        ("0.1e1", "1.0"),
        ("72057594037927945.0", "7.205759403792795e+16"),
        ("1.1e15", "1100000000000000.0"),
        ("1.1e16", "1.1e+16"),
        ("30000.0", "30000.0"),
        ("1e0", "1.0"),
    ];

    #[test]
    fn eq_ignores_key_order_but_not_list_order() {
        assert!(eq(
            &json!({"a": 1, "b": [1, 2]}),
            &json!({"b": [1, 2], "a": 1})
        ));
        assert!(!eq(&json!([1, 2]), &json!([2, 1])));
        assert!(!eq(&json!({"a": 1}), &json!({"a": 1, "b": 2})));
        assert!(!eq(&json!({"a": 1}), &json!({"b": 1})));
    }

    #[test]
    fn eq_compares_numbers_by_value() {
        let parse = |s: &str| serde_json::from_str::<Value>(s).unwrap();
        assert!(eq(&parse("1"), &parse("1.0")));
        assert!(eq(&parse("100"), &parse("1e2")));
        assert!(eq(&parse("-0"), &parse("0")));
        assert!(eq(&parse("0.0"), &parse("-0.0")));
        assert!(eq(&parse("1.5"), &parse("1.50")));
        assert!(eq(&parse("true"), &parse("1")));
        assert!(eq(&parse("false"), &parse("0.0")));
        assert!(eq(
            &parse("123456789012345678901234567890"),
            &parse("123456789012345678901234567890")
        ));
        assert!(!eq(
            &parse("123456789012345678901234567890"),
            &parse("123456789012345678901234567891")
        ));
        assert!(!eq(&parse("1"), &parse("2")));
        assert!(!eq(&parse("1.5"), &parse("1")));
        assert!(!eq(&parse("-1"), &parse("1")));
        assert!(!eq(&parse("1"), &parse("\"1\"")));
        assert!(!eq(&parse("null"), &parse("0")));
        assert!(!eq(&parse("null"), &parse("false")));
    }

    #[test]
    fn splitlines_matches_python() {
        assert_eq!(splitlines("a\nb\r\nc\rd"), ["a", "b", "c", "d"]);
        assert_eq!(splitlines("a\n"), ["a"]);
        assert_eq!(splitlines("a\n\nb"), ["a", "", "b"]);
        assert_eq!(splitlines("\n"), [""]);
        assert_eq!(splitlines(""), Vec::<&str>::new());
        assert_eq!(splitlines("a\u{2028}b\u{85}c\u{c}d"), ["a", "b", "c", "d"]);
    }
}
