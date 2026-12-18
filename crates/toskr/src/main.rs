//! `toskr`, the Ratatoskr server binary.
//!
//! Milestone zero only proves that the workspace builds, tests and runs.
//! The server itself starts in milestone one.

use std::process::ExitCode;

const NAME: &str = env!("CARGO_PKG_NAME");
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// What the command line asked for.
#[derive(Debug, PartialEq, Eq)]
enum Command {
    Version,
    Help,
    Unknown(String),
}

fn parse<I>(args: I) -> Command
where
    I: IntoIterator<Item = String>,
{
    match args.into_iter().next().as_deref() {
        Some("--version" | "-V" | "version") => Command::Version,
        None | Some("--help" | "-h" | "help") => Command::Help,
        Some(other) => Command::Unknown(other.to_owned()),
    }
}

fn version_line() -> String {
    format!("{NAME} {VERSION}")
}

fn usage() -> String {
    format!("{}\n\nUsage: {NAME} [--version | --help]", version_line())
}

fn main() -> ExitCode {
    match parse(std::env::args().skip(1)) {
        Command::Version => {
            println!("{}", version_line());
            ExitCode::SUCCESS
        }
        Command::Help => {
            println!("{}", usage());
            ExitCode::SUCCESS
        }
        Command::Unknown(arg) => {
            eprintln!("{NAME}: unknown argument '{arg}'\n\n{}", usage());
            ExitCode::from(2)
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
    fn version_flags_are_recognised() {
        for flag in ["--version", "-V", "version"] {
            assert_eq!(parse(args(&[flag])), Command::Version);
        }
    }

    #[test]
    fn no_arguments_shows_help() {
        assert_eq!(parse(args(&[])), Command::Help);
        assert_eq!(parse(args(&["--help"])), Command::Help);
    }

    #[test]
    fn anything_else_is_unknown() {
        assert_eq!(
            parse(args(&["serve"])),
            Command::Unknown("serve".to_owned())
        );
    }

    #[test]
    fn version_line_names_the_binary() {
        assert!(version_line().starts_with("toskr "));
    }
}
