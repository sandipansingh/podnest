//! The private network each environment gets.

/// The Docker network of an environment. It never holds a dot, because Caddy finds an app as
/// `<container>.<network>`.
pub fn network_name(environment_id: &str) -> String {
    format!("podnest-{environment_id}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_environment_has_its_own_network_name() {
        assert_eq!(network_name("env_01abc"), "podnest-env_01abc");
    }
}
