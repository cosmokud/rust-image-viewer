//! Pure-Rust subtitle engine: encoding detection, SRT/WebVTT/ASS parsing and overlap-aware
//! cue lookup against the frame clock.
//!
//! External subtitles are parsed here instead of handed to `playbin` as a `suburi` (`subparse` +
//! `streamsynchronizer` shifted/starved them against the video clock and a switch rebuilt the
//! pipeline): cues share [`VideoFrame::pts`](super::VideoFrame)'s `stream_time` timeline and a
//! sidecar swap is an in-memory lookup.

#![allow(unused_imports)]

use super::*;

use crate::app_dirs;
use bytes::{Bytes, BytesMut};
use crossbeam_queue::ArrayQueue;
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use image_simd::u16x8;
use parking_lot::Mutex;
use rayon::prelude::*;
use std::cell::Cell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicI8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// One styled run of subtitle text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtitleSpan {
    pub text: String,
    pub italic: bool,
    pub bold: bool,
    pub underline: bool,
    pub color: Option<[u8; 3]>,
}

/// One subtitle cue: a time range plus its styled lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtitleCue {
    pub start: Duration,
    pub end: Duration,
    /// Styled lines, top to bottom. Empty lines are dropped during parsing.
    pub lines: Vec<Vec<SubtitleSpan>>,
    /// The cue asked for the top of the screen (`{\an7}`..`{\an9}`).
    pub top_aligned: bool,
    /// The lines joined with `\n`, for CJK detection and plain-text consumers.
    pub plain_text: String,
}

/// One raw ASS event, in the exact field order Matroska stores it in, so `assrender`'s
/// `ass_process_chunk` can parse it with the track's own `[Events] Format` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssRawEvent {
    pub start: Duration,
    pub end: Duration,
    /// `ReadOrder,Layer,Style,Name,MarginL,MarginR,MarginV,Effect,Text`
    pub payload: String,
}

/// One font file attached to a container, handed to libass before its events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssFontAttachment {
    pub filename: String,
    pub mime_type: String,
    pub data: Vec<u8>,
}

/// Everything `assrender` needs for one ASS/SSA track: its header, raw events and fonts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssTrackPayload {
    pub is_ssa: bool,
    pub header: Vec<u8>,
    pub events: Vec<AssRawEvent>,
    pub fonts: Arc<Vec<AssFontAttachment>>,
}

/// A parsed subtitle file, sorted by start time and indexed for active-cue lookup.
///
/// Lookup binary-searches the sorted starts, then walks backwards while `max_end_prefix`
/// exceeds `time`: the prefix bound skips cue ranges that cannot overlap `time`, but a long
/// early cue overlapping `time` keeps the maximum high, so the walk can reach it in O(N).
#[allow(dead_code)] // The app-side subtitle overlay consumes these next.
#[derive(Debug, Clone, Default)]
pub struct ParsedSubtitleTrack {
    cues: Vec<SubtitleCue>,
    /// `max_end_prefix[i]` is the largest `end` among `cues[0..=i]`.
    max_end_prefix: Vec<Duration>,
    contains_cjk: bool,
    /// Exact-render input for ASS/SSA tracks; `None` for every other format.
    pub ass_payload: Option<Arc<AssTrackPayload>>,
}

#[allow(dead_code)]
impl ParsedSubtitleTrack {
    pub(crate) fn from_cues(cues: Vec<SubtitleCue>) -> Self {
        Self::from_cues_with_ass(cues, None)
    }

    /// Same, keeping the ASS/SSA payload an exact `assrender` overlay can draw.
    pub(crate) fn from_cues_with_ass(
        mut cues: Vec<SubtitleCue>,
        ass_payload: Option<AssTrackPayload>,
    ) -> Self {
        cues.retain(|cue| cue.end > cue.start);
        // Stable sort: cues that start together keep their file order.
        cues.sort_by_key(|cue| cue.start);

        let mut max_end_prefix = Vec::with_capacity(cues.len());
        let mut max_end = Duration::ZERO;
        for cue in &cues {
            max_end = max_end.max(cue.end);
            max_end_prefix.push(max_end);
        }
        let contains_cjk = cues
            .iter()
            .any(|cue| cue.plain_text.chars().any(is_cjk_char));

        Self {
            cues,
            max_end_prefix,
            contains_cjk,
            ass_payload: ass_payload.map(Arc::new),
        }
    }

    /// Every cue covering `time`, in track order (`start <= time < end`).
    pub fn active_cues_at(&self, time: Duration) -> Vec<&SubtitleCue> {
        if self.cues.is_empty() {
            return Vec::new();
        }
        // First index whose start is past `time`: everything active is before it.
        let mut index = self.cues.partition_point(|cue| cue.start <= time);
        let mut active = Vec::new();
        while index > 0 {
            index -= 1;
            // No cue at or before `index` can end after `time` once the prefix maximum does not.
            if self.max_end_prefix[index] <= time {
                break;
            }
            let cue = &self.cues[index];
            if time < cue.end {
                active.push(cue);
            }
        }
        active.reverse();
        active
    }

    /// Whether any cue text needs the CJK font fallback. Precomputed during parsing.
    pub fn contains_cjk(&self) -> bool {
        self.contains_cjk
    }

    pub fn is_empty(&self) -> bool {
        self.cues.is_empty()
    }

    pub fn cue_count(&self) -> usize {
        self.cues.len()
    }
}

/// The CJK blocks `app/window/startup.rs::text_needs_cjk_fonts` also covers; keep these 8 ranges
/// in sync so a track needing those fonts is recognised here.
fn is_cjk_char(ch: char) -> bool {
    let c = ch as u32;
    (0x3400..=0x4DBF).contains(&c) // CJK Unified Ideographs Extension A
        || (0x4E00..=0x9FFF).contains(&c) // CJK Unified Ideographs
        || (0xF900..=0xFAFF).contains(&c) // CJK Compatibility Ideographs
        || (0x3040..=0x309F).contains(&c) // Hiragana
        || (0x30A0..=0x30FF).contains(&c) // Katakana
        || (0x31F0..=0x31FF).contains(&c) // Katakana Phonetic Extensions
        || (0x1100..=0x11FF).contains(&c) // Hangul Jamo
        || (0xAC00..=0xD7AF).contains(&c) // Hangul Syllables
}

/// Windows-1252 for one byte: the `0x80..0x9F` table, Latin-1 above, ASCII below.
fn windows_1252_char(byte: u8) -> char {
    // Undefined entries map to their C1 control, which is what the WHATWG table does.
    const HIGH: [char; 32] = [
        '\u{20AC}', '\u{81}', '\u{201A}', '\u{192}', '\u{201E}', '\u{2026}', '\u{2020}',
        '\u{2021}', '\u{2C6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{8D}', '\u{17D}',
        '\u{8F}', '\u{90}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}',
        '\u{2014}', '\u{2DC}', '\u{2122}', '\u{161}', '\u{203A}', '\u{153}', '\u{9D}', '\u{17E}',
        '\u{178}',
    ];
    match byte {
        0x80..=0x9F => HIGH[(byte - 0x80) as usize],
        _ => byte as char,
    }
}

fn decode_windows_1252(bytes: &[u8]) -> String {
    bytes.iter().map(|&byte| windows_1252_char(byte)).collect()
}

fn decode_utf16(bytes: &[u8], little_endian: bool) -> String {
    let (pairs, _) = bytes.as_chunks::<2>();
    let units: Vec<u16> = pairs
        .iter()
        .map(|pair| {
            if little_endian {
                u16::from_le_bytes(*pair)
            } else {
                u16::from_be_bytes(*pair)
            }
        })
        .collect();
    String::from_utf16_lossy(&units)
}

fn decode_utf32(bytes: &[u8], little_endian: bool) -> String {
    let (quads, _) = bytes.as_chunks::<4>();
    quads
        .iter()
        .map(|quad| {
            let value = if little_endian {
                u32::from_le_bytes(*quad)
            } else {
                u32::from_be_bytes(*quad)
            };
            char::from_u32(value).unwrap_or('\u{FFFD}')
        })
        .collect()
}

/// BOM-less UTF-16: only when the alternating NUL pattern of the prefix is unambiguous and
/// the decoded text really is text. Anything else falls through to UTF-8 / Windows-1252.
fn decode_bomless_utf16(bytes: &[u8]) -> Option<String> {
    const PREFIX: usize = 512;
    let prefix = &bytes[..bytes.len().min(PREFIX) & !1];
    if prefix.len() < 8 {
        return None;
    }
    let pairs = prefix.len() / 2;
    let even_nuls = prefix.iter().step_by(2).filter(|byte| **byte == 0).count();
    let odd_nuls = prefix
        .iter()
        .skip(1)
        .step_by(2)
        .filter(|byte| **byte == 0)
        .count();
    // ASCII-heavy UTF-16 has a NUL in every other byte, on one side only.
    let little_endian = if odd_nuls * 2 >= pairs && even_nuls == 0 {
        true
    } else if even_nuls * 2 >= pairs && odd_nuls == 0 {
        false
    } else {
        return None;
    };
    let decoded = decode_utf16(bytes, little_endian);
    let printable = decoded
        .chars()
        .all(|ch| !ch.is_control() || matches!(ch, '\n' | '\r' | '\t'));
    (printable && !decoded.contains('\u{FFFD}') && !decoded.trim().is_empty()).then_some(decoded)
}

/// Decode subtitle bytes to text from their BOM or their shape, never failing. Real files are
/// UTF-8 (often BOM'd), UTF-16 (usually BOM'd) or a single-byte legacy encoding; Windows-1252
/// is the Latin-1 superset those use, and BOM-less UTF-16 is sniffed before UTF-8/1252.
pub(crate) fn decode_subtitle_bytes(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    // UTF-32 first: its little-endian BOM starts with the UTF-16 one.
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE, 0x00, 0x00]) {
        return decode_utf32(rest, true);
    }
    if let Some(rest) = bytes.strip_prefix(&[0x00, 0x00, 0xFE, 0xFF]) {
        return decode_utf32(rest, false);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return decode_utf16(rest, true);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return decode_utf16(rest, false);
    }
    if let Some(text) = decode_bomless_utf16(bytes) {
        return text;
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(_) => decode_windows_1252(bytes),
    }
}

/// A subtitle timestamp: `[H:]MM:SS` (or `MM:SS`, `SS`) with an optional `.`/`,` fraction scaled
/// by digit count (`.5` = `.50` = half a second, `.500` = 500 ms). Fields are not range-checked
/// (minutes/seconds > 59 accepted) and a fraction past 9 digits is truncated.
fn parse_subtitle_time(token: &str) -> Option<Duration> {
    let token = token.trim();
    if token.is_empty() {
        return None;
    }
    let (whole, fraction) = match token.find(['.', ',']) {
        Some(split) => (&token[..split], Some(&token[split + 1..])),
        None => (token, None),
    };
    let parts: Vec<&str> = whole.split(':').collect();
    let (hours, minutes, seconds) = match parts.as_slice() {
        [seconds] => (0u64, 0u64, seconds.parse::<u64>().ok()?),
        [minutes, seconds] => (
            0,
            minutes.parse::<u64>().ok()?,
            seconds.parse::<u64>().ok()?,
        ),
        [hours, minutes, seconds] => (
            hours.parse::<u64>().ok()?,
            minutes.parse::<u64>().ok()?,
            seconds.parse::<u64>().ok()?,
        ),
        _ => return None,
    };

    let nanos = match fraction {
        None => 0u32,
        Some(fraction) => {
            if fraction.is_empty() || !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            let mut nanos = 0u32;
            for (index, digit) in fraction.bytes().take(9).enumerate() {
                nanos += u32::from(digit - b'0') * 10u32.pow(8 - index as u32);
            }
            nanos
        }
    };

    let total_seconds = hours
        .checked_mul(3600)?
        .checked_add(minutes.checked_mul(60)?)?
        .checked_add(seconds)?;
    Some(Duration::new(total_seconds, nanos))
}

/// `start --> end [metadata]`, shared by SRT and WebVTT.
fn parse_timing_pair(line: &str) -> Option<(Duration, Duration)> {
    let (start, rest) = line.split_once("-->")?;
    let start = parse_subtitle_time(start)?;
    let end = parse_subtitle_time(rest.split_whitespace().next()?)?;
    Some((start, end))
}

#[derive(Debug, Default, Clone, Copy)]
struct SpanStyle {
    italic: bool,
    bold: bool,
    underline: bool,
    color: Option<[u8; 3]>,
}

fn flush_span(spans: &mut Vec<SubtitleSpan>, text: &mut String, style: &SpanStyle) {
    if text.is_empty() {
        return;
    }
    let span = SubtitleSpan {
        text: std::mem::take(text),
        italic: style.italic,
        bold: style.bold,
        underline: style.underline,
        color: style.color,
    };
    if let Some(last) = spans.last_mut() {
        if last.italic == span.italic
            && last.bold == span.bold
            && last.underline == span.underline
            && last.color == span.color
        {
            last.text.push_str(&span.text);
            return;
        }
    }
    spans.push(span);
}

fn parse_subtitle_color(value: &str) -> Option<[u8; 3]> {
    let value = value
        .trim()
        .trim_matches(|ch| ch == '"' || ch == '\'')
        .trim();
    if let Some(hex) = value.strip_prefix('#') {
        let digits: Vec<u8> = hex
            .bytes()
            .filter(|byte| byte.is_ascii_hexdigit())
            .collect();
        let nibble = |byte: u8| (byte as char).to_digit(16).map(|value| value as u8);
        return match digits.len() {
            3 | 4 => Some([
                nibble(digits[0])? * 17,
                nibble(digits[1])? * 17,
                nibble(digits[2])? * 17,
            ]),
            6 | 8 => {
                let high = |index: usize| -> Option<u8> { nibble(digits[index]) };
                Some([
                    high(0)? * 16 + high(1)?,
                    high(2)? * 16 + high(3)?,
                    high(4)? * 16 + high(5)?,
                ])
            }
            _ => None,
        };
    }
    let named = match value.to_ascii_lowercase().as_str() {
        "white" => [255, 255, 255],
        "black" => [0, 0, 0],
        "red" => [255, 0, 0],
        "green" | "lime" => [0, 128, 0],
        "blue" => [0, 0, 255],
        "yellow" => [255, 255, 0],
        "cyan" | "aqua" => [0, 255, 255],
        "magenta" | "fuchsia" => [255, 0, 255],
        "gray" | "grey" | "silver" => [128, 128, 128],
        "orange" => [255, 165, 0],
        "purple" => [128, 0, 128],
        "maroon" => [128, 0, 0],
        "navy" => [0, 0, 128],
        "olive" => [128, 128, 0],
        "teal" => [0, 128, 128],
        _ => return None,
    };
    Some(named)
}

fn html_attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let lower = tag.to_ascii_lowercase();
    let needle = format!("{}=", name.to_ascii_lowercase());
    let position = lower.find(&needle)?;
    let after = tag[position + needle.len()..].trim_start();
    if let Some(rest) = after.strip_prefix('"') {
        return rest.find('"').map(|end| &rest[..end]);
    }
    if let Some(rest) = after.strip_prefix('\'') {
        return rest.find('\'').map(|end| &rest[..end]);
    }
    Some(after.split_whitespace().next().unwrap_or_default())
}

fn apply_html_tag(tag: &str, style: &mut SpanStyle) {
    let tag = tag.trim();
    let (closing, rest) = match tag.strip_prefix('/') {
        Some(rest) => (true, rest.trim_start()),
        None => (false, tag),
    };
    let name = rest
        .split(|ch: char| ch.is_whitespace() || ch == '.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match name.as_str() {
        "i" | "em" => style.italic = !closing,
        "b" | "strong" => style.bold = !closing,
        "u" => style.underline = !closing,
        "font" => {
            if closing {
                style.color = None;
            } else if let Some(color) = html_attribute(rest, "color").and_then(parse_subtitle_color)
            {
                style.color = Some(color);
            }
        }
        // `<c.class>`, `<v Speaker>`, `</v>`: annotations, nothing to style.
        _ => {}
    }
}

/// Apply one `{...}` ASS override block; returns whether it asked for top alignment.
fn apply_ass_overrides(block: &str, style: &mut SpanStyle) -> bool {
    let mut top_aligned = false;
    let mut index = 0usize;
    while let Some(relative) = block[index..].find('\\') {
        let start = index + relative + 1;
        let end = block[start..]
            .find('\\')
            .map(|next| start + next)
            .unwrap_or(block.len());
        let command = block[start..end].trim().to_ascii_lowercase();
        index = end;
        if let Some(value) = command.strip_prefix("an") {
            if value
                .trim()
                .parse::<u8>()
                .is_ok_and(|value| (7..=9).contains(&value))
            {
                top_aligned = true;
            }
            continue;
        }
        let toggle = |prefix: char, flag: &mut bool| {
            if let Some(value) = command.strip_prefix(prefix) {
                let value = value.trim();
                if !value.is_empty() && value.chars().all(|ch| ch.is_ascii_digit()) {
                    *flag = value != "0";
                }
            }
        };
        toggle('i', &mut style.italic);
        toggle('b', &mut style.bold);
        toggle('u', &mut style.underline);
    }
    top_aligned
}

/// Parse one line of SRT/VTT/ASS text into styled spans, stripping tags it does not style.
fn parse_markup_line(line: &str) -> (Vec<SubtitleSpan>, bool) {
    let mut spans = Vec::new();
    let mut style = SpanStyle::default();
    let mut top_aligned = false;
    let mut text = String::new();
    let mut index = 0usize;

    while index < line.len() {
        let rest = &line[index..];
        let ch = rest.chars().next().unwrap_or_default();
        if ch == '<' {
            if let Some(close) = rest[1..].find('>') {
                flush_span(&mut spans, &mut text, &style);
                apply_html_tag(&rest[1..1 + close], &mut style);
                index += 1 + close + 1;
                continue;
            }
        } else if ch == '{' {
            if let Some(close) = rest[1..].find('}') {
                flush_span(&mut spans, &mut text, &style);
                top_aligned |= apply_ass_overrides(&rest[1..1 + close], &mut style);
                index += 1 + close + 1;
                continue;
            }
        }
        text.push(ch);
        index += ch.len_utf8();
    }
    flush_span(&mut spans, &mut text, &style);
    (spans, top_aligned)
}

/// Build a cue from raw text lines, dropping blank lines and degenerate (`end <= start`) ranges.
pub(crate) fn cue_from_text_lines(
    start: Duration,
    end: Duration,
    lines: &[String],
) -> Option<SubtitleCue> {
    if end <= start {
        return None;
    }
    let mut styled_lines = Vec::with_capacity(lines.len());
    let mut top_aligned = false;
    for line in lines {
        let (spans, line_top) = parse_markup_line(line);
        top_aligned |= line_top;
        if spans.iter().any(|span| !span.text.trim().is_empty()) {
            styled_lines.push(spans);
        }
    }
    let plain_text = styled_lines
        .iter()
        .map(|spans| {
            spans
                .iter()
                .map(|span| span.text.as_str())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    Some(SubtitleCue {
        start,
        end,
        lines: styled_lines,
        top_aligned,
        plain_text,
    })
}

fn parse_srt(content: &str) -> Vec<SubtitleCue> {
    let mut cues = Vec::new();
    let mut pending: Option<(Duration, Duration, Vec<String>)> = None;
    let flush = |pending: &mut Option<(Duration, Duration, Vec<String>)>,
                 cues: &mut Vec<SubtitleCue>| {
        if let Some((start, end, lines)) = pending.take() {
            if let Some(cue) = cue_from_text_lines(start, end, &lines) {
                cues.push(cue);
            }
        }
    };

    for raw_line in content.lines() {
        let line = raw_line.trim_end();
        if line.contains("-->") {
            if let Some((start, end)) = parse_timing_pair(line) {
                flush(&mut pending, &mut cues);
                pending = Some((start, end, Vec::new()));
            } else if let Some((_, _, lines)) = pending.as_mut() {
                // A `-->` inside cue text that is not a timing header is just text.
                lines.push(line.to_string());
            }
        } else if line.trim().is_empty() {
            flush(&mut pending, &mut cues);
        } else if let Some((_, _, lines)) = pending.as_mut() {
            // Cue index numbers and anything before the first timing line never reach here.
            lines.push(line.to_string());
        }
    }
    flush(&mut pending, &mut cues);
    cues
}

fn parse_webvtt(content: &str) -> Vec<SubtitleCue> {
    let mut cues = Vec::new();
    for block in content.split("\n\n") {
        let lines: Vec<&str> = block.lines().map(str::trim_end).collect();
        let Some(first) = lines.iter().find(|line| !line.trim().is_empty()) else {
            continue;
        };
        let first = first.trim_start();
        if first.starts_with("WEBVTT")
            || first.starts_with("NOTE")
            || first.starts_with("STYLE")
            || first.starts_with("REGION")
        {
            continue;
        }
        let Some(timing) = lines.iter().position(|line| line.contains("-->")) else {
            continue;
        };
        let Some((start, end)) = parse_timing_pair(lines[timing]) else {
            continue;
        };
        let text_lines: Vec<String> = lines[timing + 1..]
            .iter()
            .map(|line| (*line).to_string())
            .collect();
        if let Some(cue) = cue_from_text_lines(start, end, &text_lines) {
            cues.push(cue);
        }
    }
    cues
}

fn strip_prefix_ignore_case<'a>(line: &'a str, prefix: &str) -> Option<&'a str> {
    line.get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .map(|_| &line[prefix.len()..])
}

/// The display lines of one ASS dialogue text: its `\N`/`\n` line breaks and `\h` spaces
/// resolved, override blocks left in for [`parse_markup_line`] to style.
pub(crate) fn ass_text_lines(text: &str) -> Vec<String> {
    text.replace("\\N", "\n")
        .replace("\\n", "\n")
        .replace("\\h", " ")
        .split('\n')
        .map(str::to_string)
        .collect()
}

/// The `[Events] Format` columns of an ASS/SSA script, by name.
#[derive(Clone)]
struct AssEventFormat {
    fields: Vec<String>,
    start: usize,
    end: usize,
    text: usize,
}

impl AssEventFormat {
    /// The ASS default: `Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text`.
    fn default_ass() -> Self {
        Self::from_fields("Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text")
    }

    fn from_fields(format: &str) -> Self {
        let fields: Vec<String> = format
            .split(',')
            .map(|field| field.trim().to_ascii_lowercase())
            .collect();
        let position = |name: &str| fields.iter().position(|field| field == name);
        Self {
            start: position("start").unwrap_or(1),
            end: position("end").unwrap_or(2),
            text: position("text").unwrap_or(9),
            fields,
        }
    }

    fn column(&self, name: &str) -> Option<usize> {
        self.fields.iter().position(|field| field == name)
    }
}

/// One ASS/SSA script: header through the `[Events] Format:` line, raw events, fallback cues.
struct AssScript {
    header: Vec<u8>,
    events: Vec<AssRawEvent>,
    cues: Vec<SubtitleCue>,
    is_ssa: bool,
}

/// Parse an ASS/SSA script once for both renderers. The header is the text libass needs before
/// any event: every line through the `[Events]` `Format:` line (one is synthesized if a
/// `Dialogue:` arrives without it). Each `Dialogue:` line becomes one [`AssRawEvent`] with a
/// sequential `ReadOrder` in the `ReadOrder,Layer,Style,Name,MarginL,MarginR,MarginV,Effect,Text`
/// layout `ass_process_chunk` expects; `Comment:` lines are dropped.
fn parse_ass_script(content: &str) -> AssScript {
    let mut header = String::new();
    let mut header_done = false;
    let mut in_events = false;
    let mut format: Option<AssEventFormat> = None;
    let mut events = Vec::new();
    let mut cues = Vec::new();
    let mut is_ssa = false;

    for raw_line in content.lines() {
        let line = raw_line.trim_end();
        let trimmed = line.trim();
        let format_rest = in_events
            .then(|| strip_prefix_ignore_case(trimmed, "Format:"))
            .flatten();
        let dialogue_rest = in_events
            .then(|| strip_prefix_ignore_case(trimmed, "Dialogue:"))
            .flatten();
        if !header_done {
            if dialogue_rest.is_some() && format.is_none() {
                // No Format line before the first event: libass needs one to parse chunks.
                header.push_str(
                    "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
                );
                header_done = true;
            } else {
                header.push_str(line);
                header.push('\n');
                if let Some(rest) = format_rest {
                    // The Format line is the last header line: everything after it is events.
                    format = Some(AssEventFormat::from_fields(rest));
                    header_done = true;
                    continue;
                }
            }
        }
        if trimmed.is_empty() || trimmed.starts_with(';') {
            continue;
        }
        if trimmed.starts_with('[') {
            in_events = trimmed.eq_ignore_ascii_case("[Events]");
            is_ssa |= trimmed.eq_ignore_ascii_case("[V4 Styles]");
            continue;
        }
        let Some(rest) = dialogue_rest else {
            continue;
        };
        let format = format.clone().unwrap_or_else(AssEventFormat::default_ass);
        let field_count = format.fields.len().max(format.text + 1);
        let fields: Vec<&str> = rest.splitn(field_count, ',').collect();
        if fields.len() <= format.start.max(format.end).max(format.text) {
            continue;
        }
        let (Some(start), Some(end)) = (
            parse_subtitle_time(fields[format.start]),
            parse_subtitle_time(fields[format.end]),
        ) else {
            continue;
        };
        let field = |name: &str, fallback: &str| -> String {
            format
                .column(name)
                .and_then(|index| fields.get(index))
                .map(|value| value.trim().to_string())
                .unwrap_or_else(|| fallback.to_string())
        };
        let payload = format!(
            "{},{},{},{},{},{},{},{},{}",
            events.len(),
            field("layer", "0"),
            field("style", "Default"),
            field("name", ""),
            field("marginl", "0"),
            field("marginr", "0"),
            field("marginv", "0"),
            field("effect", ""),
            fields[format.text],
        );
        events.push(AssRawEvent {
            start,
            end,
            payload,
        });
        let lines = ass_text_lines(fields[format.text]);
        if let Some(cue) = cue_from_text_lines(start, end, &lines) {
            cues.push(cue);
        }
    }

    // The exact renderer consumes events in time order; ReadOrder keeps its own value.
    events.sort_by_key(|event| event.start);
    AssScript {
        header: header.into_bytes(),
        events,
        cues,
        is_ssa,
    }
}

/// Whether `content` is plausibly text: under 5% replacement/control chars in the first 4096.
fn looks_like_text(content: &str) -> bool {
    let mut total = 0usize;
    let mut bad = 0usize;
    for ch in content.chars().take(4096) {
        total += 1;
        if ch == '\u{FFFD}' || (ch.is_control() && !matches!(ch, '\n' | '\r' | '\t')) {
            bad += 1;
        }
    }
    total > 0 && bad * 20 < total
}

/// What one format parser produced: plain cues, or an ASS script carrying the exact-render payload.
enum ParsedBody {
    Cues(Vec<SubtitleCue>),
    Ass(AssScript),
}

/// Parse subtitle text, using `ext` when it names a format and sniffing otherwise (`WEBVTT`,
/// `[Script Info]`/`[Events]`, else SRT when it looks like text); no valid cue is an error.
pub fn parse_subtitle_str(content: &str, ext: Option<&str>) -> Result<ParsedSubtitleTrack, String> {
    let content = content.replace("\r\n", "\n").replace('\r', "\n");
    let ext = ext.map(|ext| ext.trim_start_matches('.').to_ascii_lowercase());
    let body = match ext.as_deref() {
        Some("srt") => ParsedBody::Cues(parse_srt(&content)),
        Some("vtt") | Some("webvtt") => ParsedBody::Cues(parse_webvtt(&content)),
        Some("ass") | Some("ssa") => ParsedBody::Ass(parse_ass_script(&content)),
        Some(_) | None => {
            let head = content.trim_start_matches('\u{FEFF}').trim_start();
            if head.starts_with("WEBVTT") {
                ParsedBody::Cues(parse_webvtt(&content))
            } else if head.starts_with("[Script Info]") || content.contains("[Events]") {
                ParsedBody::Ass(parse_ass_script(&content))
            } else if looks_like_text(&content) {
                ParsedBody::Cues(parse_srt(&content))
            } else {
                return Err("Unrecognized subtitle format".to_string());
            }
        }
    };
    let (cues, ass_payload) = match body {
        ParsedBody::Cues(cues) => (cues, None),
        ParsedBody::Ass(mut script) => {
            let is_ssa = script.is_ssa || matches!(ext.as_deref(), Some("ssa"));
            let payload = AssTrackPayload {
                is_ssa,
                header: std::mem::take(&mut script.header),
                events: std::mem::take(&mut script.events),
                fonts: Arc::new(Vec::new()),
            };
            (std::mem::take(&mut script.cues), Some(payload))
        }
    };
    if cues.is_empty() {
        return Err("Subtitle file contains no valid cues".to_string());
    }
    Ok(ParsedSubtitleTrack::from_cues_with_ass(cues, ass_payload))
}

/// Parse a subtitle file: bytes decoded by BOM/shape, format from the path extension (or sniffed).
pub fn parse_subtitle_file(path: &Path) -> Result<ParsedSubtitleTrack, String> {
    let bytes = std::fs::read(path)
        .map_err(|err| format!("Failed to read subtitle file {:?}: {}", path, err))?;
    let content = decode_subtitle_bytes(&bytes);
    parse_subtitle_str(
        &content,
        path.extension().and_then(|extension| extension.to_str()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16_bytes(text: &str, little_endian: bool) -> Vec<u8> {
        text.encode_utf16()
            .flat_map(|unit| {
                if little_endian {
                    unit.to_le_bytes()
                } else {
                    unit.to_be_bytes()
                }
            })
            .collect()
    }

    #[test]
    fn decodes_boms_and_plain_utf8() {
        assert_eq!(decode_subtitle_bytes(b"hello"), "hello");
        assert_eq!(decode_subtitle_bytes(b"\xEF\xBB\xBFhello"), "hello");

        let mut little_endian = vec![0xFF, 0xFE];
        little_endian.extend(utf16_bytes("h\u{e9}llo", true));
        assert_eq!(decode_subtitle_bytes(&little_endian), "h\u{e9}llo");

        let mut big_endian = vec![0xFE, 0xFF];
        big_endian.extend(utf16_bytes("h\u{e9}llo", false));
        assert_eq!(decode_subtitle_bytes(&big_endian), "h\u{e9}llo");

        // The UTF-32 LE BOM starts with the UTF-16 LE one: it has to be recognised first.
        let mut utf32 = vec![0xFF, 0xFE, 0x00, 0x00];
        utf32.extend("hi".chars().flat_map(|ch| (ch as u32).to_le_bytes()));
        assert_eq!(decode_subtitle_bytes(&utf32), "hi");
    }

    #[test]
    fn decodes_bomless_utf16_and_windows_1252() {
        assert_eq!(
            decode_subtitle_bytes(&utf16_bytes("plain ascii", true)),
            "plain ascii"
        );
        assert_eq!(
            decode_subtitle_bytes(&utf16_bytes("plain ascii", false)),
            "plain ascii"
        );
        // Smart quotes and an accent are what a legacy single-byte file really carries.
        assert_eq!(
            decode_subtitle_bytes(b"caf\xe9 \x93quoted\x94"),
            "caf\u{e9} \u{201c}quoted\u{201d}"
        );
    }

    #[test]
    fn reads_a_file_with_a_bom() {
        let path =
            std::env::temp_dir().join(format!("riv_subtitle_bom_{}.srt", std::process::id()));
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(b"1\n00:00:00,000 --> 00:00:01,000\nline\n");
        std::fs::write(&path, bytes).expect("written");
        let track = parse_subtitle_file(&path).expect("parsed");
        assert_eq!(track.cue_count(), 1);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn parses_crlf_lf_and_cr_srt_without_a_trailing_blank_line() {
        let cue = "1\r\n00:00:01,000 --> 00:00:02,500\r\nfirst line\r\nsecond line";
        for content in [
            cue.to_string(),
            cue.replace("\r\n", "\n"),
            cue.replace("\r\n", "\r"),
        ] {
            let track = parse_subtitle_str(&content, Some("srt")).expect("parsed");
            assert_eq!(track.cue_count(), 1, "content: {content:?}");
            let active = track.active_cues_at(Duration::from_millis(1_500));
            assert_eq!(active.len(), 1);
            assert_eq!(active[0].plain_text, "first line\nsecond line");
            assert_eq!(active[0].start, Duration::from_secs(1));
            assert_eq!(active[0].end, Duration::from_millis(2_500));
        }
    }

    #[test]
    fn parses_gapped_and_missing_cue_numbers() {
        let content = "7\n00:00:01,000 --> 00:00:02,000\nseven\n\n00:00:03,000 --> 00:00:04,000\nno number\n\n42\n00:00:05,000 --> 00:00:06,000\nforty two\n";
        let track = parse_subtitle_str(content, Some("srt")).expect("parsed");
        assert_eq!(track.cue_count(), 3);
        assert_eq!(
            track.active_cues_at(Duration::from_millis(3_500))[0].plain_text,
            "no number"
        );
    }

    #[test]
    fn parses_flexible_srt_timestamps() {
        // Dot separator, tenths/hundredths fraction digits and the short MM:SS form.
        let content = "1\n00:00:01.5 --> 00:00:02.25\na\n\n2\n01:02,500 --> 01:03,000\nb\n";
        let track = parse_subtitle_str(content, Some("srt")).expect("parsed");
        assert_eq!(track.cue_count(), 2);
        assert_eq!(
            track.active_cues_at(Duration::from_millis(1_750))[0].start,
            Duration::from_millis(1_500)
        );
        assert_eq!(
            track.active_cues_at(Duration::from_millis(62_750))[0].start,
            Duration::from_secs(62) + Duration::from_millis(500)
        );
    }

    #[test]
    fn parses_html_and_ass_override_tags_into_spans() {
        let content = "1\n00:00:00,000 --> 00:00:05,000\n<i>italic</i> plain <font color=\"#ff0000\">red</font> <unknown>gone</unknown>\n{\\an8\\b1}top bold\n";
        let track = parse_subtitle_str(content, Some("srt")).expect("parsed");
        let cue = &track.active_cues_at(Duration::from_secs(1))[0];
        assert!(cue.top_aligned);
        assert_eq!(cue.plain_text, "italic plain red gone\ntop bold");
        assert!(cue.lines[0][0].italic);
        assert_eq!(cue.lines[0][0].text, "italic");
        assert_eq!(
            cue.lines[0]
                .iter()
                .find(|span| span.text == "red")
                .and_then(|span| span.color),
            Some([255, 0, 0])
        );
        assert!(cue.lines[1][0].bold);
    }

    #[test]
    fn discards_degenerate_cues_and_skips_malformed_blocks() {
        let content = "1\n00:00:02,000 --> 00:00:01,000\nbackwards\n\n2\nnot a timestamp\nbroken\n\n3\n00:00:03,000 --> 00:00:04,000\nkept\n";
        let track = parse_subtitle_str(content, Some("srt")).expect("parsed");
        assert_eq!(track.cue_count(), 1);
        assert_eq!(
            track.active_cues_at(Duration::from_millis(3_500))[0].plain_text,
            "kept"
        );
    }

    #[test]
    fn active_cues_handle_overlaps_gaps_and_shared_starts() {
        let content = "1\n00:00:00,000 --> 00:00:10,000\nlong\n\n2\n00:00:01,000 --> 00:00:02,000\nshort\n\n3\n00:00:01,000 --> 00:00:03,000\nsame start\n\n4\n00:00:20,000 --> 00:00:21,000\nlater\n";
        let track = parse_subtitle_str(content, Some("srt")).expect("parsed");

        let active: Vec<&str> = track
            .active_cues_at(Duration::from_millis(1_500))
            .iter()
            .map(|cue| cue.plain_text.as_str())
            .collect();
        assert_eq!(active, ["long", "short", "same start"]);

        let active: Vec<&str> = track
            .active_cues_at(Duration::from_millis(5_000))
            .iter()
            .map(|cue| cue.plain_text.as_str())
            .collect();
        assert_eq!(active, ["long"]);

        // `end` is exclusive.
        assert!(track
            .active_cues_at(Duration::from_millis(2_000))
            .iter()
            .all(|cue| cue.plain_text != "short"));
        assert!(track
            .active_cues_at(Duration::from_millis(15_000))
            .is_empty());
    }

    #[test]
    fn parses_webvtt_header_notes_ids_and_settings() {
        let content = "WEBVTT\nKind: captions\n\nNOTE this is a comment\nwith --> inside\n\nSTYLE\n::cue { color: red }\n\n1\n00:00:01.000 --> 00:00:02.000 align:start position:10%\n<v Speaker><i>hello</i> there\n\n00:03.000 --> 00:04.000\nsecond\n";
        let track = parse_subtitle_str(content, Some("vtt")).expect("parsed");
        assert_eq!(track.cue_count(), 2);
        let first = &track.active_cues_at(Duration::from_millis(1_500))[0];
        assert_eq!(first.plain_text, "hello there");
        assert!(first.lines[0][0].italic);
        assert_eq!(
            track.active_cues_at(Duration::from_millis(3_500))[0].plain_text,
            "second"
        );
    }

    #[test]
    fn parses_ass_and_ssa_events_with_a_dynamic_format() {
        let ass = "[Script Info]\nTitle: x\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.00,0:00:02.50,Default,,0,0,0,,{\\an8\\i1}first\\Nsecond\nComment: 0,0:00:03.00,0:00:04.00,Default,,0,0,0,,ignored\n";
        let track = parse_subtitle_str(ass, Some("ass")).expect("parsed");
        assert_eq!(track.cue_count(), 1);
        let cue = &track.active_cues_at(Duration::from_millis(1_500))[0];
        assert!(cue.top_aligned);
        assert!(cue.lines[0][0].italic);
        assert_eq!(cue.plain_text, "first\nsecond");
        assert_eq!(cue.end, Duration::from_millis(2_500));

        // SSA with `Text` before the other fields: the Format line decides, not a fixed layout.
        let ssa = "[Events]\nFormat: Start, End, Text, Style\nDialogue: 0:00:05.00,0:00:06.00,reordered,Default\n";
        let track = parse_subtitle_str(ssa, Some("ssa")).expect("parsed");
        assert_eq!(
            track.active_cues_at(Duration::from_millis(5_500))[0].plain_text,
            "reordered"
        );
    }

    #[test]
    fn splits_an_external_ass_into_header_and_raw_events() {
        let ass = "[Script Info]\nTitle: x\nPlayResX: 640\nPlayResY: 360\n\n\
            [V4+ Styles]\nFormat: Name, Fontname, Fontsize\nStyle: Default,Arial,40\n\n\
            [Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, \
            Effect, Text\n\
            Dialogue: 0,0:00:01.00,0:00:02.50,Default,,10,20,30,,{\\i1}first\\Nsecond, with comma\n\
            Comment: 0,0:00:03.00,0:00:04.00,Default,,0,0,0,,ignored\n\
            Dialogue: 1,0:00:02.00,0:00:04.00,Alt,Bob,0,0,0,fx,third\n";
        let track = parse_subtitle_str(ass, Some("ass")).expect("parsed");
        let payload = track.ass_payload.as_ref().expect("an ASS payload");
        assert!(!payload.is_ssa);
        assert!(payload.fonts.is_empty());

        let header = String::from_utf8(payload.header.clone()).expect("utf-8 header");
        assert!(header.starts_with("[Script Info]"));
        assert!(header.contains("[V4+ Styles]"));
        assert!(
            header.trim_end().ends_with(
                "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text"
            ),
            "header: {header:?}"
        );
        assert!(
            !header.contains("Dialogue:"),
            "events leaked into the header"
        );

        // Comment: lines are skipped, ReadOrder is sequential, the text keeps its commas.
        assert_eq!(payload.events.len(), 2);
        assert_eq!(
            payload.events[0].payload,
            "0,0,Default,,10,20,30,,{\\i1}first\\Nsecond, with comma"
        );
        assert_eq!(payload.events[0].start, Duration::from_secs(1));
        assert_eq!(payload.events[0].end, Duration::from_millis(2500));
        assert_eq!(payload.events[1].payload, "1,1,Alt,Bob,0,0,0,fx,third");
        assert_eq!(payload.events[1].start, Duration::from_secs(2));

        // SSA is flagged from its extension, and still yields a payload.
        let ssa = "[Events]\nFormat: Marked, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: Marked=0,0:00:05.00,0:00:06.00,Default,,0,0,0,,ssa line\n";
        let track = parse_subtitle_str(ssa, Some("ssa")).expect("parsed");
        let payload = track.ass_payload.as_ref().expect("an SSA payload");
        assert!(payload.is_ssa);
        // SSA's Marked column is not a Layer: it defaults to 0 for libass.
        assert_eq!(payload.events[0].payload, "0,0,Default,,0,0,0,,ssa line");
    }

    #[test]
    fn cjk_detection_covers_the_ui_blocks() {
        let cjk = parse_subtitle_str(
            "1\n00:00:00,000 --> 00:00:01,000\n\u{65e5}\u{672c}\u{8a9e}\n",
            Some("srt"),
        )
        .expect("parsed");
        assert!(cjk.contains_cjk());
        let latin = parse_subtitle_str("1\n00:00:00,000 --> 00:00:01,000\nhello\n", Some("srt"))
            .expect("parsed");
        assert!(!latin.contains_cjk());
    }

    #[test]
    fn sniffs_a_format_when_the_extension_is_unknown() {
        let vtt = parse_subtitle_str("WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nhi\n", None)
            .expect("vtt sniffed");
        assert_eq!(vtt.cue_count(), 1);
        let ass = parse_subtitle_str(
            "[Script Info]\n[Events]\nFormat: Start, End, Text\nDialogue: 0:00:01.00,0:00:02.00,hi\n",
            Some("txt"),
        )
        .expect("ass sniffed");
        assert_eq!(ass.cue_count(), 1);
    }

    #[test]
    fn keeps_a_dash_dash_arrow_inside_cue_text() {
        let content =
            "1\n00:00:01,000 --> 00:00:02,000\na --> b\n\n2\n00:00:03,000 --> 00:00:04,000\nkept\n";
        let track = parse_subtitle_str(content, Some("srt")).expect("parsed");
        assert_eq!(track.cue_count(), 2);
        assert_eq!(
            track.active_cues_at(Duration::from_millis(1_500))[0].plain_text,
            "a --> b"
        );
    }

    #[test]
    fn missing_and_unreadable_files_are_errors() {
        let missing = std::env::temp_dir().join("riv_missing_subtitle_for_test.srt");
        let _ = std::fs::remove_file(&missing);
        assert!(parse_subtitle_file(&missing).is_err());
        assert!(parse_subtitle_str("", None).is_err());
        // A file that parses to no usable cue is as unreadable as a missing one.
        assert!(parse_subtitle_str("", Some("srt")).is_err());
        assert!(parse_subtitle_str("not subtitles at all\n", Some("srt")).is_err());
        assert!(parse_subtitle_str("WEBVTT\n\nNOTE only a comment\n", Some("vtt")).is_err());
    }
}
