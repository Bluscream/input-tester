//! Running an [`InstallPlan`].

use std::fmt;
use std::process::{Command, Output};

use crate::InstallPlan;

/// How to get administrator / root rights when a plan needs them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Elevation {
    /// Graphical prompt: `pkexec` on Linux, UAC on Windows. For GUI apps.
    Gui,
    /// `sudo` in the inherited terminal. For CLI apps.
    Terminal,
}

#[derive(Debug)]
pub enum Error {
    /// The plan needs root but no way to get it exists (e.g. no `pkexec`).
    NoElevation,
    /// The command could not be started.
    Spawn(std::io::Error),
    /// The command ran and failed.
    Failed(Output),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoElevation => {
                f.write_str("no way to run the installer as administrator (pkexec not found)")
            }
            Self::Spawn(e) => write!(f, "could not start the installer: {e}"),
            Self::Failed(out) => {
                let err = String::from_utf8_lossy(&out.stderr);
                let text = if err.trim().is_empty() {
                    String::from_utf8_lossy(&out.stdout)
                } else {
                    err
                };
                write!(f, "installer failed ({}): {}", out.status, text.trim())
            }
        }
    }
}

impl std::error::Error for Error {}

impl InstallPlan {
    /// The command to run, elevation wrapper included.
    ///
    /// # Errors
    /// [`Error::NoElevation`] when root is needed and cannot be asked for.
    pub fn command(&self, elevation: Elevation) -> Result<Command, Error> {
        let (program, args) = self.argv.split_first().ok_or(Error::NoElevation)?;
        if !self.needs_elevation {
            let mut cmd = Command::new(program);
            cmd.args(args);
            return Ok(cmd);
        }
        if cfg!(windows) {
            // UAC: PowerShell's Start-Process -Verb RunAs; -Wait so we see the result.
            let quoted: Vec<String> = args
                .iter()
                .map(|a| format!("'{}'", a.replace('\'', "''")))
                .collect();
            let script = format!(
                "$p = Start-Process -FilePath '{program}' -ArgumentList {} -Verb RunAs -Wait -PassThru; exit $p.ExitCode",
                if quoted.is_empty() {
                    "@()".to_owned()
                } else {
                    quoted.join(",")
                }
            );
            let mut cmd = Command::new("powershell");
            cmd.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
            return Ok(cmd);
        }
        let wrapper = match elevation {
            Elevation::Gui => which::which("pkexec").map_err(|_| Error::NoElevation)?,
            Elevation::Terminal => which::which("sudo").map_err(|_| Error::NoElevation)?,
        };
        // pkexec needs an absolute program path.
        let program = which::which(program).map_err(|_| Error::NoElevation)?;
        let mut cmd = Command::new(wrapper);
        cmd.arg(program).args(args);
        Ok(cmd)
    }

    /// Runs the plan and waits. Output is captured (shown to the user on failure).
    ///
    /// # Errors
    /// See [`Error`].
    pub fn run(&self, elevation: Elevation) -> Result<Output, Error> {
        let mut cmd = self.command(elevation)?;
        hide_console(&mut cmd);
        let out = cmd.output().map_err(Error::Spawn)?;
        if out.status.success() {
            Ok(out)
        } else {
            Err(Error::Failed(out))
        }
    }
}

#[cfg(windows)]
fn hide_console(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_console(_: &mut Command) {}
