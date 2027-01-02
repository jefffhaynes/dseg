//! A simulated CH32V305 and the RVSWD port in front of its Debug Module, for tests of
//! [`crate::riscv::rvswd`] and [`crate::chips::ch32v305`].
//!
//! [`Ch32V305Sim`] models the flash controller, the option bytes and the chip ID. Whatever
//! the reference manual forbids has no effect, and is kept in
//! [`mistakes`](Ch32V305Sim::mistakes): a wrong key, a change while locked, busy or in the
//! wrong mode, flash programmed without having been erased, or changed after firmware has
//! run, which can have made the core too fast for that.
//!
//! [`SimRvswd`] is the probe. Like the wire, it loses what the target misses without a word.

use std::sync::{Arc, Mutex, MutexGuard};

use dseg_proto::{Ack, Capabilities, FirmwareVersion, ProbeInfo, Status, TransferOp, Wire};

use super::riscv::{SharedModule, SimDebugModule};
use crate::riscv::dmi::DmiOp;
use crate::{Error, Probe, Result};

const FLASH: u32 = 0x0800_0000;
const FLASH_WORDS: usize = 32 * 1024;
const FLASH_BYTES: u32 = 4 * FLASH_WORDS as u32;
const OPTIONS: u32 = 0x1FFF_F800;
const CONTROLLER: u32 = 0x4002_2000;

const SECTOR_WORDS: usize = 1024;
const PAGE_WORDS: usize = 64;
const ERASED: u32 = 0xE339_E339;
const ERASED_OPTION: u16 = 0xE339;

const KEYS: [u32; 2] = [0x4567_0123, 0xCDEF_89AB];

const BSY: u32 = 1 << 0;
const WR_BSY: u32 = 1 << 1;
const WRPRTERR: u32 = 1 << 4;
const EOP: u32 = 1 << 5;

const PER: u32 = 1 << 1;
const MER: u32 = 1 << 2;
const OBPG: u32 = 1 << 4;
const OBER: u32 = 1 << 5;
const STRT: u32 = 1 << 6;
const LOCK: u32 = 1 << 7;
const OBWRE: u32 = 1 << 9;
const FLOCK: u32 = 1 << 15;
const FTPG: u32 = 1 << 16;
const PGSTRT: u32 = 1 << 21;
const MODES: u32 = PER | MER | OBPG | OBER | FTPG;

/// The first option byte of a chip that a debugger can read.
const READABLE: u8 = 0xA5;

/// The memory of a CH32V305 that isn't plain RAM. See the [module docs](self).
#[derive(Clone, Debug)]
pub struct Ch32V305Sim {
    /// What the debug module says the chip is.
    pub chip_id: u32,
    /// What the driver did that the manual forbids.
    pub mistakes: Vec<String>,
    /// Whether firmware has run since the last reset.
    pub firmware_ran: bool,
    /// How many times the status register says busy after an operation starts.
    pub busy_reads: u32,
    flash: Vec<u32>,
    options: [u16; 8],
    read_protected: bool,
    writable: u32,
    control: u32,
    status: u32,
    address: u32,
    /// The key register that has had the first key.
    half_open: Option<u32>,
    page: Vec<(usize, u32)>,
    busy: u32,
    word_busy: bool,
}

impl Default for Ch32V305Sim {
    fn default() -> Self {
        Self::new()
    }
}

impl Ch32V305Sim {
    /// A CH32V305GBU6 as from the factory, with erased flash.
    pub fn new() -> Self {
        let mut chip = Self {
            chip_id: 0x305B_0518,
            mistakes: Vec::new(),
            firmware_ran: true,
            busy_reads: 2,
            flash: vec![ERASED; FLASH_WORDS],
            options: [option(0xFF); 8],
            read_protected: false,
            writable: 0,
            control: 0,
            status: 0,
            address: 0,
            half_open: None,
            page: Vec::new(),
            busy: 0,
            word_busy: false,
        };
        chip.options[0] = option(READABLE);
        chip.reset();
        chip.firmware_ran = true;
        chip
    }

    /// The same with option byte `index` set to `value` before the last reset.
    pub fn with_option(mut self, index: usize, value: u8) -> Self {
        self.options[index] = option(value);
        self.reset();
        self.firmware_ran = true;
        self
    }

    /// What the option bytes hold.
    pub fn options(&self) -> [u8; 8] {
        self.options.map(|half| half as u8)
    }

    /// The bytes of flash from `offset` on.
    pub fn flash(&self, offset: usize, len: usize) -> Vec<u8> {
        let bytes = self.flash.iter().flat_map(|word| word.to_le_bytes());
        bytes.skip(offset).take(len).collect()
    }

    /// Changes flash at `offset`, as if it had been programmed before.
    pub fn set_flash(&mut self, offset: usize, data: &[u8]) {
        for (i, &byte) in data.iter().enumerate() {
            let at = offset + i;
            let word = &mut self.flash[at / 4];
            let mut bytes = word.to_le_bytes();
            bytes[at % 4] = byte;
            *word = u32::from_le_bytes(bytes);
        }
    }

    /// Loads the option bytes and locks the controller, as every reset does.
    pub(super) fn reset(&mut self) {
        self.read_protected = self.options[0] != option(READABLE);
        self.writable = (0..4).fold(0, |all, i| {
            all | u32::from(self.options[4 + i] as u8) << (8 * i)
        });
        self.control = LOCK | FLOCK;
        self.status = 0;
        self.half_open = None;
        self.page.clear();
        self.busy = 0;
        self.word_busy = false;
        self.firmware_ran = false;
    }

    fn mistake(&mut self, what: impl Into<String>) {
        self.mistakes.push(what.into());
    }

    /// Reads `bytes` bytes if the chip has something of its own at `address`: the inner value
    /// is `None` if that can't be read.
    pub(super) fn load(&mut self, address: u64, bytes: usize) -> Option<Option<Vec<u8>>> {
        let at = u32::try_from(address).ok()?;
        let word = match at & !3 {
            0..FLASH_BYTES => self.flash_word(at),
            FLASH..=0x0801_FFFF => self.flash_word(at - FLASH),
            OPTIONS..=0x1FFF_F80F => {
                let index = (at & !3) as usize - OPTIONS as usize;
                let pair = [self.options[index / 2], self.options[index / 2 + 1]];
                Some(u32::from(pair[0]) | u32::from(pair[1]) << 16)
            }
            CONTROLLER..=0x4002_23FF => self.read_register(at - CONTROLLER),
            _ => return None,
        };
        let start = (at % 4) as usize;
        Some(word.map(|word| word.to_le_bytes()[start..start + bytes].to_vec()))
    }

    fn flash_word(&self, offset: u32) -> Option<u32> {
        (!self.read_protected).then(|| self.flash[offset as usize / 4])
    }

    fn read_register(&mut self, offset: u32) -> Option<u32> {
        Some(match offset {
            0x0C => {
                // A page that has begun to load keeps the controller busy until it is started.
                let busy = self.busy > 0 || !self.page.is_empty();
                self.busy = self.busy.saturating_sub(1);
                let word_busy = std::mem::take(&mut self.word_busy);
                self.status | if busy { BSY } else { 0 } | if word_busy { WR_BSY } else { 0 }
            }
            0x10 => self.control,
            0x14 => self.address,
            0x1C => u32::from(self.read_protected) << 1,
            0x20 => self.writable,
            _ => 0,
        })
    }

    /// Writes `data` if the chip has something of its own at `address`, and returns whether
    /// it has.
    pub(super) fn store(&mut self, address: u64, data: &[u8]) -> bool {
        let Ok(at) = u32::try_from(address) else {
            return false;
        };
        let value = data
            .iter()
            .rev()
            .fold(0, |value, &byte| value << 8 | u32::from(byte));
        match at {
            0..FLASH_BYTES => self.mistake("flash was written at its address for programs"),
            FLASH..=0x0801_FFFF => self.write_flash(at - FLASH, value, data.len()),
            OPTIONS..=0x1FFF_F80F => self.write_option(at - OPTIONS, value, data.len()),
            CONTROLLER..=0x4002_23FF => self.write_register(at - CONTROLLER, value),
            _ => return false,
        }
        true
    }

    fn write_register(&mut self, offset: u32, value: u32) {
        if self.busy > 0 {
            return self.mistake("a flash register was written while the controller was busy");
        }
        match offset {
            0x04 | 0x08 | 0x24 => self.take_key(offset, value),
            0x0C => self.status &= !(value & (WRPRTERR | EOP)),
            0x14 => self.address = value,
            0x10 => self.write_control(value),
            _ => self.mistake(format!("flash register {offset:#x} was written")),
        }
    }

    fn take_key(&mut self, register: u32, value: u32) {
        let second = self.half_open == Some(register);
        if value != KEYS[usize::from(second)] {
            return self.mistake("the flash controller got a wrong key");
        }
        if register != 0x04 && self.control & LOCK != 0 {
            return self.mistake("an inner lock was tried before the outer one");
        }
        if !second {
            self.half_open = Some(register);
            return;
        }
        self.half_open = None;
        match register {
            0x04 => self.control &= !LOCK,
            0x24 => self.control &= !FLOCK,
            _ => self.control |= OBWRE,
        }
    }

    fn write_control(&mut self, value: u32) {
        if self.control & LOCK != 0 {
            return self.mistake("the flash controller was used while locked");
        }
        if (value & MODES).count_ones() > 1 {
            return self.mistake("the flash controller was asked for two things at once");
        }
        let locks = (self.control | value) & (LOCK | FLOCK);
        self.control = (value & MODES) | locks | (self.control & value & OBWRE);
        if self.control & FTPG == 0 {
            self.page.clear();
        }
        if value & (STRT | PGSTRT) == 0 {
            return;
        }
        if self.firmware_ran {
            self.mistake("flash was changed without a reset after firmware ran");
        }
        match self.control & MODES {
            PER if value & STRT != 0 => self.erase_sector(),
            MER if value & STRT != 0 => {
                if self.writable == u32::MAX {
                    self.flash.fill(ERASED);
                } else {
                    self.status |= WRPRTERR;
                }
            }
            OBER if value & STRT != 0 && self.control & OBWRE != 0 => {
                self.options = [ERASED_OPTION; 8];
            }
            FTPG if value & PGSTRT != 0 && self.control & FLOCK == 0 => self.program_page(),
            _ => return self.mistake("the flash controller was started with nothing to do"),
        }
        self.busy = self.busy_reads;
        self.status |= EOP;
    }

    fn erase_sector(&mut self) {
        let Some(offset) = self.address.checked_sub(FLASH).filter(|o| *o < FLASH_BYTES) else {
            return self.mistake("a sector outside of flash was erased");
        };
        let start = offset as usize / 4;
        if !start.is_multiple_of(SECTOR_WORDS) {
            return self.mistake("a sector was erased by an address inside it");
        }
        if self.change_allowed(start) {
            self.flash[start..start + SECTOR_WORDS].fill(ERASED);
        }
    }

    fn write_flash(&mut self, offset: u32, value: u32, len: usize) {
        if self.control & FTPG == 0 || len != 4 {
            return self.mistake("flash was written outside of page programming");
        }
        if self.word_busy || self.busy > 0 {
            return self.mistake("flash was written before it had taken the word before");
        }
        self.page.push((offset as usize / 4, value));
        self.word_busy = true;
    }

    fn program_page(&mut self) {
        let words = std::mem::take(&mut self.page);
        let start = words.first().map_or(0, |(index, _)| *index);
        let in_order = words
            .iter()
            .enumerate()
            .all(|(i, (index, _))| *index == start + i);
        if words.len() != PAGE_WORDS || !start.is_multiple_of(PAGE_WORDS) || !in_order {
            return self.mistake("a page was programmed that isn't exactly full");
        }
        if !self.change_allowed(start) {
            return;
        }
        let page = &mut self.flash[start..start + PAGE_WORDS];
        let was_erased = page.iter().all(|word| *word == ERASED);
        for (word, (_, value)) in page.iter_mut().zip(words) {
            *word = value;
        }
        if !was_erased {
            self.mistake("a page was programmed without being erased first");
        }
    }

    fn change_allowed(&mut self, word: usize) -> bool {
        let sector = word / SECTOR_WORDS;
        let allowed = self.writable >> sector & 1 != 0 && !(self.read_protected && sector == 0);
        if !allowed {
            self.status |= WRPRTERR;
        }
        allowed
    }

    fn write_option(&mut self, offset: u32, value: u32, len: usize) {
        if self.control & (OBPG | OBWRE) != OBPG | OBWRE || len != 2 || self.busy > 0 {
            return self.mistake("an option byte was written while that isn't possible");
        }
        let index = offset as usize / 2;
        if self.options[index] != ERASED_OPTION {
            self.mistake("an option byte was programmed without being erased first");
        }
        self.options[index] = option(value as u8);
        if index == 0 && value as u8 == READABLE && self.read_protected {
            self.flash.fill(ERASED);
        }
        self.busy = self.busy_reads;
    }
}

/// An option byte with its complement, which the controller works out by itself.
fn option(value: u8) -> u16 {
    u16::from_le_bytes([value, !value])
}

/// A probe with RVSWD in front of a simulated Debug Module. See the [module docs](self).
#[derive(Debug)]
pub struct SimRvswd {
    module: SharedModule,
    connected: bool,
    in_reset: bool,
    operations: usize,
    /// Operations that the target sleeps through from now on.
    pub asleep: usize,
    /// The write, counted from 1 from now on, that the target misses.
    pub lose_write: Option<usize>,
    /// The read, counted from 1 from now on, that arrives garbled.
    pub garble_read: Option<usize>,
}

impl SimRvswd {
    /// A probe connected to `module`.
    pub fn new(module: SimDebugModule) -> Self {
        Self::with_module(Arc::new(Mutex::new(module)))
    }

    /// The same for a module that is shared already.
    pub fn with_module(module: SharedModule) -> Self {
        Self {
            module,
            connected: false,
            in_reset: false,
            operations: 0,
            asleep: 0,
            lose_write: None,
            garble_read: None,
        }
    }

    /// The Debug Module, shared with the probe.
    pub fn module(&self) -> SharedModule {
        Arc::clone(&self.module)
    }

    /// Reads and writes so far.
    pub fn operations(&self) -> usize {
        self.operations
    }

    fn lock(&self) -> MutexGuard<'_, SimDebugModule> {
        self.module.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Counts `counter` down, and returns whether it has just run out.
    fn now(counter: &mut Option<usize>) -> bool {
        *counter = match *counter {
            Some(1) => {
                *counter = None;
                return true;
            }
            Some(left) => Some(left - 1),
            None => None,
        };
        false
    }
}

impl Probe for SimRvswd {
    fn info(&mut self) -> Result<ProbeInfo> {
        Ok(ProbeInfo {
            firmware: FirmwareVersion {
                major: 0,
                minor: 1,
                patch: 0,
            },
            capabilities: Capabilities::SWD,
            max_frame_len: 512,
        })
    }

    fn set_clock(&mut self, hz: u32) -> Result<u32> {
        Ok(hz)
    }

    fn connect(&mut self, _wire: Wire) -> Result<()> {
        Err(Error::ProbeStatus(Status::Unsupported))
    }

    fn disconnect(&mut self) -> Result<()> {
        self.connected = false;
        Ok(())
    }

    fn swj_sequence(&mut self, _bit_count: u16, _bits: &[u8]) -> Result<()> {
        Err(Error::ProbeStatus(Status::Unsupported))
    }

    fn transfer(&mut self, _ops: &[TransferOp], _reads: &mut Vec<u32>) -> Result<()> {
        Err(Error::ProbeStatus(Status::Unsupported))
    }

    fn set_reset(&mut self, asserted: bool) -> Result<()> {
        self.in_reset = asserted;
        self.lock().set_reset_line(asserted);
        Ok(())
    }

    fn target_voltage(&mut self) -> Result<u16> {
        Ok(3300)
    }

    fn connect_rvswd(&mut self) -> Result<()> {
        self.connected = true;
        Ok(())
    }

    fn rvswd_transfer(&mut self, ops: &[DmiOp], reads: &mut Vec<u32>) -> Result<()> {
        let failed = |ack, completed| Error::Ack {
            ack,
            completed,
            requested: ops.len(),
        };
        if !self.connected {
            return Err(failed(Ack::NoResponse, 0));
        }
        for (i, op) in ops.iter().enumerate() {
            self.operations += 1;
            let asleep = self.asleep > 0 || self.lock().unpowered();
            self.asleep = self.asleep.saturating_sub(1);
            match *op {
                DmiOp::Read(address) => {
                    if Self::now(&mut self.garble_read) || asleep {
                        return Err(failed(Ack::ParityError, i));
                    }
                    let value = self.lock().dmi_read(address).unwrap_or(0);
                    reads.push(value);
                }
                DmiOp::Write(address, value) => {
                    if !Self::now(&mut self.lose_write) && !asleep {
                        self.lock().dmi_write(address, value);
                    }
                }
            }
        }
        Ok(())
    }
}
