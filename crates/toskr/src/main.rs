//! `toskr`, the Ratatoskr server binary.
//!
//! `toskr serve` runs the server: the web client at `/` and the live
//! protocol at `/ws`, from one store file. `toskr account add` creates an
//! account in a store. `toskr search rebuild` builds the search index
//! again from a store. The one-command setup for Fedora comes with G1.10.

use std::io::{BufRead, Write as _};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use toskr_mail::{DkimKey, MailConfig, Relay, SmtpRelay, Timing};
use toskr_server::{Limits, MailSetup};
use toskr_store::Store;

const NAME: &str = env!("CARGO_PKG_NAME");
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The address the server listens on unless told otherwise: this machine
/// only.
const DEFAULT_LISTEN: &str = "127.0.0.1:8080";

/// The environment variable `account add` reads a password from, instead
/// of a line of standard input.
const PASSWORD_VARIABLE: &str = "TOSKR_PASSWORD";

/// The environment variables a mail relay's user name and password are
/// read from, so that they are not on the command line.
const MAIL_USER_VARIABLE: &str = "TOSKR_MAIL_USER";
const MAIL_PASSWORD_VARIABLE: &str = "TOSKR_MAIL_PASSWORD";

/// How often the server looks for mail to make and mail to send.
const MAIL_EVERY: Duration = Duration::from_secs(20);

/// Where a store is and which domain it serves.
#[derive(Debug, PartialEq, Eq)]
struct StoreAt {
    path: PathBuf,
    domain: String,
}

/// How `serve` is to send notification mail.
#[derive(Debug, PartialEq, Eq)]
struct MailArgs {
    relay: Relay,
    /// The address the mail comes from.
    from: String,
    /// The file holding the DKIM private key.
    key: PathBuf,
    selector: String,
    /// Where people reach the server in a browser, for links in the mail.
    public_url: Option<String>,
    /// The most mails to one recipient in a day.
    per_day: u32,
}

/// What the command line asked for.
#[derive(Debug, PartialEq, Eq)]
enum Command {
    Version,
    Help,
    Serve {
        store: StoreAt,
        listen: SocketAddr,
        /// How to send notification mail, if the server is to.
        mail: Option<MailArgs>,
        /// What one client can make the server do.
        limits: Limits,
    },
    /// Set, or with `None` clear, where an account's notification mail
    /// goes.
    AccountEmail {
        store: StoreAt,
        address: String,
        email: Option<String>,
    },
    /// Print the DNS record that publishes a DKIM key.
    MailDns {
        domain: String,
        key: PathBuf,
        selector: String,
    },
    /// Print what the mail queue holds.
    MailStatus {
        store: StoreAt,
    },
    AddAccount {
        store: StoreAt,
        address: String,
        name: String,
    },
    RebuildSearch {
        store: StoreAt,
    },
    /// Write a configuration into a directory that has none.
    Setup {
        domain: String,
        directory: PathBuf,
        listen: SocketAddr,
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
            match options.mail {
                Ok(mail) => Command::Serve {
                    store: options.store,
                    listen: options.listen,
                    mail,
                    limits: options.limits,
                },
                Err(why) => Command::Invalid(why),
            }
        }),
        Some("setup") => match parse_raw(words) {
            Err(why) => Command::Invalid(why),
            Ok(raw) => match (raw.domain, raw.directory) {
                (Some(domain), Some(directory))
                    if raw.rest.is_empty()
                        && raw.path.is_none()
                        && !raw.limited
                        && raw.mail_relay.is_none()
                        && raw.mail_from.is_none()
                        && raw.dkim_key.is_none()
                        && raw.dkim_selector.is_none()
                        && raw.public_url.is_none()
                        && raw.mail_per_day.is_none() =>
                {
                    match raw.listen.map_or_else(|| DEFAULT_LISTEN.parse(), Ok) {
                        Ok(listen) => Command::Setup {
                            domain,
                            directory,
                            listen,
                        },
                        Err(_) => Command::Invalid("the default address is not valid".to_owned()),
                    }
                }
                _ => Command::Invalid(
                    "setup needs --domain and --dir, and takes --listen besides".to_owned(),
                ),
            },
        },
        Some("mail") => match words.next() {
            Some("dns") => match parse_raw(words) {
                Err(why) => Command::Invalid(why),
                Ok(raw) => match (raw.domain, raw.dkim_key, raw.dkim_selector) {
                    (Some(domain), Some(key), Some(selector)) if raw.rest.is_empty() => {
                        Command::MailDns {
                            domain,
                            key,
                            selector,
                        }
                    }
                    _ => Command::Invalid(
                        "mail dns needs --domain, --dkim-key and --dkim-selector".to_owned(),
                    ),
                },
            },
            Some("status") => parse_store_options(words).map_or_else(Command::Invalid, |options| {
                if !options.rest.is_empty() {
                    return Command::Invalid(format!("unexpected argument '{}'", options.rest[0]));
                }
                Command::MailStatus {
                    store: options.store,
                }
            }),
            other => Command::Invalid(format!(
                "unknown mail command '{}'",
                other.unwrap_or_default()
            )),
        },
        Some("account") => match words.next() {
            Some("email") => parse_store_options(words).map_or_else(Command::Invalid, |options| {
                match options.rest.as_slice() {
                    [address, email] => Command::AccountEmail {
                        store: options.store,
                        address: address.clone(),
                        email: (email != "none").then(|| email.clone()),
                    },
                    _ => Command::Invalid(
                        "account email needs the account's address and the address for its \
                         mail, or none"
                            .to_owned(),
                    ),
                }
            }),
            Some("add") => parse_store_options(words).map_or_else(Command::Invalid, |options| {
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
            Some("rebuild") => {
                parse_store_options(words).map_or_else(Command::Invalid, |options| {
                    if !options.rest.is_empty() {
                        return Command::Invalid(format!(
                            "unexpected argument '{}'",
                            options.rest[0]
                        ));
                    }
                    Command::RebuildSearch {
                        store: options.store,
                    }
                })
            }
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
    /// How to send mail, nothing if no mail option was given, or why the
    /// mail options given do not make sense together.
    mail: Result<Option<MailArgs>, String>,
    limits: Limits,
    /// Whether any of the limits was given.
    limited: bool,
    rest: Vec<String>,
}

/// The options as given, before any is required.
#[derive(Default)]
struct Raw {
    path: Option<PathBuf>,
    domain: Option<String>,
    listen: Option<SocketAddr>,
    mail_relay: Option<String>,
    mail_from: Option<String>,
    dkim_key: Option<PathBuf>,
    dkim_selector: Option<String>,
    public_url: Option<String>,
    mail_per_day: Option<u32>,
    /// Where `setup` writes: the directory that holds the server's data.
    directory: Option<PathBuf>,
    limits: Limits,
    limited: bool,
    rest: Vec<String>,
}

/// The longest a window for failed sign-ins can be, in minutes: a day.
const MAX_SIGN_IN_WINDOW: u32 = 24 * 60;

/// The longest a connection can be let stay without signing in, in seconds:
/// an hour.
const MAX_SIGN_IN_TIME: u32 = 3600;

/// The most any limit can be set to.
const MAX_LIMIT: u32 = 100_000;

/// Reads the value of an option that sets a limit. None can be turned off.
fn number(option: &str, given: &str, most: u32) -> Result<u32, String> {
    given
        .parse()
        .ok()
        .filter(|number| (1..=most).contains(number))
        .ok_or_else(|| format!("{option} needs a whole number from 1 to {most}, not '{given}'"))
}

/// The name of the configuration file `setup` writes into its directory.
const CONFIG_FILE: &str = "toskr.conf";

/// Puts the options a configuration file holds in front of those given on
/// the command line, which therefore win where both name the same thing.
///
/// The file has one option to a line: its name without the leading dashes,
/// a space, and its value. Empty lines and lines starting with `#` are
/// passed over. `serve` takes every option in the file. The other commands
/// take from it where the store is and which domain it serves, and leave
/// the rest, which is not theirs.
fn with_config(
    args: Vec<String>,
    read: impl Fn(&str) -> std::io::Result<String>,
) -> Result<Vec<String>, String> {
    let Some(at) = args.iter().position(|word| word == "--config") else {
        return Ok(args);
    };
    let Some(file) = args.get(at + 1) else {
        return Err("--config needs a value".to_owned());
    };
    if args[at + 2..].iter().any(|word| word == "--config") {
        return Err("--config is given twice".to_owned());
    }
    let text =
        read(file).map_err(|err| format!("could not read the configuration {file}: {err}"))?;
    let everything = args.first().is_some_and(|command| command == "serve");
    let mut from_file = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (name, value) = match line.split_once(char::is_whitespace) {
            Some((name, value)) if !value.trim().is_empty() => (name, value.trim()),
            _ => {
                return Err(format!(
                    "{file}, line {}: expected an option and its value",
                    number + 1
                ));
            }
        };
        if name.starts_with('-') || name == "config" {
            return Err(format!(
                "{file}, line {}: '{name}' is not an option's name",
                number + 1
            ));
        }
        if everything || name == "store" || name == "domain" {
            from_file.push(format!("--{name}"));
            from_file.push(value.to_owned());
        }
    }
    // After the words that name the command, before everything else.
    let command_words = match args.first().map(String::as_str) {
        Some("serve" | "setup") => 1,
        _ => 2,
    }
    .min(at);
    let mut expanded = args[..command_words].to_vec();
    expanded.extend(from_file);
    expanded.extend(args[command_words..at].iter().cloned());
    expanded.extend(args[at + 2..].iter().cloned());
    Ok(expanded)
}

/// Writes the configuration for a server of `domain` into `directory`,
/// which is made if it is not there, and which then holds all the server's
/// data. A directory that already has a configuration is left as it is.
fn setup(domain: &str, directory: &std::path::Path, listen: SocketAddr) -> Result<(), String> {
    let domain = domain.trim().to_lowercase();
    if domain.is_empty() || domain.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("--domain needs the domain this server serves, such as example.org".to_owned());
    }
    std::fs::create_dir_all(directory)
        .map_err(|err| format!("could not make {}: {err}", directory.display()))?;
    let file = directory.join(CONFIG_FILE);
    let store = directory.join("store.sqlite");
    let text = format!(
        "# Ratatoskr's configuration, written by `{NAME} setup`.\n\
         # One option of `{NAME} serve` to a line, without its leading dashes:\n\
         # `{NAME} --help` lists them. Everything the server keeps is in this\n\
         # directory.\n\
         domain {domain}\n\
         store {}\n\
         listen {listen}\n",
        store.display()
    );
    let mut made = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&file)
        .map_err(|err| match err.kind() {
            std::io::ErrorKind::AlreadyExists => format!(
                "{} is already there and is left as it is: change it by hand, or choose another --dir",
                file.display()
            ),
            _ => format!("could not write {}: {err}", file.display()),
        })?;
    made.write_all(text.as_bytes())
        .map_err(|err| format!("could not write {}: {err}", file.display()))?;
    println!("{NAME}: wrote {}", file.display());
    println!(
        "{NAME}: next, an account: {NAME} account add --config {} ADDRESS NAME",
        file.display()
    );
    println!("{NAME}: then: {NAME} serve --config {}", file.display());
    Ok(())
}

/// Reads the options and whatever is left over.
fn parse_raw<'a>(mut words: impl Iterator<Item = &'a str>) -> Result<Raw, String> {
    let mut raw = Raw::default();
    while let Some(word) = words.next() {
        let mut value = |option: &str| {
            words
                .next()
                .map(str::to_owned)
                .ok_or_else(|| format!("{option} needs a value"))
        };
        raw.limited |= matches!(
            word,
            "--sign-in-attempts"
                | "--account-sign-in-attempts"
                | "--sign-in-window"
                | "--requests-per-minute"
                | "--updates-per-minute"
                | "--connections-per-address"
                | "--sign-in-time"
                | "--trusted-proxy"
        );
        match word {
            "--store" => raw.path = Some(PathBuf::from(value("--store")?)),
            "--dir" => raw.directory = Some(PathBuf::from(value("--dir")?)),
            "--domain" => raw.domain = Some(value("--domain")?),
            "--listen" => {
                let given = value("--listen")?;
                raw.listen = Some(given.parse::<SocketAddr>().map_err(|_| {
                    format!("--listen needs an address and port, such as {DEFAULT_LISTEN}")
                })?);
            }
            "--mail-relay" => raw.mail_relay = Some(value("--mail-relay")?),
            "--mail-from" => raw.mail_from = Some(value("--mail-from")?),
            "--dkim-key" => raw.dkim_key = Some(PathBuf::from(value("--dkim-key")?)),
            "--dkim-selector" => raw.dkim_selector = Some(value("--dkim-selector")?),
            "--public-url" => raw.public_url = Some(value("--public-url")?),
            "--mail-per-day" => {
                raw.mail_per_day = Some(number(word, &value(word)?, MAX_LIMIT)?);
            }
            "--sign-in-attempts" => {
                raw.limits.sign_ins_per_address = number(word, &value(word)?, MAX_LIMIT)?;
            }
            "--account-sign-in-attempts" => {
                raw.limits.sign_ins_per_account = number(word, &value(word)?, MAX_LIMIT)?;
            }
            "--sign-in-window" => {
                let minutes = number(word, &value(word)?, MAX_SIGN_IN_WINDOW)?;
                raw.limits.sign_in_window = Duration::from_secs(u64::from(minutes) * 60);
            }
            "--requests-per-minute" => {
                raw.limits.requests_per_minute = number(word, &value(word)?, MAX_LIMIT)?;
            }
            "--updates-per-minute" => {
                raw.limits.updates_per_minute = number(word, &value(word)?, MAX_LIMIT)?;
            }
            "--connections-per-address" => {
                raw.limits.connections_per_address = number(word, &value(word)?, MAX_LIMIT)?;
            }
            "--sign-in-time" => {
                let seconds = number(word, &value(word)?, MAX_SIGN_IN_TIME)?;
                raw.limits.sign_in_time = Duration::from_secs(u64::from(seconds));
            }
            "--trusted-proxy" => {
                let given = value(word)?;
                raw.limits.trusted_proxy =
                    Some(given.parse::<IpAddr>().map_err(|_| {
                        format!("--trusted-proxy needs an IP address, not '{given}'")
                    })?);
            }
            other if other.starts_with("--") => return Err(format!("unknown option '{other}'")),
            other => raw.rest.push(other.to_owned()),
        }
    }
    Ok(raw)
}

/// The mail options, which come all together or not at all.
fn mail_args(raw: &mut Raw) -> Result<Option<MailArgs>, String> {
    let given = (
        raw.mail_relay.take(),
        raw.mail_from.take(),
        raw.dkim_key.take(),
        raw.dkim_selector.take(),
    );
    let public_url = raw.public_url.take();
    let per_day = raw.mail_per_day.take();
    match given {
        (None, None, None, None) => match (public_url, per_day) {
            (None, None) => Ok(None),
            (Some(_), _) => {
                Err("--public-url is for the links in mail: it needs the mail options".to_owned())
            }
            (None, Some(_)) => Err("--mail-per-day needs the mail options".to_owned()),
        },
        (Some(relay), Some(from), Some(key), Some(selector)) => {
            if !from.contains('@') || from.contains(char::is_whitespace) {
                return Err(format!("--mail-from needs an address, not '{from}'"));
            }
            if let Some(url) = &public_url
                && !(url.starts_with("https://") || url.starts_with("http://"))
            {
                return Err(format!("--public-url needs a web address, not '{url}'"));
            }
            Ok(Some(MailArgs {
                relay: Relay::parse(&relay)?,
                from,
                key,
                selector,
                public_url,
                per_day: per_day.unwrap_or(Timing::default().per_day),
            }))
        }
        _ => Err(
            "to send mail, give all of --mail-relay, --mail-from, --dkim-key and --dkim-selector"
                .to_owned(),
        ),
    }
}

/// Reads the options of a command that works on a store and sends no
/// mail: the mail options are `serve`'s, and are refused here, not passed
/// over.
fn parse_store_options<'a>(words: impl Iterator<Item = &'a str>) -> Result<Options, String> {
    let options = parse_options(words)?;
    match options.mail {
        Ok(None) if options.limited => Err("the limits are for serve".to_owned()),
        Ok(None) => Ok(options),
        _ => Err("the mail options are for serve".to_owned()),
    }
}

/// Reads the options of a command that works on a store.
fn parse_options<'a>(words: impl Iterator<Item = &'a str>) -> Result<Options, String> {
    let mut raw = parse_raw(words)?;
    let mail = mail_args(&mut raw);
    Ok(Options {
        store: StoreAt {
            path: raw
                .path
                .ok_or("--store is required: the path of the store file")?,
            domain: raw
                .domain
                .ok_or("--domain is required: the domain this server serves")?,
        },
        listen: match raw.listen {
            Some(listen) => listen,
            None => DEFAULT_LISTEN
                .parse()
                .map_err(|_| "the default address is not valid".to_owned())?,
        },
        mail,
        limits: raw.limits,
        limited: raw.limited,
        rest: raw.rest,
    })
}

/// The version, and the commit if whoever built this said which.
fn version_line() -> String {
    match option_env!("TOSKR_BUILD") {
        Some(build) if !build.is_empty() => format!("{NAME} {VERSION} ({build})"),
        _ => format!("{NAME} {VERSION}"),
    }
}

fn usage() -> String {
    let limits = Limits::default();
    format!(
        "{}\n\n\
         Usage:\n  \
         {NAME} setup --domain DOMAIN --dir DIRECTORY [--listen ADDRESS:PORT]\n  \
         {NAME} serve --store FILE --domain DOMAIN [--listen ADDRESS:PORT]\n        \
         [--mail-relay URL --mail-from ADDRESS --dkim-key FILE --dkim-selector NAME\n         \
         [--public-url URL] [--mail-per-day N]]\n        \
         [--sign-in-attempts N] [--account-sign-in-attempts N] [--sign-in-window MINUTES]\n        \
         [--requests-per-minute N] [--updates-per-minute N] [--connections-per-address N]\n        \
         [--sign-in-time SECONDS] [--trusted-proxy ADDRESS]\n  \
         {NAME} account email --store FILE --domain DOMAIN ADDRESS MAILBOX|none\n  \
         {NAME} mail dns --domain DOMAIN --dkim-key FILE --dkim-selector NAME\n  \
         {NAME} mail status --store FILE --domain DOMAIN\n  \
         {NAME} account add --store FILE --domain DOMAIN ADDRESS NAME\n  \
         {NAME} search rebuild --store FILE --domain DOMAIN\n  \
         {NAME} --version | --help\n\n\
         setup writes a configuration, {CONFIG_FILE}, into a directory that has none;\n\
         the server then keeps everything in that directory. Any command takes\n\
         --config FILE in place of --store and --domain, and serve takes all its\n\
         options from it; what is also given on the command line wins.\n\n\
         serve runs the server: the web client at / and the live protocol at /ws.\n\
         It listens on {DEFAULT_LISTEN} unless told otherwise, and speaks plain HTTP:\n\
         put it behind something that speaks TLS before opening it to a network.\n\n\
         account add creates an account. The password is read from the {PASSWORD_VARIABLE}\n\
         environment variable, or else from one line of standard input.\n\n\
         search rebuild empties the search index and builds it again from the store.\n\
         The index is the file beside the store with .search added to its name. It\n\
         holds nothing the store does not, so it can also be deleted while the server\n\
         is stopped: the server builds it again when it starts. Run search rebuild\n\
         only while the server is stopped.\n\n\
         With the mail options, serve tells people by email about changes to their\n\
         waves. --mail-relay is where mail is handed over: smtp://HOST:PORT for a\n\
         relay on this machine or a trusted network, smtp+starttls://HOST:PORT or\n\
         smtps://HOST:PORT otherwise, with a user name and password read from the\n\
         {MAIL_USER_VARIABLE} and {MAIL_PASSWORD_VARIABLE} environment variables if the relay\n\
         wants them. --mail-from is the address the mail comes from. --dkim-key is an\n\
         RSA private key in PEM form that signs it, and --dkim-selector the name its\n\
         public half is published under: mail dns prints the DNS record to publish.\n\
         --public-url is where people reach this server in a browser, for the links.\n\n\
         The limits: --sign-in-attempts is how many sign-ins may fail from one address\n\
         in each --sign-in-window (unless told otherwise, {} in {} minutes), and\n\
         --account-sign-in-attempts how many for one account ({}).\n\
         --requests-per-minute is how many requests one connection may make ({}), and\n\
         --updates-per-minute how many changes it may send ({}) before it is slowed\n\
         down. --connections-per-address is how many connections one address may have\n\
         ({}), and --sign-in-time how many seconds one may stay without signing in\n\
         ({}). --mail-per-day is how many mails may go to one recipient in a day ({}).\n\
         Behind a reverse proxy, name the address it connects from with\n\
         --trusted-proxy: otherwise everyone who comes through it counts as one\n\
         address.\n\n\
         account email says where an account's notification mail goes, or with none\n\
         that it goes nowhere. People choose for themselves when to be told; where\n\
         is set here, by whoever runs the server, so that nobody can have mail sent\n\
         to an address of their choosing. mail status says what the queue holds.",
        version_line(),
        limits.sign_ins_per_address,
        limits.sign_in_window.as_secs() / 60,
        limits.sign_ins_per_account,
        limits.requests_per_minute,
        limits.updates_per_minute,
        limits.connections_per_address,
        limits.sign_in_time.as_secs(),
        Timing::default().per_day,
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

/// Opens a store that must be there already. Commands that only look at a
/// store, or change what is in one, do not make a new one: a mistyped path
/// would otherwise read as an empty store.
fn open_existing(store: &StoreAt) -> Result<Store, String> {
    if !store.path.exists() {
        return Err(format!(
            "there is no store at {}: check --store",
            store.path.display()
        ));
    }
    open(store)
}

/// Reads the key and makes ready to send mail as the options say.
fn mail_setup(domain: &str, args: &MailArgs) -> Result<MailSetup<SmtpRelay>, String> {
    let pem = std::fs::read_to_string(&args.key)
        .map_err(|err| format!("could not read the DKIM key {}: {err}", args.key.display()))?;
    // The signature is for the domain the mail says it is from, which is
    // what receivers compare it with.
    let signing_domain = args
        .from
        .rsplit_once('@')
        .map_or(domain, |(_, domain)| domain);
    let key =
        DkimKey::from_pem(&pem, signing_domain, &args.selector).map_err(|err| err.to_string())?;
    let mut transport = SmtpRelay::new(args.relay.clone(), domain);
    // Set and unreadable is not the same as not set: mail must not go
    // out unsigned-in because a password could not be read.
    let read = |name: &str| match std::env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(format!("{name} is not readable text")),
    };
    match (read(MAIL_USER_VARIABLE)?, read(MAIL_PASSWORD_VARIABLE)?) {
        (Some(user), Some(password)) => {
            transport = transport.with_credentials(&user, &password)?;
        }
        (None, None) => {}
        _ => {
            return Err(format!(
                "set both {MAIL_USER_VARIABLE} and {MAIL_PASSWORD_VARIABLE}, or neither"
            ));
        }
    }
    println!(
        "{NAME}: sending notification mail from {} through {}:{}, signed for {} with selector {}",
        args.from,
        args.relay.host,
        args.relay.port,
        key.domain(),
        key.selector()
    );
    Ok(MailSetup {
        config: MailConfig {
            from: args.from.clone(),
            from_name: "Ratatoskr".to_owned(),
            key,
            public_url: args.public_url.clone(),
        },
        timing: Timing {
            per_day: args.per_day,
            ..Timing::default()
        },
        transport,
        every: MAIL_EVERY,
    })
}

fn serve(
    store: &StoreAt,
    listen: SocketAddr,
    mail: Option<&MailArgs>,
    limits: &Limits,
) -> Result<(), String> {
    if listen.ip().is_loopback() && limits.trusted_proxy.is_none() {
        eprintln!(
            "{NAME}: if people reach this server through a reverse proxy, name it with \
             --trusted-proxy: until then they all count as one address, and one person's \
             failed sign-ins or many connections can shut everyone out"
        );
    }
    let mail = match mail {
        Some(args) => Some(mail_setup(&store.domain, args)?),
        None => None,
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("could not start: {err}"))?;
    runtime.block_on(async {
        // Before anything slow: until this is done, a request to stop is
        // ignored where the server is a container's first process.
        let stop = asked_to_stop().map_err(|err| format!("could not start: {err}"))?;
        let store = open(store)?;
        let listener = tokio::net::TcpListener::bind(listen)
            .await
            .map_err(|err| format!("could not listen on {listen}: {err}"))?;
        let bound = listener.local_addr().map_err(|err| err.to_string())?;
        println!("{NAME}: serving on http://{bound}/");
        match mail {
            Some(mail) => toskr_server::serve_with_mail(listener, store, mail, limits, stop).await,
            None => toskr_server::serve(listener, store, limits, stop).await,
        }
        .map_err(|err| format!("the server stopped: {err}"))?;
        // Whoever read what this prints may have gone first.
        let _ = writeln!(std::io::stdout(), "{NAME}: stopped");
        Ok(())
    })
}

/// Resolves when the server is asked to stop: by a service manager or
/// container (SIGTERM), or from the keyboard (SIGINT).
#[cfg(unix)]
fn asked_to_stop() -> std::io::Result<impl Future<Output = ()>> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    Ok(async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
    })
}

#[cfg(not(unix))]
#[allow(clippy::unnecessary_wraps)]
fn asked_to_stop() -> std::io::Result<impl Future<Output = ()>> {
    Ok(async {
        let _ = tokio::signal::ctrl_c().await;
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

fn account_email(store: &StoreAt, address: &str, email: Option<&str>) -> Result<(), String> {
    let store = open_existing(store)?;
    store
        .set_notification_email(address, email)
        .map_err(|err| format!("could not set the address: {err}"))?;
    let setting = store
        .notification_setting(address)
        .map_err(|err| err.to_string())?;
    match setting.email {
        Some(email) => println!(
            "{NAME}: notification mail for {} goes to {email} (they have chosen: {})",
            setting.address,
            setting.mode.name()
        ),
        None => println!(
            "{NAME}: notification mail for {} goes nowhere",
            setting.address
        ),
    }
    Ok(())
}

fn mail_dns(domain: &str, key: &std::path::Path, selector: &str) -> Result<(), String> {
    let pem = std::fs::read_to_string(key)
        .map_err(|err| format!("could not read the DKIM key {}: {err}", key.display()))?;
    let key = DkimKey::from_pem(&pem, domain, selector).map_err(|err| err.to_string())?;
    println!("Publish this TXT record so that receivers can check the mail's signature:");
    println!();
    println!("  name:  {}", key.dns_name());
    println!("  value: {}", key.dns_record());
    println!();
    println!(
        "The value is longer than one DNS string holds (255 characters): most DNS\n\
         hosts split it for you; where they do not, split it into quoted pieces."
    );
    Ok(())
}

fn mail_status(store: &StoreAt) -> Result<(), String> {
    let counts = open_existing(store)?
        .mail_counts()
        .map_err(|err| err.to_string())?;
    println!(
        "{NAME}: mail queue: {} waiting, {} sent, {} given up, {} withheld by the daily limit",
        counts.waiting, counts.sent, counts.failed, counts.withheld
    );
    Ok(())
}

fn rebuild_search(store: &StoreAt) -> Result<(), String> {
    let indexed = toskr_wave::rebuild_search_index(&open_existing(store)?)
        .map_err(|err| format!("could not rebuild the search index: {err}"))?;
    println!("{NAME}: rebuilt the search index: {indexed} conversations");
    Ok(())
}

fn main() -> ExitCode {
    let args = match with_config(std::env::args().skip(1).collect(), |file| {
        std::fs::read_to_string(file)
    }) {
        Ok(args) => args,
        Err(reason) => {
            eprintln!("{NAME}: {reason}");
            return ExitCode::from(2);
        }
    };
    let done = match parse(args) {
        Command::Version => {
            println!("{}", version_line());
            Ok(())
        }
        Command::Help => {
            println!("{}", usage());
            Ok(())
        }
        Command::Serve {
            store,
            listen,
            mail,
            limits,
        } => serve(&store, listen, mail.as_ref(), &limits),
        Command::AddAccount {
            store,
            address,
            name,
        } => add_account(&store, &address, &name),
        Command::RebuildSearch { store } => rebuild_search(&store),
        Command::Setup {
            domain,
            directory,
            listen,
        } => setup(&domain, &directory, listen),
        Command::AccountEmail {
            store,
            address,
            email,
        } => account_email(&store, &address, email.as_deref()),
        Command::MailDns {
            domain,
            key,
            selector,
        } => mail_dns(&domain, &key, &selector),
        Command::MailStatus { store } => mail_status(&store),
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

    #[test]
    fn a_configuration_file_supplies_options_that_the_command_line_overrides() {
        let file = "# a comment\n\ndomain example.org\nstore /data/store.sqlite\n  listen 0.0.0.0:8080  \nrequests-per-minute 90\n";
        let read = |name: &str| {
            assert_eq!(name, "/data/toskr.conf");
            Ok(file.to_owned())
        };
        // serve takes everything, and what is given by hand comes later,
        // so it wins.
        let served = with_config(
            args(&[
                "serve",
                "--listen",
                "127.0.0.1:9000",
                "--config",
                "/data/toskr.conf",
            ]),
            read,
        )
        .unwrap();
        match parse(served) {
            Command::Serve {
                store,
                listen,
                limits,
                ..
            } => {
                assert_eq!(store.domain, "example.org");
                assert_eq!(store.path, PathBuf::from("/data/store.sqlite"));
                assert_eq!(listen, "127.0.0.1:9000".parse().unwrap());
                assert_eq!(limits.requests_per_minute, 90);
            }
            other => panic!("{other:?}"),
        }
        // The other commands take the store and the domain, and are not
        // refused for options that are serve's.
        let added = with_config(
            args(&[
                "account",
                "add",
                "--config",
                "/data/toskr.conf",
                "ada@example.org",
                "Ada",
            ]),
            read,
        )
        .unwrap();
        assert_eq!(
            parse(added),
            Command::AddAccount {
                store: StoreAt {
                    path: PathBuf::from("/data/store.sqlite"),
                    domain: "example.org".to_owned(),
                },
                address: "ada@example.org".to_owned(),
                name: "Ada".to_owned(),
            }
        );
        // Without --config nothing is read and nothing changes.
        let plain = args(&["mail", "status", "--store", "s", "--domain", "example.org"]);
        let never = |_: &str| -> std::io::Result<String> { panic!("no file should be read") };
        assert_eq!(with_config(plain.clone(), never).unwrap(), plain);
        // What cannot be understood is said, with the line.
        for (text, why) in [
            ("domain\n", "line 1: expected an option and its value"),
            (
                "domain example.org\n--store x\n",
                "line 2: '--store' is not an option's name",
            ),
            (
                "config other.conf\n",
                "line 1: 'config' is not an option's name",
            ),
        ] {
            let err = with_config(args(&["serve", "--config", "f"]), |_: &str| {
                Ok(text.to_owned())
            })
            .unwrap_err();
            assert!(err.contains(why), "{err}");
        }
        assert!(with_config(args(&["serve", "--config"]), read).is_err());
        assert!(with_config(args(&["serve", "--config", "a", "--config", "b"]), read).is_err());
        let missing = with_config(args(&["serve", "--config", "nowhere"]), |_: &str| {
            Err(std::io::Error::from(std::io::ErrorKind::NotFound))
        })
        .unwrap_err();
        assert!(
            missing.contains("could not read the configuration nowhere"),
            "{missing}"
        );
        // An unknown option in the file is refused by serve as it would be
        // by hand.
        let odd = with_config(args(&["serve", "--config", "f"]), |_: &str| {
            Ok("domain example.org\nstore s\ncolour blue\n".to_owned())
        })
        .unwrap();
        assert_eq!(
            parse(odd),
            Command::Invalid("unknown option '--colour'".to_owned())
        );
    }

    #[test]
    fn setup_takes_a_domain_and_a_directory() {
        assert_eq!(
            parse(args(&[
                "setup",
                "--domain",
                "example.org",
                "--dir",
                "/data"
            ])),
            Command::Setup {
                domain: "example.org".to_owned(),
                directory: PathBuf::from("/data"),
                listen: DEFAULT_LISTEN.parse().unwrap(),
            }
        );
        assert_eq!(
            parse(args(&[
                "setup",
                "--dir",
                "/data",
                "--listen",
                "0.0.0.0:8080",
                "--domain",
                "example.org"
            ])),
            Command::Setup {
                domain: "example.org".to_owned(),
                directory: PathBuf::from("/data"),
                listen: "0.0.0.0:8080".parse().unwrap(),
            }
        );
        for bad in [
            &["setup", "--domain", "example.org"][..],
            &["setup", "--dir", "/data"][..],
            &[
                "setup",
                "--domain",
                "example.org",
                "--dir",
                "/data",
                "--store",
                "x",
            ][..],
            &[
                "setup",
                "--domain",
                "example.org",
                "--dir",
                "/data",
                "extra",
            ][..],
            &[
                "setup",
                "--domain",
                "example.org",
                "--dir",
                "/data",
                "--requests-per-minute",
                "3",
            ][..],
        ] {
            assert!(matches!(parse(args(bad)), Command::Invalid(_)), "{bad:?}");
        }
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
                mail: None,
                limits: Limits::default(),
            }
        );
        given.extend(["--listen", "[::]:9000"]);
        assert_eq!(
            parse(args(&given)),
            Command::Serve {
                store: store(),
                listen: "[::]:9000".parse().unwrap(),
                mail: None,
                limits: Limits::default(),
            }
        );
    }

    #[test]
    fn serve_sends_mail_only_when_told_everything_it_needs() {
        let mail = [
            "--mail-relay",
            "smtp+starttls://relay.example.net",
            "--mail-from",
            "notifications@example.org",
            "--dkim-key",
            "/etc/toskr/dkim.pem",
            "--dkim-selector",
            "toskr",
        ];
        let mut given = vec!["serve"];
        given.extend(STORE);
        given.extend(mail);
        let expected = |public_url: Option<&str>| Command::Serve {
            store: store(),
            listen: "127.0.0.1:8080".parse().unwrap(),
            mail: Some(MailArgs {
                relay: Relay::parse("smtp+starttls://relay.example.net:587").unwrap(),
                from: "notifications@example.org".to_owned(),
                key: PathBuf::from("/etc/toskr/dkim.pem"),
                selector: "toskr".to_owned(),
                public_url: public_url.map(str::to_owned),
                per_day: 100,
            }),
            limits: Limits::default(),
        };
        assert_eq!(parse(args(&given)), expected(None));
        given.extend(["--public-url", "https://waves.example.org"]);
        assert_eq!(
            parse(args(&given)),
            expected(Some("https://waves.example.org"))
        );

        // Any one of the four left out, and nothing is assumed.
        for missing in 0..4 {
            let mut some = vec!["serve"];
            some.extend(STORE);
            for (at, pair) in mail.chunks(2).enumerate() {
                if at != missing {
                    some.extend(pair);
                }
            }
            assert!(
                matches!(parse(args(&some)), Command::Invalid(why) if why.contains("give all of")),
                "{some:?}"
            );
        }
        // What is given must make sense.
        for (option, bad) in [
            ("--mail-relay", "relay.example.net"),
            ("--mail-relay", "http://relay.example.net"),
            ("--mail-from", "nobody"),
        ] {
            let mut wrong: Vec<&str> = given.clone();
            let at = wrong.iter().position(|word| *word == option).unwrap();
            wrong[at + 1] = bad;
            assert!(matches!(parse(args(&wrong)), Command::Invalid(_)), "{bad}");
        }
        let mut wrong = given.clone();
        *wrong.last_mut().unwrap() = "waves.example.org";
        assert!(matches!(parse(args(&wrong)), Command::Invalid(_)));
        // A link address alone sends no mail and is not quietly ignored.
        let mut alone = vec!["serve"];
        alone.extend(STORE);
        alone.extend(["--public-url", "https://waves.example.org"]);
        assert!(matches!(parse(args(&alone)), Command::Invalid(_)));
    }

    #[test]
    fn limits_are_set_for_serve_alone() {
        let options = [
            ("--sign-in-attempts", "5"),
            ("--account-sign-in-attempts", "25"),
            ("--sign-in-window", "30"),
            ("--requests-per-minute", "60"),
            ("--updates-per-minute", "90"),
            ("--connections-per-address", "12"),
            ("--sign-in-time", "20"),
            ("--trusted-proxy", "127.0.0.1"),
        ];
        let mut given = vec!["serve"];
        given.extend(STORE);
        let plain = given.clone();
        given.extend(options.iter().flat_map(|(option, value)| [*option, *value]));
        let Command::Serve { limits, .. } = parse(args(&given)) else {
            panic!("{given:?}");
        };
        assert_eq!(
            limits,
            Limits {
                sign_ins_per_address: 5,
                sign_ins_per_account: 25,
                sign_in_window: Duration::from_secs(30 * 60),
                requests_per_minute: 60,
                updates_per_minute: 90,
                connections_per_address: 12,
                sign_in_time: Duration::from_secs(20),
                trusted_proxy: Some("127.0.0.1".parse().unwrap()),
            }
        );
        // The limit on mail goes with the mail options.
        let mut mail = plain.clone();
        mail.extend(["--mail-per-day", "7"]);
        assert!(matches!(parse(args(&mail)), Command::Invalid(_)));
        mail.extend(["--mail-relay", "smtp://localhost", "--dkim-key", "k.pem"]);
        mail.extend(["--mail-from", "n@example.org", "--dkim-selector", "toskr"]);
        assert!(matches!(
            parse(args(&mail)),
            Command::Serve { mail: Some(mail), .. } if mail.per_day == 7
        ));
        for (option, value) in options {
            // None is turned off, or passed over by another command.
            for bad in ["0", "-1", "many", "4294967296"] {
                let mut wrong = plain.clone();
                wrong.extend([option, bad]);
                assert!(
                    matches!(parse(args(&wrong)), Command::Invalid(_)),
                    "{wrong:?}"
                );
            }
            let mut other = vec!["mail", "status", option, value];
            other.extend(STORE);
            assert!(
                matches!(parse(args(&other)), Command::Invalid(why) if why.contains("for serve")),
                "{other:?}"
            );
            assert!(usage().contains(option), "{option}");
        }
        assert!(usage().contains("--mail-per-day"));
    }

    #[test]
    fn mail_and_account_email_commands_are_read() {
        let mut given = vec!["account", "email"];
        given.extend(STORE);
        given.extend(["ada@example.org", "ada@mail.example.net"]);
        assert_eq!(
            parse(args(&given)),
            Command::AccountEmail {
                store: store(),
                address: "ada@example.org".to_owned(),
                email: Some("ada@mail.example.net".to_owned()),
            }
        );
        *given.last_mut().unwrap() = "none";
        assert_eq!(
            parse(args(&given)),
            Command::AccountEmail {
                store: store(),
                address: "ada@example.org".to_owned(),
                email: None,
            }
        );
        given.pop();
        assert!(matches!(parse(args(&given)), Command::Invalid(_)));

        assert_eq!(
            parse(args(&[
                "mail",
                "dns",
                "--domain",
                "example.org",
                "--dkim-key",
                "key.pem",
                "--dkim-selector",
                "toskr"
            ])),
            Command::MailDns {
                domain: "example.org".to_owned(),
                key: PathBuf::from("key.pem"),
                selector: "toskr".to_owned(),
            }
        );
        assert!(matches!(
            parse(args(&["mail", "dns", "--domain", "example.org"])),
            Command::Invalid(_)
        ));
        let mut status = vec!["mail", "status"];
        status.extend(STORE);
        assert_eq!(parse(args(&status)), Command::MailStatus { store: store() });
        assert!(matches!(parse(args(&["mail"])), Command::Invalid(_)));
        // The mail options are serve's: elsewhere they are refused, not
        // passed over.
        for mut other in [
            vec!["mail", "status"],
            vec!["search", "rebuild"],
            vec!["account", "add", "a@example.org", "A"],
        ] {
            other.extend(STORE);
            other.extend(["--mail-relay", "smtp://localhost"]);
            assert!(
                matches!(parse(args(&other)), Command::Invalid(why) if why.contains("for serve")),
                "{other:?}"
            );
        }
        assert!(matches!(
            parse(args(&["mail", "send"])),
            Command::Invalid(_)
        ));
        for said in [
            "--mail-relay",
            "account email",
            "mail dns",
            "mail status",
            MAIL_PASSWORD_VARIABLE,
        ] {
            assert!(usage().contains(said), "{said}");
        }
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
