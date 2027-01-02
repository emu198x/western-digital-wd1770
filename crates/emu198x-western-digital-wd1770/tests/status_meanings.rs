//! When status bits 1, 2 and 5 change between their Type I meanings (Index,
//! Track 0, Spin-up) and their Type II and III ones (Data Request, Lost Data,
//! Record Type).
//!
//! Source: *WD177X-00 Floppy Disk Formatter/Controller* (Western Digital), the
//! section "Status Register" and the status register description. Any command but
//! Force Interrupt sets the bits up for itself. Force Interrupt leaves them as
//! they are if it stops a command, and gives a Type I status if there is none to
//! stop.

use emu198x_western_digital_wd1770::{Disk, HeadTiming, RecordedSector, Wd1770};

const STATUS: u8 = 0;
const SECTOR: u8 = 2;
const DATA: u8 = 3;

const BUSY: u8 = 0x01;
const INDEX_OR_DRQ: u8 = 0x02;
const TRACK_0: u8 = 0x04;
const SPIN_UP_OR_DELETED: u8 = 0x20;
const WRITE_PROTECT: u8 = 0x40;
const RECORD_NOT_FOUND: u8 = 0x10;
const MOTOR_ON: u8 = 0x80;

/// Host cycles in a millisecond. Slow, so that turns of the disk are short.
const CYCLES_PER_MS: u32 = 20;
/// More than several index pulses.
const A_WHILE: u32 = 50_000;

fn blank() -> Disk {
    Disk::new(vec![0; 2 * 9 * 512], 2, 1, 9, 512)
}

/// A controller that has been restored to track 0 of `disk`.
fn controller(disk: Option<Disk>) -> Wd1770 {
    let mut fdc = Wd1770::new();
    fdc.set_head_timing(HeadTiming::wd1770(CYCLES_PER_MS));
    if let Some(disk) = disk {
        fdc.insert_disk(0, disk);
    }
    command(&mut fdc, 0x00);
    fdc
}

/// Send a command, pass it a track's worth of bytes at most, and return the
/// status it ends with.
fn command(fdc: &mut Wd1770, command: u8) -> u8 {
    fdc.write(STATUS, command);
    for _ in 0..1_000_000 {
        if fdc.intrq() {
            return fdc.read(STATUS);
        }
        if fdc.drq() && command & 0x20 == 0 {
            fdc.read(DATA);
        } else if fdc.drq() {
            fdc.write(DATA, 0);
        }
        fdc.tick();
    }
    panic!("command {command:02X} never ended");
}

/// Every status bit that is set, and every one that is clear, at some time over
/// the next few index pulses.
fn watch(fdc: &mut Wd1770) -> (u8, u8) {
    let (mut set, mut clear) = (0, 0);
    for _ in 0..A_WHILE {
        fdc.tick();
        let status = fdc.read(STATUS);
        set |= status;
        clear |= !status;
    }
    (set, clear)
}

#[test]
fn the_index_hole_does_not_show_after_a_data_command() {
    let commands = [
        ("Read Sector", 0x80),
        ("Read Sector, multiple", 0x90),
        ("Write Sector", 0xA0),
        ("Read Address", 0xC0),
        ("Read Track", 0xE0),
        ("Write Track", 0xF0),
    ];
    for (name, code) in commands {
        for (drive, disk) in [
            ("a disk", Some(blank())),
            ("a protected disk", Some(blank().write_protected(true))),
            ("no disk", None),
        ] {
            let mut fdc = controller(disk);
            fdc.write(SECTOR, 1);
            let ended = command(&mut fdc, code);
            // Bits 2 and 5 don't turn into Track 0 and Spin-up either.
            assert_eq!(
                ended & (INDEX_OR_DRQ | TRACK_0 | SPIN_UP_OR_DELETED),
                0,
                "{name}, {drive}"
            );
            assert_eq!(watch(&mut fdc), (ended, !ended), "{name}, {drive}");
        }
    }
}

#[test]
fn a_type_i_command_or_a_force_interrupt_brings_the_index_back() {
    for code in [0x10, 0xD0] {
        let mut fdc = controller(Some(blank()));
        command(&mut fdc, 0x80);
        fdc.write(DATA, 0);
        command(&mut fdc, code);
        let (set, clear) = watch(&mut fdc);
        assert_eq!(
            (set, set & clear),
            (
                MOTOR_ON | SPIN_UP_OR_DELETED | TRACK_0 | INDEX_OR_DRQ,
                INDEX_OR_DRQ
            ),
            "after {code:02X}"
        );
    }
}

/// The first Force Interrupt stops the command and leaves its status. A second
/// has nothing to stop, so it gives a Type I status.
#[test]
fn a_force_interrupt_keeps_the_status_of_the_command_it_stops() {
    for (name, code) in [("read", 0x80), ("write", 0xA0), ("write track", 0xF0)] {
        for data_has_started in [false, true] {
            let mut fdc = controller(Some(blank()));
            fdc.write(SECTOR, 1);
            fdc.write(STATUS, code);
            while data_has_started && !fdc.drq() {
                fdc.tick();
            }
            assert_ne!(fdc.peek_status() & BUSY, 0);
            fdc.write(STATUS, 0xD0);
            assert!(!fdc.drq());
            assert_eq!(watch(&mut fdc), (MOTOR_ON, !MOTOR_ON), "{name}");

            fdc.write(STATUS, 0xD0);
            let (set, _) = watch(&mut fdc);
            assert_eq!(
                set,
                MOTOR_ON | SPIN_UP_OR_DELETED | TRACK_0 | INDEX_OR_DRQ,
                "{name}"
            );
        }
    }
}

#[test]
fn a_force_interrupt_during_a_seek_gives_a_type_i_status() {
    let mut fdc = controller(Some(blank()));
    fdc.write(DATA, 1);
    fdc.write(STATUS, 0x10);
    fdc.tick();
    assert_ne!(fdc.peek_status() & BUSY, 0);
    fdc.write(STATUS, 0xD0);
    let (set, clear) = watch(&mut fdc);
    assert_eq!(set & clear, INDEX_OR_DRQ);
}

#[test]
fn errors_last_as_long_as_the_other_bits() {
    let mut fdc = controller(Some(blank().write_protected(true)));
    let protected = MOTOR_ON | WRITE_PROTECT;
    assert_eq!(command(&mut fdc, 0xA0), protected);
    assert_eq!(watch(&mut fdc), (protected, !protected));
    fdc.write(SECTOR, 99);
    let missing = MOTOR_ON | RECORD_NOT_FOUND;
    assert_eq!(command(&mut fdc, 0x80), missing);
    assert_eq!(watch(&mut fdc), (missing, !missing));
}

/// Bit 5 says a deleted-data mark was read. The motor stopping takes Spin-up
/// away, but has nothing to do with that.
#[test]
fn a_deleted_mark_outlasts_the_motor() {
    let sector = RecordedSector::new([0, 0, 1, 2], vec![0; 512]).expect("valid");
    let mut fdc = controller(Some(Disk::from_recorded_tracks(
        vec![vec![sector.with_deleted_mark(true)]],
        1,
    )));
    fdc.set_motor_off_cycles(20_000);
    fdc.write(SECTOR, 1);
    assert_eq!(command(&mut fdc, 0x80), MOTOR_ON | SPIN_UP_OR_DELETED);
    fdc.run(20_000);
    assert_eq!(fdc.read(STATUS), SPIN_UP_OR_DELETED);
}

/// A saved controller remembers which meanings its status has.
#[test]
fn a_saved_controller_keeps_its_meanings() {
    for (code, index) in [(0x00, INDEX_OR_DRQ), (0x80, 0)] {
        let mut fdc = controller(Some(blank()));
        command(&mut fdc, code);
        let save = postcard::to_allocvec(&fdc).expect("saves");
        let mut loaded: Wd1770 = postcard::from_bytes(&save).expect("loads");
        loaded.set_head_timing(HeadTiming::wd1770(CYCLES_PER_MS));
        assert_eq!(watch(&mut loaded).0 & INDEX_OR_DRQ, index, "{code:02X}");
    }
}
