//! Stage 5 pure-Rust protocol decoders over digital logic transitions:
//! SPI, I2C and UART (no C FFI, no external decoder required).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodedFrame {
    pub protocol: String,
    pub ts_ns: i64,
    pub summary: String,
    pub bytes: Vec<u8>,
    pub flags: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProtocolDecode {
    pub frames: Vec<DecodedFrame>,
    pub spi_words: usize,
    pub i2c_transactions: usize,
    pub uart_bytes: usize,
}

fn find_bit(bits: &HashMap<String, u8>, candidates: &[&str]) -> Option<u8> {
    for cand in candidates {
        for (name, bit) in bits {
            if name.eq_ignore_ascii_case(cand) {
                return Some(*bit);
            }
        }
    }
    // Fall back to suffix matches such as `D0=CS` stored as `CS`, or names like
    // `SPI_CS` / `UART_TX`.
    for cand in candidates {
        for (name, bit) in bits {
            if name.eq_ignore_ascii_case(cand)
                || name
                    .to_ascii_uppercase()
                    .ends_with(&format!("_{}", cand.to_ascii_uppercase()))
            {
                return Some(*bit);
            }
        }
    }
    None
}

fn bit_at(mask: u64, bit: u8) -> bool {
    (mask >> bit) & 1 == 1
}

/// Decode SPI words. `spi_mode` selects the CPOL/CPHA sampling edge (0..3,
/// default 0): modes 0/3 sample on rising SCLK edges, modes 1/2 on falling
/// edges (e.g. DAC8563 mode 1, AD7789 mode 3). Uses `CS` (active low) if
/// present, otherwise continuous 8-bit framing; if CS is already low at capture
/// start, framing begins active.
pub fn decode_spi(
    transitions: &[(i64, u64)],
    bits: &HashMap<String, u8>,
    spi_mode: Option<u8>,
) -> Vec<DecodedFrame> {
    let Some(sclk) = find_bit(bits, &["SCLK", "SCK", "CLK"]) else {
        return Vec::new();
    };
    let Some(mosi) = find_bit(bits, &["MOSI", "COPI", "SDI", "DATA"]) else {
        return Vec::new();
    };
    let miso = find_bit(bits, &["MISO", "CIPO", "SDO"]);
    let cs = find_bit(bits, &["CS", "NSS", "SS"]);
    if transitions.is_empty() {
        return Vec::new();
    }
    let mode = spi_mode.unwrap_or(0) & 0b11;
    let sample_on_rising = mode == 0 || mode == 3;
    let mut frames = Vec::new();
    let mut prev_mask = transitions[0].1;
    // CS already low at capture start means the transfer is mid-flight.
    let mut active = match cs {
        Some(cs_bit) => !bit_at(prev_mask, cs_bit),
        None => true,
    };
    let mut bit_count = 0u32;
    let mut mosi_val = 0u8;
    let mut miso_val = 0u8;

    for &(ts, mask) in transitions.iter().skip(1) {
        let prev_sclk = bit_at(prev_mask, sclk);
        let new_sclk = bit_at(mask, sclk);
        if let Some(cs_bit) = cs {
            let prev_cs = bit_at(prev_mask, cs_bit);
            let new_cs = bit_at(mask, cs_bit);
            if prev_cs && !new_cs {
                active = true;
                bit_count = 0;
                mosi_val = 0;
                miso_val = 0;
            } else if !prev_cs && new_cs {
                active = false;
                bit_count = 0;
            }
        }
        let sample_edge = if sample_on_rising {
            !prev_sclk && new_sclk
        } else {
            prev_sclk && !new_sclk
        };
        if active && sample_edge {
            mosi_val = (mosi_val << 1) | u8::from(bit_at(mask, mosi));
            if let Some(mb) = miso {
                miso_val = (miso_val << 1) | u8::from(bit_at(mask, mb));
            }
            bit_count += 1;
            if bit_count == 8 {
                frames.push(DecodedFrame {
                    protocol: "spi".into(),
                    ts_ns: ts,
                    summary: format!("SPI MOSI=0x{mosi_val:02X} MISO=0x{miso_val:02X}"),
                    bytes: vec![mosi_val, miso_val],
                    flags: Vec::new(),
                });
                bit_count = 0;
                mosi_val = 0;
                miso_val = 0;
            }
        }
        prev_mask = mask;
    }
    frames
}

/// Decode I2C transactions on `SDA`/`SCL` (7-bit address + R/W, ACK tracking).
pub fn decode_i2c(transitions: &[(i64, u64)], bits: &HashMap<String, u8>) -> Vec<DecodedFrame> {
    let Some(sda) = find_bit(bits, &["SDA", "I2C_SDA"]) else {
        return Vec::new();
    };
    let Some(scl) = find_bit(bits, &["SCL", "I2C_SCL"]) else {
        return Vec::new();
    };
    if transitions.is_empty() {
        return Vec::new();
    }
    let mut frames = Vec::new();
    let mut prev_mask = transitions[0].1;
    let mut in_tx = false;
    let mut ts_start = 0i64;
    let mut bytes: Vec<u8> = Vec::new();
    let mut acks: Vec<bool> = Vec::new();
    let mut cur = 0u8;
    let mut bit_pos = 0u32;

    let finalize = |frames: &mut Vec<DecodedFrame>,
                    bytes: &mut Vec<u8>,
                    acks: &mut Vec<bool>,
                    ts_start: i64| {
        if bytes.is_empty() {
            return;
        }
        let addr_byte = bytes[0];
        let addr = addr_byte >> 1;
        let read = (addr_byte & 1) == 1;
        let data: Vec<u8> = bytes[1..].to_vec();
        let mut flags = Vec::new();
        if acks.iter().any(|a| !*a) {
            flags.push("nack".to_string());
        }
        let hex: Vec<String> = data.iter().map(|b| format!("{b:02X}")).collect();
        frames.push(DecodedFrame {
            protocol: "i2c".into(),
            ts_ns: ts_start,
            summary: format!(
                "I2C 0x{addr:02X} {} [{}]",
                if read { "R" } else { "W" },
                hex.join(" ")
            ),
            bytes: bytes.clone(),
            flags,
        });
        bytes.clear();
        acks.clear();
    };

    for &(ts, mask) in transitions.iter().skip(1) {
        let prev_sda = bit_at(prev_mask, sda);
        let new_sda = bit_at(mask, sda);
        let prev_scl = bit_at(prev_mask, scl);
        let new_scl = bit_at(mask, scl);
        // Start: SDA falling while SCL high.
        if prev_scl && new_scl && prev_sda && !new_sda {
            if in_tx {
                finalize(&mut frames, &mut bytes, &mut acks, ts_start);
            }
            in_tx = true;
            ts_start = ts;
            bit_pos = 0;
            cur = 0;
        } else if prev_scl && new_scl && !prev_sda && new_sda {
            // Stop: SDA rising while SCL high.
            if in_tx {
                finalize(&mut frames, &mut bytes, &mut acks, ts_start);
                in_tx = false;
            }
        } else if in_tx && !prev_scl && new_scl {
            // Sample data on SCL rising edge.
            if bit_pos < 8 {
                cur = (cur << 1) | u8::from(new_sda);
                bit_pos += 1;
            } else {
                acks.push(!new_sda);
                bytes.push(cur);
                cur = 0;
                bit_pos = 0;
            }
        }
        prev_mask = mask;
    }
    if in_tx {
        finalize(&mut frames, &mut bytes, &mut acks, ts_start);
    }
    frames
}

fn level_at(segments: &[(i64, bool)], t: i64) -> bool {
    let mut level = segments.first().map(|s| s.1).unwrap_or(true);
    for &(ts, l) in segments {
        if ts <= t {
            level = l;
        } else {
            break;
        }
    }
    level
}

fn estimate_baud(segments: &[(i64, bool)]) -> u64 {
    const STANDARD: &[u64] = &[
        9600, 19200, 38400, 57600, 115200, 230400, 460800, 921600,
    ];
    // Most common short pulse width approximates one bit time better than the
    // absolute minimum (which can be a sampling glitch).
    let mut widths: Vec<i64> = Vec::new();
    for pair in segments.windows(2) {
        let dt = pair[1].0 - pair[0].0;
        if dt > 0 {
            widths.push(dt);
        }
    }
    if widths.is_empty() {
        return 115200;
    }
    widths.sort_unstable();
    let cutoff = widths[widths.len() / 4].max(1);
    let short: Vec<i64> = widths.iter().copied().filter(|w| *w <= cutoff.max(1)).collect();
    let bit_ns = if short.is_empty() {
        widths[0]
    } else {
        let mut best = short[0];
        let mut best_count = 0usize;
        let mut i = 0usize;
        while i < short.len() {
            let mut j = i;
            while j < short.len() && short[j] == short[i] {
                j += 1;
            }
            if j - i > best_count {
                best_count = j - i;
                best = short[i];
            }
            i = j;
        }
        best
    };
    if bit_ns <= 0 {
        return 115200;
    }
    let est = 1_000_000_000.0 / bit_ns as f64;
    STANDARD
        .iter()
        .copied()
        .min_by(|a, b| {
            ((*a as f64 - est).abs()).partial_cmp(&((*b as f64 - est).abs())).unwrap()
        })
        .unwrap_or(115200)
}

/// Decode UART bytes on the first matching signal (`TX` / `UART_TX` / `RX` /
/// `UART_RX`), auto-detecting the baud rate from the shortest pulse.
pub fn decode_uart(transitions: &[(i64, u64)], bits: &HashMap<String, u8>) -> Vec<DecodedFrame> {
    let Some(bit) = find_bit(
        bits,
        &["TX", "UART_TX", "TXD", "RX", "UART_RX", "RXD", "UART"],
    ) else {
        return Vec::new();
    };
    if transitions.is_empty() {
        return Vec::new();
    }
    let mut segments: Vec<(i64, bool)> = Vec::new();
    let mut prev_mask = transitions[0].1;
    segments.push((transitions[0].0, bit_at(prev_mask, bit)));
    for &(ts, mask) in transitions.iter().skip(1) {
        let level = bit_at(mask, bit);
        if segments.last().map(|s| s.1) != Some(level) {
            segments.push((ts, level));
        }
        prev_mask = mask;
    }
    let _ = prev_mask;
    let baud = estimate_baud(&segments);
    let bit_ns = 1_000_000_000.0 / baud as f64;
    let mut frames = Vec::new();
    let mut next_allowed = i64::MIN;
    for i in 1..segments.len() {
        let (start_ts, level) = segments[i];
        let prev_level = segments[i - 1].1;
        if prev_level && !level && start_ts >= next_allowed {
            let bit_us_f = bit_ns / 2.0;
            // Reject glitches: the line must still be low at the middle of the
            // start bit, otherwise this is a short pulse rather than a frame.
            if level_at(&segments, start_ts + bit_us_f.round() as i64) {
                continue;
            }
            let sample_bit = |b: u32| -> bool {
                let t = start_ts + ((1.5 + b as f64) * bit_ns).round() as i64;
                level_at(&segments, t)
            };
            let mut byte = 0u8;
            for b in 0..8u32 {
                if sample_bit(b) {
                    byte |= 1 << b;
                }
            }
            let stop_t = start_ts + (9.5 * bit_ns).round() as i64;
            if level_at(&segments, stop_t) {
                frames.push(DecodedFrame {
                    protocol: "uart".into(),
                    ts_ns: start_ts,
                    summary: format!("UART 0x{byte:02X} (baud={baud})"),
                    bytes: vec![byte],
                    flags: Vec::new(),
                });
                // A new start bit may arrive right after the stop-bit sample
                // point (back-to-back bytes). Using 10.0 * nominal bit time here
                // drops the next start edge whenever the transmitter clock runs
                // slightly fast (e.g. STM32H743 UART at ~115385 baud), which
                // desyncs the whole stream.
                next_allowed = start_ts + (9.5 * bit_ns).round() as i64;
            }
        }
    }
    frames
}

/// Run all available protocol decoders and return frames sorted by timestamp.
pub fn decode_all(
    transitions: &[(i64, u64)],
    bits: &HashMap<String, u8>,
    spi_mode: Option<u8>,
) -> ProtocolDecode {
    let mut frames = decode_spi(transitions, bits, spi_mode);
    let i2c = decode_i2c(transitions, bits);
    let uart = decode_uart(transitions, bits);
    let spi_words = frames.len();
    let i2c_transactions = i2c.len();
    let uart_bytes = uart.len();
    frames.extend(i2c);
    frames.extend(uart);
    frames.sort_by_key(|f| f.ts_ns);
    ProtocolDecode {
        frames,
        spi_words,
        i2c_transactions,
        uart_bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(pairs: &[(&str, u8)]) -> HashMap<String, u8> {
        pairs.iter().map(|(n, b)| (n.to_string(), *b)).collect()
    }

    fn spi_waveform(words: &[(u8, u8)]) -> Vec<(i64, u64)> {
        // CS=0, SCLK=1, MOSI=2, MISO=3
        let mut mask = 0b0001u64;
        let mut out = vec![(0i64, mask)];
        let mut t = 100i64;
        mask &= !(1 << 0);
        out.push((t, mask));
        for &(mosi, miso) in words {
            for b in (0..8).rev() {
                t += 10;
                if (mosi >> b) & 1 == 1 {
                    mask |= 1 << 2;
                } else {
                    mask &= !(1 << 2);
                }
                if (miso >> b) & 1 == 1 {
                    mask |= 1 << 3;
                } else {
                    mask &= !(1 << 3);
                }
                out.push((t, mask));
                t += 10;
                mask |= 1 << 1;
                out.push((t, mask));
                t += 10;
                mask &= !(1 << 1);
                out.push((t, mask));
            }
        }
        t += 10;
        mask |= 1 << 0;
        out.push((t, mask));
        out
    }

    #[test]
    fn spi_decodes_words_with_cs_framing() {
        let wave = spi_waveform(&[(0xA5, 0x5A), (0x3C, 0xC3)]);
        let frames = decode_spi(&wave, &bits(&[("CS", 0), ("SCLK", 1), ("MOSI", 2), ("MISO", 3)]), None);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].bytes, vec![0xA5, 0x5A]);
        assert_eq!(frames[1].bytes, vec![0x3C, 0xC3]);
        assert!(frames[0].summary.contains("MOSI=0xA5"));
    }

    fn i2c_waveform(addr7: u8, read: bool, data: &[u8]) -> Vec<(i64, u64)> {
        // SDA=0, SCL=1
        let mut mask = 0b11u64;
        let mut out = vec![(0i64, mask)];
        let mut t = 100i64;
        // start: SDA low while SCL high
        mask &= !1;
        out.push((t, mask));
        t += 100;
        let mut bytes = vec![(addr7 << 1) | u8::from(read)];
        bytes.extend_from_slice(data);
        for byte in bytes {
            for b in (0..8).rev() {
                mask &= !2;
                out.push((t, mask));
                t += 50;
                if (byte >> b) & 1 == 1 {
                    mask |= 1;
                } else {
                    mask &= !1;
                }
                out.push((t, mask));
                t += 50;
                mask |= 2;
                out.push((t, mask));
                t += 50;
                mask &= !2;
                out.push((t, mask));
                t += 50;
            }
            // ack = SDA low
            mask &= !1;
            out.push((t, mask));
            t += 50;
            mask |= 2;
            out.push((t, mask));
            t += 50;
            mask &= !2;
            out.push((t, mask));
            t += 50;
            mask |= 1;
            out.push((t, mask));
            t += 50;
        }
        // stop: SCL high then SDA rising while SCL high
        mask &= !1;
        out.push((t, mask));
        t += 50;
        mask |= 2;
        out.push((t, mask));
        t += 50;
        mask |= 1;
        out.push((t, mask));
        out
    }

    #[test]
    fn i2c_decodes_address_data_and_ack() {
        let wave = i2c_waveform(0x50, false, &[0x12, 0x34]);
        let frames = decode_i2c(&wave, &bits(&[("SDA", 0), ("SCL", 1)]));
        assert_eq!(frames.len(), 1, "{frames:?}");
        assert_eq!(frames[0].bytes, vec![0xA0, 0x12, 0x34]);
        assert!(frames[0].summary.contains("I2C 0x50 W [12 34]"));
        assert!(frames[0].flags.is_empty());
    }

    fn uart_waveform(bytes: &[u8], baud: u64) -> Vec<(i64, u64)> {
        let bit_ns = (1_000_000_000.0 / baud as f64).round() as i64;
        let mut level = true;
        let mut t = 0i64;
        let mut out = vec![(0i64, 1u64)];
        t += 2 * bit_ns;
        for &byte in bytes {
            level = false;
            out.push((t, 0));
            t += bit_ns;
            for b in 0..8 {
                let bit = (byte >> b) & 1 == 1;
                if bit != level {
                    level = bit;
                    out.push((t, u64::from(level)));
                }
                t += bit_ns;
            }
            if !level {
                level = true;
                out.push((t, 1));
            }
            t += bit_ns;
        }
        t += 2 * bit_ns;
        if !level {
            out.push((t, 1));
        }
        out
    }

    #[test]
    fn uart_decodes_bytes_and_auto_baud() {
        let wave = uart_waveform(&[0x55, 0xA3], 115_200);
        let frames = decode_uart(&wave, &bits(&[("TX", 0)]));
        let decoded: Vec<u8> = frames.iter().flat_map(|f| f.bytes.clone()).collect();
        assert_eq!(decoded, vec![0x55, 0xA3], "{frames:?}");
        assert!(frames[0].summary.contains("baud=115200"));
    }

    #[test]
    fn uart_auto_baud_ignores_sampling_glitch_pulses() {
        // 115200 baud (8.68 us bit) with one 2 us glitch pulse that would fool
        // a naive min-pulse baud estimator into thinking ~500 kbaud.
        let bit_ns = (1_000_000_000.0_f64 / 115_200.0).round() as i64;
        let mut wave = uart_waveform(&[0x41], 115_200);
        let mut extra = vec![(100i64, 0u64), (102i64, 1u64)];
        wave.append(&mut extra);
        wave.sort_by_key(|(ts, _)| *ts);
        let frames = decode_uart(&wave, &bits(&[("TX", 0)]));
        let decoded: Vec<u8> = frames.iter().flat_map(|f| f.bytes.clone()).collect();
        assert_eq!(decoded, vec![0x41], "{frames:?} bit_ns={bit_ns}");
        assert!(frames[0].summary.contains("baud=115200"), "{}", frames[0].summary);
    }

    #[test]
    fn uart_decodes_back_to_back_bytes_with_fast_tx_clock() {
        // Real STM32H743 UART4 runs slightly fast (~115385 baud, 8667 ns/bit)
        // while the estimator picks the nominal 115200 standard rate. Start
        // edges of back-to-back bytes arrive ~139 ns before 10.0 * nominal
        // bit_ns, so a 10-bit inter-frame guard skipped every other byte and
        // garbled the stream.
        let fast_baud = 115_385u64;
        let bit_ns = (1_000_000_000.0 / fast_baud as f64).round() as i64;
        let payload = b"-5,0,6\r\n@SYNC seq=7";
        let mut wave = vec![(0i64, 1u64)];
        let mut t = 0i64;
        for &byte in payload {
            // Start bit (low); the line was high after the previous stop bit.
            let mut level = false;
            wave.push((t, 0));
            t += bit_ns;
            for b in 0..8 {
                let bit = (byte >> b) & 1 == 1;
                if bit != level {
                    level = bit;
                    wave.push((t, u64::from(level)));
                }
                t += bit_ns;
            }
            // Stop bit (high).
            if !level {
                wave.push((t, 1));
            }
            t += bit_ns;
        }
        let frames = decode_uart(&wave, &bits(&[("UART_TX", 0)]));
        let decoded: Vec<u8> = frames.iter().flat_map(|f| f.bytes.clone()).collect();
        assert_eq!(decoded, payload.to_vec(), "{frames:?}");
        assert!(frames[0].summary.contains("baud=115200"), "{}", frames[0].summary);
    }

    #[test]
    fn decode_all_sorts_frames_and_counts_protocols() {
        let wave = spi_waveform(&[(0x01, 0x02)]);
        let d = decode_all(
            &wave,
            &bits(&[("CS", 0), ("SCLK", 1), ("MOSI", 2), ("MISO", 3)]),
            None,
        );
        assert_eq!(d.spi_words, 1);
        assert_eq!(d.frames.len(), 1);
        assert!(d.frames.windows(2).all(|w| w[0].ts_ns <= w[1].ts_ns));
    }

    /// SPI mode 1/2 waveform: SCLK idles high, data is sampled on the falling
    /// edge. CS goes low first, then per-bit SCLK falls (sample) and rises.
    fn spi_falling_waveform(words: &[(u8, u8)]) -> Vec<(i64, u64)> {
        // CS=0, SCLK=1, MOSI=2, MISO=3; idle SCLK high.
        let mut mask = 0b0001 | 0b0010;
        let mut out = vec![(0i64, mask)];
        let mut t = 10i64;
        mask &= !0b0001; // CS low
        out.push((t, mask));
        t += 10;
        for &(mosi, miso) in words {
            for b in (0..8).rev() {
                if (mosi >> b) & 1 == 1 {
                    mask |= 1 << 2;
                } else {
                    mask &= !(1 << 2);
                }
                if (miso >> b) & 1 == 1 {
                    mask |= 1 << 3;
                } else {
                    mask &= !(1 << 3);
                }
                // SCLK falling edge -> sample point for modes 1/2.
                mask &= !0b0010;
                out.push((t, mask));
                t += 10;
                // SCLK rising edge -> shift point.
                mask |= 0b0010;
                out.push((t, mask));
                t += 10;
            }
        }
        mask |= 0b0001;
        out.push((t, mask));
        out
    }

    #[test]
    fn spi_mode_1_and_2_sample_on_falling_edge() {
        let wave = spi_falling_waveform(&[(0x18, 0x00), (0xFF, 0x5A)]);
        let b = bits(&[("CS", 0), ("SCLK", 1), ("MOSI", 2), ("MISO", 3)]);
        for mode in [Some(1u8), Some(2u8)] {
            let frames = decode_spi(&wave, &b, mode);
            assert_eq!(frames.len(), 2, "mode {mode:?}: {frames:?}");
            assert_eq!(frames[0].bytes, vec![0x18, 0x00], "{frames:?}");
            assert_eq!(frames[1].bytes, vec![0xFF, 0x5A], "{frames:?}");
            assert!(frames[0].summary.contains("MOSI=0x18"), "{}", frames[0].summary);
        }
        // Mode 0/3 samples on rising edges, i.e. 10 ns later on this waveform,
        // so the decoded bytes match but the sample timestamp differs.
        let mode1_frames = decode_spi(&wave, &b, Some(1));
        let frames0 = decode_spi(&wave, &b, Some(0));
        assert_eq!(frames0.len(), 2, "{frames0:?}");
        assert_ne!(frames0[0].ts_ns, mode1_frames[0].ts_ns, "mode 0 must sample on rising edge");
    }

    #[test]
    fn spi_mode_3_samples_on_rising_edge() {
        let wave = spi_waveform(&[(0xA5, 0x5A)]);
        let b = bits(&[("CS", 0), ("SCLK", 1), ("MOSI", 2), ("MISO", 3)]);
        let frames = decode_spi(&wave, &b, Some(3));
        assert_eq!(frames.len(), 1, "{frames:?}");
        assert_eq!(frames[0].bytes, vec![0xA5, 0x5A], "{frames:?}");
    }

    #[test]
    fn spi_cs_low_at_capture_start_still_frames() {
        // Capture starts mid-transfer with CS already low: the first transition
        // is a SCLK edge, not a CS falling edge.
        let mut mask = 0b0110u64; // SCLK=1, MOSI=0, MISO=0, CS=0
        let mut wave = vec![(0i64, mask)];
        let mut t = 10i64;
        for b in (0..8).rev() {
            if (0x3Cu8 >> b) & 1 == 1 {
                mask |= 1 << 2;
            } else {
                mask &= !(1 << 2);
            }
            mask &= !0b0010; // falling edge sample
            wave.push((t, mask));
            t += 10;
            mask |= 0b0010; // rising edge
            wave.push((t, mask));
            t += 10;
        }
        let b = bits(&[("CS", 0), ("SCLK", 1), ("MOSI", 2)]);
        let frames = decode_spi(&wave, &b, Some(1));
        assert_eq!(frames.len(), 1, "{frames:?}");
        assert_eq!(frames[0].bytes[0], 0x3C, "{frames:?}");
    }

}
