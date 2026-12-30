use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[test]
fn engine_answers_on_its_socket_without_docker_and_stops_when_asked() {
    let folder = tempfile::tempdir().unwrap();
    let socket = folder.path().join("run/engine.sock");
    let mut engine = Command::new(env!("CARGO_BIN_EXE_podnest-server"))
        .arg("engine")
        .env("PODNEST_DATA_DIR", folder.path().join("data"))
        .env("PODNEST_ENGINE_SOCKET", &socket)
        .env_remove("PODNEST_DATABASE_URL")
        .env("DOCKER_HOST", format!("unix://{}/none.sock", folder.path().display()))
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let start = Instant::now();
    let mut stream = loop {
        match UnixStream::connect(&socket) {
            Ok(stream) => break stream,
            Err(error) => assert!(start.elapsed() < Duration::from_secs(10), "{error}"),
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    stream.write_all(b"GET /health HTTP/1.0\r\n\r\n").unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    assert!(answer.contains("503") && answer.contains("docker_unreachable"), "{answer}");

    assert!(engine.try_wait().unwrap().is_none());
    let pid = engine.id().to_string();
    assert!(Command::new("kill").args(["-TERM", &pid]).status().unwrap().success());
    assert!(engine.wait().unwrap().success());
}
