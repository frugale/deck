use super::logs::{find, Mention};
use super::sessions::{ascii_json, quote};
use anyhow::{bail, ensure, Result};
use serde_json::{Map, Value};
use std::path::Path;

pub(super) fn translate_json(
    value: &mut Value,
    rewrite: &impl Fn(&str) -> String,
) -> Result<usize> {
    let mut count = 0;
    match value {
        Value::Array(items) => {
            for item in items {
                count += translate_json(item, rewrite)?;
            }
        }
        Value::Object(items) => {
            let mut result = Map::new();
            for (key, item) in items.iter() {
                let mut item = item.clone();
                let new_key = rewrite(key);
                if new_key != *key {
                    ensure!(
                        !items.contains_key(&new_key) && !result.contains_key(&new_key),
                        "path keys collide: {} and {}",
                        repr(key),
                        repr(&new_key)
                    );
                    count += 1;
                }
                count += translate_json(&mut item, rewrite)?;
                result.insert(new_key, item);
            }
            *items = result;
        }
        Value::String(text) => {
            let changed = rewrite(text);
            count = usize::from(changed != *text);
            *text = changed;
        }
        _ => {}
    }
    Ok(count)
}

pub(super) fn repr(value: &str) -> String {
    let quote = if value.contains('\'') && !value.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut result = String::from(quote);
    for ch in value.chars() {
        match ch {
            '\\' => result.push_str("\\\\"),
            '\t' => result.push_str("\\t"),
            '\n' => result.push_str("\\n"),
            '\r' => result.push_str("\\r"),
            ch if ch == quote => {
                result.push('\\');
                result.push(ch);
            }
            ch if ch.is_control() && u32::from(ch) <= 255 => {
                use std::fmt::Write;
                write!(result, "\\x{:02x}", u32::from(ch)).unwrap();
            }
            ch => result.push(ch),
        }
    }
    result.push(quote);
    result
}

// Python's compact JSON uses spaces after separators and retains literal Unicode.
pub(super) fn compact(value: &Value) -> String {
    let json = value.to_string();
    let mut result = String::with_capacity(json.len());
    let (mut quoted, mut escaped) = (false, false);
    for ch in json.chars() {
        result.push(ch);
        if escaped {
            escaped = false;
        } else if quoted && ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            quoted = !quoted;
        } else if !quoted && matches!(ch, ',' | ':') {
            result.push(' ');
        }
    }
    result
}

pub(super) fn translate_value(
    text: &str,
    rewrite: &impl Fn(&str) -> String,
) -> Result<(String, usize)> {
    let changed = rewrite(text);
    if changed != text {
        return Ok((changed, 1));
    }
    if text.trim_start().starts_with(['{', '[', '"']) {
        if let Ok(mut data) = serde_json::from_str(text) {
            let count = translate_json(&mut data, rewrite)?;
            if count > 0 {
                return Ok((compact(&data), count));
            }
        }
    }
    Ok((changed, 0))
}

pub(super) fn json_input(raw: &[u8]) -> Result<Value> {
    let (encoding, bom) = encoding(raw)?;
    Ok(serde_json::from_str(&encoding.decode(&raw[bom..])?)?)
}

#[derive(Clone, Copy)]
enum Encoding {
    Utf8,
    Utf16(bool),
    Utf32(bool),
    Latin1,
    Cp1252,
}

const CP1252: &str = "€\u{81}‚ƒ„…†‡ˆ‰Š‹Œ\u{8d}Ž\u{8f}\u{90}‘’“”•–—˜™š›œ\u{9d}žŸ";

impl Encoding {
    fn decode(self, raw: &[u8]) -> Result<String> {
        Ok(match self {
            Self::Utf8 => std::str::from_utf8(raw)?.to_owned(),
            Self::Utf16(little) => {
                ensure!(raw.len() % 2 == 0, "incomplete UTF-16 input");
                let units: Vec<_> = raw
                    .chunks_exact(2)
                    .map(|b| {
                        let b = [b[0], b[1]];
                        if little {
                            u16::from_le_bytes(b)
                        } else {
                            u16::from_be_bytes(b)
                        }
                    })
                    .collect();
                String::from_utf16(&units)?
            }
            Self::Utf32(little) => {
                ensure!(raw.len() % 4 == 0, "incomplete UTF-32 input");
                raw.chunks_exact(4)
                    .map(|b| {
                        let b = b.try_into().unwrap();
                        let code = if little {
                            u32::from_le_bytes(b)
                        } else {
                            u32::from_be_bytes(b)
                        };
                        char::from_u32(code).ok_or_else(|| anyhow::anyhow!("invalid UTF-32 input"))
                    })
                    .collect::<Result<_>>()?
            }
            Self::Latin1 => raw.iter().copied().map(char::from).collect(),
            Self::Cp1252 => raw
                .iter()
                .map(|&b| {
                    let ch = if (128..160).contains(&b) {
                        CP1252.chars().nth(usize::from(b - 128)).unwrap()
                    } else {
                        char::from(b)
                    };
                    ensure!(
                        !matches!(b, 129 | 141 | 143 | 144 | 157),
                        "invalid Windows-1252 input"
                    );
                    Ok(ch)
                })
                .collect::<Result<_>>()?,
        })
    }

    fn encode(self, text: &str) -> Result<Vec<u8>> {
        Ok(match self {
            Self::Utf8 => text.as_bytes().to_vec(),
            Self::Utf16(little) => text
                .encode_utf16()
                .flat_map(|u| {
                    if little {
                        u.to_le_bytes()
                    } else {
                        u.to_be_bytes()
                    }
                })
                .collect(),
            Self::Utf32(little) => text
                .chars()
                .flat_map(|ch| {
                    let u = u32::from(ch);
                    if little {
                        u.to_le_bytes()
                    } else {
                        u.to_be_bytes()
                    }
                })
                .collect(),
            Self::Latin1 | Self::Cp1252 => text
                .chars()
                .map(|ch| {
                    if matches!(self, Self::Cp1252) {
                        if let Some(i) = CP1252.chars().position(|c| c == ch) {
                            ensure!(
                                !ch.is_control(),
                                "character is unavailable in the original encoding"
                            );
                            return Ok(128 + i as u8);
                        }
                        ensure!(
                            !(128..160).contains(&u32::from(ch)),
                            "character is unavailable in the original encoding"
                        );
                    }
                    Ok(u8::try_from(u32::from(ch))?)
                })
                .collect::<Result<_>>()?,
        })
    }
}

fn encoding(raw: &[u8]) -> Result<(Encoding, usize)> {
    use Encoding::*;
    for (prefix, kind) in [
        (&b"\xff\xfe\0\0"[..], Utf32(true)),
        (&b"\0\0\xfe\xff"[..], Utf32(false)),
        (&b"\xef\xbb\xbf"[..], Utf8),
        (&b"\xff\xfe"[..], Utf16(true)),
        (&b"\xfe\xff"[..], Utf16(false)),
    ] {
        if raw.starts_with(prefix) {
            return Ok((kind, prefix.len()));
        }
    }
    if raw.iter().take(256).any(|b| *b == 0) {
        let printable = |ch: char| !ch.is_control() || matches!(ch, '\t' | '\r' | '\n');
        for kind in [Utf32(true), Utf32(false)] {
            let size = raw.len().min(256) / 4 * 4;
            if kind
                .decode(&raw[..size])
                .is_ok_and(|s| !s.is_empty() && s.chars().all(|ch| ch.is_ascii() && printable(ch)))
            {
                return Ok((kind, 0));
            }
        }
        let mut nuls = [0, 0];
        for (i, b) in raw.iter().take(4096).enumerate() {
            nuls[i % 2] += usize::from(*b == 0);
        }
        for (i, kind) in [(1, Utf16(true)), (0, Utf16(false))] {
            if nuls[i] > 2 * nuls[1 - i] && kind.decode(raw).is_ok_and(|s| s.chars().all(printable))
            {
                return Ok((kind, 0));
            }
        }
        bail!("binary content");
    }
    let prefix = String::from_utf8_lossy(&raw[..raw.len().min(256)]).to_ascii_lowercase();
    if let Some((_, tail)) = prefix
        .trim_start()
        .strip_prefix("<?xml")
        .and_then(|s| s.split('>').next()?.split_once("encoding="))
    {
        let name = tail
            .trim_start_matches(['\'', '"'])
            .split(['\'', '"'])
            .next()
            .unwrap();
        return Ok((
            match name {
                "utf-8" | "utf8" | "us-ascii" | "ascii" => Utf8,
                "windows-1252" | "cp1252" => Cp1252,
                "iso-8859-1" | "latin-1" => Latin1,
                _ => bail!("unsupported XML encoding: {name}"),
            },
            0,
        ));
    }
    Ok((
        if std::str::from_utf8(raw).is_ok() {
            Utf8
        } else {
            Cp1252
        },
        0,
    ))
}

pub(super) fn rewrite_encoded(
    raw: &[u8],
    transform: impl FnOnce(&str) -> Result<(String, usize)>,
) -> Result<(Vec<u8>, usize)> {
    let (kind, bom) = encoding(raw)?;
    let (text, count) = transform(&kind.decode(&raw[bom..])?)?;
    if count == 0 {
        return Ok((raw.to_vec(), count));
    }
    let mut output = raw[..bom].to_vec();
    output.extend(kind.encode(&text)?);
    Ok((output, count))
}

pub(super) fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub(super) struct SavedPaths {
    forms: Vec<(String, String, Option<usize>)>,
    pub overlap: usize,
    // The longest piece of the folder name that no form escapes.
    needle: Vec<u8>,
    escapes: Mention,
}

impl SavedPaths {
    pub(super) fn new(source: &Path, target: &Path, escape: bool) -> Self {
        let old = source.to_string_lossy();
        let new = target.to_string_lossy();
        let windows = old.as_bytes().get(1) == Some(&b':') || old.starts_with("\\\\");
        let old_slash = old.replace('\\', "/");
        let new_slash = new.replace('\\', "/");
        let mut forms = vec![
            (old.into_owned(), new.into_owned()),
            (old_slash.clone(), new_slash.clone()),
        ];
        if windows {
            for sep in ["\\", "\\\\"] {
                forms.push((old_slash.replace('/', sep), new_slash.replace('/', sep)));
            }
        }
        let prefix = if windows { "file:///" } else { "file://" };
        for colon in [true, false] {
            let left = quote(&old_slash, colon);
            let right = quote(&new_slash, colon);
            forms.push((format!("{prefix}{left}"), format!("{prefix}{right}")));
            if windows && !colon {
                forms.push((left, right));
            }
        }
        forms.push((
            format!("{prefix}{old_slash}"),
            format!("{prefix}{new_slash}"),
        ));
        for (left, right) in forms.clone() {
            for ascii in [false, true] {
                let left = json_form(&left, ascii);
                let right = json_form(&right, ascii);
                forms.push((left.replace('/', "\\/"), right.replace('/', "\\/")));
                forms.push((left, right));
            }
            if left.contains('%') {
                forms.push((lower_escapes(&left), lower_escapes(&right)));
            }
        }
        let mut forms: Vec<_> = forms
            .into_iter()
            .map(|(left, right)| {
                let (left, right) = if escape {
                    (xml_escape(&left), xml_escape(&right))
                } else {
                    (left, right)
                };
                let drive = left.strip_prefix("file:").map_or(0, |tail| {
                    5 + tail
                        .bytes()
                        .take_while(|b| matches!(b, b'/' | b'\\'))
                        .count()
                });
                let offset = left
                    .as_bytes()
                    .get(drive)
                    .filter(|b| b.is_ascii_alphabetic())
                    .and_then(|_| left.get(drive + 1..))
                    .filter(|tail| {
                        tail.starts_with(':')
                            || tail.get(..3).is_some_and(|s| s.eq_ignore_ascii_case("%3a"))
                    })
                    .map(|_| drive);
                (left, right, offset)
            })
            .collect();
        forms.sort_by_key(|(left, _, _)| std::cmp::Reverse(left.len()));
        let overlap = forms.first().map_or(0, |(left, _, _)| left.len() * 4 + 16);
        let needle = source
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .split(|c: char| !c.is_ascii_alphanumeric() && !"-._~".contains(c))
            .max_by_key(|part| part.len())
            .unwrap_or_default()
            .as_bytes()
            .to_vec();
        Self {
            forms,
            overlap,
            escapes: Mention::new(source),
            needle,
        }
    }

    pub(super) fn rewrite(&self, value: &str) -> (String, usize) {
        let mut output = String::new();
        let (mut next, mut count) = (0, 0);
        let mut previous = None;
        for (i, ch) in value.char_indices() {
            let boundary = previous.is_none_or(|p: char| {
                !p.is_alphanumeric() && !matches!(p, '_' | '.' | '/' | '\\' | '%')
            });
            previous = Some(ch);
            if i < next || !boundary {
                continue;
            }
            for (old, new, drive) in &self.forms {
                let Some(prefix) = value.get(i..i + old.len()) else {
                    continue;
                };
                let matches = match drive {
                    Some(d) => prefix.as_bytes().get(*d).is_some_and(|b| {
                        b.eq_ignore_ascii_case(&old.as_bytes()[*d])
                            && prefix.as_bytes()[..*d] == old.as_bytes()[..*d]
                            && prefix.as_bytes()[d + 1..] == old.as_bytes()[d + 1..]
                    }),
                    None => prefix == old,
                };
                let tail = &value[i + old.len()..];
                if !matches || !end_boundary(tail) {
                    continue;
                }
                output.push_str(&value[next..i]);
                if let Some(d) = drive.filter(|d| {
                    prefix.as_bytes()[*d].is_ascii_lowercase()
                        && new.as_bytes().get(*d).is_some_and(u8::is_ascii_alphabetic)
                }) {
                    output.push_str(&new[..d]);
                    output.push(char::from(new.as_bytes()[d].to_ascii_lowercase()));
                    output.push_str(&new[d + 1..]);
                } else {
                    output.push_str(new);
                }
                next = i + old.len();
                count += 1;
                break;
            }
        }
        output.push_str(&value[next..]);
        (output, count)
    }

    // The needle in UTF-8, UTF-16 or UTF-32: the zero bytes of the wide ones are passed over.
    fn spelled(&self, raw: &[u8]) -> bool {
        let Some((&first, rest)) = self.needle.split_first() else {
            return true;
        };
        let mut from = 0;
        while let Some(at) = find(raw, from, |byte, _| byte == first) {
            let mut bytes = raw[at + 1..].iter().filter(|byte| **byte != 0);
            if rest.iter().all(|expected| bytes.next() == Some(expected)) {
                return true;
            }
            from = at + 1;
        }
        false
    }

    /// False when neither the text nor a JSON string in it can hold the source.
    pub(super) fn could_mention(&self, raw: &[u8]) -> bool {
        self.spelled(raw) || raw.windows(2).any(|pair| pair == b"\\u") && self.escapes.hits(raw)
    }

    pub(super) fn mentions(&self, raw: &[u8]) -> bool {
        if !self.spelled(raw) {
            return false;
        }
        self.rewrite(&String::from_utf8_lossy(raw)).1 > 0
            || [raw, raw.get(1..).unwrap_or_default()].iter().any(|bytes| {
                [true, false].into_iter().any(|little| {
                    let units = bytes.chunks_exact(2).map(|b| {
                        if little {
                            u16::from_le_bytes([b[0], b[1]])
                        } else {
                            u16::from_be_bytes([b[0], b[1]])
                        }
                    });
                    let text: String = char::decode_utf16(units)
                        .map(|ch| ch.unwrap_or('\u{fffd}'))
                        .collect();
                    self.rewrite(&text).1 > 0
                })
            })
    }
}

fn end_boundary(tail: &str) -> bool {
    tail.chars().next().is_none_or(|ch| {
        ch.is_whitespace() || ch <= '\x1f' || "/\\\"'<>?#,;][)}\u{fffd}".contains(ch)
    }) || ["%2f", "%2F", "%5c", "%5C"]
        .iter()
        .any(|prefix| tail.starts_with(prefix))
}

fn json_form(value: &str, ascii: bool) -> String {
    let quoted = if ascii {
        ascii_json(value)
    } else {
        serde_json::to_string(value).unwrap()
    };
    quoted[1..quoted.len() - 1].to_owned()
}

fn lower_escapes(input: &str) -> String {
    let mut bytes = input.as_bytes().to_vec();
    for i in 0..bytes.len().saturating_sub(2) {
        if bytes[i] == b'%' && bytes[i + 1..i + 3].iter().all(u8::is_ascii_hexdigit) {
            bytes[i + 1..i + 3].make_ascii_lowercase();
        }
    }
    String::from_utf8(bytes).unwrap()
}
