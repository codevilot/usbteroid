use crate::model::Speed;

/// Infer the fastest documented symmetric mode in a cached BOS descriptor.
pub(super) fn advertised_speed(bytes: &[u8]) -> Option<Speed> {
    let &[5, 15, low, high, count, ..] = bytes else {
        return None;
    };
    let total = usize::from(u16::from_le_bytes([low, high]));
    let mut remaining = bytes.get(5..total)?;
    let mut best = None;
    for _ in 0..count {
        let length = usize::from(*remaining.first()?);
        if length < 3 {
            return None;
        }
        let capability = remaining.get(..length)?;
        remaining = remaining.get(length..)?;
        let speed = match capability {
            [10, 16, 3, _, low, high, ..] => {
                let bits = u16::from_le_bytes([*low, *high]);
                [
                    (3, Speed::Super),
                    (2, Speed::High),
                    (1, Speed::Full),
                    (0, Speed::Low),
                ]
                .into_iter()
                .find_map(|(bit, speed)| (bits & (1 << bit) != 0).then_some(speed))
            }
            [_, 16, 10, ..] => superspeed_plus(capability),
            _ => None,
        };
        best = best.max(speed);
    }
    best.filter(|_| remaining.is_empty())
}

fn superspeed_plus(bytes: &[u8]) -> Option<Speed> {
    let count = usize::from((*bytes.get(4)? & 0x1f) + 1);
    let minimum_id = *bytes.get(8)? & 0x0f;
    let lane_counts = *bytes.get(9)?;
    let minimum_lanes = (lane_counts & 0x0f).min(lane_counts >> 4);
    let mut rx = [false; 16];
    let mut tx = [false; 16];
    for item in bytes.get(12..12 + count * 4)?.chunks_exact(4) {
        let attributes = u32::from_le_bytes(item.try_into().ok()?);
        let id = (attributes & 0xf) as usize;
        let exponent = (attributes >> 4) & 0x3;
        let mantissa = (attributes >> 16) & 0xff;
        let bps = u64::from(mantissa) * 1000u64.pow(exponent);
        if bps < 10_000_000_000 {
            continue;
        }
        match (attributes >> 6) & 0x3 {
            0 => rx[id] = true,
            2 => tx[id] = true,
            _ => {}
        }
    }
    let id = usize::from(minimum_id);
    if minimum_lanes >= 2 && rx[id] && tx[id] {
        Some(Speed::SuperPlus2x2)
    } else if rx.into_iter().zip(tx).any(|(rx, tx)| rx && tx) {
        Some(Speed::SuperPlus)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_bos_length_and_symmetric_lanes() {
        let mut speed = vec![5, 15, 25, 0, 1, 20, 16, 10, 0, 1, 0, 0, 0, 0, 0, 0, 0];
        speed.extend_from_slice(&[0x30, 0x40, 10, 0, 0xb0, 0x40, 10, 0]);
        assert_eq!(advertised_speed(&speed), Some(Speed::SuperPlus));
        speed[14] = 0x22;
        assert_eq!(advertised_speed(&speed), Some(Speed::SuperPlus2x2));
        speed.pop();
        assert_eq!(advertised_speed(&speed), None);
        assert_eq!(
            advertised_speed(&[5, 15, 15, 0, 1, 10, 16, 3, 0, 14, 0, 0, 0, 0, 0]),
            Some(Speed::Super)
        );
    }
}
