use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    process::{Command, Stdio},
};

#[test]
fn web_starts_answers_and_stops() {
    let folder = tempfile::tempdir().unwrap();
    let mut web = Command::new(env!("CARGO_BIN_EXE_podnest-server"))
        .arg("web")
        .env("PODNEST_DATA_DIR", folder.path())
        .env("PODNEST_WEB_ADDR", "127.0.0.1:0")
        .env_remove("PODNEST_DATABASE_URL")
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(web.stderr.take().unwrap()).lines();
    let line = lines.find(|line| line.as_ref().unwrap().contains("listens on")).unwrap().unwrap();
    let address = line.rsplit(' ').next().unwrap();

    let mut stream = TcpStream::connect(address).unwrap();
    write!(stream, "GET /api/v1/system/health HTTP/1.0\r\n\r\n").unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    assert!(answer.contains("200 OK") && answer.contains(r#"{"status":"ok"}"#), "{answer}");

    Command::new("kill").arg(web.id().to_string()).status().unwrap();
    assert!(web.wait().unwrap().success());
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
