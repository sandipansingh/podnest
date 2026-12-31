use super::*;

#[test]
fn only_a_place_for_the_apps_own_files_is_taken() {
    for (path, clean) in [
        ("/app/uploads", "/app/uploads"),
        (" /app//uploads/ ", "/app/uploads"),
        ("/./data", "/data"),
        ("/etc/shop", "/etc/shop"),
        ("/usr/share/nginx/html", "/usr/share/nginx/html"),
    ] {
        assert_eq!(clean_path(path).unwrap(), clean);
    }
    for path in [
        "",
        "uploads",
        "/",
        "//",
        "/.",
        "/app/../etc",
        "/..",
        "/etc",
        "/etc/",
        "//usr/./bin",
        "/proc",
        "/proc/1",
        "/sys/fs",
        "/dev/shm",
        "/app/\0",
        "/app\n/x",
    ] {
        let error = clean_path(path).unwrap_err();
        assert!(matches!(error, Error::Invalid { .. }), "{path:?}: {error}");
    }
    assert!(clean_path(&format!("/{}", "a".repeat(LONGEST_PATH))).is_err());
}
