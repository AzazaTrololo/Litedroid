//! What a phone is like in the country where its proxy ends.

use litedroid_engine::{Change, Place, Site};

/// Language spoken in a country, and its script where a language has two. The
/// countries come from the manager of Marlin; elsewhere it is English.
const LANGUAGES: [(&str, &str); 31] = [
    ("en", "US PH GB CA AU IN NZ ZA IE SG"),
    ("de", "DE AT CH"),
    ("fr", "FR"),
    ("nl", "NL BE"),
    ("es", "ES MX AR CO CL PE EC UY PY BO VE CR PA DO GT HN NI SV"),
    ("pt", "PT BR"),
    ("it", "IT"),
    ("pl", "PL"),
    ("cs", "CZ"),
    ("sk", "SK"),
    ("hu", "HU"),
    ("ro", "RO"),
    ("bg", "BG"),
    ("el", "GR"),
    ("tr", "TR"),
    ("uk", "UA"),
    ("ru", "RU KZ BY"),
    ("hr", "HR"),
    ("sl", "SI"),
    ("lt", "LT"),
    ("lv", "LV"),
    ("et", "EE"),
    ("fi", "FI"),
    ("sv", "SE"),
    ("nb", "NO"),
    ("da", "DK"),
    ("ja", "JP"),
    ("ko", "KR"),
    ("th", "TH"),
    ("vi", "VN"),
    ("id", "ID"),
];

/// As Android calls the language of a phone from this country, two letters.
pub fn language(country: &str) -> String {
    let spoken = LANGUAGES.iter().find(|(_, countries)| countries.split(' ').any(|c| c == country));
    match spoken {
        Some((language, _)) => format!("{language}-{country}"),
        None => "en-US".to_string(),
    }
}

/// What to tell a phone there; `None` if the answer about the place is nonsense.
/// It came through a proxy, so it is not trusted.
pub(crate) fn there(site: &Site) -> Option<(String, String, Place)> {
    let place = Place {
        latitude: site.latitude,
        longitude: site.longitude,
        altitude: 0.0,
        speed: 0.0,
        bearing: 0.0,
    };
    let good = Change::Timezone(site.timezone.clone()).check().is_ok()
        && Change::Place(place).check().is_ok();
    good.then(|| (language(&site.country), site.timezone.clone(), place))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_country_is_there_once() {
        let mut all: Vec<&str> = LANGUAGES.iter().flat_map(|(_, c)| c.split(' ')).collect();
        let count = all.len();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), count);
        for country in all {
            assert!(Change::Language(language(country)).check().is_ok(), "{country}");
        }
    }

    #[test]
    fn a_language_has_the_country_of_the_proxy() {
        for (country, wanted) in [("AT", "de-AT"), ("MX", "es-MX"), ("XX", "en-US"), ("", "en-US")]
        {
            assert_eq!(language(country), wanted);
        }
    }

    #[test]
    fn nonsense_is_not_told_to_a_phone() {
        let site = Site {
            country: "DE".into(),
            city: "Berlin".into(),
            timezone: "Europe/Berlin".into(),
            latitude: 52.5,
            longitude: 13.4,
        };
        assert_eq!(there(&site).unwrap().0, "de-DE");
        assert!(there(&Site { timezone: "$(reboot)".into(), ..site.clone() }).is_none());
        assert!(there(&Site { latitude: 1e9, ..site }).is_none());
    }
}
