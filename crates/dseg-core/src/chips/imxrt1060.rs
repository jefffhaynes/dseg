//! NXP i.MX RT1060 (MIMXRT1061 and MIMXRT1062): identification, memory map and the driver
//! for the NOR flash the chip boots from.
//!
//! `DIGPROG` at `0x400D_8260` reads `0x006C_xxxx` on the i.MX RT1060 family. The RT1064 is
//! the same silicon with a flash chip in the package, on other pins; bit 20 of `OCOTP_CFG3`
//! at `0x401F_4440` tells it apart, and it is not supported here.
//!
//! The chip has no flash of its own. It boots from a serial NOR flash chip on its FlexSPI
//! controller, mapped at `0x6000_0000`, whose size depends on the board. The driver programs
//! it by calling the boot ROM's FlexSPI NOR functions. The word at `0x0020_001C` points to
//! the ROM's API table, whose word at `0x10` points to the table of these functions:
//!
//! | offset | function                                          |
//! |--------|---------------------------------------------------|
//! | `0x04` | `init(instance, config)`                          |
//! | `0x08` | `program_page(instance, config, offset, source)`  |
//! | `0x10` | `erase(instance, config, offset, length)`         |
//! | `0x18` | `clear_cache(instance)`                           |
//! | `0x24` | `get_config(instance, config, option)`            |
//!
//! They return 0 on success. `get_config` reads the parameters the flash chip describes
//! itself with (SFDP) into the 512-byte `config`, so that any chip with 4 KiB sectors works,
//! whatever its size.
//!
//! The driver is made to start right after a reset, with the core halted on the first
//! instruction of the boot ROM. Nothing has set up the chip by then, so the driver turns off
//! the watchdog that runs out of reset (RTWDOG) and starts the PLLs, as the ROM would.

use std::time::Duration;

use super::{Identity, try_read};
use crate::flash::{self, FlashDriver, Workspace};
use crate::memory::MemoryAccess;
use crate::target::{GuardedRange, MemoryKind, MemoryRegion, Target};
use crate::{Error, Probe, Result};

const DIGPROG: u32 = 0x400D_8260;
const OCOTP: u32 = 0x401F_4000;
const OCOTP_CFG3: u32 = OCOTP + 0x440;
/// `OCOTP_CFG3`: a flash chip is in the package, as on the RT1064.
const CFG3_FLASH_IN_PACKAGE: u32 = 1 << 20;
const GPR16: u32 = 0x400A_C040;
/// `GPR16`: the split of FlexRAM comes from `GPR17` instead of the fuses.
const GPR16_BANK_CFG_SEL: u32 = 1 << 2;
const GPR17: u32 = 0x400A_C044;

/// Clock gates of the modules that are read at attach, as a `CCM_CCGRn` register and a
/// mask. Reading a module whose clock the firmware has stopped can hang the bus.
const GATE_OCOTP: (u32, u32) = (0x400F_C070, 0b11 << 12);
const GATE_GPR: (u32, u32) = (0x400F_C078, 0b11 << 4);

const FLASH_BASE: u32 = 0x6000_0000;
const FLASH_WINDOW: u32 = 0x1000_0000;
const SECTOR: u32 = 4096;

/// Recognises an RT1061 or RT1062, or returns `None`.
pub fn identify<P: Probe>(target: &mut Target<P>) -> Result<Option<Identity>> {
    let core = target.description().cores.first().map(|c| c.core_type);
    if core != Some("Cortex-M7") {
        return Ok(None);
    }
    if try_read(target, DIGPROG)?.is_none_or(|id| id >> 16 != 0x006C) {
        return Ok(None);
    }
    let cfg3 = read_gated(target, GATE_OCOTP, OCOTP_CFG3)?.unwrap_or(0);
    if cfg3 & CFG3_FLASH_IN_PACKAGE != 0 {
        return Ok(None);
    }
    let banks = match read_gated(target, GATE_GPR, GPR16)? {
        Some(gpr16) if gpr16 & GPR16_BANK_CFG_SEL != 0 => try_read(target, GPR17)?,
        _ => None,
    };
    Ok(Some(describe(FlexRam::new(banks))))
}

/// Reads a register, or returns `None` if its module's clock is off.
fn read_gated<P: Probe>(
    target: &mut Target<P>,
    (gate, mask): (u32, u32),
    address: u32,
) -> Result<Option<u32>> {
    match try_read(target, gate)? {
        Some(gates) if gates & mask != 0 => try_read(target, address),
        _ => Ok(None),
    }
}

/// How the 512 KiB of FlexRAM are split, in KiB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FlexRam {
    itcm: u64,
    dtcm: u64,
    ocram: u64,
}

impl FlexRam {
    /// The split that `GPR17` gives, with two bits for each of 16 banks of 32 KiB, or the
    /// one the fuses of an unprogrammed chip give.
    fn new(banks: Option<u32>) -> Self {
        let Some(banks) = banks else {
            return Self {
                itcm: 128,
                dtcm: 128,
                ocram: 256,
            };
        };
        let kib = |kind: u32| 32 * (0..16).filter(|i| banks >> (2 * i) & 0b11 == kind).count();
        Self {
            itcm: kib(0b11) as u64,
            dtcm: kib(0b10) as u64,
            ocram: kib(0b01) as u64,
        }
    }
}

fn describe(ram: FlexRam) -> Identity {
    let mut memory = vec![
        MemoryRegion::new("Boot ROM", MemoryKind::Rom, 0x0020_0000, 128 * 1024),
        MemoryRegion::new("OCRAM2", MemoryKind::Ram, 0x2020_0000, 512 * 1024),
        MemoryRegion::new(
            "Peripherals",
            MemoryKind::Peripheral,
            0x4000_0000,
            0x0280_0000,
        ),
        MemoryRegion {
            erase_size: Some(SECTOR),
            ..MemoryRegion::new(
                "FlexSPI flash (external; size depends on the board)",
                MemoryKind::Flash,
                u64::from(FLASH_BASE),
                u64::from(FLASH_WINDOW),
            )
        },
        MemoryRegion::new(
            "Cortex-M system",
            MemoryKind::Peripheral,
            0xE000_0000,
            0x1000_0000,
        ),
    ];
    for (name, start, kib) in [
        ("ITCM", 0x0000_0000, ram.itcm),
        ("DTCM", 0x2000_0000, ram.dtcm),
        ("OCRAM (FlexRAM)", 0x2028_0000, ram.ocram),
    ] {
        if kib > 0 {
            memory.push(MemoryRegion::new(name, MemoryKind::Ram, start, kib * 1024));
        }
    }
    Identity {
        name: "MIMXRT1061/1062".into(),
        family: Some("mimxrt1060".into()),
        vendor: Some("NXP".into()),
        memory,
        guarded: vec![GuardedRange {
            start: u64::from(OCOTP),
            size: 0x30,
            what: "the i.MX RT fuse controller (OCOTP_CTRL to OCOTP_DATA)".into(),
            consequence: "A fuse can never be unprogrammed. Fuses choose where the chip boots \
                          from, and can lock out debugging and unsigned firmware for good."
                .into(),
        }],
        flash_algorithms: Vec::new(),
        source: None,
    }
}

/// The driver's code for the target, for any Cortex-M (ARMv6-M and later), with the ROM's
/// `config` block right behind it.
///
/// Source, assembled with `arm-none-eabi-as`:
///
/// ```text
///     .syntax unified
///     .cpu cortex-m0
///     .thumb
/// start:                      @ offset 0x00
///     bkpt  #0                @ called routines return here, which halts the core
///     bkpt  #0
///
/// @ disable_rtwdog(r0 = RTWDOG, r1 = unlock key, r2 = timeout, r3 = control and status)
/// @ The watchdog takes a new setup only within 128 bus clocks of the key.
/// disable_rtwdog:             @ offset 0x04
///     str   r1, [r0, #4]      @ CNT
///     str   r2, [r0, #8]      @ TOVAL
///     str   r3, [r0, #0]      @ CS
///     movs  r0, #0
///     bx    lr
///
/// @ program_pages(r0 = program_page, r1 = flash offset, r2 = source, r3 = byte count)
/// @ The byte count is a multiple of config.pageSize. Returns the ROM's status.
///     .balign 4
/// program_pages:              @ offset 0x10
///     push  {r3, r4, r5, r6, r7, lr}
///     mov   r4, r0
///     mov   r5, r1
///     mov   r6, r2
///     mov   r7, r3
/// 1:  movs  r0, #0            @ FlexSPI1
///     adr   r1, config
///     mov   r2, r5
///     mov   r3, r6
///     blx   r4
///     cmp   r0, #0
///     bne   2f
///     adr   r1, config
///     movs  r2, #0xE0
///     lsls  r2, r2, #1
///     ldr   r1, [r1, r2]      @ config.pageSize, at 0x1C0
///     adds  r5, r5, r1
///     adds  r6, r6, r1
///     subs  r7, r7, r1
///     bhi   1b
/// 2:  pop   {r3, r4, r5, r6, r7, pc}
///     .balign 4
/// config:                     @ offset 0x3C
/// ```
pub(crate) const CODE: [u32; 15] = [
    0xBE00_BE00,
    0x6082_6041,
    0x2000_6003,
    0x46C0_4770,
    0x4604_B5F8,
    0x4616_460D,
    0x2000_461F,
    0x462A_A107,
    0x47A0_4633,
    0xD107_2800,
    0x22E0_A104,
    0x5889_0052,
    0x1876_186D,
    0xD8F0_1A7F,
    0x46C0_BDF8,
];
pub(crate) const DISABLE_RTWDOG: u32 = 0x04;
pub(crate) const PROGRAM_PAGES: u32 = 0x10;

/// The ROM's `config` block: its size, and the offsets of the fields the driver reads.
const CONFIG_WORDS: usize = 128;
const CONFIG_FLASH_SIZE: u32 = 0x50;
const CONFIG_PAGE_SIZE: u32 = 0x1C0;
const CONFIG_SECTOR_SIZE: u32 = 0x1C4;

/// The option `get_config` takes: find the chip's parameters with SFDP, and clock it at up to
/// 50 MHz. Up to 60 MHz, FlexSPI can sample what it reads without the DQS pin, which boards
/// may use for something else.
const OPTION: [u32; 2] = [0xC000_0002, 0];

/// Where the driver works: in OCRAM2, whose size never changes, past the first 32 KiB, which
/// belong to the boot ROM.
const WORKSPACE: Workspace = Workspace {
    code: 0x2020_8000,
    stack_top: 0x2020_A000,
    buffer: 0x2020_A000,
    buffer_len: 0x8000,
};
const CONFIG: u32 = WORKSPACE.code + 4 * CODE.len() as u32;
const OPTION_AT: u32 = CONFIG + 4 * CONFIG_WORDS as u32;

/// The pointer to the ROM's API table.
const ROM_API: u32 = 0x0020_001C;
const ROM_API_FLEXSPI_NOR: u32 = 0x10;

/// Addresses of the ROM's FlexSPI NOR functions.
#[derive(Clone, Copy, Debug)]
struct RomFunctions {
    init: u32,
    program_page: u32,
    erase: u32,
    clear_cache: u32,
    get_config: u32,
}

/// Erasing 64 KiB takes up to 2 s as one block, and up to 6.4 s as 16 sectors.
const ERASE_TIMEOUT: Duration = Duration::from_secs(10);
/// Programming 32 KiB takes up to 3 ms for each of its 128 pages.
const PROGRAM_TIMEOUT: Duration = Duration::from_secs(2);
const SHORT_TIMEOUT: Duration = Duration::from_millis(500);

/// The flash driver. See the [module docs](self).
#[derive(Debug, Default)]
pub struct Imxrt1060Flash {
    started: Option<Started>,
}

/// What the driver knows once it has started.
#[derive(Clone, Copy, Debug)]
struct Started {
    rom: RomFunctions,
    /// Size of the flash chip in bytes.
    size: u32,
    page: u32,
}

impl Imxrt1060Flash {
    fn started(&self) -> Result<Started> {
        self.started
            .ok_or_else(|| Error::Flash("the i.MX RT1060 flash driver was not started".into()))
    }

    /// Where `[address, address + len)` is in the flash chip.
    fn offset(&self, address: u32, len: u32) -> Result<u32> {
        let size = self.started()?.size;
        address
            .checked_sub(FLASH_BASE)
            .filter(|&offset| offset < size && len <= size - offset)
            .ok_or_else(|| Error::Flash(format!("{address:#010x} is not in the FlexSPI flash")))
    }
}

/// Calls a function on the target and returns its R0.
fn call(mem: &mut dyn MemoryAccess, pc: u32, args: [u32; 4], timeout: Duration) -> Result<u32> {
    let ws = WORKSPACE;
    flash::call_function(mem, pc, args, ws.stack_top, ws.code, timeout)
}

/// Turns a status of the boot ROM other than success into an error about `what`.
fn check(status: u32, what: impl FnOnce() -> String) -> Result<()> {
    let meaning = match status {
        0 => return Ok(()),
        4 => "invalid argument",
        6000 => "the FlexSPI controller timed out",
        6001 => "the FlexSPI controller was given an invalid command sequence",
        6002 => "the flash chip stayed busy for too long",
        20007 => "no SFDP parameters found",
        20009 => "no flash chip found",
        _ => "unknown status",
    };
    Err(Error::Flash(format!(
        "{}: the boot ROM answered {status} ({meaning})",
        what()
    )))
}

fn modify(mem: &mut dyn MemoryAccess, address: u32, clear: u32, set: u32) -> Result<()> {
    let value = mem.read_u32(u64::from(address))?;
    mem.write_u32(u64::from(address), (value & !clear) | set)
}

/// Turns off the watchdog that runs out of reset, and the 16-second power-down counters of
/// the other two. The code must be loaded.
fn stop_watchdogs(mem: &mut dyn MemoryAccess) -> Result<()> {
    const WDOG_WMCR: [u32; 2] = [0x400B_8008, 0x400D_0008];
    const RTWDOG: u32 = 0x400B_C000;
    const RTWDOG_KEY: u32 = 0xD928_C520;
    const CS_EN: u32 = 1 << 7;
    const CS_UPDATE: u32 = 1 << 5;
    for wmcr in WDOG_WMCR {
        mem.write_block_u16(u64::from(wmcr), &[0])?;
    }
    let cs = mem.read_u32(u64::from(RTWDOG))?;
    if cs & CS_EN != 0 {
        let args = [RTWDOG, RTWDOG_KEY, 0xFFFF, (cs & !CS_EN) | CS_UPDATE];
        call(mem, WORKSPACE.code + DISABLE_RTWDOG, args, SHORT_TIMEOUT)?;
    }
    Ok(())
}

/// Starts the PLLs that the FlexSPI clock comes from, unless the boot ROM or the firmware
/// already has. The settings are those of NXP's own flash loader for these chips.
fn start_clocks(mem: &mut dyn MemoryAccess) -> Result<()> {
    const PLL_ARM: u32 = 0x400D_8000;
    const PLL_USB1: u32 = 0x400D_8010;
    const PLL_SYS: u32 = 0x400D_8030;
    const PFD_480: u32 = 0x400D_80F0;
    const PFD_528: u32 = 0x400D_8100;
    const CACRR: u32 = 0x400F_C010;
    const CBCDR: u32 = 0x400F_C014;
    const CBCMR: u32 = 0x400F_C018;
    const CSCMR1: u32 = 0x400F_C01C;
    const BYPASS: u32 = 1 << 16;
    const POWERDOWN: u32 = 1 << 12;
    const LOCK: u32 = 1 << 31;

    if mem.read_u32(u64::from(PLL_ARM))? & BYPASS == 0 {
        return Ok(());
    }
    let locked = |mem: &mut dyn MemoryAccess, pll, name| {
        flash::poll(mem, pll, SHORT_TIMEOUT, name, |v| v & LOCK != 0).map(drop)
    };
    mem.write_u32(u64::from(PLL_ARM), 0x0001_2018)?;
    locked(mem, PLL_ARM, "the ARM PLL to lock")?;
    modify(mem, PLL_SYS, POWERDOWN, 0)?;
    locked(mem, PLL_SYS, "the system PLL to lock")?;
    mem.write_u32(u64::from(PFD_528), 0x1813_1818)?;
    mem.write_u32(u64::from(PLL_USB1), 0x0000_3000)?;
    locked(mem, PLL_USB1, "the USB1 PLL to lock")?;
    mem.write_u32(u64::from(PFD_480), 0x0F1A_2323)?;
    mem.write_u32(u64::from(CACRR), 1)?;
    modify(mem, CBCDR, 0x0007_1F00, 0x0002_0A00)?;
    modify(mem, CBCMR, 0xE00C_0300, 0xE00C_0100)?;
    modify(mem, CSCMR1, 0x6380_007F, 0x6380_0001)?;
    for pll in [PLL_ARM, PLL_SYS, PLL_USB1] {
        modify(mem, pll, BYPASS, 0)?;
    }
    Ok(())
}

/// Finds the ROM's FlexSPI NOR functions.
fn lookup(mem: &mut dyn MemoryAccess) -> Result<RomFunctions> {
    let in_rom = |address: u32| (0x0020_0000..0x0022_0000).contains(&address);
    let mut pointer = |address: u32| -> Result<u32> {
        let value = mem.read_u32(u64::from(address))?;
        if in_rom(value) {
            Ok(value)
        } else {
            Err(Error::Flash(format!(
                "the boot ROM's table of FlexSPI NOR functions was not found ({address:#010x} \
                 holds {value:#010x})"
            )))
        }
    };
    let api = pointer(ROM_API)?;
    let nor = pointer(api + ROM_API_FLEXSPI_NOR)?;
    Ok(RomFunctions {
        init: pointer(nor + 0x04)?,
        program_page: pointer(nor + 0x08)?,
        erase: pointer(nor + 0x10)?,
        clear_cache: pointer(nor + 0x18)?,
        get_config: pointer(nor + 0x24)?,
    })
}

impl FlashDriver for Imxrt1060Flash {
    fn write_unit(&self) -> u32 {
        self.started.map_or(256, |s| s.page)
    }

    fn max_program_len(&self) -> u32 {
        WORKSPACE.buffer_len
    }

    fn end_of_flash(&self) -> Option<u32> {
        self.started.map(|s| FLASH_BASE + s.size)
    }

    fn begin(&mut self, mem: &mut dyn MemoryAccess) -> Result<()> {
        self.started = None;
        flash::halt(mem)?;
        mem.write_block_u32(u64::from(WORKSPACE.code), &CODE)?;
        mem.write_block_u32(u64::from(CONFIG), &[0; CONFIG_WORDS])?;
        mem.write_block_u32(u64::from(OPTION_AT), &OPTION)?;
        stop_watchdogs(mem)?;
        start_clocks(mem)?;
        let rom = lookup(mem)?;
        let status = call(
            mem,
            rom.get_config,
            [0, CONFIG, OPTION_AT, 0],
            SHORT_TIMEOUT,
        )?;
        check(status, || {
            "could not find a flash chip on the FlexSPI boot pins".into()
        })?;
        let status = call(mem, rom.init, [0, CONFIG, 0, 0], SHORT_TIMEOUT)?;
        check(status, || "could not set up the FlexSPI controller".into())?;

        let mut field = |offset: u32| mem.read_u32(u64::from(CONFIG + offset));
        let size = field(CONFIG_FLASH_SIZE)?;
        let page = field(CONFIG_PAGE_SIZE)?;
        let sector = field(CONFIG_SECTOR_SIZE)?;
        if sector != SECTOR
            || !page.is_power_of_two()
            || page > SECTOR
            || size == 0
            || size > FLASH_WINDOW
        {
            return Err(Error::Flash(format!(
                "the flash chip has {size} bytes in sectors of {sector} and pages of {page}; \
                 only chips with sectors of {SECTOR} bytes are supported"
            )));
        }
        self.started = Some(Started { rom, size, page });
        Ok(())
    }

    fn prepare_read(&mut self, mem: &mut dyn MemoryAccess) -> Result<()> {
        // Returns nothing, so R0 has no meaning.
        let clear_cache = self.started()?.rom.clear_cache;
        call(mem, clear_cache, [0; 4], SHORT_TIMEOUT).map(drop)
    }

    fn erase(&mut self, mem: &mut dyn MemoryAccess, address: u32, len: u32) -> Result<()> {
        let offset = self.offset(address, len)?;
        let erase = self.started()?.rom.erase;
        let status = call(mem, erase, [0, CONFIG, offset, len], ERASE_TIMEOUT)?;
        check(status, || {
            format!("could not erase {len} bytes of flash at {address:#010x}")
        })
    }

    fn erase_all(&mut self, mem: &mut dyn MemoryAccess) -> Result<()> {
        const STEP: u32 = 64 * 1024;
        let size = self.started()?.size;
        for offset in (0..size).step_by(STEP as usize) {
            self.erase(mem, FLASH_BASE + offset, STEP.min(size - offset))?;
        }
        Ok(())
    }

    fn program(&mut self, mem: &mut dyn MemoryAccess, address: u32, data: &[u8]) -> Result<()> {
        let len = data.len() as u32;
        let offset = self.offset(address, len)?;
        let program_page = self.started()?.rom.program_page;
        mem.write_bytes(u64::from(WORKSPACE.buffer), data)?;
        let status = call(
            mem,
            WORKSPACE.code + PROGRAM_PAGES,
            [program_page | 1, offset, WORKSPACE.buffer, len],
            PROGRAM_TIMEOUT,
        )?;
        check(status, || {
            format!("could not program {len} bytes of flash at {address:#010x}")
        })
    }

    fn end(&mut self, mem: &mut dyn MemoryAccess) -> Result<()> {
        if self.started.is_some() {
            self.prepare_read(mem)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flexram_banks_are_counted_by_kind() {
        // Fuse default: 128 KiB ITCM, 128 KiB DTCM, 256 KiB OCRAM.
        let default = FlexRam::new(None);
        assert_eq!(FlexRam::new(Some(0x55AA_FF55)), default);
        assert_eq!(
            FlexRam::new(Some(0xFFFF_AAAA)),
            FlexRam {
                itcm: 256,
                dtcm: 256,
                ocram: 0
            }
        );
        let without_ocram = describe(FlexRam::new(Some(0xFFFF_AAAA)));
        assert!(!without_ocram.memory.iter().any(|r| r.start == 0x2028_0000));
    }

    #[test]
    fn the_config_block_follows_the_code() {
        // `adr r1, config` at 0x1C and 0x28: PC (rounded down) + 4 + the offset.
        let adr = |at: u32| {
            let halfword = CODE[(at / 4) as usize] >> (8 * (at & 2)) & 0xFFFF;
            assert_eq!(halfword >> 8, 0xA1);
            (at & !3) + 4 + 4 * (halfword & 0xFF)
        };
        assert_eq!(adr(0x1C), CONFIG - WORKSPACE.code);
        assert_eq!(adr(0x28), CONFIG - WORKSPACE.code);
        const { assert!(OPTION_AT + 8 < WORKSPACE.stack_top - 0x1000) };
    }
}
