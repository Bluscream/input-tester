//! The command line: what a start asks for, and what a second start hands to the running one.

use std::ffi::OsString;
use std::path::PathBuf;

use input_tester_core::minesweeper::Field;

/// What the command line asks for. Anything but a start is answered without starting the GUI
/// (or touching the log, settings, devices or an Input Tester that is already open).
#[derive(Debug, PartialEq, Eq)]
pub enum Cli {
    /// Start like this (or, with Input Tester already open, hand this to that window).
    Run(Launch),
    /// Print this to stdout and exit successfully.
    Print(String),
    /// Print this to stderr and exit with status 2.
    Fail(String),
}

/// A start's command line, parsed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Launch {
    pub mode: Mode,
    /// Select this device (`--device`), once it is listed.
    pub device: Option<String>,
    /// Options that only apply when this start opens the window itself.
    pub startup: Startup,
}

impl Launch {
    /// Whether a second start with this command line brings the open window to the front:
    /// not to stop or quit it, and not with `--minimized`.
    pub fn takes_focus(&self) -> bool {
        !self.mode.needs_running() && !self.startup.minimized
    }
}

/// What a start does to the view.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mode {
    /// The setup screen (a second start: just focus, the current view stays).
    #[default]
    Normal,
    /// `KeySweeper` (`--keysweeper`, `--field`, `--seed`, `--paused`).
    KeySweeper(GameStart),
    /// The guided test of every device (`--test`).
    Test,
    /// End the open window's test or game (`--stop`); with no window open, nothing to do.
    Stop,
    /// Quit the open window (`--quit`); with no window open, nothing to do.
    Quit,
}

impl Mode {
    /// `--stop` and `--quit` only talk to an open window; they never open one.
    pub fn needs_running(self) -> bool {
        matches!(self, Self::Stop | Self::Quit)
    }
}

/// How `KeySweeper` starts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GameStart {
    /// On this field, or with the fields offered.
    pub field: Option<Field>,
    /// The mine layout of the first game; the clock picks one if `None`.
    pub seed: Option<u64>,
    /// Paused from the start (only with a field: the offered fields cannot pause).
    pub paused: bool,
}

/// Options for the process that opens the window; a running one keeps its own.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Startup {
    /// Settings folder instead of the per-user one (`--config-dir`), as given (may be relative).
    pub config_dir: Option<PathBuf>,
    /// No `OpenRGB` this run, whatever the settings say (`--no-openrgb`).
    pub no_openrgb: bool,
    /// Start minimized (`--minimized`); a second start with it does not take focus.
    pub minimized: bool,
    /// Log filter (`--log-level`), as `RUST_LOG` takes it; overrides `RUST_LOG`.
    pub log_level: Option<String>,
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

/// Accepts a level (`debug`) and `target=level` pairs, separated by commas, as `RUST_LOG` takes
/// them. `RUST_LOG` also takes a bare target, meaning everything from it and nothing from the
/// rest; here that is refused, since a mistyped level (`wran`) would silently hide the log.
fn log_filter(value: &str) -> Result<String, String> {
    use tracing_subscriber::filter::LevelFilter;
    // Names only: `LevelFilter` also takes the digits 0 to 5.
    let level = |word: &str| {
        word.starts_with(|c: char| c.is_ascii_alphabetic()) && word.parse::<LevelFilter>().is_ok()
    };
    for part in value.split(',') {
        let ok = match part.rsplit_once('=') {
            Some((target, l)) => !target.trim().is_empty() && level(l),
            None => level(part),
        };
        if !ok {
            return Err(format!(
                "{part:?} is neither a level (off, error, warn, info, debug, trace) nor \
                 target=level"
            ));
        }
    }
    tracing_subscriber::EnvFilter::try_new(value)
        .map(|_| value.to_owned())
        .map_err(|e| e.to_string())
}

/// A folder; an empty value (an unset shell variable) names none.
fn folder() -> impl clap::builder::TypedValueParser<Value = PathBuf> {
    use clap::builder::TypedValueParser;
    clap::builder::PathBufValueParser::new().try_map(|dir| {
        if dir.as_os_str().is_empty() {
            Err("the folder is empty")
        } else {
            Ok(dir)
        }
    })
}

/// A device id; a blank one (an unset shell variable) names none.
fn device_id(value: &str) -> Result<String, String> {
    match value.trim() {
        "" => Err("the id is empty".to_owned()),
        id => Ok(id.to_owned()),
    }
}

/// Without arguments, starts Input Tester (a window; reads every input device).
#[derive(Debug, clap::Parser)]
#[command(
    name = "input-tester",
    version,
    // Repeating a switch is harmless.
    args_override_self = true,
    after_help = "Only one Input Tester runs at a time. Starting it again hands the command \
                  line to the open window: it comes to the front (not with --minimized, --stop \
                  or --quit) and applies --keysweeper, --field, --seed, --paused, --test, \
                  --device, --stop and --quit. --config-dir, --no-openrgb, --minimized and \
                  --log-level only apply to the start that opens the window."
)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "one field per command-line switch, as clap derives them"
)]
struct Args {
    // `help` rather than doc comments: the text is shown as is (no Markdown backticks).
    #[arg(
        long,
        help_heading = "KeySweeper",
        help = "Open in KeySweeper (Minesweeper on the keyboard); with Input Tester already \
                open, switch that window to it"
    )]
    keysweeper: bool,
    #[arg(
        long,
        value_enum,
        value_name = "FIELD",
        ignore_case = true,
        help_heading = "KeySweeper",
        help = "Open KeySweeper straight on this field instead of offering them (implies \
                --keysweeper)"
    )]
    field: Option<FieldArg>,
    #[arg(
        long,
        value_name = "N",
        help_heading = "KeySweeper",
        help = "Mine layout of the first game: the same number gives the same board (implies \
                --keysweeper; starts a new game in an open window)"
    )]
    seed: Option<u64>,
    #[arg(
        long,
        requires = "field",
        help_heading = "KeySweeper",
        help = "Start the game paused, so keys go to other apps until Resume (needs --field)"
    )]
    paused: bool,
    #[arg(
        long,
        conflicts_with_all = ["keysweeper", "field", "seed", "paused"],
        help = "Start the guided test of every device (once OpenRGB has connected)"
    )]
    test: bool,
    #[arg(
        long,
        conflicts_with_all = ["keysweeper", "field", "seed", "paused", "test"],
        help = "End the open window's test or game; exits with status 1 if none is open"
    )]
    stop: bool,
    #[arg(
        long,
        conflicts_with_all = ["keysweeper", "field", "seed", "paused", "test", "stop"],
        help = "Quit the open window the normal way (lighting restored); exits with status 1 \
                if none is open"
    )]
    quit: bool,
    #[arg(
        long,
        value_name = "ID",
        value_parser = device_id,
        help = "Select this device once it is listed (an id as in the hidden list, e.g. \
                usb:320f:505b)"
    )]
    device: Option<String>,
    #[arg(
        long,
        value_name = "DIR",
        value_parser = folder(),
        help_heading = "Startup",
        help = "Keep settings in this folder instead of the per-user one"
    )]
    config_dir: Option<PathBuf>,
    #[arg(
        long,
        help_heading = "Startup",
        help = "Leave OpenRGB alone this run (the saved setting is kept)"
    )]
    no_openrgb: bool,
    #[arg(
        long,
        help_heading = "Startup",
        help = "Start with the window minimized"
    )]
    minimized: bool,
    #[arg(
        long,
        value_name = "FILTER",
        value_parser = log_filter,
        help_heading = "Startup",
        help = "Log detail: off, error, warn, info, debug, trace, or target=level pairs \
                separated by commas, e.g. input_tester=debug,info (overrides RUST_LOG)"
    )]
    log_level: Option<String>,
}

impl Args {
    fn mode(&self) -> Mode {
        if self.quit {
            Mode::Quit
        } else if self.stop {
            Mode::Stop
        } else if self.test {
            Mode::Test
        } else if self.keysweeper || self.field.is_some() || self.seed.is_some() {
            Mode::KeySweeper(GameStart {
                field: self.field.map(Field::from),
                seed: self.seed,
                paused: self.paused,
            })
        } else {
            Mode::Normal
        }
    }

    fn launch(self) -> Launch {
        Launch {
            mode: self.mode(),
            device: self.device,
            startup: Startup {
                config_dir: self.config_dir,
                no_openrgb: self.no_openrgb,
                minimized: self.minimized,
                log_level: self.log_level,
            },
        }
    }
}

/// Parses the arguments after the program name (option names exactly as written, as clap
/// matches them; `--field` values in any case).
pub fn parse<S: Clone + Into<OsString>>(args: &[S]) -> Cli {
    use clap::{Parser, error::ErrorKind};
    match Args::try_parse_from(
        std::iter::once("input-tester".into()).chain(args.iter().cloned().map(Into::into)),
    ) {
        Ok(a) => Cli::Run(a.launch()),
        // `render` gives plain text (no colour codes): it may end up in a message box.
        Err(e) if matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) => {
            Cli::Print(e.render().to_string())
        }
        Err(e) => Cli::Fail(e.render().to_string()),
    }
}

/// Reads the second start's command line (`argv`, program name first): what the open window
/// does. A command line the app refuses (or prints for) only brings it to the front.
pub fn second_start(argv: &[String]) -> Launch {
    match parse(argv.get(1..).unwrap_or_default()) {
        Cli::Run(launch) => launch,
        Cli::Print(_) | Cli::Fail(_) => Launch::default(),
    }
}

#[cfg(test)]
#[path = "cli_tests.rs"]
mod tests;
