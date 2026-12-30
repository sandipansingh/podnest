use std::{sync::Mutex, time::SystemTime};

use ulid::Generator;

static LAST: Mutex<Generator> = Mutex::new(Generator::new());

/// A new ID such as `prj_01jgz…`. IDs made by one program sort in the order they were made.
pub fn new_id(prefix: &str) -> String {
    let mut last = LAST.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let ulid = match last.generate_from_datetime(SystemTime::now()) {
        Ok(ulid) => ulid,
        // More IDs in one millisecond than fit. Carrying over into the next one keeps the order.
        Err(overflow) => overflow.commit_overflow_increment(),
    };
    format!("{prefix}_{}", ulid.to_string().to_lowercase())
}

#[cfg(test)]
mod tests {
    use std::{collections::HashSet, thread::sleep, time::Duration};

    use super::*;

    #[test]
    fn ids_sort_by_time() {
        let a = new_id("prj");
        sleep(Duration::from_millis(2));
        assert!(a < new_id("prj"));
        assert!(a.starts_with("prj_"));
        assert_eq!(a, a.to_lowercase());
    }

    #[test]
    fn ids_made_in_the_same_millisecond_still_sort() {
        let ids: Vec<String> = (0..10_000).map(|_| new_id("job")).collect();
        assert!(ids.is_sorted());
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), ids.len());
    }
}
