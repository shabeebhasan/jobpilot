//! Small helpers that reproduce Python's text and number formatting, so the Rust output reads the
//! same as the Python watcher's (reports, logs and the JSON other scripts read).

use serde::Serialize;
use serde_json::Value;

/// `str(value)` in Python: None, True/False, numbers as written, strings as they are.
pub fn py_str(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => "None".into(),
        Some(Value::Bool(b)) => if *b { "True" } else { "False" }.into(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => py_number(n),
        Some(other) => other.to_string(),
    }
}

/// Python prints whole floats as `5.0` and ints as `5`.
pub fn py_number(n: &serde_json::Number) -> String {
    if n.is_f64() {
        let f = n.as_f64().unwrap_or_default();
        if f.fract() == 0.0 && f.abs() < 1e16 {
            format!("{f:.1}")
        } else {
            format!("{f}")
        }
    } else {
        n.to_string()
    }
}

/// `f"{x:g}"` for the values used here.
pub fn fmt_g(x: f64) -> String {
    if x.fract() == 0.0 && x.abs() < 1e16 {
        format!("{}", x as i64)
    } else {
        let s = format!("{x:.6}");
        let s = s.trim_end_matches('0').trim_end_matches('.');
        // six significant digits, like %g
        let digits = s.chars().filter(char::is_ascii_digit).count();
        if digits <= 6 {
            s.to_string()
        } else {
            format!("{}", (x * 1e6).round() / 1e6)
        }
    }
}

/// `round(x, 1)`. Rust's formatter rounds the exact binary value with ties to even, which is
/// what Python's `round` does, so going through it gives the same digits.
pub fn round1(x: f64) -> f64 {
    format!("{x:.1}").parse().unwrap_or(x)
}

/// `round(x)` to a whole number, ties to even.
pub fn round0(x: f64) -> i64 {
    format!("{x:.0}").parse().unwrap_or(x as i64)
}

/// `text[:n]` counted in characters.
pub fn take_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Python's `str.splitlines()` for the line breaks that appear in reports.
pub fn lines(s: &str) -> Vec<&str> {
    s.lines().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_formatting() {
        assert_eq!(fmt_g(30.0), "30");
        assert_eq!(fmt_g(72.4), "72.4");
        assert_eq!(round1(2.25), 2.2);
        assert_eq!(round1(54.95), 55.0);
        assert_eq!(round0(2.5), 2);
        assert_eq!(round0(3.5), 4);
        assert_eq!(round1(0.35), 0.3); // 0.35 is stored a little below .35
        assert_eq!(round1(15.0 / 3.0 * 2.0), 10.0);
        assert_eq!(py_str(Some(&serde_json::json!(5))), "5");
        assert_eq!(py_str(Some(&serde_json::json!(5.0))), "5.0");
        assert_eq!(py_str(None), "None");
        assert_eq!(py_str(Some(&serde_json::json!(true))), "True");
    }
}

/// `json.dumps(value, ensure_ascii=False)`: Python's ", " and ": " separators.
pub fn py_json<T: Serialize>(value: &T) -> String {
    struct PyFormatter;
    impl serde_json::ser::Formatter for PyFormatter {
        fn begin_array_value<W: ?Sized + std::io::Write>(&mut self, w: &mut W, first: bool) -> std::io::Result<()> {
            if first { Ok(()) } else { w.write_all(b", ") }
        }
        fn begin_object_key<W: ?Sized + std::io::Write>(&mut self, w: &mut W, first: bool) -> std::io::Result<()> {
            if first { Ok(()) } else { w.write_all(b", ") }
        }
        fn begin_object_value<W: ?Sized + std::io::Write>(&mut self, w: &mut W) -> std::io::Result<()> {
            w.write_all(b": ")
        }
    }
    let mut out = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut out, PyFormatter);
    value.serialize(&mut ser).expect("serializable");
    String::from_utf8(out).expect("utf8")
}

/// json.dumps's default `ensure_ascii=True`: every non-ASCII character as `\\uXXXX` (UTF-16).
pub fn ascii_only(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for ch in json.chars() {
        if ch.is_ascii() {
            out.push(ch);
        } else {
            let mut buf = [0u16; 2];
            for unit in ch.encode_utf16(&mut buf) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    out
}

/// What bash's `$(...)` keeps of a command's output: trailing newlines dropped.
pub fn trim_nl(s: &str) -> String {
    s.trim_end_matches('\n').to_string()
}

/// `head -c n`: the first n bytes, cut back to a character boundary.
pub fn head_bytes(s: &str, n: usize) -> &str {
    if s.len() <= n {
        return s;
    }
    let mut end = n;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
mod json_tests {
    use super::*;

    #[test]
    fn python_json_and_shell_helpers() {
        assert_eq!(
            py_json(&serde_json::json!({"a": [1, "é"], "b": null})),
            r#"{"a": [1, "é"], "b": null}"#
        );
        assert_eq!(trim_nl("x\n\n"), "x");
        assert_eq!(ascii_only(r#"{"a": "é😀"}"#), r#"{"a": "\u00e9\ud83d\ude00"}"#);
        assert_eq!(head_bytes("aé", 2), "a");
    }
}

/// Python's `str.splitlines()`: every line break Python knows, no trailing empty line.
pub fn splitlines(s: &str) -> Vec<&str> {
    let breaks = [
        '\n', '\r', '\u{0b}', '\u{0c}', '\u{1c}', '\u{1d}', '\u{1e}', '\u{85}', '\u{2028}', '\u{2029}',
    ];
    let mut out = Vec::new();
    let mut start = 0;
    let mut iter = s.char_indices().peekable();
    while let Some((i, ch)) = iter.next() {
        if breaks.contains(&ch) {
            out.push(&s[start..i]);
            let mut end = i + ch.len_utf8();
            if ch == '\r' && iter.peek().is_some_and(|(_, n)| *n == '\n') {
                iter.next();
                end += 1;
            }
            start = end;
        }
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// `s[:n]` in characters.
pub fn first_chars(s: &str, n: usize) -> &str {
    s.char_indices().nth(n).map_or(s, |(i, _)| &s[..i])
}

#[cfg(test)]
mod line_tests {
    use super::*;

    #[test]
    fn python_lines() {
        assert_eq!(splitlines("a\r\nb\rc\n\nd\n"), vec!["a", "b", "c", "", "d"]);
        assert_eq!(splitlines(""), Vec::<&str>::new());
        assert_eq!(first_chars("héllo", 2), "hé");
    }
}

/// Python's `\s` (str.isspace) also covers \x1c-\x1f, which Rust's `\s` leaves out.
pub const PY_SPACE: &str = r"[\s\x1c-\x1f]";

static SPACES: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(&format!("{PY_SPACE}+")).unwrap());
static TAGS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"<[^>]+>").unwrap());

/// `re.sub(r"\s+", " ", s)`.
pub fn squeeze(s: &str) -> String {
    SPACES.replace_all(s, " ").into_owned()
}

/// `re.sub(r"<[^>]+>", rep, s)` (the same with `(?s)`: a class already crosses lines).
pub fn drop_tags(s: &str, rep: &str) -> String {
    TAGS.replace_all(s, rep).into_owned()
}

/// `html.unescape`.
pub fn unescape(s: &str) -> String {
    htmlize::unescape(s).into_owned()
}

/// `re.sub(r"(?is)<(t1|t2...)[^>]*>.*?</\1>", " ", html)`: whole script/style blocks out.
pub fn drop_blocks(html: &str, tags: &[&str]) -> String {
    let lower = html.to_ascii_lowercase();
    let (mut out, mut pos, mut search) = (String::new(), 0, 0);
    while let Some(open) = lower[search..].find('<').map(|i| i + search) {
        let hit = tags.iter().find(|t| lower[open + 1..].starts_with(*t)).and_then(|t| {
            let after = open + 1 + t.len();
            let gt = lower[after..].find('>')? + after + 1;
            let end = format!("</{t}>");
            lower[gt..].find(&end).map(|i| gt + i + end.len())
        });
        match hit {
            Some(close) => {
                out.push_str(&html[pos..open]);
                out.push(' ');
                pos = close;
                search = close;
            }
            None => search = open + 1,
        }
    }
    out.push_str(&html[pos..]);
    out
}

/// `s[a:b]` with Python's character indexes (negative start clamps to 0).
pub fn char_slice(s: &str, start: i64, end: i64) -> &str {
    let n = s.chars().count() as i64;
    let (a, b) = (start.clamp(0, n) as usize, end.clamp(0, n) as usize);
    if a >= b {
        return "";
    }
    let at = |k: usize| s.char_indices().nth(k).map_or(s.len(), |(i, _)| i);
    &s[at(a)..at(b)]
}

/// The character index of a byte offset.
pub fn char_index(s: &str, byte: usize) -> i64 {
    s[..byte].chars().count() as i64
}

/// `json.dumps(value, indent=1)` (ensure_ascii on).
pub fn py_json_indent<T: Serialize>(value: &T) -> String {
    let mut out = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut out, serde_json::ser::PrettyFormatter::with_indent(b" "));
    value.serialize(&mut ser).expect("serializable");
    ascii_only(&String::from_utf8(out).expect("utf8"))
}

/// `template.format(**fields)` in one pass: text put in for one field is never read as another
/// field (a scraped page holding "{job}" stays as it is). Templates write literal braces plainly.
pub fn fill(template: &str, fields: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        match fields.iter().find(|(k, _)| tail[1..].starts_with(k) && tail[1 + k.len()..].starts_with('}')) {
            Some((k, v)) => {
                out.push_str(v);
                rest = &tail[k.len() + 2..];
            }
            None => {
                out.push('{');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// `len(text.split())` with Python's idea of whitespace.
pub fn py_word_count(text: &str) -> usize {
    text.split(|c: char| c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)).filter(|w| !w.is_empty()).count()
}

/// The first 10 hex digits of `hashlib.sha1(text)`.
pub fn sha1_10(text: &str) -> String {
    use sha1::Digest;
    sha1::Sha1::digest(text.as_bytes()).iter().take(5).map(|b| format!("{b:02x}")).collect()
}

/// `difflib.SequenceMatcher(None, a, b).ratio()` (no junk; strings under 200 characters have no
/// popular elements, longer ones drop them as Python's autojunk does).
pub fn sequence_ratio(a: &str, b: &str) -> f64 {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let (la, lb) = (a.len(), b.len());
    if la + lb == 0 {
        return 1.0;
    }
    let mut b2j: std::collections::HashMap<char, Vec<usize>> = std::collections::HashMap::new();
    for (j, c) in b.iter().enumerate() {
        b2j.entry(*c).or_default().push(j);
    }
    if lb >= 200 {
        let ntest = lb / 100 + 1;
        b2j.retain(|_, idx| idx.len() <= ntest);
    }
    let longest = |alo: usize, ahi: usize, blo: usize, bhi: usize| {
        let (mut bi, mut bj, mut bs) = (alo, blo, 0usize);
        let mut j2len: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
        for (i, c) in a.iter().enumerate().take(ahi).skip(alo) {
            let mut next = std::collections::HashMap::new();
            for &j in b2j.get(c).map(Vec::as_slice).unwrap_or(&[]) {
                if j < blo {
                    continue;
                }
                if j >= bhi {
                    break;
                }
                let k = if j > 0 { j2len.get(&(j - 1)).copied().unwrap_or(0) } else { 0 } + 1;
                next.insert(j, k);
                if k > bs {
                    (bi, bj, bs) = (i + 1 - k, j + 1 - k, k);
                }
            }
            j2len = next;
        }
        // no junk elements: the match grows over equal neighbours, popular ones included
        while bi > alo && bj > blo && a[bi - 1] == b[bj - 1] {
            (bi, bj, bs) = (bi - 1, bj - 1, bs + 1);
        }
        while bi + bs < ahi && bj + bs < bhi && a[bi + bs] == b[bj + bs] {
            bs += 1;
        }
        (bi, bj, bs)
    };
    let mut queue = vec![(0, la, 0, lb)];
    let mut matches = 0;
    while let Some((alo, ahi, blo, bhi)) = queue.pop() {
        let (i, j, k) = longest(alo, ahi, blo, bhi);
        if k > 0 {
            matches += k;
            if alo < i && blo < j {
                queue.push((alo, i, blo, j));
            }
            if i + k < ahi && j + k < bhi {
                queue.push((i + k, ahi, j + k, bhi));
            }
        }
    }
    2.0 * matches as f64 / (la + lb) as f64
}
