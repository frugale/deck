//! Reading the JSON line logs of Claude and Codex: a cheap byte test for any spelling of the source,
//! and the target-independent facts of the files that pass it.

use super::filesystem::{signature, Signature};
use super::job::{lock, Job};
use super::sessions::{cwd_fields, gunzip, gzip, translate_jsonl, PathRewrite, GZIP_LIMIT};
use anyhow::{ensure, Result};
use flate2::read::MultiGzDecoder;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, Metadata};
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

const CHUNK: usize = 1024 * 1024;

/// First position from `from` where `hit(byte, next byte)` holds; whole blocks keep it vectorized.
#[inline]
pub(super) fn find(data: &[u8], mut from: usize, hit: impl Fn(u8, u8) -> bool) -> Option<usize> {
    while from + 65 <= data.len() {
        let block = &data[from..from + 65];
        let mut any = false;
        for index in 0..64 {
            any |= hit(block[index], block[index + 1]);
        }
        if any {
            break;
        }
        from += 64;
    }
    (from..data.len()).find(|&index| hit(data[index], data.get(index + 1).copied().unwrap_or(0)))
}

fn hex(digits: Option<&[u8]>) -> Option<u32> {
    digits?.iter().try_fold(0, |value, digit| {
        Some(value * 16 + char::from(*digit).to_digit(16)?)
    })
}

fn ends(data: &[u8], tail: &[u8]) -> bool {
    data.len() >= tail.len() && data[data.len() - tail.len()..].eq_ignore_ascii_case(tail)
}

/// Says whether raw JSON can hold a path that `PathRewrite` would rewrite. It may say yes for a file
/// that does not, never no for one that does: every accepted spelling keeps the folder's name, as is
/// (JSON escaped or not, after `\`, `/` or `~`, in any case) or with some of its letters written as
/// `\uXXXX` or `%XX`.
pub(super) struct Mention {
    name: Vec<u8>,
    // False when only a part of the name can be searched, so its neighbours say nothing.
    whole: bool,
    used: [bool; 128],
}

impl Mention {
    pub(super) fn new(source: &Path) -> Self {
        let full = source.file_name().unwrap_or_default().to_string_lossy();
        let part = full
            .split(|c: char| !c.is_ascii() || c.is_ascii_control() || matches!(c, '"' | '\\' | '/'))
            .max_by_key(|part| part.len())
            .unwrap_or_default();
        let mut used = [false; 128];
        for byte in part.bytes() {
            used[usize::from(byte.to_ascii_lowercase())] = true;
        }
        Self {
            name: part.as_bytes().to_vec(),
            whole: part == full,
            used,
        }
    }

    pub(super) fn hits(&self, data: &[u8]) -> bool {
        let Some(&first) = self.name.first() else {
            return true;
        };
        let first = first | 32;
        let (second, single) = self
            .name
            .get(1)
            .map_or((0, true), |second| (second | 32, false));
        let mut from = 0;
        while let Some(at) = find(data, from, |a, b| {
            ((a | 32 == first) & (single | (b | 32 == second)))
                | ((a == b'\\') & (b == b'u'))
                | (a == b'%')
                | ((a == 0xe2) & (b == 0x84))
        }) {
            if self.at(data, at) {
                return true;
            }
            from = at + 1;
        }
        false
    }

    fn at(&self, data: &[u8], at: usize) -> bool {
        let rest = &data[at..];
        if rest
            .get(..self.name.len())
            .is_some_and(|found| found.eq_ignore_ascii_case(&self.name))
            && (!self.whole || self.bounded(data, at))
        {
            return true;
        }
        let used = |code: u32| {
            u8::try_from(code)
                .is_ok_and(|byte| byte < 128 && self.used[usize::from(byte.to_ascii_lowercase())])
        };
        // The Kelvin sign is the one other character whose lowercase is an ASCII letter.
        let kelvin = self.used[usize::from(b'k')];
        match data[at] {
            b'\\' if rest.get(1) == Some(&b'u') => hex(rest.get(2..6))
                .is_some_and(|code| used(code) || code == 0x25 || kelvin && code == 0x212a),
            b'%' => hex(rest.get(1..3)).is_some_and(|code| used(code) || kelvin && code == 0xe2),
            0xe2 => kelvin && rest.starts_with("\u{212a}".as_bytes()),
            _ => false,
        }
    }

    // A whole folder name follows a separator and ends the path or a part of it.
    fn bounded(&self, data: &[u8], at: usize) -> bool {
        let before = &data[..at];
        let separated = matches!(before.last(), Some(b'/' | b'\\'))
            || [&b"%2f"[..], b"%5c", b"\\u002f", b"\\u005c"]
                .iter()
                .any(|tail| ends(before, tail));
        separated
            && data
                .get(at + self.name.len())
                .is_none_or(|next| matches!(next, b'"' | b'\\' | b'/' | b'%' | b'?' | b'#'))
    }

    // Reads in pieces, so a file that never mentions the source is never held whole.
    fn read(&self, job: &Job, mut input: impl Read, limit: u64) -> Result<bool> {
        let overlap = self.name.len() + 8;
        let mut buffer = vec![0; overlap + CHUNK];
        let (mut filled, mut total) = (0, 0);
        loop {
            job.check()?;
            let size = input.read(&mut buffer[filled..])?;
            if size == 0 {
                return Ok(false);
            }
            total += size as u64;
            ensure!(total <= limit, "compressed transcript is over 1 GiB");
            filled += size;
            if self.hits(&buffer[..filled]) {
                return Ok(true);
            }
            let keep = filled.min(overlap);
            buffer.copy_within(filled - keep..filled, 0);
            filled = keep;
        }
    }
}

/// What one log says about working folders, whatever the target is.
#[derive(Debug, Default)]
pub(super) struct Facts {
    // Each record's own `cwd`, once, in the order they appear.
    pub cwds: Vec<String>,
    // Every `cwd` string at any depth, with how many times it appears.
    pub fields: Vec<(String, usize)>,
}

impl Facts {
    fn read(job: &Job, raw: &[u8]) -> Self {
        let mut facts = Self::default();
        let mut seen = HashSet::new();
        let mut fields = HashMap::<String, usize>::new();
        let cwds = &mut facts.cwds;
        let list = &mut facts.fields;
        cwd_fields(
            raw,
            || job.cancelled(),
            |cwd| {
                if !seen.contains(cwd) {
                    seen.insert(cwd.to_owned());
                    cwds.push(cwd.to_owned());
                }
            },
            |_, cwd| match fields.get(cwd) {
                Some(&index) => list[index].1 += 1,
                None => {
                    fields.insert(cwd.to_owned(), list.len());
                    list.push((cwd.to_owned(), 1));
                }
            },
        );
        facts
    }

    /// How many `cwd` strings the move rewrites.
    pub(super) fn count(&self, rewrite: &PathRewrite) -> usize {
        self.fields
            .iter()
            .filter(|(cwd, _)| rewrite.rewrite(cwd) != *cwd)
            .map(|(_, count)| count)
            .sum()
    }
}

pub(super) struct Log {
    pub signature: Signature,
    // `None` when the file never mentions the source.
    pub facts: Option<Arc<Facts>>,
    // The rewritten file; empty unless `keep` and something changes.
    pub content: Vec<u8>,
}

/// Reads one log. Without `mention` its facts are read whatever it mentions. A check (`keep` false)
/// reuses what an earlier one read at the same signature, or, when the folder listing gives `info`,
/// at the same size and date without opening the file.
pub(super) fn scan(
    job: &Job,
    path: &Path,
    info: Option<&Metadata>,
    compressed: bool,
    rewrite: &PathRewrite,
    mention: Option<&Mention>,
    keep: bool,
) -> Result<Log> {
    job.check()?;
    let empty = |signature, facts| Log {
        signature,
        facts,
        content: Vec::new(),
    };
    let cached = if keep {
        None
    } else {
        lock(&job.cache).logs.get(path).cloned()
    };
    let cached = cached.filter(|(_, facts)| facts.is_some() || mention.is_some());
    if let (Some((old, facts)), Some(info)) = (&cached, info) {
        if old.size == info.len() && info.modified().is_ok_and(|time| time == old.modified) {
            return Ok(empty(old.clone(), facts.clone()));
        }
    }
    let signature = signature(path)?;
    if let Some((old, facts)) = cached {
        if old == signature {
            return Ok(empty(signature, facts));
        }
    }
    if let Some(mention) = mention {
        let file = File::open(path)?;
        let found = if compressed {
            mention.read(job, MultiGzDecoder::new(file), GZIP_LIMIT)?
        } else {
            mention.read(job, file, u64::MAX)?
        };
        if !found {
            lock(&job.cache)
                .logs
                .insert(path.to_owned(), (signature.clone(), None));
            return Ok(empty(signature, None));
        }
    }
    let _memory = job.hold(signature.size);
    let raw = fs::read(path)?;
    let data = if compressed {
        Some(gunzip(&raw)?)
    } else {
        None
    };
    let text = data.as_deref().unwrap_or(&raw);
    let facts = Arc::new(Facts::read(job, text));
    job.check()?;
    let mut content = Vec::new();
    if keep && facts.count(rewrite) > 0 {
        content = translate_jsonl(text, rewrite, |_| {}).0;
        if compressed {
            content = gzip(&raw, &content)?;
        }
    }
    lock(&job.cache)
        .logs
        .insert(path.to_owned(), (signature.clone(), Some(facts.clone())));
    Ok(Log {
        signature,
        facts: Some(facts),
        content,
    })
}
