//! Who owns the files of a volume. Most images that do not run as root need this, because Docker
//! makes a new folder for root.

use podnest_core::{Error, Result};
use podnest_db::{entities::volumes, kinds::VolumeKind};

/// Linux uses the one above for "nobody said anything".
const HIGHEST: u32 = u32::MAX - 1;
pub(super) const GIVES: &str = "When the app starts next, Podnest gives all files in this volume to \
                                this owner. With very many files, that takes some minutes.";

/// The numbers of the user and the group that the app's files get, if somebody chose them.
pub fn owner_of(row: &volumes::Model) -> Option<(u32, u32)> {
    // For other kinds, the same column holds something else.
    row.marker_id.as_deref().filter(|_| row.kind == VolumeKind::Volume).and_then(numbers)
}

/// The same as text, the way it is saved.
pub fn owner_text(row: &volumes::Model) -> Option<String> {
    owner_of(row).map(|(user, group)| format!("{user}:{group}"))
}

/// Puts what a person wrote into the row. Nothing means that Podnest leaves the files alone.
pub(super) fn set_owner(row: &mut volumes::Model, owner: &str) -> Result<()> {
    let owner = owner.trim();
    if owner.is_empty() {
        if row.kind == VolumeKind::Volume {
            row.marker_id = None;
        }
        return Ok(());
    }
    let wrong = |message: &str| Error::invalid("owner", message);
    if row.kind != VolumeKind::Volume {
        return Err(wrong("Only a volume can have an owner."));
    }
    let (user, group) = numbers(owner).ok_or_else(|| {
        wrong("Write the numbers of the user and the group, such as 1000:1000. Names do not work.")
    })?;
    row.marker_id = Some(format!("{user}:{group}"));
    Ok(())
}

/// One number alone is the user and the group.
fn numbers(owner: &str) -> Option<(u32, u32)> {
    let (user, group) = owner.split_once(':').unwrap_or((owner, owner));
    let number = |text: &str| {
        // `parse` also takes a plus sign.
        let plain = text.bytes().all(|byte| byte.is_ascii_digit());
        text.parse().ok().filter(|number| plain && *number <= HIGHEST)
    };
    Some((number(user)?, number(group)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_owner_is_one_or_two_numbers() {
        for (text, owner) in
            [("1000", (1000, 1000)), ("1000:0", (1000, 0)), ("4294967294:1", (HIGHEST, 1))]
        {
            assert_eq!(numbers(text), Some(owner));
        }
        for text in ["", ":", "1000:", ":1000", "node", "+1", "-1", "1:2:3", "4294967295", "1 2"] {
            assert_eq!(numbers(text), None, "{text}");
        }
    }
}
