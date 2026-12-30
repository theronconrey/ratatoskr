//! The built `toskr` binary, run by itself in an empty directory: it
//! creates accounts, serves the web client from its own bytes and answers
//! on the live protocol's path, with nothing beside it but its store.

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

fn get(address: &str, path: &str) -> (u16, String, Vec<u8>) {
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).unwrap();
    let split = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .unwrap();
    let head = String::from_utf8(response[..split].to_vec())
        .unwrap()
        .to_lowercase();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, head, response[split + 4..].to_vec())
}

#[test]
fn web_assets_are_embedded_in_the_binary_and_served_from_an_empty_directory() {
    let directory = std::env::temp_dir().join(format!(
        "toskr-serve-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos())
    ));
    std::fs::create_dir(&directory).unwrap();
    let mut running = Running {
        directory: directory.clone(),
        server: None,
    };
    let toskr = |args: &[&str]| {
        let mut command = Command::new(TOSKR);
        command
            .current_dir(&directory)
            .args(args)
            .args(["--store", "store.sqlite", "--domain", "example.org"])
            .env_remove("TOSKR_PASSWORD");
        command
    };

    // Before there is a store, commands that only look at one or change
    // what is in it say so and do not make one: a mistyped path would
    // otherwise read as an empty store.
    for args in [
        &["mail", "status"][..],
        &["search", "rebuild"][..],
        &["account", "email", "ada@example.org", "none"][..],
    ] {
        let refused = toskr(args).output().unwrap();
        assert!(!refused.status.success(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains("there is no store at store.sqlite"),
            "{args:?}: {}",
            String::from_utf8_lossy(&refused.stderr)
        );
        assert!(!directory.join("store.sqlite").exists(), "{args:?}");
    }

    // An account, with its password from the environment and then from
    // standard input. A second account at the same address is refused.
    let added = toskr(&["account", "add", "ada@example.org", "Ada"])
        .env("TOSKR_PASSWORD", "correct horse")
        .output()
        .unwrap();
    assert!(added.status.success(), "{added:?}");
    let mut typed = toskr(&["account", "add", "bob@example.org", "Bob"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    typed
        .stdin
        .take()
        .unwrap()
        .write_all(b"battery staple\n")
        .unwrap();
    assert!(typed.wait().unwrap().success());
    let again = toskr(&["account", "add", "ada@example.org", "Ada"])
        .env("TOSKR_PASSWORD", "x")
        .output()
        .unwrap();
    assert!(!again.status.success());
    let empty = toskr(&["account", "add", "eve@example.org", "Eve"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!empty.status.success());

    // The search index is a file beside the store. It can be rebuilt by
    // command, and deleted: the server makes it again when it starts.
    let index = directory.join("store.sqlite.search");
    assert!(index.is_file());
    let rebuilt = toskr(&["search", "rebuild"]).output().unwrap();
    assert!(rebuilt.status.success(), "{rebuilt:?}");
    assert_eq!(
        String::from_utf8_lossy(&rebuilt.stdout).trim(),
        "toskr: rebuilt the search index: 0 conversations"
    );
    std::fs::remove_file(&index).unwrap();

    // Mail: where an account's notifications go is set at the command
    // line; the record to publish for a DKIM key is printed from the key;
    // the queue starts empty.
    let key = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../toskr-mail/tests/fixtures/test-only-dkim-key.pem"
    );
    let set = toskr(&[
        "account",
        "email",
        "ada@example.org",
        "Ada@Mail.Example.net",
    ])
    .output()
    .unwrap();
    assert!(set.status.success(), "{set:?}");
    assert_eq!(
        String::from_utf8_lossy(&set.stdout).trim(),
        "toskr: notification mail for ada@example.org goes to ada@mail.example.net (they have \
         chosen: never)"
    );
    let unknown = toskr(&["account", "email", "ghost@example.org", "g@example.net"])
        .output()
        .unwrap();
    assert!(!unknown.status.success());
    let dns = Command::new(TOSKR)
        .current_dir(&directory)
        .args(["mail", "dns", "--domain", "example.org", "--dkim-key", key])
        .args(["--dkim-selector", "toskr"])
        .output()
        .unwrap();
    assert!(dns.status.success(), "{dns:?}");
    let record = String::from_utf8_lossy(&dns.stdout).into_owned();
    assert!(
        record.contains("name:  toskr._domainkey.example.org\n"),
        "{record}"
    );
    assert!(record.contains("value: v=DKIM1; k=rsa; p=MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8A"));
    // The private key is not what is printed.
    assert!(!record.contains("PRIVATE"));
    let status = toskr(&["mail", "status"]).output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&status.stdout).trim(),
        "toskr: mail queue: 0 waiting, 0 sent, 0 given up, 0 withheld by the daily limit"
    );
    // A key that cannot be read stops the server before it serves, with
    // the reason.
    let no_key = toskr(&["serve", "--mail-relay", "smtp://127.0.0.1:1"])
        .args(["--mail-from", "notifications@example.org"])
        .args(["--dkim-key", "missing.pem", "--dkim-selector", "toskr"])
        .output()
        .unwrap();
    assert!(!no_key.status.success());
    assert!(String::from_utf8_lossy(&no_key.stderr).contains("could not read the DKIM key"));

    // The server, on a port of the system's choosing.
    let mut server = toskr(&["serve", "--listen", "127.0.0.1:0"])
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

    // The page and what it loads come from the binary: the directory holds
    // nothing but the store.
    let (status, head, page) = get(&address, "/");
    assert_eq!(status, 200);
    assert!(head.contains("content-type: text/html"), "{head}");
    let page = String::from_utf8(page).unwrap();
    assert!(page.starts_with("<!doctype html>"));
    assert!(page.contains("/assets/app.js"));
    let (status, head, script) = get(&address, "/assets/app.js");
    assert_eq!(status, 200);
    assert!(head.contains("content-type: text/javascript"), "{head}");
    assert!(script.len() > 1000);
    let (status, head, engine) = get(&address, "/assets/vendor/loro/loro_wasm_bg.wasm");
    assert_eq!(status, 200);
    assert!(head.contains("content-type: application/wasm"), "{head}");
    assert_eq!(&engine[..4], b"\0asm");
    assert!(engine.len() > 1_000_000);
    assert_eq!(get(&address, "/assets/store.sqlite").0, 404);
    // The live protocol's path is there: a plain request to it is told to
    // upgrade, not that there is nothing.
    let (status, _, _) = get(&address, "/ws");
    assert!(status == 400 || status == 426, "{status}");

    let mut files: Vec<String> = std::fs::read_dir(&directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    files.sort();
    assert!(
        files.iter().all(|name| name.starts_with("store.sqlite")),
        "{files:?}"
    );
    assert!(files.contains(&"store.sqlite".to_owned()));
    assert!(files.contains(&"store.sqlite.search".to_owned()));
}
