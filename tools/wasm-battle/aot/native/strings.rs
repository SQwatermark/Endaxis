//! 战斗源码使用的字符串、正则及内部身份键。所有字符串偏移均以 UTF-16 代码单元计。
use super::*;
use crate::heap::Text;

const HEX: &[u8; 16] = b"0123456789ABCDEF";
#[derive(Clone, Copy)]
pub(super) enum Pattern {
    EntryPrefix,
    AbilityEntity,
    Letter,
    Placeholder,
}

fn entry_match(s: &str) -> Option<(&str, &str)> {
    let tail = s.strip_prefix("entries[")?;
    let (number, rest) = tail.split_once(']')?;
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((&s[..s.len() - rest.len()], number))
}

fn entity_number(s: &str) -> Option<&str> {
    let suffix = s.strip_prefix("ability-entity:")?;
    if suffix.is_empty() || suffix.starts_with('0') || !suffix.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(suffix)
}

fn whitespace(c: char) -> bool {
    c == '\u{feff}' || c != '\u{85}' && c.is_whitespace()
}

fn offset(n: f64, len: usize) -> usize {
    let n = n.trunc();
    if n < 0.0 {
        len.saturating_sub(-n as usize)
    } else {
        (n as usize).min(len)
    }
}

// 同一浮点数恰有两个等距的最短十进制表示时，ECMAScript 取末位偶数。
// 仅当 n × 10^places 约分后的分母恰好为 2，才可能处在这样的中点。
fn shortest_decimal(n: f64, mut text: String) -> String {
    let (digits, exponent) = match text.split_once('e') {
        Some((digits, exp)) => (digits, exp.parse::<i32>().unwrap()),
        None => (text.as_str(), 0),
    };
    let last = digits.len() - 1;
    let byte = digits.as_bytes()[last];
    if byte % 2 == 0 {
        return text;
    }
    let places = digits.split_once('.').map_or(0, |(_, s)| s.len() as i32) - exponent;
    let bits = n.to_bits();
    let biased = ((bits >> 52) & 2047) as i32;
    let significand = bits & ((1 << 52) - 1) | ((biased != 0) as u64) << 52;
    let power = biased.max(1) - 1075 + significand.trailing_zeros() as i32;
    if places > 0 && power + places == -1 {
        let mut even = text.clone();
        even.replace_range(last..=last, &((byte - 1) as char).to_string());
        if even.parse::<f64>().ok() == Some(n) {
            text = even;
        }
    }
    text
}

impl Heap {
    fn string_arg(&self, value: V) -> Text {
        if value.is_str() {
            self.text(value)
        } else {
            Text::Dynamic(self.string(value).into())
        }
    }

    pub(super) fn string_call(&self, receiver: V, name: &str, args: &[V]) -> R {
        let text = self.string_arg(receiver);
        let a = arg(args, 0);
        let b = arg(args, 1);
        match name {
            "startsWith" => {
                let prefix = self.string_arg(a);
                if b == V::U {
                    Ok(V::bool(text.starts_with(prefix.as_ref())))
                } else {
                    let mut chars = text.encode_utf16().skip(self.num(b) as usize);
                    Ok(V::bool(
                        prefix.encode_utf16().all(|p| chars.next() == Some(p)),
                    ))
                }
            }
            "trim" => Ok(self.str(text.trim_matches(whitespace))),
            "charCodeAt" => {
                let i = self.num(a);
                let pos = if i.is_nan() { 0.0 } else { i.trunc() };
                let code = if pos < 0.0 {
                    None
                } else if text.is_ascii() {
                    text.as_bytes().get(pos as usize).map(|&v| v as u16)
                } else {
                    text.encode_utf16().nth(pos as usize)
                };
                Ok(V::num(code.map_or(f64::NAN, |v| v as f64)))
            }
            "slice" => {
                let ascii = text.is_ascii();
                let len = if ascii {
                    text.len()
                } else {
                    text.encode_utf16().count()
                };
                let start = offset(self.num(a), len);
                let end = if b == V::U {
                    len
                } else {
                    offset(self.num(b), len)
                };
                if start >= end {
                    return Ok(self.str(""));
                }
                if ascii {
                    Ok(self.str(&text[start..end]))
                } else {
                    let units: Vec<_> = text.encode_utf16().skip(start).take(end - start).collect();
                    Ok(self.str(&String::from_utf16_lossy(&units)))
                }
            }
            "split" => {
                let limit = if b == V::U {
                    u32::MAX as usize
                } else {
                    self.num(b).trunc().rem_euclid(4294967296.0) as usize
                };
                if limit == 0 {
                    return Ok(self.array(Vec::new()));
                }
                if a == V::U {
                    return Ok(self.array(vec![receiver]));
                }
                let delimiter = self.string_arg(a);
                let parts = if delimiter.is_empty() {
                    text.encode_utf16()
                        .take(limit)
                        .map(|v| self.str(&String::from_utf16_lossy(&[v])))
                        .collect()
                } else {
                    text.split(delimiter.as_ref())
                        .take(limit)
                        .map(|item| self.str(item))
                        .collect()
                };
                Ok(self.array(parts))
            }
            "replace" => {
                if !a.is_ref()
                    || !matches!(self.pattern(a), Some(Pattern::EntryPrefix))
                    || !self.is_function(b)
                {
                    return Err(self.error("Unsupported string replacement"));
                }
                let Some((matched, index)) = entry_match(&text) else {
                    return Ok(receiver);
                };
                let replacement = self.call(
                    b,
                    V::U,
                    &[self.str(matched), self.str(index), V::num(0.0), receiver],
                )?;
                let mut result = self.string(replacement);
                result.push_str(&text[matched.len()..]);
                Ok(self.str(&result))
            }
            _ => Err(self.error(&format!("Unsupported String.{name}"))),
        }
    }

    fn pattern(&self, regex: V) -> Option<Pattern> {
        self.read(regex, |d| match d {
            Data::Regex(pattern) => Some(*pattern),
            _ => None,
        })
    }

    // 只支持打包入口实际包含的字面量，新表达式须明确实现其匹配及捕获规则。
    pub(super) fn regexp_call(&self, receiver: V, name: &str, args: &[V]) -> R {
        let input = arg(args, 0);
        let s = self.string_arg(input);
        match (self.pattern(receiver), name) {
            (Some(Pattern::AbilityEntity), "exec") => Ok(match entity_number(&s) {
                Some(number) => self.array(vec![self.str(&s), self.str(number)]),
                None => V::NULL,
            }),
            (Some(Pattern::AbilityEntity), "test") => Ok(V::bool(entity_number(&s).is_some())),
            (Some(Pattern::Letter), "test") => Ok(V::bool(
                s.chars()
                    .any(|c| c == '_' || crate::generated::unicode_letter(c)),
            )),
            (Some(Pattern::Placeholder), "test") => {
                let first = s.split([':', '/']).next().unwrap_or_default();
                Ok(V::bool(
                    first.eq_ignore_ascii_case("unknown")
                        || first.eq_ignore_ascii_case("unresolved"),
                ))
            }
            _ => Err(self.error(&format!("Unsupported RegExp.{name}"))),
        }
    }

    pub(super) fn encode_uri_component(&self, v: V) -> V {
        let text = self.string_arg(v);
        let mut result = String::with_capacity(text.len());
        for b in text.bytes() {
            if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
                result.push(b as char);
            } else {
                result.push('%');
                result.push(HEX[(b >> 4) as usize] as char);
                result.push(HEX[(b & 15) as usize] as char);
            }
        }
        self.str(&result)
    }

    pub(super) fn number_text(&self, n: f64) -> String {
        if n.is_nan() {
            return "NaN".into();
        }
        if n.is_infinite() {
            return if n > 0.0 {
                "Infinity".into()
            } else {
                "-Infinity".into()
            };
        }
        if n.abs() < 9007199254740992.0 && n.trunc() == n {
            // 整数索引是最常见情形，包括 +0 和 -0。
            return (n as i64).to_string();
        }
        let a = n.abs();
        if (1e-6..1e21).contains(&a) {
            shortest_decimal(n, n.to_string())
        } else if a < 1e-6 {
            shortest_decimal(n, format!("{n:e}"))
        } else {
            format!("{n:e}").replace('e', "e+")
        }
    }

    pub(super) fn json_stringify(&self, v: V) -> R {
        if self.json_omitted(v) {
            return Ok(V::U);
        }
        let mut out = String::new();
        self.json_write(v, &mut out, &mut Vec::new())?;
        Ok(self.str(&out))
    }

    fn json_omitted(&self, v: V) -> bool {
        v == V::U
            || v == V::HOLE
            || v.is_ref() && (self.is_function(v) || self.read(v, |d| matches!(d, Data::Symbol)))
    }

    fn json_write(&self, v: V, out: &mut String, path: &mut Vec<V>) -> Result<(), V> {
        match v {
            V::T => out.push_str("true"),
            V::F => out.push_str("false"),
            V::NULL => out.push_str("null"),
            _ if v.is_str() => quote(out, &self.text(v)),
            _ if v.is_num() => {
                let n = v.number();
                if n.is_finite() {
                    out.push_str(&self.number_text(n));
                } else {
                    out.push_str("null");
                }
            }
            _ if self.json_omitted(v) => out.push_str("null"),
            _ => {
                if path.contains(&v) {
                    return Err(self.error("Circular JSON value"));
                }
                path.push(v);
                if self.collection_name(v) == "Array" {
                    out.push('[');
                    for (i, item) in self.array_values(v).into_iter().enumerate() {
                        if i != 0 {
                            out.push(',');
                        }
                        self.json_write(item, out, path)?;
                    }
                    out.push(']');
                } else {
                    out.push('{');
                    let mut first = true;
                    // 沿用堆的可枚举顺序。对象的 undefined 和函数字段省略，数组对应位置写 null。
                    for (key, item) in self.entries(v)? {
                        if !key.is_str() || self.json_omitted(item) {
                            continue;
                        }
                        if !first {
                            out.push(',');
                        }
                        first = false;
                        quote(out, &self.text(key));
                        out.push(':');
                        self.json_write(item, out, path)?;
                    }
                    out.push('}');
                }
                path.pop();
            }
        }
        Ok(())
    }

    pub(super) fn json_parse(&self, v: V) -> R {
        let text = self.string_arg(v);
        let mut reader = Reader {
            heap: self,
            rest: &text,
        };
        let result = reader.read()?;
        reader.skip();
        if !reader.rest.is_empty() {
            return Err(self.error("Unexpected text after JSON value"));
        }
        Ok(result)
    }
}

pub(crate) fn quote(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x00'..='\x1f' => {
                out.push_str("\\u00");
                out.push(char::from_digit(c as u32 >> 4, 16).unwrap());
                out.push(char::from_digit(c as u32 & 15, 16).unwrap());
            }
            _ => out.push(c),
        }
    }
    out.push('"');
}

// 切面恢复时从已有命中键取回派生链。解析失败交给正式代码原有的 catch 处理。
struct Reader<'a> {
    heap: &'a Heap,
    rest: &'a str,
}

impl Reader<'_> {
    fn skip(&mut self) {
        self.rest = self.rest.trim_start_matches([' ', '\t', '\n', '\r']);
    }

    fn take(&mut self, token: &str) -> bool {
        if let Some(s) = self.rest.strip_prefix(token) {
            self.rest = s;
            true
        } else {
            false
        }
    }

    fn invalid(&self) -> V {
        self.heap.error("Invalid JSON value")
    }

    fn read(&mut self) -> R {
        self.skip();
        if self.take("null") {
            return Ok(V::NULL);
        }
        if self.take("true") {
            return Ok(V::T);
        }
        if self.take("false") {
            return Ok(V::F);
        }
        if self.take("[") {
            self.skip();
            let mut entries = Vec::new();
            if !self.take("]") {
                loop {
                    entries.push(self.read()?);
                    self.skip();
                    if self.take("]") {
                        break;
                    }
                    if !self.take(",") {
                        return Err(self.invalid());
                    }
                }
            }
            return Ok(self.heap.array(entries));
        }
        if self.take("{") {
            self.skip();
            let out = self.heap.object(&[]);
            if !self.take("}") {
                loop {
                    self.skip();
                    let key = self.read_string()?;
                    self.skip();
                    if !self.take(":") {
                        return Err(self.invalid());
                    }
                    let item = self.read()?;
                    self.heap.set(out, key, item)?;
                    self.skip();
                    if self.take("}") {
                        break;
                    }
                    if !self.take(",") {
                        return Err(self.invalid());
                    }
                }
            }
            return Ok(out);
        }
        if self.rest.starts_with('"') {
            self.read_string()
        } else {
            self.read_number()
        }
    }

    fn digits(&mut self) -> Result<(), V> {
        let old = self.rest.len();
        self.rest = self.rest.trim_start_matches(|c: char| c.is_ascii_digit());
        if old == self.rest.len() {
            return Err(self.invalid());
        }
        Ok(())
    }

    fn read_number(&mut self) -> R {
        let start = self.rest;
        self.take("-");
        if !self.take("0") {
            self.digits()?;
        }
        if self.take(".") {
            self.digits()?;
        }
        if self.take("e") || self.take("E") {
            if !self.take("+") {
                self.take("-");
            }
            self.digits()?;
        }
        start[..start.len() - self.rest.len()]
            .parse::<f64>()
            .map(V::num)
            .map_err(|_| self.invalid())
    }

    fn hex_unit(&mut self) -> Result<u16, V> {
        let digits = self.rest.get(..4).ok_or_else(|| self.invalid())?;
        if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(self.invalid());
        }
        let unit = u16::from_str_radix(digits, 16).map_err(|_| self.invalid())?;
        self.rest = &self.rest[4..];
        Ok(unit)
    }

    fn read_string(&mut self) -> R {
        if !self.take("\"") {
            return Err(self.invalid());
        }
        let mut out = String::new();
        loop {
            let n = self
                .rest
                .bytes()
                .position(|b| b <= 31 || b == b'"' || b == b'\\')
                .ok_or_else(|| self.invalid())?;
            let run = &self.rest[..n];
            self.rest = &self.rest[n..];
            if self.take("\"") {
                if out.is_empty() {
                    return Ok(self.heap.str(run));
                }
                out.push_str(run);
                return Ok(self.heap.str(&out));
            }
            out.push_str(run);
            if !self.take("\\") {
                return Err(self.invalid());
            }
            let code = self
                .rest
                .as_bytes()
                .first()
                .copied()
                .ok_or_else(|| self.invalid())?;
            if !code.is_ascii() {
                return Err(self.invalid());
            }
            self.rest = &self.rest[1..];
            out.push(match code {
                b'"' | b'\\' | b'/' => code as char,
                b'n' => '\n',
                b'r' => '\r',
                b't' => '\t',
                b'b' => '\x08',
                b'f' => '\x0c',
                b'u' => {
                    let hi = self.hex_unit()?;
                    let point = if (0xd800..=0xdbff).contains(&hi) {
                        if !self.take("\\u") {
                            return Err(self.invalid());
                        }
                        let lo = self.hex_unit()?;
                        if !(0xdc00..=0xdfff).contains(&lo) {
                            return Err(self.invalid());
                        }
                        0x10000 + ((hi as u32 - 0xd800) << 10) + (lo as u32 - 0xdc00)
                    } else {
                        hi as u32
                    };
                    char::from_u32(point).ok_or_else(|| self.invalid())?
                }
                _ => return Err(self.invalid()),
            });
        }
    }
}
