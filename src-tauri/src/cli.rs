//! The command line: what a start asks for, and what a second start hands to the running one.

/// What the command line asks for. Anything but a start is answered without starting the GUI
/// (or touching the log, settings, devices or an Input Tester that is already open).
#[derive(Debug, PartialEq, Eq)]
pub enum Cli {
    /// Start (or, with Input Tester already open, focus that window).
    Run {
        /// Open in `KeySweeper` (`--keysweeper`).
        keysweeper: bool,
    },
    /// Print this to stdout and exit successfully.
    Print(String),
    /// Print this to stderr and exit with status 2.
    Fail(String),
}

/// Without arguments, starts Input Tester (a window; reads every input device).
#[derive(Debug, clap::Parser)]
#[command(
    name = "input-tester",
    version,
    // Repeating `--keysweeper` is harmless.
    args_override_self = true,
    after_help = "Starting it again while it is open brings the open window to the front."
)]
struct Args {
    // `help` rather than a doc comment: the text is shown as is (no Markdown backticks).
    #[arg(
        long,
        help = "Open in KeySweeper (Minesweeper on the keyboard); with Input Tester already \
                open, switch that window to it"
    )]
    keysweeper: bool,
}

/// clap matches flag names exactly; `--keysweeper` is taken in any letter case.
fn canonical(arg: &str) -> String {
    if arg.eq_ignore_ascii_case("--keysweeper") {
        "--keysweeper".to_owned()
    } else {
        arg.to_owned()
    }
}

/// Parses the arguments after the program name.
pub fn parse(args: &[String]) -> Cli {
    use clap::{Parser, error::ErrorKind};
    let command_line =
        std::iter::once("input-tester".to_owned()).chain(args.iter().map(|a| canonical(a)));
    match Args::try_parse_from(command_line) {
        Ok(a) => Cli::Run {
            keysweeper: a.keysweeper,
        },
        // `render` gives plain text (no colour codes): it may end up in a message box.
        Err(e) if matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) => {
            Cli::Print(e.render().to_string())
        }
        Err(e) => Cli::Fail(e.render().to_string()),
    }
}

/// What the open window does when Input Tester is started again.
#[derive(Debug, PartialEq, Eq)]
pub enum SecondStart {
    /// Come to the front; the current view stays.
    Focus,
    /// Switch to `KeySweeper`, then come to the front.
    KeySweeper,
}

/// Reads the second start's command line (`argv`, program name first). Only a start that asks
/// for `KeySweeper` changes the view; anything else just focuses.
pub fn second_start(argv: &[String]) -> SecondStart {
    match parse(argv.get(1..).unwrap_or_default()) {
        Cli::Run { keysweeper: true } => SecondStart::KeySweeper,
        _ => SecondStart::Focus,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|a| (*a).to_owned()).collect()
    }

    #[test]
    fn help_and_version() {
        assert_eq!(parse(&[]), Cli::Run { keysweeper: false });
        assert_eq!(
            parse(&args(&["--version"])),
            Cli::Print(format!("input-tester {}\n", env!("CARGO_PKG_VERSION")))
        );
        assert_eq!(parse(&args(&["-V"])), parse(&args(&["--version"])));
        assert!(matches!(parse(&args(&["--help"])), Cli::Print(t) if t.contains("Usage: input-tester")));
        assert!(matches!(parse(&args(&["-h"])), Cli::Print(_)));
    }

    #[test]
    fn help_with_the_switch_still_only_prints() {
        // Printing never starts the app, so it never reaches an open instance either.
        for list in [&["--keysweeper", "--help"][..], &["--version", "--keysweeper"]] {
            assert!(matches!(parse(&args(list)), Cli::Print(_)), "{list:?}");
        }
    }

    #[test]
    fn help_lists_keysweeper() {
        assert!(matches!(parse(&args(&["--help"])), Cli::Print(t) if t.contains("--keysweeper")));
    }

    #[test]
    fn keysweeper_any_case() {
        for a in ["--keysweeper", "--KeySweeper", "--KEYSWEEPER", "--kEySwEePeR"] {
            assert_eq!(parse(&args(&[a])), Cli::Run { keysweeper: true }, "{a}");
        }
        assert_eq!(
            parse(&args(&["--keysweeper", "--KeySweeper"])),
            Cli::Run { keysweeper: true }
        );
    }

    #[test]
    fn single_dash_keysweeper_is_unknown() {
        // clap reads `-keysweeper` as short flags (`-k`, …), none of which exist.
        for a in ["-keysweeper", "-KeySweeper"] {
            assert!(
                matches!(parse(&args(&[a])), Cli::Fail(t) if t.starts_with("error:")),
                "{a}"
            );
        }
        assert!(matches!(
            parse(&args(&["--keysweeper", "-keysweeper"])),
            Cli::Fail(_)
        ));
    }

    #[test]
    fn unknown_arguments_fail() {
        for list in [
            &["--verbose"][..],
            &["keysweeper"],
            &["---keysweeper"],
            &["--keysweeper=1"],
            &["--key-sweeper"],
            &["--keysweeper", "--verbose"],
            &["-k"],
            &["-v"],
        ] {
            assert!(
                matches!(parse(&args(list)), Cli::Fail(t) if t.starts_with("error:")),
                "{list:?}"
            );
        }
    }

    #[test]
    fn errors_name_the_argument() {
        assert!(matches!(parse(&args(&["--verbose"])), Cli::Fail(t) if t.contains("--verbose")));
    }

    #[test]
    fn second_start_with_switch_opens_keysweeper() {
        for a in ["--keysweeper", "--KeySweeper"] {
            assert_eq!(
                second_start(&args(&[r"C:\x\input-tester.exe", a])),
                SecondStart::KeySweeper
            );
        }
        assert_eq!(
            second_start(&args(&["input-tester", "-keysweeper"])),
            SecondStart::Focus,
            "the single-dash form is an unknown argument"
        );
    }

    #[test]
    fn second_start_without_switch_only_focuses() {
        assert_eq!(second_start(&args(&["input-tester"])), SecondStart::Focus);
        assert_eq!(second_start(&[]), SecondStart::Focus, "no program name at all");
        assert_eq!(
            second_start(&args(&["input-tester", "--verbose"])),
            SecondStart::Focus
        );
        assert_eq!(
            second_start(&args(&["input-tester", "--keysweeper", "--bogus"])),
            SecondStart::Focus,
            "a command line the app refuses changes nothing"
        );
    }

    #[test]
    fn program_name_is_not_an_argument() {
        // The program path itself is never read as the switch.
        assert_eq!(second_start(&args(&["--keysweeper"])), SecondStart::Focus);
    }
}
