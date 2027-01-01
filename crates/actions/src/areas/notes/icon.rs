//! A small picture, kept as a `data:` address in one setting.
//!
//! It is a file from a person, and everybody who sees the app gets it from the dashboard's own
//! address. So it has to be a whole PNG or WebP, with nothing in front of it or behind it.

use base64::{Engine, prelude::BASE64_STANDARD};
use podnest_core::{Error, Result};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const LARGEST: usize = 100 * 1024;
/// In pixels. A tiny file can hold a huge picture, and every list of apps would draw it.
const LONGEST_SIDE: u32 = 512;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Icon {
    /// `image/png` or `image/webp`, found by looking into the file.
    pub kind: &'static str,
    pub bytes: Vec<u8>,
}

impl Icon {
    /// Reads `data:image/png;base64,…` and refuses everything that is not a small, safe picture.
    pub fn parse(text: &str) -> Result<Self> {
        let refuse = |message: &str| Err(Error::invalid("picture", message));
        let wrong = "The icon must be a PNG or WebP picture, as data:image/png;base64,…";
        let too_large = "The icon is larger than 100 KB.";
        let Some((said, data)) =
            text.strip_prefix("data:").and_then(|rest| rest.split_once(";base64,"))
        else {
            return refuse(wrong);
        };
        // Checked before decoding too, so that a huge text costs nothing.
        if data.len() > LARGEST.div_ceil(3) * 4 {
            return refuse(too_large);
        }
        let Ok(bytes) = BASE64_STANDARD.decode(data) else { return refuse(wrong) };
        if bytes.len() > LARGEST {
            return refuse(too_large);
        }
        let found = match said {
            "image/png" => png_size(&bytes).map(|size| ("image/png", size)),
            "image/webp" => webp_size(&bytes).map(|size| ("image/webp", size)),
            _ => None,
        };
        let Some((kind, (width, height))) = found else { return refuse(wrong) };
        if !(1..=LONGEST_SIDE).contains(&width) || !(1..=LONGEST_SIDE).contains(&height) {
            return refuse("The icon can be at most 512 pixels wide and high.");
        }
        Ok(Self { kind, bytes })
    }

    /// For the history, which must not show the whole file.
    pub(super) fn describe(&self) -> Value {
        let hash: String =
            Sha256::digest(&self.bytes).iter().take(8).map(|byte| format!("{byte:02x}")).collect();
        json!({ "kind": self.kind, "bytes": self.bytes.len(), "version": hash })
    }
}

fn u32_at(bytes: &[u8], at: usize, read: fn([u8; 4]) -> u32) -> Option<u32> {
    Some(read(bytes.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

/// The width and height, if the file is a PNG from its first to its last byte.
fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut rest = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
    let mut size = None;
    loop {
        // Its length, its name, what is in it, and a checksum.
        let length = usize::try_from(u32_at(rest, 0, u32::from_be_bytes)?).ok()?;
        let name = rest.get(4..8)?;
        let inside = rest.get(8..length.checked_add(8)?)?;
        rest = rest.get(length.checked_add(12)?..)?;
        match (size, name) {
            (None, b"IHDR") if length == 13 => {
                let read = |at| u32_at(inside, at, u32::from_be_bytes);
                size = Some((read(0)?, read(4)?));
            }
            // Always the first one, and there only once.
            (None, _) | (Some(_), b"IHDR") => return None,
            (Some(_), b"IEND") => return size.filter(|_| rest.is_empty()),
            _ => {}
        }
    }
}

/// The same for a WebP.
fn webp_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let length = usize::try_from(u32_at(bytes, 4, u32::from_le_bytes)?).ok()?;
    if !bytes.starts_with(b"RIFF") || length.checked_add(8)? != bytes.len() {
        return None;
    }
    let inside = bytes.get(20..)?;
    let wide =
        |at: usize| Some(u32::from(u16::from_le_bytes([*inside.get(at)?, *inside.get(at + 1)?])));
    match bytes.get(8..16)? {
        b"WEBPVP8 " if inside.get(3..6)? == b"\x9d\x01\x2a" => {
            Some((wide(6)? & 0x3fff, wide(8)? & 0x3fff))
        }
        b"WEBPVP8L" if inside.first()? == &0x2f => {
            let bits = u32_at(inside, 1, u32::from_le_bytes)?;
            Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
        }
        b"WEBPVP8X" => {
            let three = |at: usize| Some(wide(at)? | u32::from(*inside.get(at + 2)?) << 16);
            Some((three(4)? + 1, three(7)? + 1))
        }
        _ => None,
    }
}

#[cfg(test)]
pub(super) mod testing {
    /// The parts of a PNG, with `more` bytes in it. Its checksums are not right.
    pub fn png(width: u32, height: u32, more: usize) -> Vec<u8> {
        let mut file = b"\x89PNG\r\n\x1a\n".to_vec();
        let header = [&width.to_be_bytes()[..], &height.to_be_bytes(), &[8, 6, 0, 0, 0]].concat();
        for (name, inside) in [(b"IHDR", header), (b"IDAT", vec![0; more]), (b"IEND", vec![])] {
            file.extend(u32::try_from(inside.len()).unwrap().to_be_bytes());
            file.extend(name);
            file.extend(inside);
            file.extend([0; 4]);
        }
        file
    }
}

#[cfg(test)]
mod tests {
    use super::{testing::png, *};

    fn webp(name: &[u8; 4], inside: &[u8]) -> Vec<u8> {
        let length = |bytes: usize| u32::try_from(bytes).unwrap().to_le_bytes();
        let body = [b"WEBP", &name[..], &length(inside.len()), inside].concat();
        [b"RIFF", &length(body.len())[..], &body].concat()
    }

    fn parse(kind: &str, bytes: &[u8]) -> Result<Icon> {
        Icon::parse(&format!("data:{kind};base64,{}", BASE64_STANDARD.encode(bytes)))
    }

    #[test]
    fn small_png_and_webp_pictures_are_taken() {
        let file = png(128, 64, 10);
        let icon = parse("image/png", &file).unwrap();
        assert_eq!((icon.kind, icon.bytes), ("image/png", file));
        parse("image/png", &png(512, 512, 0)).unwrap();
        // 200 wide and 100 high, in the three ways to write a WebP.
        let lossy = webp(b"VP8 ", &[0, 0, 0, 0x9d, 1, 0x2a, 200, 0, 100, 0]);
        let lossless = webp(b"VP8L", &[&[0x2f][..], &(199 | 99_u32 << 14).to_le_bytes()].concat());
        let extended = webp(b"VP8X", &[0, 0, 0, 0, 199, 0, 0, 99, 0, 0]);
        for file in [lossy, lossless, extended] {
            assert_eq!(webp_size(&file), Some((200, 100)));
            assert_eq!(parse("image/webp", &file).unwrap().kind, "image/webp");
        }
    }

    #[test]
    fn whatever_could_be_something_else_is_refused() {
        let svg = b"<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>";
        let good = png(8, 8, 4);
        let page = [&good[..], b"<script>alert(1)</script>"].concat();
        let mut no_header = good.clone();
        no_header[12..16].copy_from_slice(b"IDAT");
        for (kind, file) in [
            ("image/svg+xml", &svg[..]),
            ("image/png", svg),
            ("text/html", &good),
            ("image/png;x=text/html", &good),
            ("image/jpeg", b"\xff\xd8\xff\xe0picture"),
            ("image/webp", &good),
            ("image/png", &webp(b"VP8X", &[0; 10])),
            ("image/webp", &webp(b"ALPH", &[0; 10])),
            ("image/webp", &[&webp(b"VP8X", &[0; 10])[..], b"<b>"].concat()),
            ("image/png", b""),
            ("image/png", &page),
            ("image/png", &no_header),
            ("image/png", &good[..good.len() - 1]),
            ("image/png", b"\x89PNG\r\n\x1a\n\xff\xff\xff\xffIHDR"),
        ] {
            let error = parse(kind, file).unwrap_err();
            assert_eq!(error.code(), "invalid", "{kind} {file:?}");
        }
        for text in
            ["", "https://example.com/a.png", "data:image/png,abc", "data:image/png;base64,*"]
        {
            assert!(Icon::parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn a_large_one_is_refused() {
        assert!(parse("image/png", &png(8, 8, 101 * 1024)).is_err());
        for (width, height) in [(513, 8), (8, 513), (0, 8), (u32::MAX, u32::MAX)] {
            assert!(parse("image/png", &png(width, height, 0)).is_err());
        }
    }
}
