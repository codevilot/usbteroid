use serde::Serialize;
use std::collections::BTreeMap;

const MAX_PENDING: usize = 8192;
const MAX_LATENCIES: usize = 4096;
const MAX_TOTAL_LATENCIES: usize = 65536;
const MAX_ADDRESSES: usize = 2048;
type Address = (u16, u16);

#[derive(Debug, Default, Serialize)]
pub struct TransferStats {
    pub completions: u64,
    pub errors: u64,
    pub error_codes: BTreeMap<&'static str, u64>,
    pub payload_bytes: u64,
    pub mean_latency_us: Option<f64>,
    pub p95_latency_us: Option<u32>,
    pub p99_latency_us: Option<u32>,
    pub latency_samples: usize,
    pub latency_sample_limit_reached: bool,
}

#[derive(Default)]
struct Samples {
    stats: TransferStats,
    latencies: Vec<u32>,
}

#[derive(Default)]
pub struct Usbmon {
    pending: BTreeMap<(Address, String), u32>,
    samples: BTreeMap<Address, Samples>,
    pub pending_limit_reached: bool,
    pub address_limit_reached: bool,
    latency_count: usize,
}

impl Usbmon {
    /// Parse one Linux usbmon text record. Count bulk and interrupt completions only.
    pub fn record(&mut self, line: &str) {
        self.record_with_isochronous(line, false);
    }

    #[cfg(all(target_os = "linux", feature = "linux-native"))]
    pub(crate) fn record_recovery(&mut self, line: &str) {
        self.record_with_isochronous(line, true);
    }

    fn record_with_isochronous(&mut self, line: &str, include_isochronous: bool) {
        let mut fields = line.split_ascii_whitespace();
        let (Some(id), Some(time), Some(kind), Some(pipe)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return;
        };
        let mut pipe = pipe.split(':');
        let kind_and_direction = pipe.next();
        let isochronous = include_isochronous && matches!(kind_and_direction, Some("Zi" | "Zo"));
        if !isochronous && !matches!(kind_and_direction, Some("Bi" | "Bo" | "Ii" | "Io")) {
            return;
        }
        let Some(bus) = pipe.next().and_then(|value| value.parse().ok()) else {
            return;
        };
        let Some(address) = pipe.next().and_then(|value| value.parse().ok()) else {
            return;
        };
        let Ok(time) = time.parse::<u32>() else {
            return;
        };
        let address = (bus, address);
        let key = (address, id.to_owned());
        match kind {
            "S" if self.pending.len() < MAX_PENDING => {
                self.pending.insert(key, time);
            }
            "S" => self.pending_limit_reached = true,
            "C" | "E" => {
                let start = self.pending.remove(&key);
                let (Some(code), Some(length)) = (fields.next(), fields.next()) else {
                    return;
                };
                let mut status = code.split(':');
                let Some(code) = status.next().and_then(|field| field.parse::<i32>().ok()) else {
                    return;
                };
                let packet_errors = if isochronous && kind == "C" {
                    let Some(count) = status.nth(2).and_then(|field| field.parse::<u64>().ok())
                    else {
                        return;
                    };
                    count
                } else {
                    0
                };
                let length = if isochronous {
                    0
                } else if let Ok(length) = length.parse::<u64>() {
                    length
                } else {
                    return;
                };
                if self.samples.len() >= MAX_ADDRESSES && !self.samples.contains_key(&address) {
                    self.address_limit_reached = true;
                    return;
                }
                let samples = self.samples.entry(address).or_default();
                samples.stats.completions += 1;
                if packet_errors > 0 {
                    samples.stats.errors = samples.stats.errors.saturating_add(packet_errors);
                    *samples
                        .stats
                        .error_codes
                        .entry("ISO_PACKET_ERROR")
                        .or_default() += packet_errors;
                }
                if code == 0 && kind == "C" {
                    samples.stats.payload_bytes =
                        samples.stats.payload_bytes.saturating_add(length);
                } else {
                    samples.stats.errors += 1;
                    *samples
                        .stats
                        .error_codes
                        .entry(error_label(code))
                        .or_default() += 1;
                }
                if let Some(start) = start {
                    if samples.latencies.len() < MAX_LATENCIES
                        && self.latency_count < MAX_TOTAL_LATENCIES
                    {
                        samples.latencies.push(time.wrapping_sub(start));
                        self.latency_count += 1;
                    } else {
                        samples.stats.latency_sample_limit_reached = true;
                    }
                }
            }
            _ => {}
        }
    }

    pub fn finish(self) -> BTreeMap<Address, TransferStats> {
        self.samples
            .into_iter()
            .map(|(address, mut samples)| {
                let values = &mut samples.latencies;
                values.sort_unstable();
                let count = values.len();
                samples.stats.latency_samples = count;
                if count > 0 {
                    let sum = values.iter().map(|&value| u64::from(value)).sum::<u64>();
                    samples.stats.mean_latency_us = Some(sum as f64 / count as f64);
                    samples.stats.p95_latency_us = Some(values[(count * 95).div_ceil(100) - 1]);
                    samples.stats.p99_latency_us = Some(values[(count * 99).div_ceil(100) - 1]);
                }
                (address, samples.stats)
            })
            .collect()
    }
}

fn error_label(code: i32) -> &'static str {
    match code {
        -71 => "EPROTO",
        -32 => "EPIPE",
        -75 => "EOVERFLOW",
        -110 => "ETIMEDOUT",
        -28 => "ENOSPC",
        -19 => "ENODEV",
        _ => "OTHER",
    }
}
