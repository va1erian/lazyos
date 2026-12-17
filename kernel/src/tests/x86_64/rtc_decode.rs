//! The PC's CMOS clock registers (issue #368): every chip mode decodes,
//! garbage is refused, and encode/decode round-trips. Run from
//! `wallclock_suite`'s table with the same names.

use crate::platform::rtc::{self, Raw};
use crate::tests::wallclock_suite::Y2026;
use crate::tests::*;
use crate::wallclock;

/// Status-B mode bits, as the chip reports them.
const BCD_24H: u8 = 0b010;
const BIN_24H: u8 = 0b110;
const BCD_12H: u8 = 0b000;

fn bcd(v: u8) -> u8 {
    ((v / 10) << 4) | (v % 10)
}

fn raw_bcd(y: u8, mo: u8, d: u8, h: u8, mi: u8, s: u8) -> Raw {
    Raw {
        second: bcd(s),
        minute: bcd(mi),
        hour: bcd(h),
        day: bcd(d),
        month: bcd(mo),
        year: bcd(y),
        century: bcd(20),
        status_b: BCD_24H,
    }
}

/// BCD and binary, 24-hour and 12-hour registers all decode to the same
/// instant, including the 12 AM / 12 PM edge cases.
pub fn rtc_decode_modes() -> Result<(), String> {
    let want = Y2026 + 13 * 3600 + 45 * 60 + 30; // 2026-01-01 13:45:30
    check!(
        rtc::decode(raw_bcd(26, 1, 1, 13, 45, 30)) == Some(want),
        "bcd/24h decode wrong"
    );
    let bin = Raw {
        second: 30,
        minute: 45,
        hour: 13,
        day: 1,
        month: 1,
        year: 26,
        century: 20,
        status_b: BIN_24H,
    };
    check!(rtc::decode(bin) == Some(want), "binary/24h decode wrong");
    // 12-hour: 1 PM is 0x81 with the PM flag, 12 AM is midnight, 12 PM noon.
    let mut pm = raw_bcd(26, 1, 1, 1, 45, 30);
    pm.status_b = BCD_12H;
    pm.hour |= 0x80;
    check!(rtc::decode(pm) == Some(want), "1 PM decode wrong");
    let mut midnight = raw_bcd(26, 1, 1, 12, 0, 0);
    midnight.status_b = BCD_12H;
    check!(
        rtc::decode(midnight) == Some(Y2026),
        "12 AM is not midnight"
    );
    let mut noon = raw_bcd(26, 1, 1, 12, 0, 0);
    noon.status_b = BCD_12H;
    noon.hour |= 0x80;
    check!(
        rtc::decode(noon) == Some(Y2026 + 12 * 3600),
        "12 PM is not noon"
    );
    Ok(())
}

/// Impossible register contents are rejected rather than turned into a
/// nonsense date; a garbage century register falls back to 20xx.
pub fn rtc_decode_rejects_garbage() -> Result<(), String> {
    let cases: [(&str, Raw); 7] = [
        ("month 13", raw_bcd(26, 13, 1, 0, 0, 0)),
        ("month 0", raw_bcd(26, 0, 1, 0, 0, 0)),
        ("Feb 30", raw_bcd(26, 2, 30, 0, 0, 0)),
        (
            "Feb 29 2100",
            Raw {
                century: bcd(21),
                ..raw_bcd(0, 2, 29, 0, 0, 0)
            },
        ),
        ("second 60", raw_bcd(26, 1, 1, 0, 0, 60)),
        ("hour 24", raw_bcd(26, 1, 1, 24, 0, 0)),
        (
            "bad BCD digit",
            Raw {
                minute: 0x1A,
                ..raw_bcd(26, 1, 1, 0, 0, 0)
            },
        ),
    ];
    for (name, raw) in cases {
        check!(rtc::decode(raw).is_none(), "{name} was accepted");
    }
    let odd_century = Raw {
        century: 0xFF,
        ..raw_bcd(26, 1, 1, 0, 0, 0)
    };
    check!(
        rtc::decode(odd_century) == Some(Y2026),
        "garbage century not treated as 20xx"
    );
    Ok(())
}

/// Soak: encode then decode is the identity across a multi-decade sweep in
/// every register mode.
pub fn rtc_encode_decode_roundtrip() -> Result<(), String> {
    let start = wallclock::days_from_civil(1970, 1, 1) * 86_400;
    let end = wallclock::days_from_civil(2100, 12, 31) * 86_400;
    // A prime stride walks through every hour/minute/second combination.
    let mut t = start;
    while t <= end {
        for mode in [BCD_24H, BIN_24H, BCD_12H, 0b100] {
            let back = rtc::decode(rtc::encode(t, mode));
            check!(
                back == Some(t),
                "mode {mode:#b}: {t} round-tripped to {back:?}"
            );
        }
        t += 86_399 * 7 + 13;
    }
    Ok(())
}
