//! Stream framers and decoders: line/idle framing, KV/CSV/JSON, VOFA+ JustFloat
//! (with dirty-frame / reset-window protection), VOFA+ FireWater and COBS.

use crate::{parse_justfloat_frame, JUSTFLOAT_TAIL};

const MAX_JUSTFLOAT_BUFFER: usize = 64 * 1024;
const MAX_LINE_LEN: usize = 8 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParserKind {
    RawText,
    Kv,
    Csv,
    Json,
    VofaJustFloat,
    VofaFirewater,
    Cobs,
}

impl ParserKind {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "raw_text" => Some(Self::RawText),
            "kv" => Some(Self::Kv),
            "csv" => Some(Self::Csv),
            "json" => Some(Self::Json),
            "vofa_justfloat" => Some(Self::VofaJustFloat),
            "vofa_firewater" => Some(Self::VofaFirewater),
            "cobs" => Some(Self::Cobs),
            _ => None,
        }
    }

    /// Streams without hardware timestamps are never assumed uniform (Invariant #5).
    pub fn is_uniform_by_default(self) -> bool {
        false
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DecodeStats {
    pub frames_ok: u64,
    pub dirty_frames: u64,
    pub reset_dropped: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct JustFloatFrame {
    pub values: Vec<f32>,
}

fn find_tail(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == JUSTFLOAT_TAIL)
}

/// VOFA+ JustFloat decoder.
///
/// `JustFloat` has no header, only the `00 00 80 7f` tail. The decoder enforces
/// the configured channel count (exact frame byte length), rejects NaN/Inf, and
/// tracks dirty frames plus frames discarded in a post-reset window so callers
/// can surface structured `SamplingQuality` warnings.
#[derive(Debug, Clone)]
pub struct JustFloatDecoder {
    channels: usize,
    buf: Vec<u8>,
    reset_dropping: bool,
    pub stats: DecodeStats,
}

impl JustFloatDecoder {
    pub fn new(channels: usize) -> Self {
        Self {
            channels: channels.max(1),
            buf: Vec::new(),
            reset_dropping: false,
            stats: DecodeStats::default(),
        }
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Enter post-reset/bootloader protection: drop buffered残帧 until the first
    /// clean frame arrives.
    pub fn mark_reset(&mut self) {
        self.buf.clear();
        self.reset_dropping = true;
    }

    pub fn is_reset_dropping(&self) -> bool {
        self.reset_dropping
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<JustFloatFrame> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        let expected = self.channels * 4;
        loop {
            let Some(pos) = find_tail(&self.buf) else {
                if self.buf.len() > MAX_JUSTFLOAT_BUFFER {
                    // Keep only the last 3 bytes (possible partial tail).
                    let drain = self.buf.len() - 3;
                    self.buf.drain(..drain);
                    if self.reset_dropping {
                        self.stats.reset_dropped += 1;
                    } else {
                        self.stats.dirty_frames += 1;
                    }
                }
                break;
            };
            let payload: Vec<u8> = self.buf[..pos].to_vec();
            self.buf.drain(..pos + JUSTFLOAT_TAIL.len());
            if pos == expected {
                if let Some(values) = parse_justfloat_frame(&payload, self.channels) {
                    self.reset_dropping = false;
                    self.stats.frames_ok += 1;
                    out.push(JustFloatFrame { values });
                } else if self.reset_dropping {
                    self.stats.reset_dropped += 1;
                } else {
                    self.stats.dirty_frames += 1;
                }
            } else if self.reset_dropping {
                self.stats.reset_dropped += 1;
            } else {
                self.stats.dirty_frames += 1;
            }
        }
        out
    }
}

/// VOFA+ FireWater: ASCII lines of comma-separated channel values.
#[derive(Debug, Clone)]
pub struct FireWaterDecoder {
    channels: Option<usize>,
    buf: Vec<u8>,
    pub stats: DecodeStats,
}

impl FireWaterDecoder {
    pub fn new(channels: Option<usize>) -> Self {
        Self {
            channels,
            buf: Vec::new(),
            stats: DecodeStats::default(),
        }
    }

    pub fn mark_reset(&mut self) {
        self.buf.clear();
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Vec<f32>> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line);
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let parts: Vec<&str> = trimmed.split(',').collect();
            if let Some(expected) = self.channels {
                if parts.len() != expected {
                    self.stats.dirty_frames += 1;
                    continue;
                }
            }
            let mut vals = Vec::with_capacity(parts.len());
            let mut ok = true;
            for part in parts {
                match part.trim().parse::<f32>() {
                    Ok(v) if v.is_finite() => vals.push(v),
                    _ => {
                        ok = false;
                        break;
                    }
                }
            }
            if ok && !vals.is_empty() {
                self.stats.frames_ok += 1;
                out.push(vals);
            } else {
                self.stats.dirty_frames += 1;
            }
        }
        if self.buf.len() > MAX_LINE_LEN {
            self.buf.clear();
            self.stats.dirty_frames += 1;
        }
        out
    }
}

/// Standard COBS encode (returns encoded payload without trailing 0x00 delimiter).
pub fn cobs_encode(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + data.len() / 254 + 1);
    let mut code_idx = 0usize;
    let mut code = 1u8;
    out.push(0);
    for &byte in data {
        if byte == 0 {
            out[code_idx] = code;
            code_idx = out.len();
            out.push(0);
            code = 1;
        } else {
            out.push(byte);
            code = code.wrapping_add(1);
            if code == 0xff {
                out[code_idx] = 0xff;
                code_idx = out.len();
                out.push(0);
                code = 1;
            }
        }
    }
    out[code_idx] = code;
    out
}

/// Standard COBS decode (input without trailing delimiter). Returns `None` if malformed.
pub fn cobs_decode(encoded: &[u8]) -> Option<Vec<u8>> {
    if encoded.is_empty() {
        return Some(Vec::new());
    }
    let mut out = Vec::with_capacity(encoded.len());
    let mut i = 0;
    while i < encoded.len() {
        let code = encoded[i] as usize;
        if code == 0 {
            return None;
        }
        i += 1;
        let end = i + code - 1;
        if end > encoded.len() {
            return None;
        }
        out.extend_from_slice(&encoded[i..end]);
        i = end;
        if code < 0xff && i < encoded.len() {
            out.push(0);
        }
    }
    Some(out)
}

#[derive(Debug, Clone)]
pub struct CobsDecoder {
    buf: Vec<u8>,
    pub stats: DecodeStats,
}

impl CobsDecoder {
    pub fn new() -> Self {
        Self {
            buf: Vec::new(),
            stats: DecodeStats::default(),
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        while let Some(pos) = self.buf.iter().position(|&b| b == 0) {
            let chunk: Vec<u8> = self.buf.drain(..=pos).collect();
            let frame = &chunk[..chunk.len() - 1];
            if frame.is_empty() {
                continue;
            }
            match cobs_decode(frame) {
                Some(decoded) => {
                    self.stats.frames_ok += 1;
                    out.push(decoded);
                }
                None => self.stats.dirty_frames += 1,
            }
        }
        if self.buf.len() > MAX_JUSTFLOAT_BUFFER {
            self.buf.clear();
            self.stats.dirty_frames += 1;
        }
        out
    }
}

impl Default for CobsDecoder {
    fn default() -> Self {
        Self::new()
    }
}

/// Newline / idle-timeout line framer.
#[derive(Debug, Clone)]
pub struct LineFramer {
    buf: Vec<u8>,
    idle_ns: i64,
    last_byte_ns: Option<i64>,
}

impl LineFramer {
    pub fn new(idle_ns: i64) -> Self {
        Self {
            buf: Vec::new(),
            idle_ns,
            last_byte_ns: None,
        }
    }

    pub fn feed(&mut self, bytes: &[u8], now_ns: i64) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(last) = self.last_byte_ns {
            if self.idle_ns > 0 && now_ns.saturating_sub(last) >= self.idle_ns && !self.buf.is_empty()
            {
                out.push(self.take_line());
            }
        }
        if !bytes.is_empty() {
            self.last_byte_ns = Some(now_ns);
        }
        self.buf.extend_from_slice(bytes);
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let mut line: Vec<u8> = self.buf.drain(..=pos).collect();
            while matches!(line.last(), Some(b'\n' | b'\r')) {
                line.pop();
            }
            out.push(String::from_utf8_lossy(&line).into_owned());
        }
        if self.buf.len() > MAX_LINE_LEN {
            out.push(self.take_line());
        }
        out
    }

    /// Flush a partial line if the idle window has elapsed.
    pub fn flush_idle(&mut self, now_ns: i64) -> Option<String> {
        let last = self.last_byte_ns?;
        if self.idle_ns > 0
            && now_ns.saturating_sub(last) >= self.idle_ns
            && !self.buf.is_empty()
        {
            Some(self.take_line())
        } else {
            None
        }
    }

    fn take_line(&mut self) -> String {
        let line = String::from_utf8_lossy(&self.buf).trim_end_matches(['\r', '\n']).to_string();
        self.buf.clear();
        self.last_byte_ns = None;
        line
    }
}

/// Parse `k=v` pairs from a line; returns numeric samples in encounter order.
pub fn parse_kv(line: &str) -> Vec<(String, f64)> {
    let mut out = Vec::new();
    for token in line.split([',', ';', ' ', '\t']).filter(|t| !t.is_empty()) {
        if let Some((k, v)) = token.split_once('=').or_else(|| token.split_once(':')) {
            let key = k.trim();
            if key.is_empty() {
                continue;
            }
            if let Ok(num) = v.trim().parse::<f64>() {
                if num.is_finite() {
                    out.push((key.to_string(), num));
                }
            }
        }
    }
    out
}

/// Parse a CSV line of numbers.
pub fn parse_csv(line: &str) -> Option<Vec<f32>> {
    let mut out = Vec::new();
    for part in line.split(',') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        let v: f32 = p.parse().ok()?;
        if !v.is_finite() {
            return None;
        }
        out.push(v);
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Minimal flat-JSON parser for `[1,2]` or `{"k":1,"k2":2}` without extra deps.
pub fn parse_flat_json(line: &str) -> (Vec<(String, f64)>, Option<Vec<f32>>) {
    let trimmed = line.trim();
    if trimmed.starts_with('[') && trimmed.ends_with(']') {
        let inner = &trimmed[1..trimmed.len() - 1];
        let mut vals = Vec::new();
        for part in inner.split(',') {
            let p = part.trim();
            if p.is_empty() {
                continue;
            }
            if let Ok(v) = p.parse::<f32>() {
                if v.is_finite() {
                    vals.push(v);
                }
            }
        }
        return (Vec::new(), if vals.is_empty() { None } else { Some(vals) });
    }
    if trimmed.starts_with('{') && trimmed.ends_with('}') {
        let inner = &trimmed[1..trimmed.len() - 1];
        let mut named = Vec::new();
        for part in inner.split(',') {
            if let Some((k, v)) = part.split_once(':') {
                let key = k.trim().trim_matches('"').to_string();
                if let Ok(num) = v.trim().trim_matches('"').parse::<f64>() {
                    if num.is_finite() {
                        named.push((key, num));
                    }
                }
            }
        }
        let vals: Vec<f32> = named.iter().map(|(_, v)| *v as f32).collect();
        return (named, if vals.is_empty() { None } else { Some(vals) });
    }
    (Vec::new(), None)
}

#[derive(Debug, Clone, Default)]
pub struct DecodedChunk {
    pub frames: Vec<Vec<f32>>,
    pub lines: Vec<String>,
    pub named_values: Vec<(String, f64)>,
    pub dirty_frames: u64,
    pub reset_dropped: u64,
}

/// Unified decoder used by the daemon port worker.
pub struct StreamDecoder {
    parser: ParserKind,
    channels: usize,
    framer: LineFramer,
    justfloat: Option<JustFloatDecoder>,
    firewater: Option<FireWaterDecoder>,
    cobs: Option<CobsDecoder>,
    stats: DecodeStats,
}

impl StreamDecoder {
    pub fn new(parser: ParserKind, channels: usize, idle_ns: i64) -> Self {
        let channels = channels.max(1);
        let justfloat = (parser == ParserKind::VofaJustFloat).then(|| JustFloatDecoder::new(channels));
        let firewater = (parser == ParserKind::VofaFirewater)
            .then(|| FireWaterDecoder::new(Some(channels)));
        let cobs = (parser == ParserKind::Cobs).then(CobsDecoder::new);
        Self {
            parser,
            channels,
            framer: LineFramer::new(idle_ns),
            justfloat,
            firewater,
            cobs,
            stats: DecodeStats::default(),
        }
    }

    pub fn parser(&self) -> ParserKind {
        self.parser
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn mark_reset(&mut self) {
        if let Some(jf) = self.justfloat.as_mut() {
            jf.mark_reset();
        }
        if let Some(fw) = self.firewater.as_mut() {
            fw.mark_reset();
        }
        self.framer = LineFramer::new(self.framer.idle_ns);
    }

    fn current_stats(&self) -> DecodeStats {
        if let Some(jf) = &self.justfloat {
            jf.stats.clone()
        } else if let Some(fw) = &self.firewater {
            fw.stats.clone()
        } else if let Some(c) = &self.cobs {
            c.stats.clone()
        } else {
            self.stats.clone()
        }
    }

    pub fn feed(&mut self, bytes: &[u8], now_ns: i64) -> DecodedChunk {
        let before = self.current_stats();
        let mut chunk = DecodedChunk::default();
        match self.parser {
            ParserKind::VofaJustFloat => {
                let jf = self.justfloat.as_mut().expect("justfloat decoder");
                chunk.frames = jf
                    .feed(bytes)
                    .into_iter()
                    .map(|f| f.values)
                    .collect();
            }
            ParserKind::VofaFirewater => {
                let fw = self.firewater.as_mut().expect("firewater decoder");
                chunk.frames = fw.feed(bytes);
            }
            ParserKind::Cobs => {
                let cobs = self.cobs.as_mut().expect("cobs decoder");
                for frame in cobs.feed(bytes) {
                    let text = match String::from_utf8(frame.clone()) {
                        Ok(s) if s.chars().all(|c| !c.is_control() || c == '\t') => s,
                        _ => frame.iter().map(|b| format!("{b:02x}")).collect::<String>(),
                    };
                    chunk.lines.push(text);
                }
            }
            ParserKind::RawText | ParserKind::Kv | ParserKind::Csv | ParserKind::Json => {
                let lines = self.framer.feed(bytes, now_ns);
                for line in lines {
                    let trimmed = line.trim().to_string();
                    if trimmed.is_empty() {
                        continue;
                    }
                    match self.parser {
                        ParserKind::Kv => {
                            let pairs = parse_kv(&trimmed);
                            for (k, v) in &pairs {
                                chunk.named_values.push((k.clone(), *v));
                            }
                            chunk.lines.push(trimmed);
                        }
                        ParserKind::Csv => {
                            if let Some(vals) = parse_csv(&trimmed) {
                                // Numeric CSV frames are samples, not human logs:
                                // keep `observe` logs focused on real messages.
                                chunk.frames.push(vals);
                            } else {
                                chunk.lines.push(trimmed);
                            }
                        }
                        ParserKind::Json => {
                            let (named, frame) = parse_flat_json(&trimmed);
                            chunk.named_values.extend(named);
                            if let Some(vals) = frame {
                                chunk.frames.push(vals);
                            }
                            chunk.lines.push(trimmed);
                        }
                        _ => chunk.lines.push(trimmed),
                    }
                }
            }
        }
        let after = self.current_stats();
        chunk.dirty_frames = after.dirty_frames.saturating_sub(before.dirty_frames);
        chunk.reset_dropped = after.reset_dropped.saturating_sub(before.reset_dropped);
        chunk
    }

    pub fn flush_idle(&mut self, now_ns: i64) -> DecodedChunk {
        let mut chunk = DecodedChunk::default();
        if matches!(
            self.parser,
            ParserKind::RawText | ParserKind::Kv | ParserKind::Csv | ParserKind::Json
        ) {
            if let Some(line) = self.framer.flush_idle(now_ns) {
                let trimmed = line.trim().to_string();
                if !trimmed.is_empty() {
                    chunk.lines.push(trimmed);
                }
            }
        }
        chunk
    }

    pub fn stats(&self) -> DecodeStats {
        self.current_stats()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jf_bytes(values: &[f32]) -> Vec<u8> {
        let mut v = Vec::new();
        for x in values {
            v.extend_from_slice(&x.to_le_bytes());
        }
        v.extend_from_slice(&JUSTFLOAT_TAIL);
        v
    }

    #[test]
    fn justfloat_rejects_dirty_frames_and_resyncs() {
        let mut dec = JustFloatDecoder::new(2);
        // Garbage without a tail then a valid frame: the dirty tail-bounded frame is
        // dropped and the decoder resyncs on the following clean frame.
        let mut stream = b"\x01\x02\x03".to_vec();
        stream.extend_from_slice(&jf_bytes(&[1.0, 2.0]));
        stream.extend_from_slice(&jf_bytes(&[3.0, 4.0]));
        let frames = dec.feed(&stream);
        assert_eq!(frames.len(), 1, "dirty prefix frame dropped, next frame decoded");
        assert_eq!(frames[0].values, vec![3.0, 4.0]);
        assert_eq!(dec.stats.dirty_frames, 1, "garbage prefix before first frame counted");

        // Subsequent clean frames decode normally.
        let frames = dec.feed(&jf_bytes(&[5.0, 6.0]));
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].values, vec![5.0, 6.0]);

        // Wrong channel count -> dirty.
        let wrong = jf_bytes(&[1.0, 2.0, 3.0]);
        assert!(dec.feed(&wrong).is_empty());
        assert_eq!(dec.stats.dirty_frames, 2);

        // NaN payload -> dirty.
        let nan = jf_bytes(&[f32::NAN, 1.0]);
        assert!(dec.feed(&nan).is_empty());
        assert_eq!(dec.stats.dirty_frames, 3);
        assert_eq!(dec.stats.frames_ok, 2);
    }

    #[test]
    fn justfloat_handles_split_frames_and_reset_window() {
        let mut dec = JustFloatDecoder::new(1);
        let bytes = jf_bytes(&[42.0]);
        let (a, b) = bytes.split_at(2);
        assert!(dec.feed(a).is_empty());
        let frames = dec.feed(b);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].values, vec![42.0]);

        // Bootloader garbage after reset is counted as reset_dropped, then first
        // clean frame clears the reset window.
        dec.mark_reset();
        let mut garbage = b"\xaa\xbb\xcc".to_vec();
        garbage.extend_from_slice(&JUSTFLOAT_TAIL);
        assert!(dec.feed(&garbage).is_empty());
        assert_eq!(dec.stats.reset_dropped, 1);
        assert!(dec.is_reset_dropping());
        let frames = dec.feed(&jf_bytes(&[7.0]));
        assert_eq!(frames.len(), 1);
        assert!(!dec.is_reset_dropping());
        assert_eq!(dec.stats.frames_ok, 2);
    }

    #[test]
    fn firewater_parses_lines_and_counts_dirty() {
        let mut fw = FireWaterDecoder::new(Some(2));
        let frames = fw.feed(b"1.0,2.0\r\n3.0,4.0\n1.0\nnan,2.0\n");
        assert_eq!(frames, vec![vec![1.0, 2.0], vec![3.0, 4.0]]);
        assert_eq!(fw.stats.dirty_frames, 2);
    }

    #[test]
    fn cobs_roundtrip_and_dirty_detection() {
        let data = b"hello\x00world\x00\x00long".to_vec();
        let encoded = cobs_encode(&data);
        assert!(!encoded.contains(&0));
        assert_eq!(cobs_decode(&encoded).unwrap(), data);

        let mut dec = CobsDecoder::new();
        let mut stream = encoded.clone();
        stream.push(0);
        // malformed frame: code larger than remaining bytes
        stream.extend_from_slice(&[0x20, 0x01]);
        stream.push(0);
        let frames = dec.feed(&stream);
        assert_eq!(frames, vec![data]);
        assert_eq!(dec.stats.dirty_frames, 1);

        // 254-byte boundary encodes without zero.
        let long: Vec<u8> = (0..300).map(|i| (i % 251 + 1) as u8).collect();
        assert_eq!(cobs_decode(&cobs_encode(&long)).unwrap(), long);
    }

    #[test]
    fn line_framer_splits_newlines_and_idle_timeout() {
        let mut framer = LineFramer::new(20_000_000); // 20 ms
        let lines = framer.feed(b"a\r\nb\npart", 0);
        assert_eq!(lines, vec!["a", "b"]);
        assert!(framer.feed(b"ial", 5_000_000).is_empty());
        assert_eq!(framer.flush_idle(10_000_000), None);
        assert_eq!(framer.flush_idle(30_000_000), Some("partial".to_string()));
        assert!(framer.feed(b"next", 100_000_000).is_empty());
        assert_eq!(framer.flush_idle(130_000_000), Some("next".to_string()));

        // Newline completes a partial line immediately.
        assert!(framer.feed(b"par", 200_000_000).is_empty());
        assert_eq!(framer.feed(b"tial\n", 201_000_000), vec!["partial"]);
    }

    #[test]
    fn kv_csv_json_parsers() {
        assert_eq!(
            parse_kv("temp=25.5, curr=1.2 hum=40"),
            vec![
                ("temp".to_string(), 25.5),
                ("curr".to_string(), 1.2),
                ("hum".to_string(), 40.0)
            ]
        );
        assert_eq!(parse_csv("1, 2.5, -3"), Some(vec![1.0, 2.5, -3.0]));
        assert_eq!(parse_csv("1,nan"), None);
        let (named, frame) = parse_flat_json(r#"{"a":1.5,"b":2}"#);
        assert_eq!(named.len(), 2);
        assert_eq!(frame, Some(vec![1.5, 2.0]));
        let (_, frame) = parse_flat_json("[1,2,3]");
        assert_eq!(frame, Some(vec![1.0, 2.0, 3.0]));
    }

    #[test]
    fn csv_numeric_frames_are_samples_not_logs() {
        let mut dec = StreamDecoder::new(ParserKind::Csv, 3, 0);
        let chunk = dec.feed(b"100,-200,300\r\nnot,a,frame\r\n", 0);
        assert_eq!(chunk.frames, vec![vec![100.0, -200.0, 300.0]]);
        // Numeric CSV rows become samples; only non-numeric text stays a log.
        assert_eq!(chunk.lines, vec!["not,a,frame".to_string()]);
    }

    #[test]
    fn unified_stream_decoder_reports_dirty_delta_per_feed() {
        let mut dec = StreamDecoder::new(ParserKind::VofaJustFloat, 2, 0);
        let mut bad = jf_bytes(&[1.0]);
        bad.extend_from_slice(&jf_bytes(&[1.0, 2.0]));
        let chunk = dec.feed(&bad, 0);
        assert_eq!(chunk.frames, vec![vec![1.0, 2.0]]);
        assert_eq!(chunk.dirty_frames, 1);
        let chunk2 = dec.feed(&jf_bytes(&[5.0, 6.0]), 1);
        assert_eq!(chunk2.dirty_frames, 0);
        assert_eq!(dec.stats().frames_ok, 2);
    }
}
