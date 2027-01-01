//! Which of two versions of Podnest is newer.

use std::cmp::Ordering;

/// Whether `this` comes after `other`, such as `0.2.0` after `0.2.0-beta.1`. No if one of them is no
/// version.
pub fn is_newer(this: &str, other: &str) -> bool {
    let (Some(this), Some(other)) = (parts(this), parts(other)) else { return false };
    this.0.cmp(&other.0).then_with(|| early(&this.1, &other.1)).is_gt()
}

/// The three numbers, and what follows after the `-`, if it is an early version.
fn parts(version: &str) -> Option<([u64; 3], Vec<&str>)> {
    let (numbers, early) = version.split_once('-').unwrap_or((version, ""));
    let mut numbers = numbers.split('.').map(|number| number.parse().ok());
    let all = [numbers.next()??, numbers.next()??, numbers.next()??];
    let is_part = |part: &str| part.bytes().all(|b| b.is_ascii_alphanumeric());
    let early: Vec<_> = early.split('.').filter(|part| !part.is_empty()).collect();
    (numbers.next().is_none() && early.iter().all(|part| is_part(part))).then_some((all, early))
}

/// An early version comes before the final one, and its number 10 after its number 9.
fn early(this: &[&str], other: &[&str]) -> Ordering {
    if this.is_empty() || other.is_empty() {
        return other.len().cmp(&this.len());
    }
    let pairs = this.iter().zip(other).map(|(a, b)| match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(a), Ok(b)) => a.cmp(&b),
        _ => a.cmp(b),
    });
    pairs.into_iter().find(|order| order.is_ne()).unwrap_or(this.len().cmp(&other.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_have_an_order() {
        let order = [
            "0.1.5-preview.7",
            "0.1.5-preview.10",
            "0.1.5",
            "0.1.10-beta.1",
            "0.1.10",
            "0.2.0",
            "1.0.0",
        ];
        for (at, one) in order.iter().enumerate() {
            for (other_at, other) in order.iter().enumerate() {
                assert_eq!(is_newer(one, other), at > other_at, "{one} {other}");
            }
        }
        for wrong in ["", "latest", "1.2", "1.2.3.4", "1.2.x", "1.2.3-<b>"] {
            assert!(!is_newer(wrong, "0.1.0") && !is_newer("0.1.0", wrong), "{wrong}");
        }
    }
}
