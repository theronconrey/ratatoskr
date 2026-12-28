//! `toskr`, the Ratatoskr server binary.
//!
//! `toskr serve` runs the server: the web client at `/` and the live
//! protocol at `/ws`, from one store file. `toskr account add` creates an
//! account in a store. `toskr search rebuild` builds the search index
//! again from a store. The one-command setup for Fedora comes with G1.10.

use std::io::BufRead;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

use toskr_store::Store;

const NAME: &str = env!("CARGO_PKG_NAME");
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The address the server listens on unless told otherwise: this machine
/// only.
const DEFAULT_LISTEN: &str = "127.0.0.1:8080";

/// The environment variable `account add` reads a password from, instead
/// of a line of standard input.
const PASSWORD_VARIABLE: &str = "TOSKR_PASSWORD";

/// Where a store is and which domain it serves.
#[derive(Debug, PartialEq, Eq)]
struct StoreAt {
    path: PathBuf,
    domain: String,
}

/// What the command line asked for.
#[derive(Debug, PartialEq, Eq)]
enum Command {
    Version,
    Help,
    Serve {
        store: StoreAt,
        listen: SocketAddr,
    },
    AddAccount {
        store: StoreAt,
        address: String,
        name: String,
    },
    RebuildSearch {
        store: StoreAt,
    },
    /// The arguments could not be understood, and why.
    Invalid(String),
}

fn parse<I>(args: I) -> Command
where
    I: IntoIterator<Item = String>,
{
    let args: Vec<String> = args.into_iter().collect();
    let mut words = args.iter().map(String::as_str);
    match words.next() {
        Some("--version" | "-V" | "version") => Command::Version,
        None | Some("--help" | "-h" | "help") => Command::Help,
        Some("serve") => parse_options(words).map_or_else(Command::Invalid, |options| {
            if !options.rest.is_empty() {
                return Command::Invalid(format!("unexpected argument '{}'", options.rest[0]));
            }
            Command::Serve {
                store: options.store,
                listen: options.listen,
            }
        }),
        Some("account") => match words.next() {
            Some("add") => parse_options(words).map_or_else(Command::Invalid, |options| {
                match options.rest.as_slice() {
                    [address, name] => Command::AddAccount {
                        store: options.store,
                        address: address.clone(),
                        name: name.clone(),
                    },
                    _ => Command::Invalid(
                        "account add needs an address and a display name".to_owned(),
                    ),
                }
            }),
            other => Command::Invalid(format!(
                "unknown account command '{}'",
                other.unwrap_or_default()
            )),
        },
        Some("search") => match words.next() {
            Some("rebuild") => parse_options(words).map_or_else(Command::Invalid, |options| {
                if !options.rest.is_empty() {
                    return Command::Invalid(format!("unexpected argument '{}'", options.rest[0]));
                }
                Command::RebuildSearch {
                    store: options.store,
                }
            }),
            other => Command::Invalid(format!(
                "unknown search command '{}'",
                other.unwrap_or_default()
            )),
        },
        Some(other) => Command::Invalid(format!("unknown argument '{other}'")),
    }
}

struct Options {
    store: StoreAt,
    listen: SocketAddr,
    rest: Vec<String>,
}

/// Reads `--store`, `--domain` and `--listen`, and whatever is left over.
fn parse_options<'a>(mut words: impl Iterator<Item = &'a str>) -> Result<Options, String> {
    let mut path = None;
    let mut domain = None;
    let mut listen = None;
    let mut rest = Vec::new();
    while let Some(word) = words.next() {
        let mut value = |option: &str| {
            words
                .next()
                .map(str::to_owned)
                .ok_or_else(|| format!("{option} needs a value"))
        };
        match word {
            "--store" => path = Some(PathBuf::from(value("--store")?)),
            "--domain" => domain = Some(value("--domain")?),
            "--listen" => {
                let given = value("--listen")?;
                listen = Some(given.parse::<SocketAddr>().map_err(|_| {
                    format!("--listen needs an address and port, such as {DEFAULT_LISTEN}")
                })?);
            }
            other if other.starts_with("--") => return Err(format!("unknown option '{other}'")),
            other => rest.push(other.to_owned()),
        }
    }
    Ok(Options {
        store: StoreAt {
            path: path.ok_or("--store is required: the path of the store file")?,
            domain: domain.ok_or("--domain is required: the domain this server serves")?,
        },
        listen: match listen {
            Some(listen) => listen,
            None => DEFAULT_LISTEN
                .parse()
                .map_err(|_| "the default address is not valid".to_owned())?,
        },
        rest,
    })
}

fn version_line() -> String {
    format!("{NAME} {VERSION}")
}

fn usage() -> String {
    format!(
        "{}\n\n\
         Usage:\n  \
         {NAME} serve --store FILE --domain DOMAIN [--listen ADDRESS:PORT]\n  \
         {NAME} account add --store FILE --domain DOMAIN ADDRESS NAME\n  \
         {NAME} search rebuild --store FILE --domain DOMAIN\n  \
         {NAME} --version | --help\n\n\
         serve runs the server: the web client at / and the live protocol at /ws.\n\
         It listens on {DEFAULT_LISTEN} unless told otherwise, and speaks plain HTTP:\n\
         put it behind something that speaks TLS before opening it to a network.\n\n\
         account add creates an account. The password is read from the {PASSWORD_VARIABLE}\n\
         environment variable, or else from one line of standard input.\n\n\
         search rebuild empties the search index and builds it again from the store.\n\
         The index is the file beside the store with .search added to its name. It\n\
         holds nothing the store does not, so it can also be deleted while the server\n\
         is stopped: the server builds it again when it starts. Run search rebuild\n\
         only while the server is stopped.",
        version_line()
    )
}

fn open(store: &StoreAt) -> Result<Store, String> {
    Store::open(&store.path, &store.domain).map_err(|err| {
        format!(
            "could not open the store at {}: {err}",
            store.path.display()
        )
    })
}

fn serve(store: &StoreAt, listen: SocketAddr) -> Result<(), String> {
    let store = open(store)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("could not start: {err}"))?;
    runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind(listen)
            .await
            .map_err(|err| format!("could not listen on {listen}: {err}"))?;
        let bound = listener.local_addr().map_err(|err| err.to_string())?;
        println!("{NAME}: serving on http://{bound}/");
        toskr_server::serve(listener, store)
            .await
            .map_err(|err| format!("the server stopped: {err}"))
    })
}

fn add_account(store: &StoreAt, address: &str, name: &str) -> Result<(), String> {
    let password = match std::env::var(PASSWORD_VARIABLE) {
        Ok(password) => password,
        Err(_) => {
            let mut line = String::new();
            std::io::stdin()
                .lock()
                .read_line(&mut line)
                .map_err(|err| format!("could not read the password: {err}"))?;
            line.trim_end_matches(['\r', '\n']).to_owned()
        }
    };
    if password.is_empty() {
        return Err(format!(
            "no password given: set {PASSWORD_VARIABLE} or give one line on standard input"
        ));
    }
    let account = open(store)?
        .create_account(address, name, &password)
        .map_err(|err| format!("could not create the account: {err}"))?;
    println!("{NAME}: created the account {}", account.address);
    Ok(())
}

fn rebuild_search(store: &StoreAt) -> Result<(), String> {
    let indexed = toskr_wave::rebuild_search_index(&open(store)?)
        .map_err(|err| format!("could not rebuild the search index: {err}"))?;
    println!("{NAME}: rebuilt the search index: {indexed} conversations");
    Ok(())
}

fn main() -> ExitCode {
    let done = match parse(std::env::args().skip(1)) {
        Command::Version => {
            println!("{}", version_line());
            Ok(())
        }
        Command::Help => {
            println!("{}", usage());
            Ok(())
        }
        Command::Serve { store, listen } => serve(&store, listen),
        Command::AddAccount {
            store,
            address,
            name,
        } => add_account(&store, &address, &name),
        Command::RebuildSearch { store } => rebuild_search(&store),
        Command::Invalid(reason) => {
            eprintln!("{NAME}: {reason}\n\n{}", usage());
            return ExitCode::from(2);
        }
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(reason) => {
            eprintln!("{NAME}: {reason}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    fn store() -> StoreAt {
        StoreAt {
            path: PathBuf::from("/var/lib/toskr/store.sqlite"),
            domain: "example.org".to_owned(),
        }
    }

    const STORE: [&str; 4] = [
        "--store",
        "/var/lib/toskr/store.sqlite",
        "--domain",
        "example.org",
    ];

    #[test]
    fn version_flags_are_recognised() {
        for flag in ["--version", "-V", "version"] {
            assert_eq!(parse(args(&[flag])), Command::Version);
        }
    }

    #[test]
    fn no_arguments_shows_help() {
        assert_eq!(parse(args(&[])), Command::Help);
        assert_eq!(parse(args(&["--help"])), Command::Help);
        assert!(usage().contains("serve --store"));
    }

    #[test]
    fn anything_else_is_invalid() {
        for bad in [
            vec!["dance"],
            vec!["serve"],
            vec!["serve", "--store", "x"],
            vec!["serve", "--store", "x", "--domain"],
            vec![
                "serve", "--store", "x", "--domain", "d", "--listen", "nowhere",
            ],
            vec!["serve", "--store", "x", "--domain", "d", "--loud"],
            vec!["serve", "--store", "x", "--domain", "d", "extra"],
            vec!["account"],
            vec!["search"],
            vec!["search", "tidy", "--store", "x", "--domain", "d"],
            vec!["search", "rebuild"],
            vec![
                "search", "rebuild", "--store", "x", "--domain", "d", "extra",
            ],
            vec!["account", "remove"],
            vec![
                "account",
                "add",
                "--store",
                "x",
                "--domain",
                "d",
                "only@one.example",
            ],
        ] {
            assert!(
                matches!(parse(args(&bad)), Command::Invalid(_)),
                "{bad:?} was accepted"
            );
        }
    }

    #[test]
    fn search_rebuild_names_its_store() {
        let mut given = vec!["search", "rebuild"];
        given.extend(STORE);
        assert_eq!(
            parse(args(&given)),
            Command::RebuildSearch { store: store() }
        );
        assert!(usage().contains("search rebuild --store"));
    }

    #[test]
    fn serve_listens_on_this_machine_unless_told_otherwise() {
        let mut given = vec!["serve"];
        given.extend(STORE);
        assert_eq!(
            parse(args(&given)),
            Command::Serve {
                store: store(),
                listen: "127.0.0.1:8080".parse().unwrap(),
            }
        );
        given.extend(["--listen", "[::]:9000"]);
        assert_eq!(
            parse(args(&given)),
            Command::Serve {
                store: store(),
                listen: "[::]:9000".parse().unwrap(),
            }
        );
    }

    #[test]
    fn account_add_takes_an_address_and_a_name() {
        let mut given = vec!["account", "add", "ada@example.org"];
        given.extend(STORE);
        given.push("Ada Lovelace");
        assert_eq!(
            parse(args(&given)),
            Command::AddAccount {
                store: store(),
                address: "ada@example.org".to_owned(),
                name: "Ada Lovelace".to_owned(),
            }
        );
    }

    #[test]
    fn version_line_names_the_binary() {
        assert!(version_line().starts_with("toskr "));
    }
}
