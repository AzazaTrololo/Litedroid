//! The virtual SIM card: files the engine's modem reads at start.
//!
//! The engine looks for them next to the ramdisk and copies them into the
//! phone at its first start. Our ramdisk lies outside the image, and without
//! the files the engine silently turns the modem off, so we place them.

use std::fs;
use std::io;
use std::path::Path;

pub(crate) const FOLDER: &str = "data/misc/modem_simulator";
const CARD: &str = "iccprofile_for_sim0.xml";
const OPERATORS: &str = "etc/modem_simulator/files/numeric_operator.xml";

/// MCC and MNC of the operator on Google's card: T-Mobile, USA.
const STOCK_NUMERIC: &str = "310260";

/// What is missing here stays as Google made it, the same for all phones.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sim {
    pub operator: Option<Operator>,
    pub number: Option<String>,
    /// Number of the card itself.
    pub iccid: Option<String>,
    /// Digits of the IMSI after the MCC and MNC; those that do not fit are dropped.
    pub subscriber: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operator {
    pub name: String,
    /// MCC and MNC together, 5 or 6 digits.
    pub numeric: String,
}

pub(crate) fn install(source: &Path, target: &Path, sim: &Sim) -> io::Result<()> {
    let mut card = fs::read_to_string(source.join(CARD))?;
    let mut operators = fs::read_to_string(source.join(OPERATORS))?;
    let unknown = || io::Error::other("the SIM card file of this image has an unknown form");
    if *sim != Sim::default() {
        card = card_for(&card, sim).ok_or_else(unknown)?;
    }
    if let Some(operator) = &sim.operator {
        operators = operators_for(&operators, operator).ok_or_else(unknown)?;
    }
    let list = target.join(OPERATORS);
    if let Some(folder) = list.parent() {
        fs::create_dir_all(folder)?;
    }
    fs::write(target.join(CARD), card)?;
    fs::write(list, operators)
}

pub fn card_for(stock: &str, sim: &Sim) -> Option<String> {
    let numeric = sim.operator.as_ref().map_or(STOCK_NUMERIC, |operator| &operator.numeric);
    let imsi = format!("{numeric}{}", sim.subscriber.as_deref().unwrap_or_default());
    let mut text = replace(stock, "EF_IMSI", "<CIMI>", "</CIMI>", &format!("{imsi:0<15.15}"))?;
    if sim.operator.is_some() {
        // Last byte of EF_AD: how many digits of the IMSI are the MNC.
        let digits = numeric.len().checked_sub(3)?;
        let reply = format!(" p1=\"0\" p2=\"0\" p3=\"4\" data=\"\">144,0,{digits:08X}");
        text = replace(&text, "EF_AD", "cmd=\"B0\"", "</SIMIO>", &reply)?;
    }
    if let Some(iccid) = &sim.iccid {
        let pairs = swapped(iccid);
        let reply = format!(" p1=\"0\" p2=\"0\" p3=\"A\" data=\"\">144,0,{pairs:F<20}");
        text = replace(&text, "EF_ICCID", "cmd=\"B0\"", "</SIMIO>", &reply)?;
        text = replace(&text, "EF_ICCID", "<CCID>", "</CCID>", iccid)?;
    }
    match &sim.number {
        None => Some(text),
        Some(number) => {
            let record = format!(" p1=\"1\" p2=\"4\" p3=\"1C\" data=\"\">144,0,{}", msisdn(number));
            replace(&text, "EF_MSISDN", "cmd=\"B2\"", "</SIMIO>", &record)
        }
    }
}

/// Digits as a card keeps them: in pairs, the second one first.
fn swapped(digits: &str) -> String {
    let digits: Vec<char> = digits.chars().collect();
    digits.chunks(2).flat_map(|pair| [pair.get(1).copied().unwrap_or('F'), pair[0]]).collect()
}

/// EF_MSISDN record (3GPP TS 31.102): empty name, then the number.
fn msisdn(number: &str) -> String {
    let (kind, digits) = match number.strip_prefix('+') {
        Some(digits) => ("91", digits),
        None => ("81", number),
    };
    let pairs = swapped(digits);
    let length = pairs.len() / 2 + 1;
    format!("{:0<28}{length:02X}{kind}{pairs:F<20}FFFF", "")
}

pub fn operators_for(stock: &str, operator: &Operator) -> Option<String> {
    let Operator { name, numeric } = operator;
    let item = format!(" numeric=\"{numeric}\">{name}={name}");
    replace(stock, "string-array", "<item", "</item>", &item)
}

/// Replace what lies between `start` and `end` in the first match after `anchor`.
fn replace(text: &str, anchor: &str, start: &str, end: &str, new: &str) -> Option<String> {
    let from = text.find(anchor)?;
    let begin = from + text[from..].find(start)? + start.len();
    let finish = begin + text[begin..].find(end)?;
    Some(format!("{}{new}{}", &text[..begin], &text[finish..]))
}
