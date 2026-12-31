//! `toskr setup` and the configuration it writes, with the built binary:
//! one command with a domain makes a directory ready, and the server and
//! the other commands then run from what it wrote.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const TOSKR: &str = env!("CARGO_BIN_EXE_toskr");

/// A directory that is removed afterwards, and a server that is stopped.
struct Running {
    directory: PathBuf,
    server: Option<Child>,
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(mut server) = self.server.take() {
            let _ = server.kill();
            let _ = server.wait();
        }
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

fn get(address: &str, path: &str) -> u16 {
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    response.split_whitespace().nth(1).unwrap().parse().unwrap()
}

#[test]
fn setup_writes_config_and_the_server_runs_from_it() {
    let directory = std::env::temp_dir().join(format!(
        "toskr-setup-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos())
    ));
    let mut running = Running {
        directory: directory.clone(),
        server: None,
    };
    // The data directory need not exist yet.
    let data = directory.join("data");
    let config = data.join("toskr.conf");
    let toskr = |args: &[&str]| {
        let mut command = Command::new(TOSKR);
        command.args(args).env_remove("TOSKR_PASSWORD");
        command
    };
    let dir = data.to_str().unwrap();
    let file = config.to_str().unwrap();

    // One command with a domain writes a complete configuration: which
    // domain, where the store is, where to listen.
    let made = toskr(&[
        "setup",
        "--domain",
        "Example.ORG",
        "--dir",
        dir,
        "--listen",
        "127.0.0.1:0",
    ])
    .output()
    .unwrap();
    assert!(made.status.success(), "{made:?}");
    let text = std::fs::read_to_string(&config).unwrap();
    let options: Vec<&str> = text
        .lines()
        .filter(|line| !line.starts_with('#') && !line.is_empty())
        .collect();
    assert_eq!(
        options,
        [
            "domain example.org".to_owned(),
            format!("store {}", data.join("store.sqlite").display()),
            "listen 127.0.0.1:0".to_owned(),
        ]
    );

    // It refuses to overwrite one, and leaves it exactly as it was.
    std::fs::write(&config, format!("{text}# changed by hand\n")).unwrap();
    let again = toskr(&["setup", "--domain", "other.example", "--dir", dir])
        .output()
        .unwrap();
    assert!(!again.status.success());
    assert!(
        String::from_utf8_lossy(&again.stderr).contains("is already there and is left as it is"),
        "{again:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&config).unwrap(),
        format!("{text}# changed by hand\n")
    );
    // Nor is a domain that is none taken.
    let none = toskr(&[
        "setup",
        "--domain",
        " ",
        "--dir",
        directory.join("other").to_str().unwrap(),
    ])
    .output()
    .unwrap();
    assert!(!none.status.success());
    assert!(!directory.join("other").exists());

    // The other commands and the server need only be told where it is.
    let added = toskr(&["account", "add", "--config", file, "ada@example.org", "Ada"])
        .env("TOSKR_PASSWORD", "correct horse")
        .output()
        .unwrap();
    assert!(added.status.success(), "{added:?}");
    assert!(data.join("store.sqlite").is_file());
    let status = toskr(&["mail", "status", "--config", file])
        .output()
        .unwrap();
    assert!(status.status.success(), "{status:?}");

    let mut server = toskr(&["serve", "--config", file])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(server.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    running.server = Some(server);
    let address = line
        .trim()
        .strip_prefix("toskr: serving on http://")
        .and_then(|rest| rest.strip_suffix('/'))
        .unwrap_or_else(|| panic!("unexpected first line: {line:?}"))
        .to_owned();
    assert_eq!(get(&address, "/"), 200);

    // Asked to stop, it stops by itself and says that it did: neither
    // killed nor failed, which is what a service manager goes by.
    #[cfg(unix)]
    {
        let mut server = running.server.take().unwrap();
        let asked = std::time::Instant::now();
        let told = Command::new("sh")
            .args(["-c", &format!("kill -TERM {}", server.id())])
            .status()
            .unwrap();
        assert!(told.success());
        let status = loop {
            if let Some(status) = server.try_wait().unwrap() {
                break status;
            }
            if asked.elapsed() > Duration::from_secs(8) {
                let _ = server.kill();
                let _ = server.wait();
                panic!("the server did not stop when asked to");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(status.code(), Some(0), "{status:?}");
    }

    // A configuration that is not there is said to be so.
    let lost = toskr(&[
        "serve",
        "--config",
        directory.join("nowhere.conf").to_str().unwrap(),
    ])
    .output()
    .unwrap();
    assert_eq!(lost.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&lost.stderr).contains("could not read the configuration"));
}
