//! CH32V305 (WCH, RISC-V): identification, memory map, guarded ranges and the flash driver.
//!
//! Registers and bits follow the CH32FV2x_V3x reference manual, chapter 32. Erased flash
//! reads as `0xE339_E339`, not as ones.
//!
//! The driver erases sectors of 4 KiB and programs pages of 256 bytes. It has the debugger
//! write to the controller and runs no code of its own on the chip. The core must be halted
//! already, and just out of reset: the controller only works with the core's clock at
//! 120 MHz or less and the internal oscillator running, and firmware can have changed both.
//!
//! The option bytes are a flash region of their own here, of 16 bytes: eight bytes, each
//! followed by its complement, which the controller works out by itself. They hold the read
//! protection and the write protection, and count from the next reset. Changing one means
//! erasing all of them.

use std::time::Duration;

use super::Identity;
use crate::flash::{self, FlashDriver};
use crate::memory::MemoryAccess;
use crate::target::{GuardedRange, MemoryKind, MemoryRegion};
use crate::{Error, Result};

/// The family key.
pub const FAMILY: &str = "ch32v305";

/// Start of main flash, as the flash controller has it. Programs see it at 0 too.
pub const FLASH_BASE: u32 = 0x0800_0000;
/// Size of main flash.
pub const FLASH_SIZE: u32 = 128 * 1024;
const SECTOR: u32 = 4096;
const PAGE: u32 = 256;

/// Start of the option bytes.
pub const OPTION_BYTES: u32 = 0x1FFF_F800;
const OPTION_BYTES_LEN: u32 = 16;

const FLASH_KEYR: u32 = 0x4002_2004;
const FLASH_OBKEYR: u32 = 0x4002_2008;
const FLASH_STATR: u32 = 0x4002_200C;
const FLASH_CTLR: u32 = 0x4002_2010;
const FLASH_ADDR: u32 = 0x4002_2014;
const FLASH_OBR: u32 = 0x4002_201C;
const FLASH_WPR: u32 = 0x4002_2020;
const FLASH_MODEKEYR: u32 = 0x4002_2024;

const KEY1: u32 = 0x4567_0123;
const KEY2: u32 = 0xCDEF_89AB;

/// An operation is running, or a page has begun to load and was not started yet.
const STATR_BSY: u32 = 1 << 0;
/// The page buffer has not taken the last word yet.
const STATR_WR_BSY: u32 = 1 << 1;
const STATR_WRPRTERR: u32 = 1 << 4;
const STATR_EOP: u32 = 1 << 5;

const CTLR_PER: u32 = 1 << 1;
const CTLR_MER: u32 = 1 << 2;
const CTLR_OBPG: u32 = 1 << 4;
const CTLR_OBER: u32 = 1 << 5;
const CTLR_STRT: u32 = 1 << 6;
const CTLR_LOCK: u32 = 1 << 7;
const CTLR_OBWRE: u32 = 1 << 9;
const CTLR_FLOCK: u32 = 1 << 15;
const CTLR_FTPG: u32 = 1 << 16;
const CTLR_PGSTRT: u32 = 1 << 21;

/// The chip was read-protected when it was last reset.
const OBR_RDPRT: u32 = 1 << 1;

/// The datasheet has 16 ms for a sector, and nothing for the option bytes.
const ERASE_TIMEOUT: Duration = Duration::from_millis(500);
/// The datasheet has 2 ms for a page.
const PROGRAM_TIMEOUT: Duration = Duration::from_millis(100);
const ERASE_ALL_TIMEOUT: Duration = Duration::from_secs(5);

/// The chip's revision in its ID, which says nothing about the part.
const REVISION: u32 = 0xF0;

/// The parts by chip ID, without their revision.
const PARTS: [(u32, &str); 3] = [
    (0x3050_0508, "CH32V305RBT6"),
    (0x3052_0508, "CH32V305FBP6"),
    (0x305B_0508, "CH32V305GBU6"),
];

/// Recognises a CH32V305 from the ID in its debug module
/// ([`rvswd::register::CHIP_ID`](crate::riscv::rvswd::register::CHIP_ID)).
pub fn identify(chip_id: u32) -> Option<Identity> {
    let (_, name) = PARTS.iter().find(|(id, _)| *id == chip_id & !REVISION)?;
    let flash = |name, start, size, erase| MemoryRegion {
        erase_size: Some(erase),
        ..MemoryRegion::new(name, MemoryKind::Flash, u64::from(start), u64::from(size))
    };
    Some(Identity {
        name: (*name).into(),
        family: Some(FAMILY.into()),
        vendor: Some("WCH".into()),
        memory: vec![
            MemoryRegion::new(
                "Main flash as programs see it",
                MemoryKind::Flash,
                0,
                u64::from(FLASH_SIZE),
            ),
            flash("FLASH", FLASH_BASE, FLASH_SIZE, SECTOR),
            MemoryRegion::new("SRAM", MemoryKind::Ram, 0x2000_0000, 32 * 1024),
            MemoryRegion::new(
                "System memory (WCH boot loader)",
                MemoryKind::Rom,
                0x1FFF_8000,
                0x7000,
            ),
            flash(
                "Option bytes",
                OPTION_BYTES,
                OPTION_BYTES_LEN,
                OPTION_BYTES_LEN,
            ),
            MemoryRegion::new(
                "Peripherals",
                MemoryKind::Peripheral,
                0x4000_0000,
                0x2000_0000,
            ),
            MemoryRegion::new(
                "Core peripherals",
                MemoryKind::Peripheral,
                0xE000_0000,
                0x10_0000,
            ),
        ],
        guarded: vec![
            GuardedRange {
                start: u64::from(OPTION_BYTES),
                size: u64::from(OPTION_BYTES_LEN),
                what: "CH32V305 option bytes (read protection, write protection and user options)"
                    .into(),
                consequence: "Any first byte but 0xA5 makes flash unreadable to a debugger from \
                              the next reset on. Setting it back to 0xA5 erases all of flash."
                    .into(),
            },
            GuardedRange {
                start: u64::from(FLASH_OBKEYR),
                size: 4,
                what: "FLASH_OBKEYR, the option byte unlock key register".into(),
                consequence: "Unlocks the option bytes, and with them the read protection.".into(),
            },
        ],
        flash_algorithms: Vec::new(),
        source: None,
    })
}

/// Fails if `mem` belongs to a chip whose read protection keeps the debugger from reading
/// main flash. It is meant to be asked before that is tried: what a read then returns is not
/// what flash holds.
pub fn check_readable(mem: &mut dyn MemoryAccess) -> Result<()> {
    if mem.read_u32(u64::from(FLASH_OBR))? & OBR_RDPRT == 0 {
        return Ok(());
    }
    Err(Error::Flash(format!(
        "the CH32V305 is read-protected, so a debugger can neither read nor program its flash. \
         Writing the bytes A5 5A to {OPTION_BYTES:#010x} turns that off from the next reset \
         on, and erases all of flash"
    )))
}

/// The address by which the flash controller knows what is at `address`. They differ for main
/// flash at 0, where programs run from it and are usually linked for.
pub fn flash_address(address: u32) -> u32 {
    if address < FLASH_SIZE {
        FLASH_BASE + address
    } else {
        address
    }
}

/// Whether `address` is in main flash, as the flash controller has it.
pub fn in_main_flash(address: u32) -> bool {
    (FLASH_BASE..FLASH_BASE + FLASH_SIZE).contains(&address)
}

/// The CH32V305 flash driver. See the [module docs](self).
#[derive(Debug, Default)]
pub struct Ch32V305Flash {
    /// A bit for every sector, set if the option bytes leave it writable.
    writable: u32,
}

impl Ch32V305Flash {
    /// A driver for the chip.
    pub fn new() -> Self {
        Self::default()
    }

    /// Fails if the sector at `start` is write-protected, with the extent of the protection
    /// from there on.
    fn check_unprotected(&self, start: u32) -> Result<()> {
        let protected = (start..FLASH_BASE + FLASH_SIZE)
            .step_by(SECTOR as usize)
            .take_while(|sector| self.writable >> ((sector - FLASH_BASE) / SECTOR) & 1 == 0);
        let Some(last) = protected.last() else {
            return Ok(());
        };
        Err(Error::Flash(format!(
            "flash from {start:#010x} to {:#010x} is write-protected by the option bytes. \
             Writing the bytes FF 00 FF 00 FF 00 FF 00 to {:#010x} turns the write protection \
             off from the next reset on",
            last + (SECTOR - 1),
            OPTION_BYTES + 8,
        )))
    }

    fn control(mem: &mut dyn MemoryAccess, bits: u32) -> Result<()> {
        mem.write_u32(u64::from(FLASH_CTLR), bits)
    }

    /// Sends the two keys to a key register.
    fn unlock(mem: &mut dyn MemoryAccess, register: u32) -> Result<()> {
        mem.write_u32(u64::from(register), KEY1)?;
        mem.write_u32(u64::from(register), KEY2)
    }

    /// Waits until the controller has finished `what`, and checks how it went.
    fn finish(mem: &mut dyn MemoryAccess, timeout: Duration, what: &str) -> Result<()> {
        let status = flash::poll(mem, FLASH_STATR, timeout, what, |s| s & STATR_BSY == 0)?;
        // Writing ones clears them.
        mem.write_u32(u64::from(FLASH_STATR), STATR_WRPRTERR | STATR_EOP)?;
        if status & STATR_WRPRTERR != 0 {
            return Err(Error::Flash(format!(
                "the flash controller refused the {what}: that part of flash is write-protected"
            )));
        }
        Ok(())
    }

    /// Runs one operation: `setup`, then the start bit with `mode` set, then waits. The
    /// mode is left again whatever happens.
    fn operate(
        mem: &mut dyn MemoryAccess,
        mode: u32,
        start: u32,
        timeout: Duration,
        what: &str,
        setup: impl FnOnce(&mut dyn MemoryAccess) -> Result<()>,
    ) -> Result<()> {
        Self::control(mem, mode)?;
        let result = setup(mem)
            .and_then(|()| Self::control(mem, mode | start))
            .and_then(|()| Self::finish(mem, timeout, what));
        let left = Self::control(mem, mode & CTLR_OBWRE);
        result.and(left)
    }

    fn program_page(mem: &mut dyn MemoryAccess, address: u32, page: &[u8]) -> Result<()> {
        // A page is always programmed whole.
        let words: Vec<u32> = (0..PAGE as usize / 4)
            .map(|word| {
                let byte = |i: usize| page.get(4 * word + i).copied().unwrap_or(erased(i as u32));
                u32::from_le_bytes([byte(0), byte(1), byte(2), byte(3)])
            })
            .collect();
        Self::operate(
            mem,
            CTLR_FTPG,
            CTLR_PGSTRT,
            PROGRAM_TIMEOUT,
            &format!("programming of the page at {address:#010x}"),
            |mem| {
                mem.write_block_u32_waiting(
                    u64::from(address),
                    &words,
                    u64::from(FLASH_STATR),
                    STATR_WR_BSY,
                )
            },
        )
    }

    fn unlock_option_bytes(mem: &mut dyn MemoryAccess) -> Result<()> {
        if mem.read_u32(u64::from(FLASH_CTLR))? & CTLR_OBWRE == 0 {
            Self::unlock(mem, FLASH_OBKEYR)?;
            if mem.read_u32(u64::from(FLASH_CTLR))? & CTLR_OBWRE == 0 {
                return Err(Error::Flash("the option bytes stayed locked".into()));
            }
        }
        Ok(())
    }

    fn erase_option_bytes(mem: &mut dyn MemoryAccess) -> Result<()> {
        Self::unlock_option_bytes(mem)?;
        Self::operate(
            mem,
            CTLR_OBWRE | CTLR_OBER,
            CTLR_STRT,
            ERASE_TIMEOUT,
            "erasure of the option bytes",
            |_| Ok(()),
        )
    }

    /// Programs the option bytes in order, because the one that keeps the chip readable
    /// comes first.
    fn program_option_bytes(mem: &mut dyn MemoryAccess, address: u32, data: &[u8]) -> Result<()> {
        Self::unlock_option_bytes(mem)?;
        Self::control(mem, CTLR_OBWRE | CTLR_OBPG)?;
        let result = (address..)
            .step_by(2)
            .zip(data.as_chunks::<2>().0)
            .try_for_each(|(at, &pair)| {
                mem.write_block_u16(u64::from(at), &[u16::from_le_bytes(pair)])?;
                // Turning the read protection off takes the erasure of all of flash.
                let what = format!("programming of the option byte at {at:#010x}");
                Self::finish(mem, ERASE_ALL_TIMEOUT, &what)
            });
        let left = Self::control(mem, CTLR_OBWRE);
        result.and(left)
    }
}

/// Fails unless every option byte in `contents` has its complement after it, as the
/// controller is going to write it.
fn check_option_bytes(contents: &[u8]) -> Result<()> {
    let pairs = contents.as_chunks::<2>().0;
    match pairs
        .iter()
        .position(|[value, inverse]| value ^ inverse != 0xFF)
    {
        None => Ok(()),
        Some(index) => Err(Error::Flash(format!(
            "the option byte at {:#010x} would be {:02X} with {:02X} after it, but its \
             complement {:02X} has to follow it",
            OPTION_BYTES + 2 * index as u32,
            pairs[index][0],
            pairs[index][1],
            !pairs[index][0],
        ))),
    }
}

/// What an erased byte of flash at `address` reads as.
pub fn erased(address: u32) -> u8 {
    if address.is_multiple_of(2) {
        0x39
    } else {
        0xE3
    }
}

impl FlashDriver for Ch32V305Flash {
    fn write_unit(&self) -> u32 {
        PAGE
    }

    fn max_program_len(&self) -> u32 {
        SECTOR
    }

    fn erased_value(&self, address: u32) -> u8 {
        erased(address)
    }

    fn begin(&mut self, mem: &mut dyn MemoryAccess) -> Result<()> {
        let locks = CTLR_LOCK | CTLR_FLOCK;
        if mem.read_u32(u64::from(FLASH_CTLR))? & locks != 0 {
            // The outer lock comes first.
            Self::unlock(mem, FLASH_KEYR)?;
            Self::unlock(mem, FLASH_MODEKEYR)?;
            if mem.read_u32(u64::from(FLASH_CTLR))? & locks != 0 {
                return Err(Error::Flash(
                    "the CH32V305 flash controller stayed locked; it only listens again after \
                     a reset"
                        .into(),
                ));
            }
        }
        mem.write_u32(u64::from(FLASH_STATR), STATR_WRPRTERR | STATR_EOP)?;
        self.writable = mem.read_u32(u64::from(FLASH_WPR))?;
        Ok(())
    }

    fn check_changes(
        &mut self,
        _mem: &mut dyn MemoryAccess,
        sectors: &[(u32, &[u8])],
    ) -> Result<()> {
        for &(start, contents) in sectors {
            if start == OPTION_BYTES {
                check_option_bytes(contents)?;
            } else {
                self.check_unprotected(start)?;
            }
        }
        Ok(())
    }

    fn erase(&mut self, mem: &mut dyn MemoryAccess, address: u32, len: u32) -> Result<()> {
        if address == OPTION_BYTES {
            return Self::erase_option_bytes(mem);
        }
        for sector in (address..address + len).step_by(SECTOR as usize) {
            Self::operate(
                mem,
                CTLR_PER,
                CTLR_STRT,
                ERASE_TIMEOUT,
                &format!("erasure of the sector at {sector:#010x}"),
                |mem| mem.write_u32(u64::from(FLASH_ADDR), sector),
            )?;
        }
        Ok(())
    }

    fn erase_all(&mut self, mem: &mut dyn MemoryAccess) -> Result<()> {
        for sector in 0..FLASH_SIZE / SECTOR {
            self.check_unprotected(FLASH_BASE + sector * SECTOR)?;
        }
        Self::operate(
            mem,
            CTLR_MER,
            CTLR_STRT,
            ERASE_ALL_TIMEOUT,
            "erasure of all of flash",
            |_| Ok(()),
        )
    }

    fn program(&mut self, mem: &mut dyn MemoryAccess, address: u32, data: &[u8]) -> Result<()> {
        if (OPTION_BYTES..OPTION_BYTES + OPTION_BYTES_LEN).contains(&address) {
            return Self::program_option_bytes(mem, address, data);
        }
        for (at, page) in (address..)
            .step_by(PAGE as usize)
            .zip(data.chunks(PAGE as usize))
        {
            Self::program_page(mem, at, page)?;
        }
        Ok(())
    }

    fn end(&mut self, mem: &mut dyn MemoryAccess) -> Result<()> {
        Self::control(mem, CTLR_LOCK | CTLR_FLOCK)
    }
}
