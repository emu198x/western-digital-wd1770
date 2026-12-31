//! Disks that hold each track's own sectors.
//!
//! What the chip compares, reports and does comes from Western Digital's
//! *WD177X-00 Floppy Disk Formatter/Controller* data sheet.

use emu198x_western_digital_wd1770::{Disk, HeadTiming, RecordedSector, Wd1770};

const STATUS: u8 = 0;
const TRACK: u8 = 1;
const SECTOR: u8 = 2;
const DATA: u8 = 3;

const MOTOR_ON: u8 = 0x80;
const RECORD_TYPE: u8 = 0x20;
const NOT_FOUND: u8 = 0x10; // Also Seek Error
const CRC_ERROR: u8 = 0x08;
const TRACK_0: u8 = 0x04;
const INDEX: u8 = 0x02;

/// A sector full of `fill`, with this ID.
fn sector(id: [u8; 4], fill: u8) -> RecordedSector {
    RecordedSector::new(id, vec![fill; 128 << id[3]]).expect("the right length")
}

/// A disk with these sectors on track 0 of its one side.
fn track_0(sectors: Vec<RecordedSector>) -> Disk {
    Disk::from_recorded_tracks(vec![sectors], 1)
}

fn controller(disk: Disk) -> Wd1770 {
    let mut fdc = Wd1770::new();
    fdc.insert_disk(0, disk);
    fdc
}

/// Send a command and take what it gives until it interrupts.
fn command(fdc: &mut Wd1770, command: u8) -> (Vec<u8>, u8) {
    fdc.write(STATUS, command);
    let mut bytes = Vec::new();
    while !fdc.intrq() {
        if fdc.drq() {
            bytes.push(fdc.read(DATA));
        } else {
            fdc.tick();
        }
    }
    (bytes, fdc.read(STATUS) & !INDEX)
}

/// Read sector `number`, and give its first byte, its length and the status.
fn read(fdc: &mut Wd1770, number: u8) -> (Option<u8>, usize, u8) {
    fdc.write(SECTOR, number);
    let (bytes, status) = command(fdc, 0x80);
    (bytes.first().copied(), bytes.len(), status)
}

/// Send a command and give it `bytes` for as long as it wants them.
fn send(fdc: &mut Wd1770, command: u8, bytes: &[u8]) -> u8 {
    fdc.write(STATUS, command);
    let mut bytes = bytes.iter();
    while !fdc.intrq() {
        if fdc.drq() {
            fdc.write(DATA, *bytes.next().expect("enough bytes"));
        } else {
            fdc.tick();
        }
    }
    fdc.read(STATUS) & !INDEX
}

#[test]
fn a_sector_is_found_by_the_id_recorded_on_it() {
    let mut fdc = controller(track_0(vec![
        sector([0, 0, 200, 2], 1),
        sector([0, 0, 7, 0], 2),
        sector([9, 0, 7, 1], 3),
    ]));
    assert_eq!(read(&mut fdc, 200), (Some(1), 512, MOTOR_ON));
    assert_eq!(read(&mut fdc, 7), (Some(2), 128, MOTOR_ON));
    // The ID's track is compared with the track register, not the head.
    fdc.write(TRACK, 9);
    assert_eq!(read(&mut fdc, 7), (Some(3), 256, MOTOR_ON));
    assert_eq!(read(&mut fdc, 200), (None, 0, MOTOR_ON | NOT_FOUND));
    fdc.write(TRACK, 0);
    assert_eq!(read(&mut fdc, 8), (None, 0, MOTOR_ON | NOT_FOUND));
}

/// A drive with one head has nothing to do with the side-select line.
#[test]
fn a_one_headed_drive_reads_its_only_side() {
    let recorded = track_0(vec![sector([0, 0, 1, 0], 7)]);
    for disk in [recorded, Disk::new(vec![7; 128], 1, 1, 1, 128)] {
        let mut fdc = controller(disk);
        fdc.set_side(1);
        assert_eq!(read(&mut fdc, 1), (None, 0, MOTOR_ON | NOT_FOUND));
        fdc.set_one_headed_drives(true);
        assert_eq!(read(&mut fdc, 1), (Some(7), 128, MOTOR_ON));
        fdc.write(SECTOR, 1);
        assert_eq!(send(&mut fdc, 0xA0, &[8; 128]), MOTOR_ON);
        fdc.reset();
        fdc.set_side(1);
        while !fdc.intrq() {
            fdc.tick();
        }
        assert_eq!(read(&mut fdc, 1).0, Some(8));
    }
    // A disk with two sides still has both.
    let mut fdc = controller(Disk::new([[1; 128], [2; 128]].concat(), 1, 2, 1, 128));
    fdc.set_one_headed_drives(true);
    fdc.set_side(1);
    assert_eq!(read(&mut fdc, 1).0, Some(2));
}

/// Only the WD1773 has a side compare flag.
#[test]
fn the_side_in_an_id_is_not_compared() {
    let mut fdc = controller(Disk::from_recorded_tracks(
        vec![vec![sector([0, 0, 1, 0], 1)], vec![sector([0, 0, 1, 0], 2)]],
        2,
    ));
    fdc.set_side(1);
    assert_eq!(read(&mut fdc, 1), (Some(2), 128, MOTOR_ON));
}

#[test]
fn sectors_with_the_same_id_are_read_as_they_come_round() {
    let mut fdc = controller(track_0(vec![
        sector([0, 0, 108, 0], 1),
        sector([0, 0, 5, 0], 2),
        sector([0, 0, 108, 0], 3),
    ]));
    let found = [108, 108, 108, 5, 108].map(|number| read(&mut fdc, number).0);
    assert_eq!(found, [Some(1), Some(3), Some(1), Some(2), Some(3)]);
}

#[test]
fn read_address_gives_each_id_in_turn() {
    let ids = [[0, 0, 3, 2], [7, 1, 9, 0]];
    let mut fdc = controller(track_0(ids.map(|id| sector(id, 0)).to_vec()));
    for id in [ids[0], ids[1], ids[0]] {
        let (bytes, status) = command(&mut fdc, 0xC0);
        assert_eq!((&bytes[..4], bytes.len(), status), (&id[..], 6, MOTOR_ON));
        assert_eq!(fdc.read(SECTOR), id[0]);
    }
    let mut blank = controller(track_0(Vec::new()));
    assert_eq!(command(&mut blank, 0xC0), (vec![], MOTOR_ON | NOT_FOUND));
}

#[test]
fn the_status_reports_marks_and_crc_errors() {
    let mut fdc = controller(track_0(vec![
        sector([0, 0, 1, 0], 1).with_deleted_mark(true),
        sector([0, 0, 2, 0], 2).with_data_crc_error(true),
        sector([0, 0, 3, 0], 3),
    ]));
    assert_eq!(read(&mut fdc, 1).2, MOTOR_ON | RECORD_TYPE);
    assert_eq!(read(&mut fdc, 2), (Some(2), 128, MOTOR_ON | CRC_ERROR));
    assert_eq!(read(&mut fdc, 3).2, MOTOR_ON);
    // A CRC error ends a command for several sectors at the bad one.
    fdc.write(SECTOR, 1);
    let (bytes, status) = command(&mut fdc, 0x90);
    assert_eq!((bytes.len(), status), (256, MOTOR_ON | CRC_ERROR));
}

#[test]
fn a_bad_id_is_passed_over_and_reported() {
    let mut fdc = controller(track_0(vec![
        sector([0, 0, 1, 0], 1).with_id_crc_error(true),
        sector([0, 0, 2, 0], 2),
    ]));
    let missing = MOTOR_ON | NOT_FOUND | CRC_ERROR;
    assert_eq!(read(&mut fdc, 1), (None, 0, missing));
    assert_eq!(read(&mut fdc, 2), (Some(2), 128, MOTOR_ON));
    assert_eq!(command(&mut fdc, 0xC0).1, MOTOR_ON | CRC_ERROR);
}

#[test]
fn verify_compares_the_track_register_with_the_ids() {
    let tracks = vec![
        vec![sector([0, 0, 1, 0], 0)],
        vec![sector([5, 0, 1, 0], 0)],
        vec![],
    ];
    let mut fdc = controller(Disk::from_recorded_tracks(tracks, 1));
    assert_eq!(command(&mut fdc, 0x04).1, MOTOR_ON | TRACK_0);
    for track in [1, 2] {
        fdc.write(DATA, track);
        assert_eq!(command(&mut fdc, 0x14).1, MOTOR_ON | NOT_FOUND);
        assert_eq!(command(&mut fdc, 0x10).1, MOTOR_ON, "no verify");
    }
    // Step out from track 1 to track 0, leaving the register alone.
    for (register, error) in [(4, NOT_FOUND), (0, 0)] {
        fdc.write(DATA, 1);
        command(&mut fdc, 0x10);
        fdc.write(TRACK, register);
        assert_eq!(command(&mut fdc, 0x64).1, MOTOR_ON | TRACK_0 | error);
    }
}

/// Writing replaces the data of the one sector, and nothing else.
#[test]
fn write_sector_keeps_the_rest_of_the_track() {
    let sectors = vec![
        sector([0, 0, 108, 0], 1),
        sector([0, 0, 108, 0], 2).with_data_crc_error(true),
        sector([0, 1, 9, 1], 3),
    ];
    let mut fdc = controller(track_0(sectors.clone()));
    assert_eq!(read(&mut fdc, 108).0, Some(1));
    fdc.write(SECTOR, 108);
    assert_eq!(send(&mut fdc, 0xA1, &[0x55; 128]), MOTOR_ON);
    let disk = fdc.disk_mut(0).expect("disk");
    assert!(disk.take_dirty());
    let expected = [
        sectors[0].clone(),
        sector([0, 0, 108, 0], 0x55).with_deleted_mark(true),
        sectors[2].clone(),
    ];
    assert_eq!(disk.recorded_track(0, 0), Some(&expected[..]));

    fdc.write(SECTOR, 10);
    assert_eq!(send(&mut fdc, 0xA0, &[]), MOTOR_ON | NOT_FOUND);
    assert!(!fdc.disk(0).expect("disk").is_dirty());

    let disk = fdc.eject_disk(0).expect("disk").write_protected(true);
    let mut fdc = controller(disk);
    fdc.write(SECTOR, 9);
    assert_eq!(send(&mut fdc, 0xA0, &[]), MOTOR_ON | 0x40);
    assert_eq!(read(&mut fdc, 9).0, Some(3));
}

/// Bytes for Write Track: a sector for each ID, with this data mark.
fn layout(ids: &[[u8; 4]], mark: u8, length: usize) -> Vec<u8> {
    let mut bytes = vec![0x4E; 60];
    for &id in ids {
        bytes.extend([0xF5, 0xF5, 0xF5, 0xFE]);
        bytes.extend(id);
        bytes.push(0xF7);
        bytes.extend([0x4E; 22]);
        bytes.extend([0xF5, 0xF5, 0xF5, mark]);
        bytes.extend(vec![id[2]; 128 << id[3]]);
        bytes.push(0xF7);
        bytes.extend([0x4E; 24]);
    }
    bytes.resize(length, 0x4E);
    bytes
}

#[test]
fn write_track_lays_out_whatever_it_is_given() {
    let old: Vec<_> = (0..4).map(|n| sector([0, 0, n, 2], 0xEE)).collect();
    let mut fdc = controller(track_0(old.clone()));
    let ids = [[0, 0, 40, 1], [3, 1, 12, 0], [0, 0, 40, 2]];
    assert_eq!(
        send(&mut fdc, 0xF0, &layout(&ids, 0xF8, 6250)),
        MOTOR_ON,
        "a whole turn"
    );
    let new: Vec<_> = ids
        .iter()
        .map(|&id| sector(id, id[2]).with_deleted_mark(true))
        .collect();
    let track = |fdc: &Wd1770| {
        fdc.disk(0)
            .expect("disk")
            .recorded_track(0, 0)
            .map(<[_]>::to_vec)
    };
    assert_eq!(track(&fdc), Some(new));

    // Cut short a quarter of the way round, it leaves the rest of the track.
    let mut fdc = controller(track_0(old.clone()));
    fdc.write(STATUS, 0xF0);
    for byte in layout(&ids[1..2], 0xFB, 1500) {
        while !fdc.drq() {
            fdc.tick();
        }
        fdc.write(DATA, byte);
    }
    fdc.write(STATUS, 0xD0);
    let mut kept = vec![sector(ids[1], ids[1][2])];
    kept.extend_from_slice(&old[1..]);
    assert_eq!(track(&fdc), Some(kept));
}

#[test]
fn a_missing_sector_takes_five_turns_with_head_timing() {
    let mut fdc = controller(track_0(vec![sector([0, 0, 1, 0], 1)]));
    fdc.set_head_timing(HeadTiming::wd1770(1000));
    assert_eq!(command(&mut fdc, 0x0C).1 & NOT_FOUND, 0);
    fdc.write(SECTOR, 2);
    fdc.write(STATUS, 0x88);
    let mut cycles = 0_u32;
    while !fdc.intrq() {
        fdc.tick();
        cycles += 1;
    }
    assert!((1_000_000..1_010_000).contains(&cycles), "{cycles}");
}

#[test]
fn a_sector_is_as_long_as_its_size_code_says() {
    for (code, length) in [(0, 128), (1, 256), (2, 512), (3, 1024)] {
        assert!(RecordedSector::new([0, 0, 1, code], vec![0; length]).is_some());
        assert!(RecordedSector::new([0, 0, 1, code], vec![0; length - 1]).is_none());
    }
}

/// A save part-way through a read carries on with the same sector.
#[test]
fn a_saved_controller_keeps_its_tracks_and_its_place() {
    let mut fdc = controller(track_0(vec![
        sector([0, 0, 1, 1], 1),
        sector([0, 1, 1, 0], 2)
            .with_deleted_mark(true)
            .with_data_crc_error(true),
        sector([0, 0, 2, 0], 3).with_id_crc_error(true),
    ]));
    read(&mut fdc, 1);
    fdc.write(STATUS, 0x80);
    while !fdc.drq() {
        fdc.tick();
    }
    fdc.read(DATA);
    let save = postcard::to_allocvec(&fdc).expect("saves");
    let mut loaded: Wd1770 = postcard::from_bytes(&save).expect("loads");
    assert_eq!(postcard::to_allocvec(&loaded).expect("saves"), save);
    for fdc in [&mut fdc, &mut loaded] {
        while !fdc.intrq() {
            fdc.read(DATA);
        }
        let status = fdc.read(STATUS) & !INDEX;
        assert_eq!(status, MOTOR_ON | CRC_ERROR | RECORD_TYPE);
        assert_eq!(read(fdc, 1).0, Some(1));
    }
}

#[test]
fn damaged_track_lists_do_not_load() {
    let disk = track_0(vec![sector([0, 0, 77, 0], 1)]);
    let save = postcard::to_allocvec(&disk).expect("saves");
    assert!(postcard::from_bytes::<Disk>(&save).is_ok());
    // The sector count, which now runs past the end.
    let mut damaged = save.clone();
    let id = save.windows(5).position(|bytes| bytes == [0, 0, 77, 0, 0]);
    damaged[id.expect("the ID") - 4] = 2;
    assert!(postcard::from_bytes::<Disk>(&damaged).is_err());
}

/// The plain disk's saved form as 0.1.9 derived it, which every machine that
/// uses this crate has in its saves.
#[test]
fn a_plain_disk_is_saved_as_it_always_was() {
    #[derive(serde::Serialize)]
    struct DiskIn019 {
        data: Vec<u8>,
        tracks: usize,
        sides: usize,
        sectors_per_track: usize,
        sector_size: usize,
        first_sector_id: u8,
        write_protected: bool,
        dirty: bool,
    }
    let data: Vec<u8> = (0..3 * 2 * 4 * 256).map(|n| (n / 7) as u8).collect();
    let old = DiskIn019 {
        data: data.clone(),
        tracks: 3,
        sides: 2,
        sectors_per_track: 4,
        sector_size: 256,
        first_sector_id: 9,
        write_protected: true,
        dirty: false,
    };
    let disk = Disk::new(data, 3, 2, 4, 256)
        .with_first_sector_id(9)
        .write_protected(true);
    let save = postcard::to_allocvec(&disk).expect("saves");
    assert_eq!(save, postcard::to_allocvec(&old).expect("saves"));
    let loaded: Disk = postcard::from_bytes(&save).expect("loads");
    assert_eq!(postcard::to_allocvec(&loaded).expect("saves"), save);
    assert_eq!(loaded.recorded_track(0, 0), None);
}
