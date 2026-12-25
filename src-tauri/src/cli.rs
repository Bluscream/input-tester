//! The command line: what a start asks for, and what a second start hands to the running one.

use input_tester_core::minesweeper::Field;

/// What the command line asks for. Anything but a start is answered without starting the GUI
/// (or touching the log, settings, devices or an Input Tester that is already open).
#[derive(Debug, PartialEq, Eq)]
pub enum Cli {
    /// Start in this view (or, with Input Tester already open, switch that window to it).
    Run(Mode),
    /// Print this to stdout and exit successfully.
    Print(String),
    /// Print this to stderr and exit with status 2.
    Fail(String),
}

/// The view a start asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The setup screen (a second start: just focus, the current view stays).
    Normal,
    /// `KeySweeper` (`--keysweeper`), on a given field (`--field`) or with the fields offered.
    KeySweeper(Option<Field>),
    /// The guided test of every device (`--test`).
    Test,
}

/// The `--field` values.
#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum FieldArg {
    /// The main block: number row to bottom letter row
    #[value(alias = "main")]
    Letters,
    /// The number pad
    Numpad,
    /// The whole keyboard
    Full,
}

impl From<FieldArg> for Field {
    fn from(f: FieldArg) -> Self {
        match f {
            FieldArg::Letters => Self::Main,
            FieldArg::Numpad => Self::Numpad,
            FieldArg::Full => Self::Full,
        }
    }
}

/// Without arguments, starts Input Tester (a window; reads every input device).
#[derive(Debug, clap::Parser)]
#[command(
    name = "input-tester",
    version,
    // Repeating a switch is harmless.
    args_override_self = true,
    after_help = "Starting it again while it is open brings the open window to the front; \
                  --keysweeper, --field and --test also switch that window."
)]
struct Args {
    // `help` rather than doc comments: the text is shown as is (no Markdown backticks).
    #[arg(
        long,
        help = "Open in KeySweeper (Minesweeper on the keyboard); with Input Tester already \
                open, switch that window to it"
    )]
    keysweeper: bool,
    #[arg(
        long,
        value_enum,
        value_name = "FIELD",
        ignore_case = true,
        help = "Open KeySweeper straight on this field instead of offering them (implies \
                --keysweeper)"
    )]
    field: Option<FieldArg>,
    #[arg(
        long,
        conflicts_with_all = ["keysweeper", "field"],
        help = "Start the guided test of every device (once OpenRGB has connected)"
    )]
    test: bool,
}

impl Args {
    fn mode(&self) -> Mode {
        match (self.test, self.field) {
            (true, _) => Mode::Test,
            (false, Some(f)) => Mode::KeySweeper(Some(f.into())),
            (false, None) if self.keysweeper => Mode::KeySweeper(None),
            (false, None) => Mode::Normal,
        }
    }
}

/// Parses the arguments after the program name (option names exactly as written, as clap
/// matches them; `--field` values in any case).
pub fn parse(args: &[String]) -> Cli {
    use clap::{Parser, error::ErrorKind};
    match Args::try_parse_from(
        std::iter::once("input-tester").chain(args.iter().map(String::as_str)),
    ) {
        Ok(a) => Cli::Run(a.mode()),
        // `render` gives plain text (no colour codes): it may end up in a message box.
        Err(e) if matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) => {
            Cli::Print(e.render().to_string())
        }
        Err(e) => Cli::Fail(e.render().to_string()),
    }
}

/// Reads the second start's command line (`argv`, program name first): the view the open
/// window switches to. A command line the app refuses (or prints for) changes nothing.
pub fn second_start(argv: &[String]) -> Mode {
    match parse(argv.get(1..).unwrap_or_default()) {
        Cli::Run(mode) => mode,
        Cli::Print(_) | Cli::Fail(_) => Mode::Normal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|a| (*a).to_owned()).collect()
    }

    fn mode(list: &[&str]) -> Option<Mode> {
        match parse(&args(list)) {
            Cli::Run(m) => Some(m),
            _ => None,
        }
    }

    fn fails(list: &[&str]) -> bool {
        matches!(parse(&args(list)), Cli::Fail(t) if t.starts_with("error:"))
    }

    #[test]
    fn help_and_version() {
        assert_eq!(mode(&[]), Some(Mode::Normal));
        assert_eq!(
            parse(&args(&["--version"])),
            Cli::Print(format!("input-tester {}\n", env!("CARGO_PKG_VERSION")))
        );
        assert_eq!(parse(&args(&["-V"])), parse(&args(&["--version"])));
        assert!(
            matches!(parse(&args(&["--help"])), Cli::Print(t) if t.contains("Usage: input-tester"))
        );
        assert!(matches!(parse(&args(&["-h"])), Cli::Print(_)));
    }

    #[test]
    fn help_lists_every_option_and_field() {
        let Cli::Print(help) = parse(&args(&["--help"])) else {
            panic!("--help prints");
        };
        for word in [
            "--keysweeper",
            "--field",
            "--test",
            "letters",
            "numpad",
            "full",
        ] {
            assert!(help.contains(word), "{word} missing from:\n{help}");
        }
    }

    #[test]
    fn help_with_other_switches_still_only_prints() {
        // Printing never starts the app, so it never reaches an open instance either.
        for list in [
            &["--keysweeper", "--help"][..],
            &["--version", "--keysweeper"],
            &["--test", "--help"],
            &["--field", "full", "--version"],
        ] {
            assert!(matches!(parse(&args(list)), Cli::Print(_)), "{list:?}");
        }
    }

    #[test]
    fn keysweeper() {
        assert_eq!(mode(&["--keysweeper"]), Some(Mode::KeySweeper(None)));
        assert_eq!(
            mode(&["--keysweeper", "--keysweeper"]),
            Some(Mode::KeySweeper(None)),
            "repeating it is harmless"
        );
    }

    #[test]
    fn option_names_are_case_sensitive() {
        for list in [&["--KeySweeper"][..], &["--TEST"], &["--Field", "full"]] {
            assert!(fails(list), "{list:?}");
        }
    }

    #[test]
    fn field_values() {
        for (value, field) in [
            ("letters", Field::Main),
            ("main", Field::Main),
            ("numpad", Field::Numpad),
            ("full", Field::Full),
            ("NumPad", Field::Numpad),
            ("FULL", Field::Full),
        ] {
            let want = Some(Mode::KeySweeper(Some(field)));
            assert_eq!(mode(&["--field", value]), want, "--field {value}");
            assert_eq!(
                mode(&[&format!("--field={value}")]),
                want,
                "--field={value}"
            );
            assert_eq!(mode(&["--keysweeper", "--field", value]), want);
        }
        assert_eq!(
            mode(&["--field", "numpad", "--field", "full"]),
            Some(Mode::KeySweeper(Some(Field::Full))),
            "the last one wins"
        );
    }

    #[test]
    fn bad_field_values_fail() {
        for list in [
            &["--field"][..],
            &["--field", "arrows"],
            &["--field="],
            &["--field", "letters,numpad"],
        ] {
            assert!(fails(list), "{list:?}");
        }
    }

    #[test]
    fn test_switch() {
        assert_eq!(mode(&["--test"]), Some(Mode::Test));
        assert!(
            fails(&["--test", "--keysweeper"]),
            "a test and a game at once"
        );
        assert!(fails(&["--field", "full", "--test"]));
    }

    #[test]
    fn single_dash_forms_are_unknown() {
        // clap reads `-keysweeper` as short flags (`-k`, …), none of which exist.
        for list in [
            &["-keysweeper"][..],
            &["-KeySweeper"],
            &["-test"],
            &["-field", "full"],
            &["--keysweeper", "-keysweeper"],
        ] {
            assert!(fails(list), "{list:?}");
        }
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
            &["--test=yes"],
            &["-k"],
            &["-v"],
        ] {
            assert!(fails(list), "{list:?}");
        }
        assert!(matches!(parse(&args(&["--verbose"])), Cli::Fail(t) if t.contains("--verbose")));
    }

    #[test]
    fn second_start_switches_the_view() {
        let exe = r"C:\x\input-tester.exe";
        assert_eq!(
            second_start(&args(&[exe, "--keysweeper"])),
            Mode::KeySweeper(None)
        );
        assert_eq!(
            second_start(&args(&[exe, "--field", "numpad"])),
            Mode::KeySweeper(Some(Field::Numpad))
        );
        assert_eq!(second_start(&args(&[exe, "--test"])), Mode::Test);
    }

    #[test]
    fn second_start_without_a_switch_only_focuses() {
        assert_eq!(second_start(&args(&["input-tester"])), Mode::Normal);
        assert_eq!(second_start(&[]), Mode::Normal, "no program name at all");
        for refused in [
            &["input-tester", "--verbose"][..],
            &["input-tester", "-keysweeper"],
            &["input-tester", "--keysweeper", "--bogus"],
            &["input-tester", "--test", "--keysweeper"],
            &["input-tester", "--field", "arrows"],
            &["input-tester", "--help"],
        ] {
            assert_eq!(second_start(&args(refused)), Mode::Normal, "{refused:?}");
        }
    }

    #[test]
    fn program_name_is_not_an_argument() {
        assert_eq!(second_start(&args(&["--test"])), Mode::Normal);
    }
}
