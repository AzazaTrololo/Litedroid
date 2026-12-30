//! Moving along a GPX track.

use litedroid_engine::Place;
use serde::{Deserialize, Serialize};

use crate::CoreError;

const EARTH_RADIUS_M: f64 = 6_371_000.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Route {
    pub stops: Vec<Stop>,
    pub repeat: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Stop {
    pub latitude: f64,
    pub longitude: f64,
    pub altitude: f64,
    /// Seconds from the start of the route.
    pub at: f64,
}

impl Route {
    /// Without a speed the pace recorded in the file is used, or a walk of 5 km/h.
    pub fn from_gpx(text: &str, speed_kmh: Option<f64>, repeat: bool) -> Result<Self, CoreError> {
        let bad = |problem: &str| CoreError::BadRoute(problem.to_string());
        if speed_kmh.is_some_and(|speed| !(0.1..=1200.0).contains(&speed)) {
            return Err(bad("speed must be between 0.1 and 1200 km/h"));
        }
        let document = roxmltree::Document::parse(text).map_err(|e| bad(&e.to_string()))?;
        let named = |name: &str| -> Vec<roxmltree::Node> {
            document.descendants().filter(|node| node.tag_name().name() == name).collect()
        };
        let points = ["trkpt", "rtept", "wpt"].map(named).into_iter().find(|p| p.len() > 1);
        let points = points.ok_or_else(|| bad("the file has fewer than two points"))?;

        let mut stops = Vec::with_capacity(points.len());
        let mut times = Vec::with_capacity(points.len());
        for point in &points {
            let number = |text: Option<&str>| text.and_then(|t| t.trim().parse::<f64>().ok());
            let child = |name: &str| {
                point.children().find(|c| c.tag_name().name() == name).and_then(|c| c.text())
            };
            let latitude = number(point.attribute("lat"));
            let longitude = number(point.attribute("lon"));
            let (Some(latitude), Some(longitude)) = (latitude, longitude) else {
                return Err(bad("a point has no lat or lon"));
            };
            if !(-90.0..=90.0).contains(&latitude) || !(-180.0..=180.0).contains(&longitude) {
                return Err(bad("a point lies outside the globe"));
            }
            let altitude = number(child("ele")).unwrap_or(0.0).clamp(-500.0, 20_000.0);
            stops.push(Stop { latitude, longitude, altitude, at: 0.0 });
            times.push(child("time").and_then(unix_seconds));
        }

        let recorded: Option<Vec<f64>> = times.into_iter().collect();
        let recorded = recorded.filter(|t| t.is_sorted() && t.last() > t.first());
        match (speed_kmh, recorded) {
            (None, Some(times)) => {
                for (stop, time) in stops.iter_mut().zip(&times) {
                    stop.at = time - times[0];
                }
            }
            (speed, _) => {
                let speed = speed.unwrap_or(5.0) / 3.6;
                for i in 1..stops.len() {
                    stops[i].at = stops[i - 1].at + distance(&stops[i - 1], &stops[i]) / speed;
                }
            }
        }
        if stops.last().is_none_or(|stop| stop.at <= 0.0) {
            return Err(bad("all points are at the same place"));
        }
        Ok(Self { stops, repeat })
    }

    pub fn seconds(&self) -> f64 {
        self.stops.last().map_or(0.0, |stop| stop.at)
    }

    /// Position after so many seconds; `None` once the route is over.
    pub fn at(&self, seconds: f64) -> Option<Place> {
        let total = self.seconds();
        let now = if self.repeat && total > 0.0 { seconds % total } else { seconds };
        if now >= total {
            return None;
        }
        let next = self.stops.iter().position(|stop| stop.at > now)?;
        let (from, to) = (self.stops.get(next.checked_sub(1)?)?, &self.stops[next]);
        let span = to.at - from.at;
        let part = (now - from.at) / span;
        let between = |a: f64, b: f64| a + (b - a) * part;
        Some(Place {
            latitude: between(from.latitude, to.latitude),
            longitude: between(from.longitude, to.longitude),
            altitude: between(from.altitude, to.altitude),
            // Bad tracks jump; Android would not report more either.
            speed: (distance(from, to) / span).min(350.0),
            bearing: bearing(from, to),
        })
    }

    /// Where the phone stays after the route.
    pub fn end(&self) -> Option<Place> {
        let Stop { latitude, longitude, altitude, .. } = *self.stops.last()?;
        Some(Place { latitude, longitude, altitude, speed: 0.0, bearing: 0.0 })
    }
}

fn distance(from: &Stop, to: &Stop) -> f64 {
    let half = |a: f64, b: f64| ((b - a).to_radians() / 2.0).sin().powi(2);
    let shrink = from.latitude.to_radians().cos() * to.latitude.to_radians().cos();
    let square = half(from.latitude, to.latitude) + shrink * half(from.longitude, to.longitude);
    2.0 * EARTH_RADIUS_M * square.sqrt().min(1.0).asin()
}

fn bearing(from: &Stop, to: &Stop) -> f64 {
    let (a, b) = (from.latitude.to_radians(), to.latitude.to_radians());
    let turn = (to.longitude - from.longitude).to_radians();
    let east = turn.sin() * b.cos();
    let north = a.cos() * b.sin() - a.sin() * b.cos() * turn.cos();
    east.atan2(north).to_degrees().rem_euclid(360.0)
}

/// GPX times look like `2026-12-25T10:00:00Z`, sometimes with a fraction or an offset.
fn unix_seconds(text: &str) -> Option<f64> {
    let (date, clock) = text.trim().split_once('T')?;
    let mut date = date.splitn(3, '-').map(|part| part.parse::<i64>().ok());
    let (year, month, day) = (date.next()??, date.next()??, date.next()??);
    let (clock, offset) = match clock.find(['Z', '+', '-']) {
        Some(at) => clock.split_at(at),
        None => (clock, "Z"),
    };
    let mut parts = clock.splitn(3, ':').map(|part| part.parse::<f64>().ok());
    let (hours, minutes, seconds) = (parts.next()??, parts.next()??, parts.next()??);
    let shift = match offset.split_at_checked(1)? {
        ("Z", _) => 0.0,
        (sign, rest) => {
            let (h, m) = rest.split_once(':')?;
            let shift = h.parse::<f64>().ok()? * 3600.0 + m.parse::<f64>().ok()? * 60.0;
            if sign == "-" { -shift } else { shift }
        }
    };
    // Days since 1970 in the Gregorian calendar, counting years from March.
    let (y, m) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    let days =
        y * 365 + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) + (m * 153 + 2) / 5 + day
            - 719_469;
    Some(days as f64 * 86_400.0 + hours * 3600.0 + minutes * 60.0 + seconds - shift)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TIMED: &str = r#"<gpx xmlns="http://www.topografix.com/GPX/1/1"><trk><trkseg>
        <trkpt lat="50.0" lon="30.0"><ele>100</ele><time>2026-12-25T10:00:00Z</time></trkpt>
        <trkpt lat="50.001" lon="30.0"><ele>200</ele><time>2026-12-25T10:00:10.0Z</time></trkpt>
        <trkpt lat="50.001" lon="30.001"><ele>200</ele><time>2026-12-25T13:00:20+03:00</time></trkpt>
        </trkseg></trk></gpx>"#;

    #[test]
    fn follows_the_recorded_pace() {
        let route = Route::from_gpx(TIMED, None, false).unwrap();
        assert_eq!(route.seconds(), 20.0);
        let place = route.at(5.0).unwrap();
        assert!((place.latitude - 50.0005).abs() < 1e-9 && place.altitude == 150.0);
        // 0.001 degrees of latitude are 111.2 m, done in 10 s, due north.
        assert!((place.speed - 11.12).abs() < 0.01 && place.bearing.abs() < 0.01, "{place:?}");
        assert!((route.at(15.0).unwrap().bearing - 90.0).abs() < 0.01);
    }

    #[test]
    fn a_given_speed_replaces_the_recorded_pace() {
        let route = Route::from_gpx(TIMED, Some(36.0), false).unwrap();
        assert!((route.at(1.0).unwrap().speed - 10.0).abs() < 0.01);
        assert!((route.seconds() - 18.3).abs() < 0.1, "{}", route.seconds());
    }

    #[test]
    fn ends_at_the_last_point_or_starts_over() {
        let once = Route::from_gpx(TIMED, None, false).unwrap();
        assert_eq!(once.at(20.0), None);
        assert_eq!(once.end().unwrap().longitude, 30.001);
        let again = Route::from_gpx(TIMED, None, true).unwrap();
        assert_eq!(again.at(25.0), again.at(5.0));
    }

    #[test]
    fn refuses_files_that_are_not_a_route() {
        let one = r#"<gpx><trkpt lat="1" lon="1"/></gpx>"#;
        let same = r#"<gpx><rtept lat="1" lon="1"/><rtept lat="1" lon="1"/></gpx>"#;
        let far = r#"<gpx><rtept lat="1" lon="1"/><rtept lat="100" lon="1"/></gpx>"#;
        for text in ["", "no", one, same, far] {
            assert!(Route::from_gpx(text, None, false).is_err(), "{text}");
        }
        assert!(Route::from_gpx(TIMED, Some(0.0), false).is_err());
    }

    #[test]
    fn knows_the_calendar() {
        assert_eq!(unix_seconds("1970-01-01T00:00:00Z"), Some(0.0));
        assert_eq!(unix_seconds("2000-03-01T00:00:00Z"), Some(951_868_800.0));
        assert_eq!(unix_seconds("2026-12-25T12:00:00+02:00"), Some(1_798_192_800.0));
        assert_eq!(unix_seconds("yesterday"), None);
    }
}
