//! A battery that lives by itself while nobody sets it.

use std::hash::{DefaultHasher, Hash, Hasher};

use litedroid_engine::Battery;

/// In use for so long, then at a charger.
const IN_USE: u64 = 9 * 3600;
const AT_CHARGER: u64 = 75 * 60;
const FULL: u64 = 95;
const LOW: u64 = 25;

/// The battery of this phone at some moment, in seconds since 1970. It goes on
/// while the phone is off, so nothing has to be kept and nothing ever jumps.
/// Every phone is at another point of its day.
pub fn natural(name: &str, now: u64) -> Battery {
    let mut hasher = DefaultHasher::new();
    name.hash(&mut hasher);
    let day = IN_USE + AT_CHARGER;
    let time = (now + hasher.finish() % day) % day;
    let charging = time >= IN_USE;
    let level = if charging {
        LOW + (FULL - LOW) * (time - IN_USE) / AT_CHARGER
    } else {
        LOW + (FULL - LOW) * (IN_USE - time) / IN_USE
    };
    Battery { level: level as u8, charging }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_goes_down_and_up_without_a_jump() {
        let levels: Vec<Battery> =
            (0..2000).map(|minute| natural("t1", 1_798_000_000 + minute * 60)).collect();
        for pair in levels.windows(2) {
            let step = i16::from(pair[1].level) - i16::from(pair[0].level);
            assert!(step == 0 || step == if pair[0].charging { 1 } else { -1 }, "{pair:?}");
        }
        let range = levels.iter().map(|battery| battery.level);
        assert_eq!((range.clone().min(), range.max()), (Some(25), Some(94)));
        let charging = levels.iter().filter(|battery| battery.charging).count();
        assert!((200..400).contains(&charging), "{charging}");
    }

    #[test]
    fn phones_do_not_live_in_step() {
        let levels = ["t1", "t2", "t3", "t4"].map(|name| natural(name, 1_798_000_000).level);
        assert!(levels.iter().any(|level| *level != levels[0]), "{levels:?}");
    }
}
