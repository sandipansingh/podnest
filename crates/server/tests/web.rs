use std::{
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Command, Stdio},
};

use serde_json::{Value, json};

/// Starts `web` with its own folder. Returns its address too.
fn start(folder: &Path, settings: &[(&str, &str)]) -> (Child, String) {
    let mut web = Command::new(env!("CARGO_BIN_EXE_podnest-server"))
        .arg("web")
        .env("PODNEST_DATA_DIR", folder)
        .env("PODNEST_WEB_ADDR", "127.0.0.1:0")
        .env_remove("PODNEST_DATABASE_URL")
        .env_remove("PODNEST_DASHBOARD")
        .envs(settings.iter().copied())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(web.stderr.take().unwrap()).lines();
    let line = lines.find(|line| line.as_ref().unwrap().contains("listens on")).unwrap().unwrap();
    let address = format!("http://{}", line.rsplit(' ').next().unwrap());
    // Nobody reads what it prints from here on, so it must not wait for that.
    std::thread::spawn(move || lines.for_each(drop));
    (web, address)
}

fn stop(mut web: Child) {
    Command::new("kill").arg(web.id().to_string()).status().unwrap();
    assert!(web.wait().unwrap().success());
}

#[tokio::test]
async fn web_starts_answers_and_stops() {
    let folder = tempfile::tempdir().unwrap();
    let (web, address) = start(folder.path(), &[]);
    let answer = reqwest::get(format!("{address}/api/v1/system/health")).await.unwrap();
    assert_eq!(answer.status(), 200);
    assert_eq!(answer.json::<Value>().await.unwrap(), json!({ "status": "ok" }));
    stop(web);
}

/// The same steps as on the docs page "Without the dashboard".
#[tokio::test]
async fn without_the_dashboard_an_account_and_a_key_come_from_the_api() {
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("setup-token"), "a-setup-token").unwrap();
    let (web, address) = start(folder.path(), &[("PODNEST_DASHBOARD", "off")]);
    let http = reqwest::Client::new();
    let api = format!("{address}/api/v1");

    let page = http.get(&address).send().await.unwrap();
    assert_eq!(page.status(), 404);
    assert!(page.text().await.unwrap().contains("without the dashboard"));

    let account = json!({ "token": "a-setup-token", "name": "Ada", "email": "ada@example.com",
        "password": "a long enough password" });
    let answer = http.post(format!("{api}/setup")).json(&account).send().await.unwrap();
    assert_eq!(answer.status(), 201);
    let cookie = answer.headers()["set-cookie"].to_str().unwrap();
    let cookie = cookie.split(';').next().unwrap().to_owned();

    let me = http.get(format!("{api}/teams")).header("cookie", &cookie).send().await.unwrap();
    let teams: Value = me.json().await.unwrap();
    let key = json!({ "team_id": teams["items"][0]["id"], "name": "First", "permissions": ["*"] });
    let answer = http.post(format!("{api}/api-keys")).header("cookie", &cookie).json(&key);
    let answer: Value = answer.send().await.unwrap().json().await.unwrap();
    let key = answer["token"].as_str().unwrap_or_else(|| panic!("no key: {answer}"));

    let projects = http.get(format!("{api}/projects")).bearer_auth(key).send().await.unwrap();
    assert_eq!(projects.status(), 200);
    stop(web);
}

#[test]
fn a_wrong_setting_is_explained() {
    let out = Command::new(env!("CARGO_BIN_EXE_podnest-server"))
        .arg("web")
        .env("PODNEST_WEB_ADDR", "3000")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8(out.stderr).unwrap().contains("PODNEST_WEB_ADDR"));
}
