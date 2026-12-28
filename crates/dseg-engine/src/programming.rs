//! What programming flash has in common on Cortex-M and RISC-V targets.

use std::time::Instant;

use dseg_core::flash::{self, Outcome, Phase, ProgramOptions, Progress};
use tokio::sync::mpsc::UnboundedSender;

use crate::error::{Error, Result};
use crate::image::FlashImage;
use crate::types::*;

/// Refuses a write that overlaps one of the `guarded` ranges, unless `allowed` has it.
pub(crate) fn check_guard(
    guarded: &[GuardedRange],
    address: u64,
    len: u64,
    allowed: &[GuardedRange],
) -> Result<()> {
    for range in guarded {
        let overlaps = len > 0
            && address < range.start.saturating_add(range.size)
            && range.start < address.saturating_add(len);
        if overlaps && !allowed.contains(range) {
            return Err(Error::Guarded {
                range: range.clone(),
            });
        }
    }
    Ok(())
}

/// The segments of `image` as the flash drivers take them, after checking them against the
/// `guarded` ranges.
pub(crate) fn segments<'a>(
    image: &'a FlashImage,
    guarded: &[GuardedRange],
    options: &FlashOptions,
) -> Result<Vec<(u32, &'a [u8])>> {
    let segment = |address: u64, data: &'a [u8]| {
        let len = data.len() as u64;
        check_guard(guarded, address, len, &options.allow_guarded)?;
        let address = u32::try_from(address)
            .ok()
            .filter(|a| a.checked_add(len as u32).is_some() || len == 0)
            .ok_or_else(|| {
                Error::Image(format!(
                    "the segment at {address:#x} lies beyond the 32-bit address space"
                ))
            })?;
        Ok((address, data))
    };
    image
        .segments
        .iter()
        .map(|s| segment(s.address, s.data.as_slice()))
        .collect()
}

/// The part of `options` that concerns the flash driver.
pub(crate) fn driver_options(options: &FlashOptions) -> ProgramOptions {
    ProgramOptions {
        verify: options.verify,
        skip_unchanged: options.skip_unchanged,
        erase_all: options.erase_all,
    }
}

/// Passes the driver's progress on to `to`.
pub(crate) fn reporter(
    to: Option<&UnboundedSender<FlashProgress>>,
) -> impl FnMut(flash::Progress) + '_ {
    move |Progress { phase, done, total }| {
        if let Some(to) = to {
            let phase = match phase {
                Phase::Compare => FlashPhase::Compare,
                Phase::Erase => FlashPhase::Erase,
                Phase::Program => FlashPhase::Program,
                Phase::Verify => FlashPhase::Verify,
            };
            let _ = to.send(FlashProgress { phase, done, total });
        }
    }
}

/// The report on an image that went into flash, for a job that began at `started`.
pub(crate) fn report(outcome: Outcome, started: Instant) -> FlashReport {
    FlashReport {
        bytes_programmed: outcome.bytes_programmed,
        sectors_erased: outcome.sectors_erased,
        sectors_skipped: outcome.sectors_skipped,
        verified: outcome.verified,
        elapsed_ms: started.elapsed().as_millis() as u64,
        in_ram: false,
        entry: None,
        reset_skipped: false,
    }
}
