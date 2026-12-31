//! How many questions run at once. Each one holds memory, and costs the team money.

use std::sync::{Arc, Mutex, MutexGuard};

use podnest_core::{Error, Result};

const FOR_A_PERSON: usize = 2;
const FOR_A_TEAM: usize = 4;
const FOR_ALL: usize = 8;

type Names = Vec<(String, String)>;

/// The team and the person of each question that runs now.
#[derive(Clone, Default)]
pub struct Running(Arc<Mutex<Names>>);

/// Held until this is dropped, also when the browser goes away.
pub struct Place {
    running: Running,
    of: (String, String),
}

impl Running {
    pub fn start(&self, team_id: &str, user_id: &str) -> Result<Place> {
        let of = (team_id.to_owned(), user_id.to_owned());
        let mut names = self.names();
        may_start(&names, team_id, user_id)?;
        names.push(of.clone());
        Ok(Place { running: self.clone(), of })
    }

    fn names(&self) -> MutexGuard<'_, Names> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut names = self.running.names();
        if let Some(mine) = names.iter().position(|one| *one == self.of) {
            names.swap_remove(mine);
        }
    }
}

fn may_start(running: &[(String, String)], team_id: &str, user_id: &str) -> Result<()> {
    let of_person = running.iter().filter(|(_, user)| user == user_id).count();
    let of_team = running.iter().filter(|(team, _)| team == team_id).count();
    let who = if of_person >= FOR_A_PERSON {
        "your other questions"
    } else if of_team >= FOR_A_TEAM {
        "other questions of your team"
    } else if running.len() >= FOR_ALL {
        "the questions of other people"
    } else {
        return Ok(());
    };
    Err(Error::conflict(format!("The assistant is still working on {who}. Try again soon.")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_person_a_team_and_the_install_have_a_limit() {
        let running = |names: &[(&str, &str)]| -> Vec<_> {
            names.iter().map(|(team, user)| (team.to_string(), user.to_string())).collect()
        };
        let said = |names: &[(&str, &str)]| match may_start(&running(names), "a", "me") {
            Ok(()) => String::new(),
            Err(error) => error.public_message(),
        };
        assert_eq!(said(&[("a", "me"), ("a", "1"), ("a", "2")]), "");
        // A person who is in several teams still counts once.
        assert!(said(&[("a", "me"), ("b", "me")]).contains("your other questions"));
        assert!(said(&[("a", "1"), ("a", "2"), ("a", "3"), ("a", "3")]).contains("your team"));
        let others: Vec<_> =
            ["1", "2", "3", "4"].iter().flat_map(|u| [("b", *u), ("c", *u)]).collect();
        assert_eq!(said(&others[..7]), "");
        assert!(said(&others).contains("other people"));
    }
}
