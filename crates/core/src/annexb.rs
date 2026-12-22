//! H.264 comes in two wrappings: with a start code in front of each part, which
//! is what goes over the network, and with each part's length there instead,
//! which is what Apple's frameworks use.

/// The parts of a frame that has start codes.
pub fn units(data: &[u8]) -> Vec<&[u8]> {
    let (mut out, mut start, mut i) = (vec![], None, 0);
    let mut end = |from: Option<usize>, to: usize| {
        let Some(from) = from else { return };
        // Zeros at the end belong to the next start code, or are padding.
        let n = data[from..to].iter().rposition(|b| *b != 0).map_or(0, |i| i + 1);
        if n > 0 {
            out.push(&data[from..from + n]);
        }
    };
    while i + 2 < data.len() {
        // The third byte tells how far the next start code is at least.
        match data[i + 2] {
            0 => i += 1,
            1 if data[i..i + 2] == [0, 0] => {
                end(start, i);
                start = Some(i + 3);
                i += 3;
            }
            _ => i += 3,
        }
    }
    end(start, data.len());
    out
}

/// Adds a part with its length in front.
pub fn add(out: &mut Vec<u8>, unit: &[u8]) {
    out.extend((unit.len() as u32).to_be_bytes());
    out.extend(unit);
}

/// Turns the lengths into start codes, which take as much room. False if the
/// data isn't what it should be.
pub fn start_codes(data: &mut [u8]) -> bool {
    let mut rest = data;
    while !rest.is_empty() {
        let Some((n, more)) = rest.split_first_chunk_mut::<4>() else { return false };
        let len = u32::from_be_bytes(*n) as usize;
        if len == 0 || len > more.len() {
            return false;
        }
        *n = [0, 0, 0, 1];
        rest = &mut more[len..];
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_ways() {
        // Three and four byte start codes, padding, and what only looks like one.
        let d = [0, 0, 0, 1, 0x67, 1, 0, 0, 1, 0x68, 0, 0, 2, 9, 0, 0, 0, 0, 1, 0x65, 0, 1, 0, 0, 3, 1, 0, 0];
        let u = units(&d);
        assert_eq!(u, [&[0x67, 1][..], &[0x68, 0, 0, 2, 9], &[0x65, 0, 1, 0, 0, 3, 1]]);
        let mut l = vec![];
        u.iter().for_each(|u| add(&mut l, u));
        assert!(start_codes(&mut l));
        assert_eq!(units(&l), u);
        assert_eq!(l[..5], [0, 0, 0, 1, 0x67]);
        assert!(units(&[0, 0]).is_empty() && units(&[1, 2, 3, 4]).is_empty() && units(&[0, 0, 1]).is_empty());
        assert!(!start_codes(&mut [0, 0, 0, 9, 1, 2]) && !start_codes(&mut [0, 0, 1]) && !start_codes(&mut [0; 8]));
    }

    /// The Windows host's test stream: each frame starts with what it should.
    #[test]
    fn real_stream() {
        let mut rest = &include_bytes!("../../../tests/windows-nvenc.bin")[..];
        let mut first = true;
        while let Some((n, r)) = rest.split_first_chunk::<4>() {
            let (f, r) = r.split_at(u32::from_le_bytes(*n) as usize);
            rest = r;
            let kinds: Vec<u8> = units(f).iter().map(|u| u[0] & 31).filter(|k| !matches!(k, 6 | 9)).collect();
            if std::mem::take(&mut first) {
                assert!(kinds.starts_with(&[7, 8, 5]), "{kinds:?}");
            } else {
                assert!(!kinds.is_empty() && kinds.iter().all(|k| *k == 1), "{kinds:?}");
            }
        }
    }
}
