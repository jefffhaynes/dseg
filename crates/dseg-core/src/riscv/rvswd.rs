//! RVSWD: the two-wire debug port of WCH's RISC-V chips.
//!
//! It has the wires of SWD and nothing else in common with it. A frame on it reads or writes
//! one register of the Debug Module, so what the JTAG transport module does for other chips
//! is left out here. WCH added registers of its own next to those of the debug spec: two that
//! let the debugger in, and one that names the chip.
//!
//! WCH doesn't document the wire or these registers. What is here was found out by the
//! open-source programmers for these chips.

use std::time::Duration;

use dseg_proto::Ack;

use super::dmi::{Dmi, DmiOp};
use super::regs::{dm, dmcontrol, dmstatus};
use crate::{Error, Probe, Result};

/// Debug Module registers that only WCH's chips have.
pub mod register {
    /// The chip's part number and revision.
    pub const CHIP_ID: u32 = 0x7F;
    /// Settings of the debug port.
    pub const CONFIG: u32 = 0x7D;
    /// Has to be given the same value as [`CONFIG`], before it.
    pub const SHADOW_CONFIG: u32 = 0x7E;
}

/// For [`register::CONFIG`]: the key that makes it writable, and the bit that turns debugging
/// over the two wires on.
const CONFIG_OUTPUT_ENABLE: u32 = 0x5AA5_0400;

/// How often to try before giving up on a target. The debug port can take a while to wake up,
/// and misses what it is sent until then.
const TRIES: u32 = 10;

/// The time between two tries.
const RETRY_AFTER: Duration = Duration::from_millis(16);

/// The Debug Module of a WCH chip behind its RVSWD port.
#[derive(Debug)]
pub struct Rvswd<P> {
    probe: P,
}

impl<P: Probe> Rvswd<P> {
    /// Connects `probe` and wakes the chip's debug port. The chip keeps running.
    pub fn new(mut probe: P) -> Result<Self> {
        probe.connect_rvswd()?;
        let mut port = Self { probe };
        port.wake()?;
        Ok(port)
    }

    /// The probe.
    pub fn probe(&mut self) -> &mut P {
        &mut self.probe
    }

    /// Gives back the probe.
    pub fn into_probe(self) -> P {
        self.probe
    }

    /// The chip's part number and revision, as [`register::CHIP_ID`] has it.
    pub fn chip_id(&mut self) -> Result<u32> {
        self.read(register::CHIP_ID)
    }

    /// Repeats the wake-up until the Debug Module answers. Returns whether it was awake and
    /// active before.
    fn wake(&mut self) -> Result<bool> {
        let mut slept = false;
        for attempt in 0..TRIES {
            if attempt > 0 {
                slept = true;
                std::thread::sleep(RETRY_AFTER);
            }
            let answers = self.run(&[
                DmiOp::Write(register::SHADOW_CONFIG, CONFIG_OUTPUT_ENABLE),
                DmiOp::Write(register::CONFIG, CONFIG_OUTPUT_ENABLE),
                DmiOp::Write(register::SHADOW_CONFIG, CONFIG_OUTPUT_ENABLE),
                DmiOp::Write(register::CONFIG, CONFIG_OUTPUT_ENABLE),
                DmiOp::Read(dm::DMCONTROL),
                DmiOp::Write(dm::DMCONTROL, dmcontrol::DMACTIVE),
                DmiOp::Read(dm::DMSTATUS),
            ]);
            match answers {
                Ok(values) => {
                    if matches!(dmstatus::version(values[1]), 2 | 3) {
                        let active = values[0] & dmcontrol::DMACTIVE != 0;
                        return Ok(active && !slept);
                    }
                }
                Err(Error::Ack {
                    ack: Ack::ParityError,
                    ..
                }) => {}
                Err(e) => return Err(e),
            }
        }
        Err(Error::NoTarget(
            "nothing answered on RVSWD; check that the target is powered and that the probe's \
             SWDIO, SWCLK, GND and VTREF are connected to it",
        ))
    }
}

impl<P: Probe> Dmi for Rvswd<P> {
    fn run(&mut self, ops: &[DmiOp]) -> Result<Vec<u32>> {
        let mut reads = Vec::new();
        self.probe.rvswd_transfer(ops, &mut reads)?;
        Ok(reads)
    }

    fn reconnect(&mut self) -> Result<bool> {
        self.wake()
    }

    /// A frame takes at least 33 us at the 1.6 MHz that the chips can stand, which is time for
    /// hundreds of instructions.
    fn paced(&self) -> bool {
        true
    }

    fn xlen(&self) -> Option<u8> {
        Some(32)
    }
}
