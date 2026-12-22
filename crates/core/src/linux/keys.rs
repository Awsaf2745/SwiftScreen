//! Keys travel as PC scan codes, the way Windows reports them. X11 numbers
//! them as Linux input codes plus 8, which match scan codes for most keys.

/// (scan code, extended, Linux input code) for keys whose numbers differ.
const SPECIAL: &[(u16, bool, u8)] = &[
    (0x1c, true, 96),   // keypad Enter
    (0x1d, true, 97),   // right Ctrl
    (0x35, true, 98),   // keypad /
    (0x37, true, 99),   // Print Screen
    (0x38, true, 100),  // right Alt
    (0x47, true, 102),  // Home
    (0x48, true, 103),  // Up
    (0x49, true, 104),  // Page Up
    (0x4b, true, 105),  // Left
    (0x4d, true, 106),  // Right
    (0x4f, true, 107),  // End
    (0x50, true, 108),  // Down
    (0x51, true, 109),  // Page Down
    (0x52, true, 110),  // Insert
    (0x53, true, 111),  // Delete
    (0x20, true, 113),  // mute
    (0x2e, true, 114),  // volume down
    (0x30, true, 115),  // volume up
    (0x5b, true, 125),  // left Windows key
    (0x5c, true, 126),  // right Windows key
    (0x5d, true, 127),  // menu
    (0x6a, true, 158),  // back
    (0x69, true, 159),  // forward
    (0x19, true, 163),  // next track
    (0x22, true, 164),  // play or pause
    (0x10, true, 165),  // previous track
    (0x24, true, 166),  // stop
    (0x32, true, 172),  // home page
    (0x67, true, 173),  // refresh
    (0x65, true, 217),  // search
    // Windows reports Num Lock as extended and Pause as plain.
    (0x45, true, 69),
    (0x45, false, 119),
    (0x73, false, 89),  // Ro
    (0x79, false, 92),  // Henkan
    (0x70, false, 93),  // Katakana/Hiragana
    (0x7b, false, 94),  // Muhenkan
    (0x7d, false, 124), // Yen
];

/// X11 key code to (scan code, extended).
pub fn to_scan(code: u8) -> Option<(u16, bool)> {
    let k = code.checked_sub(8)?;
    if let Some(s) = SPECIAL.iter().find(|s| s.2 == k) {
        return Some((s.0, s.1));
    }
    matches!(k, 1..=83 | 86..=88).then_some((k as u16, false))
}

/// (scan code, extended) to X11 key code.
pub fn to_code(scan: u16, extended: bool) -> Option<u8> {
    if let Some(s) = SPECIAL.iter().find(|s| (s.0, s.1) == (scan, extended)) {
        return Some(s.2 + 8);
    }
    (!extended && matches!(scan, 1..=68 | 70..=83 | 86..=88)).then_some(scan as u8 + 8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_survives_the_round_trip() {
        let mut n = 0;
        for code in 0..=255u8 {
            if let Some((scan, ext)) = to_scan(code) {
                assert_eq!(to_code(scan, ext), Some(code), "key code {code}");
                n += 1;
            }
        }
        assert!(n > 110, "{n}");
        assert_eq!(to_scan(38), Some((0x1e, false))); // A
        assert_eq!(to_code(0x4b, true), Some(113)); // Left
        assert_eq!(to_code(0x4b, false), Some(83)); // keypad 4
        assert_eq!((to_code(0x45, true), to_code(0x45, false)), (Some(77), Some(127))); // Num Lock, Pause
        assert_eq!((to_code(0, false), to_code(0x145, true), to_scan(3)), (None, None, None));
    }
}
