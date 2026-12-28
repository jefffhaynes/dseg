//! Sessions on a simulated CH32V305 behind a simulated probe-hs, over RVSWD.

use std::time::Duration;

use dseg_engine::sim::riscv::SimDebugModule;
use dseg_engine::sim::wch::Ch32V305Sim;
use dseg_engine::{
    CoreId, Engine, EngineConfig, Error, Event, EventKind, FlashImage, FlashOptions, FlashPhase,
    GuardedRange, MemoryKind, ResetKind, RiscvSimulator, RunState, Session, SessionOptions,
};
use tokio::sync::broadcast::Receiver;

const HART: CoreId = CoreId(0);
const FLASH: u64 = 0x0800_0000;
const RAM: u64 = 0x2000_0000;
const OPTION_BYTES: u64 = 0x1FFF_F800;

fn engine() -> Engine {
    Engine::new(EngineConfig {
        usb: false,
        poll_interval: Duration::from_millis(2),
        ..Default::default()
    })
}

fn named(chip: &str) -> SessionOptions {
    SessionOptions {
        chip: Some(chip.into()),
        ..Default::default()
    }
}

async fn open(engine: &Engine, chip: Ch32V305Sim) -> (RiscvSimulator, Session) {
    let sim = engine.add_riscv_simulator(SimDebugModule::ch32v305(chip));
    let session = engine.open(&sim.id, named("CH32V305")).await.unwrap();
    (sim, session)
}

/// Runs `f` with the simulated chip.
fn with_chip<R>(sim: &RiscvSimulator, f: impl FnOnce(&mut Ch32V305Sim) -> R) -> R {
    f(sim.module.lock().unwrap().chip())
}

fn image(len: usize) -> Vec<u8> {
    (0..len as u32)
        .map(|i| (i.wrapping_mul(0x9E37_79B9) >> 24) as u8)
        .collect()
}

fn option_bytes(session: &Session) -> GuardedRange {
    let guarded = &session.target().guarded;
    guarded
        .iter()
        .find(|r| r.start == OPTION_BYTES)
        .unwrap()
        .clone()
}

async fn until(events: &mut Receiver<Event>, wanted: impl Fn(&EventKind) -> bool) {
    let search = async { while !wanted(&events.recv().await.unwrap().kind) {} };
    tokio::time::timeout(Duration::from_secs(10), search)
        .await
        .unwrap();
}

async fn flash(session: &Session, address: u64, data: &[u8]) -> Result<(), Error> {
    let image = FlashImage::from_bin(address, data.to_vec());
    session
        .flash(image, FlashOptions::default(), None)
        .await
        .map(drop)
}

/// Changes option bytes as someone does who has confirmed it.
async fn set_options(session: &Session, address: u64, data: &[u8]) {
    let image = FlashImage::from_bin(address, data.to_vec());
    let options = FlashOptions {
        allow_guarded: vec![option_bytes(session)],
        ..Default::default()
    };
    session.flash(image, options, None).await.unwrap();
}

#[tokio::test]
async fn the_chip_opens_by_name() {
    let engine = engine();
    let sim = engine.add_riscv_simulator(SimDebugModule::ch32v305(Ch32V305Sim::new()));
    for name in ["CH32V305", "ch32v305gbu6"] {
        let session = engine.open(&sim.id, named(name)).await.unwrap();
        let target = session.target();
        assert_eq!(target.chip, "CH32V305GBU6");
        assert_eq!(target.family.as_deref(), Some("ch32v305"));
        assert_eq!(target.vendor.as_deref(), Some("WCH"));
        assert_eq!(target.dpidr, 0x305B_0518);
        assert_eq!(target.cores.len(), 1);
        assert_eq!(target.cores[0].arch, "rv32");
        assert!(
            target
                .memory
                .iter()
                .any(|r| (r.kind, r.start, r.size) == (MemoryKind::Flash, FLASH, 128 * 1024))
        );
        assert_eq!(session.state().cores[0].run, RunState::Running);
        session
            .close_and_wait(Duration::from_secs(5))
            .await
            .unwrap();
    }
    let unnamed = engine.open(&sim.id, SessionOptions::default()).await;
    assert!(unnamed.is_err(), "{unnamed:?}");
}

#[tokio::test]
async fn another_chip_on_the_wires_is_named_by_its_id() {
    let engine = engine();
    let mut chip = Ch32V305Sim::new();
    chip.chip_id = 0x2030_0500;
    let sim = engine.add_riscv_simulator(SimDebugModule::ch32v305(chip));
    let err = engine.open(&sim.id, named("CH32V305")).await.unwrap_err();
    assert!(err.to_string().contains("0x20300500"), "{err}");
}

#[tokio::test]
async fn an_image_is_programmed_verified_and_started() {
    let engine = engine();
    let mut chip = Ch32V305Sim::new();
    chip.set_flash(0, &[0x55; 12_000]);
    let (sim, session) = open(&engine, chip).await;
    let data = image(10_000);

    let (tx, mut progress) = tokio::sync::mpsc::unbounded_channel();
    let report = session
        .flash(
            FlashImage::from_bin(FLASH, data.clone()),
            FlashOptions::default(),
            Some(tx),
        )
        .await
        .unwrap();
    assert!(report.verified && !report.in_ram && !report.reset_skipped);
    assert_eq!((report.sectors_erased, report.sectors_skipped), (3, 0));
    let mut phases = Vec::new();
    while let Some(p) = progress.recv().await {
        phases.push(p.phase);
    }
    phases.dedup();
    assert_eq!(
        phases,
        [
            FlashPhase::Compare,
            FlashPhase::Erase,
            FlashPhase::Program,
            FlashPhase::Verify
        ]
    );
    with_chip(&sim, |chip| {
        assert_eq!(chip.flash(0, data.len()), data);
        assert!(chip.firmware_ran);
        assert_eq!(chip.mistakes, [] as [&str; 0]);
    });
    assert_eq!(session.state().cores[0].run, RunState::Running);

    // Programs are linked for 0, where they see the same flash.
    let again = session
        .flash(
            FlashImage::from_bin(0, data.clone()),
            FlashOptions {
                reset_after: Some(ResetKind::Halt),
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!((again.sectors_erased, again.sectors_skipped), (0, 3));
    let state = &session.state().cores[0];
    assert_eq!((state.run, state.pc), (RunState::Halted, Some(0)));
    assert!(!with_chip(&sim, |chip| chip.firmware_ran));
}

#[tokio::test]
async fn an_image_outside_flash_is_refused() {
    let engine = engine();
    let (_sim, session) = open(&engine, Ch32V305Sim::new()).await;
    let err = flash(&session, 0x0802_0000, b"past the end")
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Flash(_)), "{err:?}");
    let err = flash(&session, 0x1_0000_0000, b"far out")
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Image(_)), "{err:?}");
}

#[tokio::test]
async fn the_option_bytes_are_guarded() {
    let engine = engine();
    let (sim, session) = open(&engine, Ch32V305Sim::new()).await;
    session.halt(HART).await.unwrap();

    let attempts = [
        flash(&session, OPTION_BYTES, &[0x00, 0xFF]).await,
        session.write_memory(OPTION_BYTES, vec![0x00, 0xFF]).await,
        session.write_words(0x4002_2008, vec![0x4567_0123]).await,
    ];
    for attempt in attempts {
        assert!(matches!(attempt, Err(Error::Guarded { .. })), "{attempt:?}");
    }
    assert_eq!(with_chip(&sim, |chip| chip.options()[0]), 0xA5);
    session.write_memory(RAM, vec![1, 2, 3]).await.unwrap();
    assert_eq!(session.read_memory(RAM, 3).await.unwrap(), [1, 2, 3]);
}

#[tokio::test]
async fn read_protection_goes_on_and_comes_off() {
    let engine = engine();
    let (sim, session) = open(&engine, Ch32V305Sim::new()).await;
    let data = image(512);
    flash(&session, FLASH, &data).await.unwrap();

    set_options(&session, OPTION_BYTES, &[0x00, 0xFF]).await;
    let erase_all = FlashOptions {
        erase_all: true,
        ..Default::default()
    };
    let nothing = FlashImage::from_segments(Vec::new());
    for refused in [
        flash(&session, FLASH, &data).await,
        session.flash(nothing, erase_all, None).await.map(drop),
    ] {
        let err = refused.unwrap_err().to_string();
        assert!(err.contains("read-protected"), "{err}");
    }
    assert_eq!(with_chip(&sim, |chip| chip.flash(0, 512)), data);

    set_options(&session, OPTION_BYTES, &[0xA5, 0x5A]).await;
    assert_ne!(with_chip(&sim, |chip| chip.flash(0, 512)), data);
    flash(&session, FLASH, &data).await.unwrap();
    with_chip(&sim, |chip| {
        assert_eq!(chip.flash(0, 512), data);
        assert_eq!(chip.mistakes, [] as [&str; 0]);
    });
}

#[tokio::test]
async fn a_reset_held_by_the_session_ends_with_the_next_one() {
    let engine = engine();
    let (_sim, session) = open(&engine, Ch32V305Sim::new()).await;
    let held = session.reset(ResetKind::Hold).await.unwrap();
    assert_eq!(held.cores[0].run, RunState::InReset);
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(session.state().attached);
    let halted = session.reset(ResetKind::Halt).await.unwrap();
    assert_eq!(halted.cores[0].run, RunState::Halted);
}

#[tokio::test]
async fn a_target_that_loses_its_power_is_picked_up_again() {
    let engine = engine();
    let (sim, session) = open(&engine, Ch32V305Sim::new()).await;
    session.set_breakpoint(HART, 0x100).await.unwrap();
    let mut events = session.subscribe();

    sim.module.lock().unwrap().power_off_chip(true);
    until(&mut events, |e| matches!(e, EventKind::ContactLost { .. })).await;
    assert_eq!(session.state().cores[0].run, RunState::Unreachable);
    sim.module.lock().unwrap().power_on_chip();
    until(&mut events, |e| matches!(e, EventKind::ContactRestored)).await;
    assert_eq!(session.state().cores[0].run, RunState::Running);
    assert_eq!(session.breakpoints(HART).await.unwrap().len(), 1);
    let (tdata1, tdata2) = sim.module.lock().unwrap().hart(0).trigger(0);
    assert_ne!(tdata1 & 0x4, 0);
    assert_eq!(tdata2, 0x100);
}
