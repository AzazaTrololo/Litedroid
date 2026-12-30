//! What tells one phone from another of the same model.

use std::io;

use litedroid_profiles::Profile;
use serde::{Deserialize, Serialize};

use crate::CoreError;

/// Numbers a phone gets once and keeps. Android itself makes up the others,
/// like the `ANDROID_ID` of every app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub serial: String,
    pub number: String,
    /// Number of the SIM card itself.
    pub iccid: String,
    /// The IMSI without the digits of the operator.
    pub subscriber: String,
}

impl Identity {
    pub(crate) fn random(profile: &Profile) -> Result<Self, CoreError> {
        // Without letters that look like digits, as on real phones.
        const LETTERS: &[u8] = b"0123456789ABCDEFGHJKLMNPQRSTVWXYZ";
        let own = profile.sim.as_ref().and_then(|sim| sim.number.clone());
        let number = match own {
            Some(number) => number,
            // There is no area code 555, so this is nobody's number.
            None => format!("+1555{}{}", pick(b"23456789", 1)?, pick(DIGITS, 6)?),
        };
        // 89 is for phones, 01 for the USA.
        let card = format!("8901{}", pick(DIGITS, 14)?);
        Ok(Self {
            serial: pick(LETTERS, 11)?,
            number,
            iccid: format!("{card}{}", check_digit(&card)),
            subscriber: pick(DIGITS, 10)?,
        })
    }
}

/// A new value for Android's own `android_id`.
pub(crate) fn android_id() -> Result<String, CoreError> {
    pick(b"0123456789abcdef", 16)
}

const DIGITS: &[u8] = b"0123456789";

fn pick(from: &[u8], count: usize) -> Result<String, CoreError> {
    let mut bytes = vec![0; count];
    getrandom::fill(&mut bytes)
        .map_err(|e| CoreError::NoRandom(io::Error::other(e.to_string())))?;
    Ok(bytes.iter().map(|byte| char::from(from[usize::from(*byte) % from.len()])).collect())
}

/// Luhn's digit, the last one of every card number.
fn check_digit(digits: &str) -> u32 {
    let values = digits.chars().rev().filter_map(|digit| digit.to_digit(10)).enumerate();
    let sum: u32 = values
        .map(|(at, value)| if at % 2 == 0 { value * 2 / 10 + value * 2 % 10 } else { value })
        .sum();
    (10 - sum % 10) % 10
}
