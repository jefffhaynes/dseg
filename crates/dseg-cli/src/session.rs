//! Opening a session on the debug server, for the commands that work on one.

use std::path::{Path, PathBuf};

use clap::{Args, ValueEnum};
use dseg_api::methods::session::{ConnectMode, SessionOpen};
use dseg_api::{ApiError, ProbeHandle};

/// How to connect when opening a session.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum ConnectArg {
    /// Leave the core as it is; GDB halts it when it connects.
    Attach,
    /// Halt the core where it is.
    Halt,
    /// Reset the target and halt at the reset vector.
    ResetHalt,
}

/// Which probe and chip to open a session on, and how.
#[derive(Debug, Args)]
pub struct SessionArgs {
    /// The probe to open a session on, such as "probe:stlink-004A00213433", from
    /// `dseg call probe.list`. May be left out with one probe plugged in.
    #[arg(long)]
    probe: Option<String>,
    /// Chip name, instead of detecting it. Chips outside the built-in families are
    /// looked up in CMSIS-Packs: the one given with --pack, then those installed in the
    /// CMSIS pack root. `dseg call chip.search '{"query": "STM32L476"}'` finds names.
    #[arg(long)]
    chip: Option<String>,
    /// A CMSIS-Pack describing the chip: a .pack file, an unpacked pack, a .pdsc file, or
    /// a directory of packs.
    #[arg(long)]
    pack: Option<PathBuf>,
    /// How to connect when opening the session. A session that is already open is used
    /// as it is.
    #[arg(long, value_enum, default_value = "attach")]
    connect: ConnectArg,
    /// SWD clock in kHz when opening the session.
    #[arg(long)]
    speed_khz: Option<u32>,
}

impl SessionArgs {
    /// The call that opens the session, with `image` for its symbols.
    pub(crate) fn open(&self, image: Option<String>) -> Result<SessionOpen, String> {
        let probe = match &self.probe {
            Some(text) => Some(
                text.parse::<ProbeHandle>()
                    .map_err(|e| format!("--probe {text}: {e}"))?,
            ),
            None => None,
        };
        Ok(SessionOpen {
            probe,
            chip: self.chip.clone(),
            pack: self.pack.as_deref().map(absolute),
            image,
            connect: match self.connect {
                ConnectArg::Attach => ConnectMode::Attach,
                ConnectArg::Halt => ConnectMode::Halt,
                ConnectArg::ResetHalt => ConnectMode::ResetHalt,
            },
            speed_khz: self.speed_khz,
            catch_faults: None,
        })
    }
}

/// A file's absolute path: the debug server opens it, maybe from another working directory.
pub(crate) fn absolute(path: &Path) -> String {
    std::path::absolute(path)
        .unwrap_or_else(|_| path.to_owned())
        .to_string_lossy()
        .into_owned()
}

/// An error and what can be done about it, as text.
pub(crate) fn explain(e: ApiError) -> String {
    match e.hint {
        Some(hint) => format!("{}\nhint: {hint}", e.message),
        None => e.message,
    }
}
