//! What a battery of some size tells at some level.

/// Volts of a lithium battery at rest, for every tenth of its charge.
const VOLTS: [i64; 11] = [
    3_400_000, 3_640_000, 3_710_000, 3_760_000, 3_800_000, 3_860_000, 3_930_000, 4_010_000,
    4_110_000, 4_220_000, 4_370_000,
];

/// Files of the kernel and their values: millionths of volts, amperes and
/// ampere-hours, tenths of degrees.
pub fn values(capacity_mah: i64, level: i64, charging: bool) -> [(&'static str, i64); 7] {
    let level = level.clamp(0, 100);
    let step = (level / 10).min(9);
    let (low, high) = (VOLTS[step as usize], VOLTS[step as usize + 1]);
    let volts = low + (high - low) * (level - step * 10) / 10;
    let full = capacity_mah * 1000;
    // A phone in use with its screen on takes about this of its battery an hour.
    let (extra, current, warmth) =
        if charging { (110_000, full / 3, 324) } else { (0, -full / 13, 297) };
    [
        ("voltage_now", volts + extra),
        ("charge_counter", full / 100 * level),
        ("charge_full", full),
        ("current_now", current),
        ("current_avg", current),
        ("cycle_count", 87),
        ("temp", warmth),
    ]
}

/// The current at some moment, for the average of an hour and any number. A
/// charger is steady. A phone in use takes little most of the time and a lot
/// whenever there is something to draw or to load.
pub fn moment(average: i64, random: u32) -> i64 {
    let (dice, fine) = (random % 3, i64::from(random / 3 % 1000));
    let thousandths = match (average >= 0, dice) {
        (true, _) => 970 + fine * 60 / 1000,
        (false, 0) => 1500 + fine * 800 / 1000,
        (false, _) => 400 + fine * 230 / 1000,
    };
    average * thousandths / 1000
}
