//! Programming a second probe-hs, or any other CH32V305, through the firmware.

use std::sync::{Arc, Mutex};

use dseg_core::chips::ch32v305::{self, Ch32V305Flash, FLASH_BASE, OPTION_BYTES};
use dseg_core::cmsis_dap::CmsisDap;
use dseg_core::flash::{self, Outcome, ProgramOptions};
use dseg_core::riscv::rvswd::Rvswd;
use dseg_core::riscv::{DebugModule, Register};
use dseg_core::sim::riscv::{SharedModule, SimDebugModule};
use dseg_core::sim::wch::Ch32V305Sim;
use dseg_core::sim::{SharedSim, SimTarget};
use dseg_core::{Error, MemoryAccess, Probe, Result};
use probe_end_to_end::Firmware;

const RAM: u64 = 0x2000_0000;

type Module = DebugModule<Rvswd<CmsisDap<Firmware<SharedModule>>>>;

fn attach(clock_hz: Option<u32>) -> (Module, SharedModule) {
    let module = SimDebugModule::ch32v305(Ch32V305Sim::new());
    let module = Arc::new(Mutex::new(module));
    let mut dap = CmsisDap::new(Firmware::on_rvswd(Arc::clone(&module))).unwrap();
    if let Some(hz) = clock_hz {
        dap.set_clock(hz).unwrap();
    }
    let dm = DebugModule::attach(Rvswd::new(dap).unwrap()).unwrap();
    (dm, module)
}

fn image(len: usize) -> Vec<u8> {
    (0..len as u32)
        .map(|i| (i.wrapping_mul(0x9E37_79B9) >> 24) as u8)
        .collect()
}

fn program(dm: &mut Module, address: u32, data: &[u8]) -> Result<Outcome> {
    let chip_id = dm.dmi().chip_id()?;
    let memory = ch32v305::identify(chip_id).unwrap().memory;
    flash::program(
        dm,
        &mut Ch32V305Flash::new(),
        &memory,
        &[(address, data)],
        &ProgramOptions::default(),
        &mut |_| {},
    )
}

fn seconds(dm: &mut Module) -> f64 {
    dm.dmi().probe().transport().seconds()
}

#[test]
fn memory_and_registers_read_back_at_every_clock() {
    // The firmware stays below what the chip can stand, whatever it is asked for.
    for clock_hz in [Some(100_000), Some(1_000_000), None, Some(36_000_000)] {
        let (mut dm, module) = attach(clock_hz);
        dm.halt().unwrap();
        dm.write_register(Register::Gpr(10), 0x1234_5678).unwrap();
        assert_eq!(dm.read_register(Register::Gpr(10)).unwrap(), 0x1234_5678);
        let written: Vec<u32> = (0..256u32).map(|i| i.wrapping_mul(0x9E37_79B9)).collect();
        let mut read = vec![0; written.len()];
        dm.write_block_u32(RAM, &written).unwrap();
        dm.read_block_u32(RAM, &mut read).unwrap();
        assert!(read == written, "memory did not read back as written");
        dm.resume().unwrap();
        assert!(!module.lock().unwrap().hart(0).halted());
    }
}

#[test]
fn a_boot_loader_and_an_application_are_programmed_and_verified() {
    let (mut dm, module) = attach(None);
    let (boot, application) = (image(19_000), image(45_001));
    dm.halt().unwrap();
    dm.reset(true).unwrap();
    let before = seconds(&mut dm);
    assert!(program(&mut dm, FLASH_BASE, &boot).unwrap().verified);
    let outcome = program(&mut dm, FLASH_BASE + 0x8000, &application).unwrap();
    assert!(outcome.verified);
    let took = seconds(&mut dm) - before;
    assert!(took < 10.0, "it took {took:.1} s on the wire");
    dm.reset(false).unwrap();

    let mut module = module.lock().unwrap();
    let chip = module.chip();
    assert_eq!(chip.flash(0, boot.len()), boot);
    assert_eq!(chip.flash(0x8000, application.len()), application);
    assert!(chip.firmware_ran);
    assert_eq!(chip.mistakes, [] as [&str; 0]);
}

#[test]
fn read_protection_goes_on_and_comes_off() {
    let (mut dm, module) = attach(None);
    dm.halt().unwrap();
    dm.reset(true).unwrap();
    program(&mut dm, FLASH_BASE, b"secret").unwrap();
    program(&mut dm, OPTION_BYTES, &[0x00, 0xFF]).unwrap();
    dm.reset(true).unwrap();
    assert!(ch32v305::check_readable(&mut dm).is_err());

    program(&mut dm, OPTION_BYTES, &[0xA5, 0x5A]).unwrap();
    dm.reset(true).unwrap();
    ch32v305::check_readable(&mut dm).unwrap();
    let mut module = module.lock().unwrap();
    assert_ne!(module.chip().flash(0, 6), *b"secret");
    assert_eq!(module.chip().mistakes, [] as [&str; 0]);
}

#[test]
fn a_missing_target_is_an_error_and_not_a_hang() {
    let sim = SharedSim::new(SimTarget::new());
    sim.lock().power_off();
    let dap = CmsisDap::new(Firmware::new(sim)).unwrap();
    let failure = Rvswd::new(dap).unwrap_err();
    assert!(matches!(failure, Error::NoTarget(_)), "{failure}");
}
