//! The page of a commit at its Git host. It is only put together here, and nobody is asked.

use url::Url;

use crate::{Settings, http::join, settings::Read};

/// Where a connection of this provider shows a commit of `repo`, which is the host's own name for it.
/// `None` if nobody can know it, such as for a plain Git server.
pub fn commit_page(
    provider: &str,
    settings: &Settings,
    repo: &str,
    commit: &str,
) -> Option<String> {
    let given = settings.get("url").filter(|url| !url.expose().trim().is_empty());
    let base = match (provider, given) {
        ("github", None) => Url::parse("https://github.com").ok()?,
        ("gitlab", None) => Url::parse("https://gitlab.com").ok()?,
        ("bitbucket", None) => Url::parse("https://bitbucket.org").ok()?,
        (_, None) => return None,
        ("plain", Some(url)) => return public_commit_page(url.expose(), commit),
        (_, Some(_)) => settings.url("url").ok()?,
    };
    page(provider, base, repo, commit)
}

/// The same for a repository that is read by its `https` address, without a connection. Only the large
/// hosts are known by their address.
pub fn public_commit_page(address: &str, commit: &str) -> Option<String> {
    let url = Url::parse(address.trim()).ok()?;
    let (host, provider) = (url.host_str()?, public_host(&url)?);
    let path = url.path().trim_matches('/');
    let repo = path.strip_suffix(".git").unwrap_or(path);
    // Made anew, so that no sign-in of the address gets into it.
    page(provider, Url::parse(&format!("https://{host}")).ok()?, repo, commit)
}

/// The provider of one of the large hosts that everybody knows.
fn public_host(url: &Url) -> Option<&'static str> {
    if url.scheme() != "https" || url.port().is_some() {
        return None;
    }
    match url.host_str()? {
        "github.com" => Some("github"),
        "gitlab.com" => Some("gitlab"),
        "bitbucket.org" => Some("bitbucket"),
        "codeberg.org" => Some("forgejo"),
        _ => None,
    }
}

/// Whether this page is at one of the large hosts that everybody knows.
pub fn is_at_public_host(page: &str) -> bool {
    Url::parse(page).is_ok_and(|url| public_host(&url).is_some())
}

fn page(provider: &str, mut base: Url, repo: &str, commit: &str) -> Option<String> {
    if commit.is_empty() || !commit.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let (owner, name) = repo.rsplit_once('/')?;
    let between: &[&str] = match provider {
        "github" | "gitea" | "forgejo" => &["commit"],
        "gitlab" => &["-", "commit"],
        "bitbucket" => &["commits"],
        "azure_devops" => &["commit"],
        _ => return None,
    };
    let mut parts: Vec<&str> = owner.split('/').collect();
    parts.extend((provider == "azure_devops").then_some("_git"));
    parts.push(name);
    parts.extend(between);
    parts.push(commit);
    base.set_username("").ok()?;
    base.set_password(None).ok()?;
    base.set_query(None);
    base.set_fragment(None);
    join(&base, parts).ok().map(String::from)
}

#[cfg(test)]
mod tests {
    use podnest_core::Secret;

    use super::*;

    const SHA: &str = "95dcfa3633004da0049d3d0fa03f80589cbcaf31";

    fn at(provider: &str, url: &str, repo: &str) -> Option<String> {
        let settings = Settings::from([
            ("url".into(), Secret::from(url)),
            ("token".into(), Secret::from("hunter2")),
        ]);
        commit_page(provider, &settings, repo, SHA)
    }

    #[test]
    fn every_host_has_its_own_address_for_a_commit() {
        for (provider, url, repo, page) in [
            ("github", "", "acme/shop", "https://github.com/acme/shop/commit/"),
            ("github", "https://git.acme.test", "a/b", "https://git.acme.test/a/b/commit/"),
            ("gitlab", "", "acme/web/shop", "https://gitlab.com/acme/web/shop/-/commit/"),
            ("gitlab", "https://x.test/git/", "a/b", "https://x.test/git/a/b/-/commit/"),
            ("bitbucket", "", "acme/shop", "https://bitbucket.org/acme/shop/commits/"),
            ("gitea", "http://10.0.0.5:3000", "a/b", "http://10.0.0.5:3000/a/b/commit/"),
            ("forgejo", "https://codeberg.org", "a/b", "https://codeberg.org/a/b/commit/"),
            (
                "azure_devops",
                "https://dev.azure.com/acme",
                "My Shop/web",
                "https://dev.azure.com/acme/My%20Shop/_git/web/commit/",
            ),
            (
                "plain",
                "https://me:hunter2@github.com/a/b.git",
                "a/b",
                "https://github.com/a/b/commit/",
            ),
        ] {
            assert_eq!(at(provider, url, repo), Some(format!("{page}{SHA}")), "{provider} {url}");
        }
    }

    #[test]
    fn a_sign_in_never_gets_into_the_address() {
        let page = at("gitea", "https://me:hunter2@git.acme.test/?key=hunter2#x", "a/b").unwrap();
        assert_eq!(page, format!("https://git.acme.test/a/b/commit/{SHA}"));
    }

    #[test]
    fn where_nobody_knows_the_page_there_is_none() {
        assert_eq!(at("plain", "https://git.acme.test/a/b.git", "a/b"), None);
        assert_eq!(at("gitea", "", "a/b"), None);
        assert_eq!(at("gitea", "javascript:alert(1)", "a/b"), None);
        assert_eq!(at("github", "", "shop"), None);
        assert_eq!(at("github", "", "../shop"), None);
        assert_eq!(commit_page("github", &Settings::default(), "a/b", "main"), None);
        for address in [
            "git@github.com:a/b.git",
            "ssh://git@github.com/a/b.git",
            "http://github.com/a/b",
            "https://github.com.evil.test/a/b",
            "https://github.com:8443/a/b",
            "https://github.com/",
        ] {
            assert_eq!(public_commit_page(address, SHA), None, "{address}");
            assert!(address == "https://github.com/" || !is_at_public_host(address), "{address}");
        }
        let public = public_commit_page("https://github.com/acme/shop.git", SHA);
        assert_eq!(public.clone(), Some(format!("https://github.com/acme/shop/commit/{SHA}")));
        assert!(is_at_public_host(&public.unwrap()));
    }
}
