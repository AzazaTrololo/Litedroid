//! What people see and do on the screen of a phone.

use std::io;

use serde::{Deserialize, Serialize};

/// One picture of the screen: RGB, 3 bytes per pixel, top row first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    /// Quarter turns of the phone, 0 to 3; the picture is already turned.
    pub rotation: u8,
    pub pixels: Vec<u8>,
}

impl Frame {
    /// The same picture as seen with the phone turned this way.
    pub fn turned_to(self, rotation: u8) -> Frame {
        let turns = (rotation + 4 - self.rotation % 4) % 4;
        let (width, height) = (self.width as usize, self.height as usize);
        let pixels = match turns {
            0 => return Frame { rotation, ..self },
            2 => self.pixels.as_chunks::<3>().0.iter().rev().flatten().copied().collect(),
            _ => {
                let mut turned = Vec::with_capacity(self.pixels.len());
                for step in 0..width {
                    // Counterclockwise the right column becomes the top row.
                    let column = if turns == 1 { width - 1 - step } else { step };
                    for line in 0..height {
                        let row = if turns == 1 { line } else { height - 1 - line };
                        let at = (row * width + column) * 3;
                        turned.extend_from_slice(&self.pixels[at..at + 3]);
                    }
                }
                turned
            }
        };
        let (width, height) =
            if turns == 2 { (self.width, self.height) } else { (self.height, self.width) };
        Frame { width, height, rotation, pixels }
    }

    pub fn to_png(&self) -> io::Result<Vec<u8>> {
        let mut file = Vec::new();
        let mut encoder = png::Encoder::new(&mut file, self.width, self.height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        encoder.write_header()?.write_image_data(&self.pixels)?;
        Ok(file)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Input {
    Touch(Touch),
    /// A W3C key name; `GoHome`, `GoBack`, `AppSwitch` and `Power` are the buttons.
    Key(String),
    /// Typed: the end of a line is the key Enter, a tab the key Tab.
    Text(String),
    /// Goes into the clipboard of Android and from there into the app as it is.
    Paste(String),
}

/// How a part of a typed text gets into the phone.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Part<'a> {
    Keys(&'a str),
    Paste(&'a str),
}

/// The engine has room for 64 changes of keys and silently drops the rest. A
/// letter takes four, a capital one eight. Measured: 4 capitals at once always
/// arrived, 8 did not.
const AT_ONCE: usize = 4;

/// The keyboard of the engine knows ASCII only, and little of it at once.
pub(crate) fn parts(text: &str) -> Vec<Part<'_>> {
    let mut parts = Vec::new();
    for line in text.split_inclusive(['\n', '\t']) {
        let words = line.trim_end_matches(['\n', '\t']);
        let easy = words.len() <= AT_ONCE && words.bytes().all(|b| matches!(b, b' '..=b'~'));
        parts.extend((!words.is_empty()).then_some(if easy {
            Part::Keys(words)
        } else {
            Part::Paste(words)
        }));
        let end = &line[words.len()..];
        parts.extend((!end.is_empty()).then_some(Part::Keys(end)));
    }
    parts
}

/// A finger. The point is in pixels of the phone held upright.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Touch {
    pub x: i32,
    pub y: i32,
    #[serde(default)]
    pub id: i32,
    pub down: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(width: u32, rotation: u8, cells: &str) -> Frame {
        let height = cells.len() as u32 / width;
        Frame { width, height, rotation, pixels: cells.bytes().flat_map(|c| [c; 3]).collect() }
    }

    #[test]
    fn a_picture_is_turned_like_the_phone() {
        let upright = picture(2, 0, "abcdef");
        // Measured: in landscape the top right corner of the phone comes first.
        assert_eq!(upright.clone().turned_to(1), picture(3, 1, "bdface"));
        assert_eq!(upright.clone().turned_to(2), picture(2, 2, "fedcba"));
        assert_eq!(upright.clone().turned_to(3), picture(3, 3, "ecafdb"));
        for from in 0..4 {
            for to in 0..4 {
                let there = upright.clone().turned_to(from).turned_to(to);
                assert_eq!(there, upright.clone().turned_to(to), "{from} to {to}");
            }
        }
    }

    #[test]
    fn a_text_never_floods_the_keyboard() {
        use Part::{Keys, Paste};
        let link = "https://abrahamjuliot.github.io/creepjs/";
        assert_eq!(parts(link), [Paste(link)]);
        assert_eq!(parts("a"), [Keys("a")]);
        assert_eq!(parts("WXYZ"), [Keys("WXYZ")]);
        assert_eq!(parts("ї"), [Paste("ї")]);
        // Enter and Tab stay keys, as they send a form or go to its next field.
        let form = [Keys("me"), Keys("\t"), Paste("secret"), Keys("\n"), Keys("\n")];
        assert_eq!(parts("me\tsecret\n\n"), form);
        assert_eq!(parts(""), []);
    }

    #[test]
    fn a_picture_becomes_a_png() {
        let file = picture(2, 0, "abcdef").to_png().unwrap();
        let mut reader = png::Decoder::new(io::Cursor::new(file)).read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut pixels).unwrap();
        assert_eq!((info.width, info.height), (2, 3));
        assert_eq!(pixels, picture(2, 0, "abcdef").pixels);
    }
}
