//! State of a phone that people change: where it is, how it is held, its network.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;

use litedroid_engine::{Battery, Change, Exit, Network, Place, Posture, Proxy};
use litedroid_profiles::{NetworkType, Profile};
use serde::{Deserialize, Serialize};

use crate::abroad;

/// What was chosen; `None` means Android's own default was left alone.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Without one it lives by itself, see `battery::natural`.
    pub battery: Option<Battery>,
    pub place: Option<Place>,
    /// The phone follows a route kept in its own file.
    pub on_route: bool,
    pub motion: Motion,
    pub turn: Turn,
    pub picture: Option<PathBuf>,
    pub network: Option<Network>,
    pub language: Option<String>,
    pub timezone: Option<String>,
    /// Whether apps can become root. A phone that had it needs to be told that
    /// it is over, as its saved state still has it.
    pub root: Option<bool>,
    /// Whether Android itself opens the connections, through a network adapter
    /// of Windows, or the engine does it for the phone. A new phone has it if
    /// there are adapters. If none is free, a start goes on without.
    pub direct: bool,
    /// Goes before `direct`.
    pub proxy: Option<Proxied>,
    /// One that is not used now, kept so that nobody has to type it again.
    pub spare_proxy: Option<Proxied>,
}

/// A proxy all connections of a phone go through.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Proxied {
    pub address: Proxy,
    /// The phone takes language, time zone and place from where the proxy ends.
    /// Those chosen by hand are kept and come back without the proxy.
    pub follow: bool,
    /// Google's own apps download nothing in the background, and all apps see a
    /// network that costs money.
    #[serde(default = "yes")]
    pub saving: bool,
    /// Its other end, as it was at the last start.
    #[serde(default)]
    pub exit: Option<Exit>,
}

/// All phones with a proxy did that before it could be chosen.
fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Motion {
    /// Lies still, as an emulator normally does.
    #[default]
    Still,
    Hand,
    Walk,
}

/// Which way up the phone is held.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Turn {
    #[default]
    Portrait,
    Landscape,
    ReversePortrait,
    ReverseLandscape,
}

impl Turn {
    /// Quarter turns as in `Frame::rotation`.
    pub fn rotation(self) -> u8 {
        self as u8
    }
}

/// Languages with letters of their own.
const OTHER_LETTERS: [&str; 47] = [
    "am", "ar", "as", "be", "bg", "bn", "ckb", "el", "fa", "gu", "he", "hi", "hy", "iw", "ja",
    "ka", "kk", "km", "kn", "ko", "ky", "lo", "mk", "ml", "mn", "mr", "my", "ne", "or", "pa", "ps",
    "ru", "sa", "sd", "si", "sr", "ta", "te", "tg", "th", "ti", "tt", "ug", "uk", "ur", "yue",
    "zh",
];

impl Settings {
    pub fn from_profile(profile: &Profile) -> Self {
        let network = |kind| match kind {
            NetworkType::Wifi => Network::Wifi,
            NetworkType::FiveG => Network::FiveG,
            NetworkType::Lte => Network::Lte,
            NetworkType::ThreeG => Network::ThreeG,
            NetworkType::None => Network::Offline,
        };
        let locale = profile.locale.as_ref();
        Self {
            battery: profile
                .battery
                .as_ref()
                .and_then(|b| Some(Battery { level: b.level?, charging: b.charging })),
            network: profile.network.as_ref().map(|n| network(n.kind)),
            language: locale.and_then(|l| l.language.clone()),
            timezone: locale.and_then(|l| l.timezone.clone()),
            ..Self::default()
        }
    }

    pub(crate) fn remember(&mut self, change: &Change) {
        match change.clone() {
            Change::Battery(battery) => self.battery = Some(battery),
            Change::Place(place) => {
                self.place = Some(place);
                self.on_route = false;
            }
            Change::Picture(picture) => self.picture = picture,
            Change::Network(network) => self.network = Some(network),
            Change::Language(tag) => self.language = Some(tag),
            Change::Timezone(zone) => self.timezone = Some(zone),
            Change::Root(on) => self.root = Some(on),
            // Posture follows from `motion`, the look from the profile.
            Change::Posture(_)
            | Change::Look(_)
            | Change::AccessPoint(_)
            | Change::Quiet
            | Change::Nfc
            | Change::Sparing(_)
            | Change::Renew(_)
            | Change::Gpu(_)
            | Change::Mend
            | Change::Storage(_)
            | Change::Light(_) => {}
        }
    }

    /// Tells apart what only a start can change: the way to the network. It is
    /// kept with a running phone, so it must not give away the password.
    pub(crate) fn network_print(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        match &self.proxy {
            Some(Proxied { address, follow, saving, .. }) => {
                (address, follow, saving).hash(&mut hasher);
            }
            None => self.direct.hash(&mut hasher),
        }
        hasher.finish()
    }

    /// Language, time zone and place are not chosen by hand now.
    pub fn follows(&self) -> bool {
        self.proxy.as_ref().is_some_and(|proxied| proxied.follow)
    }

    /// With what the phone takes from the place of its proxy.
    pub(crate) fn in_effect(self) -> Self {
        let exit = self.proxy.as_ref().filter(|proxied| proxied.follow);
        let site = exit.and_then(|proxied| proxied.exit.as_ref()?.place.as_ref());
        let Some((language, timezone, place)) = site.and_then(abroad::there) else { return self };
        Self {
            language: Some(language),
            timezone: Some(timezone),
            place: Some(place),
            on_route: false,
            ..self
        }
    }

    /// Everything to tell a phone that has just started, but the language.
    pub(crate) fn changes(&self) -> Vec<Change> {
        // The saved state may have been held differently.
        let mut changes = vec![Change::Posture(self.posture(0.0))];
        changes.extend(self.battery.map(Change::Battery));
        changes.extend(self.place.map(Change::Place));
        changes.extend(self.picture.clone().map(|picture| Change::Picture(Some(picture))));
        changes.extend(self.timezone.clone().map(Change::Timezone));
        changes.extend(self.root.map(Change::Root));
        // Last, because it waits until the connection is up.
        changes.extend(self.network.map(Change::Network));
        changes
    }

    /// Whether the keyboard on the screen has Latin letters in this language.
    pub(crate) fn writes_latin(&self) -> bool {
        let tag = self.language.as_deref().unwrap_or_default();
        let mut parts = tag.split('-');
        let language = parts.next().unwrap_or_default();
        !OTHER_LETTERS.contains(&language) || parts.any(|part| part == "Latn")
    }

    /// How the phone is held at this moment of its movement.
    pub(crate) fn posture(&self, seconds: f64) -> Posture {
        let quarter = match self.turn {
            Turn::Portrait => 0.0,
            Turn::Landscape => 90.0,
            Turn::ReversePortrait => 180.0,
            Turn::ReverseLandscape => -90.0,
        };
        let held = self.motion.posture(seconds);
        Posture { roll: held.roll + quarter, ..held }
    }
}

impl Motion {
    /// Several slow waves that never line up look random but stay smooth.
    fn posture(self, seconds: f64) -> Posture {
        let wave = |hz: f64, shift: f64| (seconds * hz * std::f64::consts::TAU + shift).sin();
        let drift = |shift: f64| {
            0.5 * wave(0.31, shift) + 0.3 * wave(0.83, shift * 2.0) + 0.2 * wave(2.17, shift * 3.0)
        };
        let (pitch, sway, step, tremor) = match self {
            // The engine's own resting position. No real sensor is ever quite
            // still; this is too little for an app to think that it moves.
            Self::Still => (-4.75, 0.02, 0.0, 0.0003),
            Self::Hand => (-38.0, 1.2, 0.0, 0.002),
            // About two steps per second.
            Self::Walk => (-35.0, 4.0, 3.0, 0.02),
        };
        Posture {
            pitch: (pitch + sway * drift(1.0) + step * wave(1.9, 0.0)) as f32,
            yaw: (sway * drift(2.0)) as f32,
            roll: (sway * drift(4.0) + step * 0.5 * wave(0.95, 1.0)) as f32,
            tremor,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_phone_moves_a_little_and_a_still_one_hardly_at_all() {
        let spread = |motion: Motion| {
            let pitch: Vec<f32> =
                (0..100).map(|i| motion.posture(f64::from(i) / 10.0).pitch).collect();
            pitch.iter().fold(f32::MIN, |a, b| a.max(*b))
                - pitch.iter().fold(f32::MAX, |a, b| a.min(*b))
        };
        assert!((0.001..0.05).contains(&spread(Motion::Still)));
        assert!((0.5..3.0).contains(&spread(Motion::Hand)));
        assert!(spread(Motion::Walk) > spread(Motion::Hand));
    }

    #[test]
    fn a_point_ends_the_route() {
        let mut settings = Settings { on_route: true, ..Settings::default() };
        let place =
            Place { latitude: 1.0, longitude: 2.0, altitude: 0.0, speed: 0.0, bearing: 0.0 };
        settings.remember(&Change::Place(place));
        assert!(!settings.on_route);
        assert_eq!(settings.changes()[1..], [Change::Place(place)]);
    }
}
