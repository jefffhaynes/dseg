//! A simulated CH32V305 behind its RVSWD port: the debug module, block transfers and the
//! flash driver, over the simulated probe directly and over CMSIS-DAP packets.

use dseg_core::chips::ch32v305::{self, Ch32V305Flash, FLASH_BASE, OPTION_BYTES};
use dseg_core::cmsis_dap::CmsisDap;
use dseg_core::cmsis_dap::sim::DapSim;
use dseg_core::flash::{self, Outcome, ProgramOptions};
use dseg_core::riscv::dmi::{Dmi, DmiOp};
use dseg_core::riscv::regs::{abstractcs, dm};
use dseg_core::riscv::rvswd::Rvswd;
use dseg_core::riscv::{DebugModule, Register};
use dseg_core::sim::riscv::{SharedModule, SimDebugModule};
use dseg_core::sim::wch::{Ch32V305Sim, SimRvswd};
use dseg_core::{Error, MemoryAccess, Probe, Result};

const RAM: u64 = 0x2000_0000;

type Module<P = SimRvswd> = DebugModule<Rvswd<P>>;

fn attach(chip: Ch32V305Sim) -> (Module, SharedModule) {
    let probe = SimRvswd::new(SimDebugModule::ch32v305(chip));
    let module = probe.module();
    let dm = DebugModule::attach(Rvswd::new(probe).unwrap()).unwrap();
    (dm, module)
}

/// Attached, halted and just out of reset, as programming flash needs it.
fn ready(chip: Ch32V305Sim) -> (Module, SharedModule) {
    let (mut dm, module) = attach(chip);
    dm.halt().unwrap();
    dm.reset(true).unwrap();
    (dm, module)
}

fn words(count: u32) -> Vec<u32> {
    (0..count)
        .map(|i| i.wrapping_mul(0x9E37_79B9) ^ 0x1234_5678)
        .collect()
}

fn program<P: Probe>(
    dm: &mut Module<P>,
    image: &[(u32, &[u8])],
    options: &ProgramOptions,
) -> Result<Outcome> {
    let chip_id = dm.dmi().chip_id()?;
    let identity = ch32v305::identify(chip_id).unwrap();
    flash::program(
        dm,
        &mut Ch32V305Flash::new(),
        &identity.memory,
        image,
        options,
        &mut |_| {},
    )
}

/// The bytes with which `Error::Flash` explains itself.
fn refusal(result: Result<Outcome>) -> String {
    match result {
        Err(Error::Flash(why)) => why,
        other => panic!("{other:?}"),
    }
}

#[test]
fn attaching_wakes_the_port_and_finds_the_chip() {
    let mut probe = SimRvswd::new(SimDebugModule::ch32v305(Ch32V305Sim::new()));
    // Two tries go unheard.
    probe.asleep = 12;
    let mut port = Rvswd::new(probe).unwrap();
    assert_eq!(port.chip_id().unwrap(), 0x305B_0518);
    let dm = DebugModule::attach(port).unwrap();
    assert_eq!(dm.hart_count(), 1);
    assert_eq!(dm.spec_version(), "0.13");
    assert!(!dm.has_system_bus());
}

#[test]
fn nothing_on_the_wire_is_no_target() {
    let mut module = SimDebugModule::ch32v305(Ch32V305Sim::new());
    module.power_off_chip(true);
    let err = Rvswd::new(SimRvswd::new(module)).unwrap_err();
    assert!(matches!(err, Error::NoTarget(_)), "{err:?}");
}

#[test]
fn a_lost_debug_module_is_noticed_when_it_comes_back() {
    let (mut dm, module) = attach(Ch32V305Sim::new());
    assert!(dm.reconnect().unwrap());
    module.lock().unwrap().power_off_chip(true);
    assert!(dm.reconnect().is_err());
    module.lock().unwrap().power_on_chip();
    assert!(!dm.reconnect().unwrap());
    assert!(dm.reconnect().unwrap());
}

#[test]
fn the_hart_halts_steps_and_resumes() {
    let (mut dm, module) = attach(Ch32V305Sim::new());
    dm.halt().unwrap();
    dm.write_register(Register::Pc, 0x100).unwrap();
    dm.step().unwrap();
    assert_eq!(dm.read_register(Register::Pc).unwrap(), 0x104);
    dm.resume().unwrap();
    assert!(!dm.status().unwrap().halted);
    dm.reset(true).unwrap();
    assert!(dm.status().unwrap().halted);
    assert_eq!(dm.read_register(Register::Pc).unwrap(), 0);
    assert!(!module.lock().unwrap().chip().firmware_ran);
}

#[test]
fn blocks_of_every_length_round_trip_without_touching_their_neighbours() {
    let (mut dm, module) = attach(Ch32V305Sim::new());
    dm.halt().unwrap();
    dm.write_register(Register::Gpr(8), 0x1111).unwrap();
    dm.write_register(Register::Gpr(9), 0x2222).unwrap();
    for count in [1, 2, 3, 4, 5, 63, 64, 65, 400] {
        let data = words(count);
        module.lock().unwrap().write_memory(RAM, &[0xA5; 0x1000]);
        dm.write_block_u32(RAM + 16, &data).unwrap();
        let end = RAM + 16 + 4 * u64::from(count);
        for neighbour in [RAM + 12, end] {
            let left = module.lock().unwrap().read_memory(neighbour, 4).unwrap();
            assert_eq!(left, [0xA5; 4], "{count} words");
        }
        let mut back = vec![0; data.len()];
        dm.read_block_u32(RAM + 16, &mut back).unwrap();
        assert_eq!(back, data, "{count} words");
    }
    let bytes: Vec<u8> = (0..101).collect();
    dm.write_bytes(RAM + 3, &bytes).unwrap();
    let mut back = vec![0; bytes.len()];
    dm.read_bytes(RAM + 3, &mut back).unwrap();
    assert_eq!(back, bytes);
    dm.write_block_u16(RAM, &[1, 2, 3, 4, 5, 6]).unwrap();
    let mut halves = [0; 6];
    dm.read_block_u16(RAM, &mut halves).unwrap();
    assert_eq!(halves, [1, 2, 3, 4, 5, 6]);

    assert_eq!(dm.read_register(Register::Gpr(8)).unwrap(), 0x1111);
    assert_eq!(dm.read_register(Register::Gpr(9)).unwrap(), 0x2222);
}

#[test]
fn a_block_up_to_the_end_of_memory_reads_nothing_beyond_it() {
    let (mut dm, _) = attach(Ch32V305Sim::new());
    dm.halt().unwrap();
    let mut last = [0; 16];
    dm.read_block_u32(RAM + 0x8000 - 64, &mut last).unwrap();
}

#[test]
fn blocks_take_about_one_operation_for_each_word() {
    let (mut dm, _) = attach(Ch32V305Sim::new());
    dm.halt().unwrap();
    let data = words(1000);
    let before = dm.dmi().probe().operations();
    dm.write_block_u32(RAM, &data).unwrap();
    let written = dm.dmi().probe().operations();
    let mut back = vec![0; data.len()];
    dm.read_block_u32(RAM, &mut back).unwrap();
    let read = dm.dmi().probe().operations();
    assert!(written - before < 1050, "{}", written - before);
    assert!(read - written < 1050, "{}", read - written);
}

#[test]
fn a_fault_in_a_block_names_its_address() {
    let (mut dm, _) = attach(Ch32V305Sim::new());
    dm.halt().unwrap();
    let end = RAM + 0x8000;
    let read = dm.read_block_u32(end - 32, &mut [0; 16]).unwrap_err();
    assert!(
        matches!(read, Error::MemoryFault { address, .. } if address == end),
        "{read:?}"
    );
    let written = dm.write_block_u32(end - 32, &[7; 16]).unwrap_err();
    assert!(
        matches!(written, Error::MemoryFault { address, .. } if address == end),
        "{written:?}"
    );
    // Nothing is left behind that spoils the next access.
    dm.write_block_u32(RAM, &words(8)).unwrap();
    let mut back = [0; 8];
    dm.read_block_u32(RAM, &mut back).unwrap();
    assert_eq!(back[..], words(8));
}

#[test]
fn a_write_that_the_target_misses_does_not_go_unnoticed() {
    let (mut dm, _) = attach(Ch32V305Sim::new());
    dm.halt().unwrap();
    dm.write_block_u32(RAM, &words(8)).unwrap();
    dm.dmi().probe().lose_write = Some(30);
    let err = dm.write_block_u32(RAM, &words(64)).unwrap_err();
    assert!(err.to_string().contains("missed"), "{err}");
    dm.write_block_u32(RAM, &words(64)).unwrap();
}

#[test]
fn a_garbled_read_ends_the_block_and_nothing_after_it() {
    let (mut dm, _) = attach(Ch32V305Sim::new());
    dm.halt().unwrap();
    dm.write_block_u32(RAM, &words(64)).unwrap();
    let mut back = [0; 64];
    dm.dmi().probe().garble_read = Some(40);
    assert!(dm.read_block_u32(RAM, &mut back).is_err());
    let left = dm.dmi().read(dm::ABSTRACTAUTO).unwrap();
    assert_eq!(left, 0);
    dm.read_block_u32(RAM, &mut back).unwrap();
    assert_eq!(back[..], words(64));
}

#[test]
fn an_image_is_programmed_and_only_what_changes_after_that() {
    let (mut dm, module) = ready(Ch32V305Sim::new());
    module
        .lock()
        .unwrap()
        .chip()
        .set_flash(0x2000, b"a neighbour");
    let image: Vec<u8> = words(1500).iter().flat_map(|w| w.to_le_bytes()).collect();
    let options = ProgramOptions::default();
    let at = FLASH_BASE + 0x0F10;
    let outcome = program(&mut dm, &[(at, &image)], &options).unwrap();
    assert!(outcome.verified);
    // Of the three sectors that the image touches, only the last one had anything in it.
    assert_eq!(outcome.sectors_erased, 1);
    {
        let mut module = module.lock().unwrap();
        let chip = module.chip();
        assert_eq!(chip.flash(0x0F10, image.len()), image);
        assert_eq!(chip.flash(0x0F0C, 4), [0x39, 0xE3, 0x39, 0xE3]);
        assert_eq!(
            chip.flash(0x0F10 + image.len(), 4),
            [0x39, 0xE3, 0x39, 0xE3]
        );
        assert_eq!(chip.mistakes, [] as [&str; 0]);
    }

    let outcome = program(&mut dm, &[(at, &image)], &options).unwrap();
    assert_eq!((outcome.sectors_skipped, outcome.bytes_programmed), (3, 0));

    let outcome = program(&mut dm, &[(FLASH_BASE + 0x1000, &[0; 4])], &options).unwrap();
    assert_eq!(
        (outcome.sectors_erased, outcome.bytes_programmed),
        (1, 4096)
    );
    let mut module = module.lock().unwrap();
    assert_eq!(module.chip().flash(0x0FFC, 4), image[0xEC..0xF0]);
    assert_eq!(module.chip().flash(0x1000, 4), [0; 4]);
    assert_eq!(module.chip().flash(0x1004, 64), image[0xF4..0x134]);
    assert_eq!(module.chip().mistakes, [] as [&str; 0]);
}

#[test]
fn all_of_flash_can_be_erased_first() {
    let (mut dm, module) = ready(Ch32V305Sim::new());
    module.lock().unwrap().chip().set_flash(0x1_F000, b"old");
    let options = ProgramOptions {
        erase_all: true,
        ..ProgramOptions::default()
    };
    program(&mut dm, &[(FLASH_BASE, b"new!")], &options).unwrap();
    let mut module = module.lock().unwrap();
    assert_eq!(module.chip().flash(0, 4), *b"new!");
    assert_eq!(module.chip().flash(0x1_F000, 4), [0x39, 0xE3, 0x39, 0xE3]);
    assert_eq!(module.chip().mistakes, [] as [&str; 0]);
}

#[test]
fn write_protected_sectors_are_refused_before_anything_is_erased() {
    // The first 32 KiB, as probe-hs's bootloader protects itself.
    let mut chip = Ch32V305Sim::new().with_option(4, 0x00);
    chip.set_flash(0, b"boot");
    chip.set_flash(0x8000, b"app1");
    let (mut dm, module) = ready(chip);
    let options = ProgramOptions::default();
    let image: [(u32, &[u8]); 2] = [(FLASH_BASE, b"BOOT"), (FLASH_BASE + 0x8000, b"app2")];
    let why = refusal(program(&mut dm, &image, &options));
    assert!(why.contains("0x08000000 to 0x08007fff"), "{why}");
    assert_eq!(module.lock().unwrap().chip().flash(0x8000, 4), *b"app1");

    // What is there already needs no change, so its protection doesn't matter.
    let image: [(u32, &[u8]); 2] = [(FLASH_BASE, b"boot"), (FLASH_BASE + 0x8000, b"app2")];
    program(&mut dm, &image, &options).unwrap();
    let everything = ProgramOptions {
        erase_all: true,
        ..options
    };
    refusal(program(&mut dm, &image[1..], &everything));

    let mut module = module.lock().unwrap();
    assert_eq!(module.chip().flash(0, 4), *b"boot");
    assert_eq!(module.chip().flash(0x8000, 4), *b"app2");
    assert_eq!(module.chip().mistakes, [] as [&str; 0]);
}

#[test]
fn write_protection_comes_off_with_the_option_bytes() {
    let chip = Ch32V305Sim::new().with_option(1, 0xDF).with_option(4, 0x00);
    let (mut dm, module) = ready(chip);
    let writable: &[u8] = &[0xFF, 0, 0xFF, 0, 0xFF, 0, 0xFF, 0];
    let options = ProgramOptions::default();
    program(&mut dm, &[(OPTION_BYTES + 8, writable)], &options).unwrap();
    assert_eq!(
        module.lock().unwrap().chip().options(),
        [0xA5, 0xDF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]
    );
    refusal(program(&mut dm, &[(FLASH_BASE, b"BOOT")], &options));
    dm.reset(true).unwrap();
    program(&mut dm, &[(FLASH_BASE, b"BOOT")], &options).unwrap();
    let mut module = module.lock().unwrap();
    assert_eq!(module.chip().flash(0, 4), *b"BOOT");
    assert_eq!(module.chip().mistakes, [] as [&str; 0]);
}

#[test]
fn read_protection_can_be_turned_on_and_off_again() {
    let mut chip = Ch32V305Sim::new();
    chip.set_flash(0, b"secret");
    let (mut dm, module) = ready(chip);
    let options = ProgramOptions::default();
    ch32v305::check_readable(&mut dm).unwrap();
    program(&mut dm, &[(OPTION_BYTES, &[0x00, 0xFF])], &options).unwrap();
    ch32v305::check_readable(&mut dm).unwrap();
    dm.reset(true).unwrap();
    let why = ch32v305::check_readable(&mut dm).unwrap_err().to_string();
    assert!(why.contains("A5 5A to 0x1ffff800"), "{why}");
    assert_eq!(module.lock().unwrap().chip().flash(0, 6), *b"secret");

    program(&mut dm, &[(OPTION_BYTES, &[0xA5, 0x5A])], &options).unwrap();
    dm.reset(true).unwrap();
    ch32v305::check_readable(&mut dm).unwrap();
    program(&mut dm, &[(FLASH_BASE, b"again!")], &options).unwrap();
    let mut module = module.lock().unwrap();
    assert_eq!(module.chip().flash(0, 6), *b"again!");
    assert_eq!(module.chip().mistakes, [] as [&str; 0]);
}

#[test]
fn an_option_byte_without_its_complement_is_refused() {
    let (mut dm, module) = ready(Ch32V305Sim::new());
    let options = ProgramOptions::default();
    let why = refusal(program(&mut dm, &[(OPTION_BYTES + 8, &[0x00])], &options));
    assert!(why.contains("0x1ffff808"), "{why}");
    assert_eq!(module.lock().unwrap().chip().options()[0], 0xA5);
}

#[test]
fn programming_works_through_cmsis_dap_packets_of_either_size() {
    for (size, count) in [(64, 1), (512, 4)] {
        let sim = SimRvswd::new(SimDebugModule::ch32v305(Ch32V305Sim::new()));
        let module = sim.module();
        let mut transport = DapSim::new(sim, size, count);
        transport.vendor = "dseg";
        let probe = CmsisDap::new(transport).unwrap();
        let mut dm = DebugModule::attach(Rvswd::new(probe).unwrap()).unwrap();
        dm.halt().unwrap();
        dm.reset(true).unwrap();
        let image: Vec<u8> = words(300).iter().flat_map(|w| w.to_le_bytes()).collect();
        let options = ProgramOptions::default();
        program(&mut dm, &[(FLASH_BASE, &image)], &options).unwrap();
        assert_eq!(module.lock().unwrap().chip().flash(0, 1200), image);
        assert_eq!(module.lock().unwrap().chip().mistakes, [] as [&str; 0]);
        let queued = dm.dmi().probe().transport().max_in_flight();
        assert_eq!(queued, usize::from(count));
    }
}

#[test]
fn only_a_probe_hs_is_asked_for_rvswd() {
    for vendor in ["", "Another maker"] {
        let sim = SimRvswd::new(SimDebugModule::ch32v305(Ch32V305Sim::new()));
        let mut transport = DapSim::new(sim, 64, 1);
        transport.vendor = vendor;
        let mut probe = CmsisDap::new(transport).unwrap();
        let before = probe.transport().commands();
        let err = probe.connect_rvswd().unwrap_err();
        assert!(matches!(err, Error::Unsupported(_)), "{err:?}");
        // The question who made it, and nothing else.
        assert_eq!(probe.transport().commands(), before + 1);
    }
}

#[test]
fn a_probe_hs_with_old_firmware_is_named_as_such() {
    let sim = dseg_core::sim::jtag::SimChain::new(Vec::new());
    let mut transport = DapSim::new(sim, 64, 1);
    transport.vendor = "dseg";
    let err = CmsisDap::new(transport)
        .unwrap()
        .connect_rvswd()
        .unwrap_err();
    assert!(err.to_string().contains("update the probe"), "{err}");
}

#[test]
fn registers_out_of_reach_are_refused() {
    let sim = SimRvswd::new(SimDebugModule::ch32v305(Ch32V305Sim::new()));
    let mut transport = DapSim::new(sim, 64, 1);
    transport.vendor = "dseg";
    let mut probe = CmsisDap::new(transport).unwrap();
    probe.connect_rvswd().unwrap();
    let err = probe
        .rvswd_transfer(&[DmiOp::Read(0x80)], &mut Vec::new())
        .unwrap_err();
    assert!(matches!(err, Error::InvalidArgument(_)), "{err:?}");
}

#[test]
fn a_module_without_autoexec_still_moves_blocks() {
    let (mut dm, module) = attach(Ch32V305Sim::new());
    module.lock().unwrap().remove_autoexec();
    dm.halt().unwrap();
    dm.write_block_u32(RAM, &words(20)).unwrap();
    let mut back = [0; 20];
    dm.read_block_u32(RAM, &mut back).unwrap();
    assert_eq!(back[..], words(20));
    let cs = dm.dmi().read(dm::ABSTRACTCS).unwrap();
    assert_eq!(abstractcs::cmderr(cs), 0);
}
