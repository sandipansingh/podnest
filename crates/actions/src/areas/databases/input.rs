//! What people may fill in for a database.

use podnest_core::{Error, Result};
use podnest_integrations::{
    Settings,
    databases::{DatabaseEngine, DbSpec, Options},
};

use super::Limits;

/// No database here starts with less.
const LEAST_MEMORY_MB: u64 = 64;
/// What to try to find out how much a kind needs at least.
pub const MEMORY_STEPS: [u64; 8] = [LEAST_MEMORY_MB, 128, 192, 256, 320, 512, 1024, 2048];
/// 4 TB. Larger numbers are typing mistakes, and would not fit what Docker takes.
const MOST_MEMORY_MB: u64 = 4 * 1024 * 1024;
const MOST_CPU_MILLI: u64 = 1024 * 1000;
/// MySQL takes no longer username.
const LONGEST_LOGIN: usize = 32;

pub fn engine(id: &str) -> Result<Box<dyn DatabaseEngine>> {
    podnest_integrations::open::<dyn DatabaseEngine>(id, Settings::new()).map_err(|error| {
        match error {
            Error::NotFound { .. } => Error::invalid("engine", "This kind of database is unknown."),
            error => error,
        }
    })
}

/// Any tag of the image, not only those the engine suggests.
pub fn version(version: &str) -> Result<String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
    if version.is_empty() || version.len() > 128 || !version.chars().all(plain) {
        let message = "A version is a tag of the image, such as 17 or 17-alpine.";
        return Err(Error::invalid("version", message));
    }
    Ok(version.to_owned())
}

/// A username or the name of the first database.
pub fn login(field: &str, name: Option<&str>) -> Result<String> {
    let Some(name) = name else { return Ok("app".to_owned()) };
    let plain = |c: char| c.is_ascii_alphanumeric() || "_-".contains(c);
    if !name.starts_with(|c: char| c.is_ascii_alphabetic())
        || name.len() > LONGEST_LOGIN
        || !name.chars().all(plain)
    {
        let message = "Use up to 32 letters, digits, _ and -, and start with a letter.".to_owned();
        return Err(Error::invalid(field, message));
    }
    if field == "username" && name.eq_ignore_ascii_case("root") {
        return Err(Error::invalid(field, "The name root is taken by the database itself."));
    }
    Ok(name.to_owned())
}

pub fn options(engine: &dyn DatabaseEngine, options: &Options) -> Result<()> {
    match engine.rules() {
        Some(rules) => rules.check(options),
        None if options.is_empty() => Ok(()),
        None => Err(Error::invalid("options", "This kind of database has no settings of its own.")),
    }
}

/// Fails if the name of an image tells that it keeps its data elsewhere than this version. `engine`
/// looks into the image before it starts, but then the database is there already.
pub fn image_fits(engine: &dyn DatabaseEngine, db: &DbSpec, image: Option<&str>) -> Result<()> {
    let Some(version) = image.and_then(|image| engine.version_in(image)) else { return Ok(()) };
    let folder = |version: &str| {
        let spec = engine.container(&DbSpec { version: version.to_owned(), ..db.clone() })?;
        Ok::<_, Error>(spec.mounts.into_iter().next().map(|mount| mount.target))
    };
    if folder(&version)? == folder(&db.version)? {
        return Ok(());
    }
    let message = format!(
        "This image is for version {version}, which keeps its data in another folder than version \
         {}. The two must fit.",
        db.version
    );
    Err(Error::invalid("version", message))
}

/// The version of a database that comes from elsewhere with an image of its own. `tag` is what that
/// image has.
pub fn version_of(engine: &str, image: Option<&str>, tag: Option<String>) -> Option<String> {
    let version = image.and_then(|image| self::engine(engine).ok()?.version_in(image));
    let says = |tag: &String, version: &String| {
        tag.strip_prefix(&**version)
            .is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_digit()))
    };
    match (tag, version) {
        (Some(tag), Some(version)) if says(&tag, &version) => Some(tag),
        (_, Some(version)) => Some(version),
        (tag, None) => tag,
    }
}

pub fn limits(limits: &Limits) -> Result<()> {
    if !(LEAST_MEMORY_MB..=MOST_MEMORY_MB).contains(&limits.memory_mb) {
        let message = "A database needs a memory limit of at least 64 MB, and at most 4 TB.";
        return Err(Error::invalid("memory_mb", message));
    }
    if limits.cpu_milli.is_some_and(|cpu| !(10..=MOST_CPU_MILLI).contains(&cpu)) {
        let message = "The CPU limit is in thousandths of a core, from 10 to 1024000.";
        return Err(Error::invalid("cpu_milli", message));
    }
    let plain = |c: char| c.is_ascii_alphanumeric() || "._-/:@".contains(c);
    let wrong = |image: &String| {
        image.is_empty()
            || image.len() > 512
            || !image.starts_with(|c: char| c.is_ascii_alphanumeric())
            || !image.chars().all(plain)
    };
    if limits.image.as_ref().is_some_and(wrong) {
        let message = "An image looks like postgis/postgis:17-3.5.";
        return Err(Error::invalid("image", message));
    }
    Ok(())
}
