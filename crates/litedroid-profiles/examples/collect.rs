//! Try the collector without a real phone: print the questions, or turn the
//! answers from the standard input into a profile.
//!
//!     collect ask > ask.sh
//!     litedroid shell <phone> -- "$(cat ask.sh)" | collect

use std::error::Error;
use std::io::{Read, stdin};

use litedroid_profiles::collect;

fn main() -> Result<(), Box<dyn Error>> {
    if std::env::args().nth(1).as_deref() == Some("ask") {
        println!("{}", collect::QUESTIONS);
        return Ok(());
    }
    let mut answers = String::new();
    stdin().read_to_string(&mut answers)?;
    print!("{}", collect::profile(&answers)?.to_toml()?);
    Ok(())
}
