//! Where Google's own apps get what they download in the background.
//!
//! Measured with `tools/probe/traffic.py`: 36 of the 50 MB a new phone with
//! Android 17 loads come from `gvt1.com`, 11 of 87 with Android 14 from
//! `dl.google.com`. The other large servers (`storage.googleapis.com`,
//! `www.gstatic.com`, `fonts.gstatic.com`) serve sites and other apps, too, so
//! they stay; most of that ends with the settings of `Change::Sparing`.

use crate::proxy;

/// These and all names below them.
const SERVERS: [&str; 2] = ["gvt1.com", "dl.google.com"];

/// Whether a question for names is about one of these servers.
pub(crate) fn is_one(question: &[u8]) -> bool {
    let Some(name) = proxy::name(question) else { return false };
    SERVERS.iter().any(|server| {
        name.strip_suffix(server).is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_for_downloads_are_told_from_all_others() {
        let is = |name: &str| is_one(&proxy::question(name));
        assert!(is("dl.google.com") && is("DL.Google.com") && is("r3---sn-abc.gvt1.com"));
        assert!(!is("google.com") && !is("accounts.google.com") && !is("mygvt1.com"));
        assert!(!is_one(b"") && !is_one(&[0; 12]) && !is_one(&[9; 40]));
    }
}
