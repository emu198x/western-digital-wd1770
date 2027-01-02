//! Western Digital WD1770 floppy disk controller.
//!
//! The WD1770 is the single-chip member of the WD177x/179x family (it folds
//! the data separator and write precompensation onto the die). It drives the
//! built-in 3" floppy of the **Tatung Einstein** (chip I042, "WD1770-PH"), and
//! the same command set covers its siblings (WD1772, WD1793, WD2797 …).
//!
//! # What is modelled
//!
//! The **register interface and the full command set** at the level software
//! actually observes:
//!
//! - **Type I** — Restore, Seek, Step, Step-In, Step-Out (track-register update
//!   per the `u` bit; Track-0 flag).
//! - **Type II** — Read Sector, Write Sector (single and multi-sector `m`).
//! - **Type III** — Read Address (the 6-byte ID field, with a real CRC-CCITT)
//!   and Write Track, which formats a track. Read Track is accepted and completes
//!   cleanly, but returns nothing.
//! - **Type IV** — Force Interrupt.
//!
//! `INTRQ` / `DRQ` are exposed as pins.
//!
//! # What the status bits mean
//!
//! Three status bits depend on the last command:
//!
//! | Bit | Type I            | Type II and III               |
//! |-----|-------------------|-------------------------------|
//! | 1   | the index pulse   | a copy of `DRQ`               |
//! | 2   | the head is at track 0 | Lost Data                |
//! | 5   | Spin-up complete  | a deleted-data mark was read  |
//!
//! A Type II or III command's meanings last until the next command, not just
//! until it ends. So once a sector has been read, bit 1 stays clear however often
//! the index hole passes. Force Interrupt depends on what it finds:
//!
//! - with a command running, it clears Busy and leaves the other bits, and their
//!   meanings, as they were. This crate also drops `DRQ`, and bit 1 with it.
//! - with none running, it gives a Type I status.
//!
//! Source: *WD177X-00 Floppy Disk Formatter/Controller* (Western Digital),
//! "Status Register" and the status register description. The *WD279X-02*
//! data sheet has the same rules in the same words. There, and on the WD1773,
//! bit 5 of a Type I status is Head Loaded instead of Spin-up.
//!
//! # What is *not* modelled (relaxed timing)
//!
//! Timing is a **relaxed cycle-countdown**, not raw MFM bit-cell timing: each
//! command settles after a fixed host-cycle budget rather than being clocked off
//! a real index/byte cell rate, and `LOST DATA` (host fails to service `DRQ` in
//! time) is never raised. The once-per-revolution `INDEX` pulse is synthesised
//! so idle Type-I polling sees a spinning drive. This is enough for a sector
//! image to seek/read/write correctly; it is not enough to reproduce
//! copy-protection that times the bit stream.
//!
//! A host can ask for the data sheet's head and motor times with
//! [`set_head_timing`](Wd1770::set_head_timing). Sector transfers then wait for
//! the motor and the head too, but still not for the sector to come round.
//!
//! # Disks that do not fit a grid
//!
//! A [`Disk`] is usually a plain grid of sectors: every track alike, with IDs
//! that count up from the first and give the track the head is on.
//! [`Disk::from_recorded_tracks`] makes one from each track's own list of
//! sectors instead, with the IDs, marks and CRC errors recorded on it.
//!
//! On such a disk the chip looks for sectors as the data sheet describes:
//!
//! - The ID's track must match the track register, its sector the sector
//!   register, and its CRC must be right. The WD1770 and WD1772 don't compare the
//!   side: only the WD1773 has that flag.
//! - The search starts with the next sector to pass the head, so when several
//!   have the same ID, repeated reads reach each in turn. Read Address gives the
//!   next ID.
//! - If none matches, the chip reports Record Not Found, with CRC Error too if it
//!   saw an ID with a bad CRC.
//! - After Read Sector, status bit 5 gives the type of data mark. A bad data CRC
//!   sets CRC Error, and ends the command even if it is for several sectors.
//! - A Type I command with `V` set reports Seek Error if no ID on the track
//!   matches the track register.
//! - Write Sector records the kind of data mark its `a0` bit asks for.
//! - Write Track replaces the track, whatever IDs and sizes it is given.
//!
//! # Formatting
//!
//! Write Track takes a turn of the disk's worth of bytes: 6,250 in double density
//! or 3,125 in single. It then stores the sectors laid out in them. A grid's
//! geometry is fixed, so a sector goes in only if its number and size fit, and its
//! header gives the track the head is on. The header's side isn't checked. Sectors
//! already on the track and not laid out again stay as they were, where a real
//! disk would lose them.
//!
//! The chip here doesn't wait for the index hole before it starts. If the host
//! stops sending, the command ends after a turn with Lost Data. A real chip writes
//! zeros instead of each late byte, and stops at the hole.
//!
//! # Reference
//!
//! Command decode and status semantics cross-checked against MAME's
//! `src/devices/machine/wd_fdc.cpp` (the `0x00`-`0xf0` command table) and the
//! Einstein wiring in `src/mame/tatung/einstein.cpp` (FDC at ports `$18`-`$1B`,
//! drive/side latch at `$23`).

#![forbid(unsafe_code)]

mod recorded;

use std::borrow::Cow;

pub use recorded::RecordedSector;
use recorded::RecordedTracks;

// ---------------------------------------------------------------------------
// Status register bits
// ---------------------------------------------------------------------------
//
// The WD1770 reuses the same bit positions with different meanings depending on
// whether a Type I (head-movement) or Type II/III (data-transfer) command is in
// progress.

const ST_BUSY: u8 = 0x01;
const ST_DRQ: u8 = 0x02; // Type II/III: data request
const ST_INDEX: u8 = 0x02; // Type I (idle): index pulse — same bit
const ST_TRACK0: u8 = 0x04; // Type I: head over track 0
const ST_LOST_DATA: u8 = 0x04; // Type III: the host stopped sending a track
const ST_RECORD_NOT_FOUND: u8 = 0x10; // Type II/III — same bit as seek error
const ST_SEEK_ERROR: u8 = 0x10; // Type I with V set: no ID gives this track
const ST_CRC_ERROR: u8 = 0x08;
const ST_RECORD_TYPE: u8 = 0x20; // Type II read: deleted-data mark
const ST_WRITE_PROTECT: u8 = 0x40;
const ST_SPIN_UP: u8 = 0x20; // Type I: spin-up complete
const ST_MOTOR_ON: u8 = 0x80; // WD1770 has no READY input; bit 7 is Motor On

/// Host cycles a command "runs" before it settles. Relaxed — the real settle
/// depends on the step rate and disk rotation; this is a fixed budget chosen so
/// polling software sees `BUSY` assert and clear.
const COMMAND_CYCLES: u32 = 64;

/// Bytes that pass in one turn of the disk in double density: 200 ms at 32 µs each.
/// Single density has half as many.
const TRACK_BYTES: usize = 6250;

/// Free-running period of the synthesised index pulse, in host cycles, and the
/// width of the asserted window. The Einstein MOS polls the Type-I index bit to
/// confirm the drive is spinning before it issues seeks.
const INDEX_PERIOD: u32 = 6000;
const INDEX_WIDTH: u32 = 400;

// ---------------------------------------------------------------------------
// Disk
// ---------------------------------------------------------------------------

/// A floppy image: a flat, side-interleaved sector dump plus its geometry, or
/// [each track's own sectors](Self::from_recorded_tracks).
///
/// In a flat dump, sectors are stored track-major, then side, then sector:
/// `(((track * sides) + side) * sectors_per_track + (id - first_sector_id)) * sector_size`.
/// This matches the common `.dsk`/raw layout for fixed-geometry CP/M disks.
#[derive(Clone, Debug)]
pub struct Disk {
    data: Vec<u8>,
    tracks: usize,
    sides: usize,
    sectors_per_track: usize,
    sector_size: usize,
    /// Lowest sector ID on a track (1 on the Einstein; some systems use 0 or
    /// higher, e.g. CP/M 1-based or IBM-style high bases).
    first_sector_id: u8,
    write_protected: bool,
    /// Set when a Write Sector has modified `data` since the last `take_dirty`.
    dirty: bool,
    /// Each track's own sectors. The grid above is then empty.
    recorded: Option<RecordedTracks>,
}

/// A [`Disk`] as it is saved. Its fields are the grid's, so a grid's bytes don't
/// depend on whether this crate knows about recorded tracks. Those go in `data`,
/// with every size 0.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename = "Disk")]
struct SavedDisk<'a> {
    data: Cow<'a, [u8]>,
    tracks: usize,
    sides: usize,
    sectors_per_track: usize,
    sector_size: usize,
    first_sector_id: u8,
    write_protected: bool,
    dirty: bool,
}

impl serde::Serialize for Disk {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        SavedDisk {
            data: match &self.recorded {
                Some(recorded) => Cow::Owned(recorded.to_bytes()),
                None => Cow::Borrowed(&self.data),
            },
            tracks: self.tracks,
            sides: self.sides,
            sectors_per_track: self.sectors_per_track,
            sector_size: self.sector_size,
            first_sector_id: self.first_sector_id,
            write_protected: self.write_protected,
            dirty: self.dirty,
        }
        .serialize(serializer)
    }
}

impl<'de> serde::Deserialize<'de> for Disk {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let saved = SavedDisk::deserialize(deserializer)?;
        let mut disk = Self {
            data: saved.data.into_owned(),
            tracks: saved.tracks,
            sides: saved.sides,
            sectors_per_track: saved.sectors_per_track,
            sector_size: saved.sector_size,
            first_sector_id: saved.first_sector_id,
            write_protected: saved.write_protected,
            dirty: saved.dirty,
            recorded: None,
        };
        if disk.sector_size == 0 && RecordedTracks::recognises(&disk.data) {
            let bytes = std::mem::take(&mut disk.data);
            disk.recorded = RecordedTracks::from_bytes(&bytes);
            if disk.recorded.is_none() {
                return Err(serde::de::Error::custom("damaged track lists"));
            }
        }
        Ok(disk)
    }
}

impl Disk {
    /// Build a disk from a flat sector dump. `data` must be at least
    /// `tracks * sides * sectors_per_track * sector_size` bytes; trailing bytes
    /// are ignored, a short buffer simply makes the missing sectors unreadable.
    #[must_use]
    pub fn new(
        data: Vec<u8>,
        tracks: usize,
        sides: usize,
        sectors_per_track: usize,
        sector_size: usize,
    ) -> Self {
        Self {
            data,
            tracks,
            sides,
            sectors_per_track,
            sector_size,
            first_sector_id: 1,
            write_protected: false,
            dirty: false,
            recorded: None,
        }
    }

    /// Build a disk from the sectors recorded on each track, in the order they
    /// pass the head. `tracks` holds track 0's sides, then track 1's, and so on.
    /// A track with no sectors is unformatted.
    ///
    /// Such a disk has no flat dump. [`data`](Self::data) is empty, and
    /// [`sectors_per_track`](Self::sectors_per_track) and
    /// [`sector_size`](Self::sector_size) are 0; read it with
    /// [`recorded_track`](Self::recorded_track).
    #[must_use]
    pub fn from_recorded_tracks(tracks: Vec<Vec<RecordedSector>>, sides: usize) -> Self {
        let sides = sides.max(1);
        let recorded = RecordedTracks::new(tracks);
        Self {
            tracks: recorded.len().div_ceil(sides),
            recorded: Some(recorded),
            ..Self::new(Vec::new(), 0, sides, 0, 0)
        }
    }

    /// The sectors recorded on a track, for a disk from
    /// [`from_recorded_tracks`](Self::from_recorded_tracks). `None` if the disk
    /// is a flat dump, or has no such track.
    #[must_use]
    pub fn recorded_track(&self, track: usize, side: usize) -> Option<&[RecordedSector]> {
        let index = self.track_index(track, side)?;
        self.recorded.as_ref()?.track(index)
    }

    /// Where a track comes in the image.
    fn track_index(&self, track: usize, side: usize) -> Option<usize> {
        (track < self.tracks && side < self.sides).then_some(track * self.sides + side)
    }

    /// Set the lowest sector ID used on a track (default 1).
    #[must_use]
    pub fn with_first_sector_id(mut self, id: u8) -> Self {
        self.first_sector_id = id;
        self
    }

    /// Mark the image read-only; Write Sector then reports write-protect.
    #[must_use]
    pub fn write_protected(mut self, protected: bool) -> Self {
        self.write_protected = protected;
        self
    }

    /// Number of sides.
    #[must_use]
    pub fn sides(&self) -> usize {
        self.sides
    }

    /// Sector size in bytes, or 0 if the tracks have their own.
    #[must_use]
    pub fn sector_size(&self) -> usize {
        self.sector_size
    }

    /// Tracks on each side.
    #[must_use]
    pub fn tracks(&self) -> usize {
        self.tracks
    }

    /// Number of sector slots on each track and side, or 0 if the tracks have
    /// their own.
    #[must_use]
    pub fn sectors_per_track(&self) -> usize {
        self.sectors_per_track
    }

    /// The lowest sector ID on each track and side.
    #[must_use]
    pub fn first_sector_id(&self) -> u8 {
        self.first_sector_id
    }

    /// Whether the image is read-only.
    #[must_use]
    pub fn is_write_protected(&self) -> bool {
        self.write_protected
    }

    /// Whether a Write Sector has modified the image since the last
    /// [`take_dirty`](Self::take_dirty); useful for write-back to a file.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Clear and return the dirty flag.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::replace(&mut self.dirty, false)
    }

    /// The backing bytes (for write-back to a file). Empty for a disk from
    /// [`from_recorded_tracks`](Self::from_recorded_tracks), whose sectors don't
    /// fit a flat dump.
    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Byte offset of (track, side, sector-id) in the flat dump, or `None` when
    /// the address is outside the geometry or the buffer is too short.
    fn offset(&self, track: usize, side: usize, sector_id: u8) -> Option<usize> {
        let track_index = self.track_index(track, side)?;
        if sector_id < self.first_sector_id {
            return None;
        }
        let sector_index = usize::from(sector_id - self.first_sector_id);
        if sector_index >= self.sectors_per_track {
            return None;
        }
        let off = (track_index * self.sectors_per_track + sector_index) * self.sector_size;
        (off + self.sector_size <= self.data.len()).then_some(off)
    }
}

/// Map a sector size in bytes to the WD177x ID-field length code.
fn sector_size_code(size: usize) -> u8 {
    match size {
        128 => 0,
        256 => 1,
        1024 => 3,
        _ => 2, // 512 — the common default; also the fallback for odd sizes
    }
}

// ---------------------------------------------------------------------------
// Command engine
// ---------------------------------------------------------------------------

/// What the active command is doing once it settles, so [`tick`](Wd1770::tick)
/// knows how to finish it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
enum Pending {
    /// No data phase: settle to an idle Type-I status. An idle chip stays here
    /// while its status has the Type I meanings.
    #[default]
    TypeI,
    /// Raise DRQ and stream `buf` to the host (Read Sector / Read Address).
    Read,
    /// Raise DRQ and accept `buf.capacity()` bytes from the host (Write Sector).
    Write,
    /// Settle reporting record-not-found.
    RecordNotFound,
    /// Settle reporting write-protect.
    WriteProtect,
    /// Raise DRQ and take a turn's worth of bytes from the host (Write Track).
    /// `buf` holds them as sent, and `pos` counts the bytes they make on the disk.
    WriteTrack,
    /// Settle reporting a seek error.
    SeekError,
    /// No data phase: settle to an idle Type II/III status. An idle chip stays
    /// here while its status has those meanings, until the next command.
    ///
    /// Last, so that the others keep their numbers in saved states. A state saved
    /// before this existed has [`TypeI`](Self::TypeI) here after any command.
    Transferred,
}

/// How long the chip takes over the motor and the head, for
/// [`Wd1770::set_head_timing`]. Figures are from Western Digital's *WD177X-00
/// Floppy Disk Formatter/Controller* data sheet.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct HeadTiming {
    /// Host cycles in a millisecond: 8,000 for a host ticking at 8 MHz.
    cycles_per_ms: u32,
    /// Milliseconds a step takes, by the command's `r1 r0` bits.
    step_ms: [u32; 4],
    /// Milliseconds the head takes to settle.
    settle_ms: u32,
}

/// Bytes Read Address gives: an ID field and its CRC. No sector is so short.
const ID_FIELD_BYTES: usize = 6;

/// One turn of the disk at 300 RPM.
const REVOLUTION_MS: u32 = 200;
/// Turns the chip waits for a stopped motor to come up to speed.
const SPIN_UP_REVOLUTIONS: u32 = 6;
/// Turns the chip looks for a sector before it reports Record Not Found.
const SEARCH_REVOLUTIONS: u32 = 5;

/// Bytes that pass between the start of a sector's header and its data: the ID
/// field (10), and the gap, sync and data address mark after it (38).
const HEADER_BYTES: u32 = 48;
/// Microseconds a double-density byte takes to pass.
const BYTE_US: u32 = 32;

impl HeadTiming {
    /// Host cycles in a turn of the disk.
    fn revolution_cycles(self) -> u32 {
        REVOLUTION_MS * self.cycles_per_ms
    }

    /// Host cycles a sector's header takes to pass.
    fn header_cycles(self) -> u32 {
        self.cycles_per_ms * (HEADER_BYTES * BYTE_US) / 1000
    }

    /// The WD1770: steps of 6, 12, 20 or 30 ms, and 30 ms to settle.
    #[must_use]
    pub fn wd1770(cycles_per_ms: u32) -> Self {
        Self {
            cycles_per_ms,
            step_ms: [6, 12, 20, 30],
            settle_ms: 30,
        }
    }

    /// The WD1772: steps of 6, 12, 2 or 3 ms, and 15 ms to settle.
    #[must_use]
    pub fn wd1772(cycles_per_ms: u32) -> Self {
        Self {
            cycles_per_ms,
            step_ms: [6, 12, 2, 3],
            settle_ms: 15,
        }
    }
}

/// Western Digital WD1770 floppy disk controller.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Wd1770 {
    // Software-visible registers.
    status: u8,
    track: u8,
    sector: u8,
    data: u8,

    // Physical state.
    /// Head position; the track *register* can differ mid-seek or after a Step
    /// without update.
    head_track: u8,
    /// Last step direction: `true` = inward (towards higher track numbers).
    step_in: bool,
    side: u8,
    drive: usize,
    disks: [Option<Disk>; 4],

    // Pins.
    intrq: bool,
    drq: bool,

    // Active-command bookkeeping.
    busy_cycles: u32,
    pending: Pending,
    /// Whether the settled command keeps `BUSY` and enters a data phase.
    multi: bool,
    /// Transfer buffer (Read: bytes to hand out; Write: bytes accepted so far).
    buf: Vec<u8>,
    pos: usize,
    /// Sector being read/written for the data phase (for multi-sector advance).
    xfer_sector: u8,

    // Idle index-pulse synthesis. With a motor-off delay set, each command
    // restarts this count, so it is also how long the chip has been idle.
    index_counter: u32,

    /// Idle host cycles before the motor stops, as set by
    /// [`set_motor_off_cycles`](Wd1770::set_motor_off_cycles). Not saved: the
    /// host sets it again after a restore.
    #[serde(skip)]
    motor_off_cycles: u32,

    /// Motor and head times, as set by
    /// [`set_head_timing`](Wd1770::set_head_timing). Not saved, like the
    /// motor-off delay.
    #[serde(skip)]
    head_timing: Option<HeadTiming>,
    /// Whether a one-sided disk is in a drive with one head, as set by
    /// [`set_one_headed_drives`](Wd1770::set_one_headed_drives). Not saved.
    #[serde(skip)]
    one_headed_drives: bool,
    /// While a Type I command waits for the motor, the `busy_cycles` that will
    /// be left once it is up to speed. Not saved.
    #[serde(skip)]
    spin_up_until: Option<u32>,
    /// With head timing set, host cycles since the disk's index hole last
    /// passed. Not saved.
    #[serde(skip)]
    disk_position: u32,

    /// Host cycles between data bytes, as set by
    /// [`set_byte_cycles`](Wd1770::set_byte_cycles). Zero hands the next byte
    /// over the moment the last is taken, which polling hosts are happy with.
    byte_cycles: u32,
    /// Host cycles until the next byte's DRQ, during a paced data phase.
    drq_countdown: u32,
}

impl Default for Wd1770 {
    fn default() -> Self {
        Self {
            status: 0,
            track: 0,
            sector: 1,
            data: 0,
            head_track: 0,
            step_in: true,
            side: 0,
            drive: 0,
            disks: [None, None, None, None],
            intrq: false,
            drq: false,
            busy_cycles: 0,
            pending: Pending::TypeI,
            multi: false,
            buf: Vec::new(),
            pos: 0,
            xfer_sector: 1,
            index_counter: 0,
            motor_off_cycles: 0,
            head_timing: None,
            one_headed_drives: false,
            spin_up_until: None,
            disk_position: 0,
            byte_cycles: 0,
            drq_countdown: 0,
        }
    }
}

impl Wd1770 {
    /// Create a controller with no disks inserted.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Pace the data phase: after the host reads or writes the data register,
    /// `DRQ` drops and rises again `cycles` host cycles later, when the next
    /// byte has passed under the head. A WD1770 moves a byte every 64 µs in
    /// single density and every 32 µs in double, so a host ticking the chip
    /// at 2 MHz passes 128 or 64.
    ///
    /// A host that services the chip from an edge-triggered interrupt needs
    /// this, as the BBC Micro's NMI does: with `DRQ` held high there is no
    /// second edge. Zero, the default, keeps `DRQ` high while bytes remain.
    pub fn set_byte_cycles(&mut self, cycles: u32) {
        self.byte_cycles = cycles;
    }

    /// Stop the motor after `cycles` idle host cycles: Motor On, status bit 7,
    /// then clears and the index pulses stop until the next command. The chip
    /// does this after 9 revolutions with no command (Western Digital WD177X-00
    /// data sheet), which is 1.8 seconds at 300 RPM.
    ///
    /// The count assumes a drive stays selected. A real chip counts index
    /// pulses, so with no drive selected its motor keeps running.
    ///
    /// Zero, the default, leaves the motor on. The setting is not saved, so set
    /// it again after restoring a controller.
    pub fn set_motor_off_cycles(&mut self, cycles: u32) {
        self.motor_off_cycles = cycles;
    }

    /// Make commands take the time a real drive does over the motor and head.
    ///
    /// - A command that finds the motor stopped waits six turns for it, unless
    ///   its `h` bit says not to. The Type I status then shows Spin-up, bit 5.
    /// - During that wait a Type I command gives way to another. The data sheet
    ///   says only that a busy chip ignores commands, but the loader of
    ///   Phalanx's *Overdrive* (Atari ST, 1989) depends on it: with the motor
    ///   stopped it sends Restore, then Seek 0.1 ms later.
    /// - Restore, Seek and Step take one step time for each track crossed.
    /// - A Type I command with `V` set settles the head, then waits for a
    ///   sector header to pass. The headers are spread evenly round the disk,
    ///   which turns all the time; [`set_disk_position`](Self::set_disk_position)
    ///   says where it is. On a flat dump the check always passes, and without a
    ///   disk it is skipped.
    /// - A Type II or III command with `E` set settles the head first.
    /// - A sector's data follows its header, 1.5 ms after the search starts at
    ///   the soonest. The wait for the header to come round is not modelled.
    /// - An empty drive gives no index pulses, as the pulse comes from the hole
    ///   in a disk. Commands still finish, though a real chip would wait for
    ///   ever on a spin-up that counts six of them.
    /// - A sector that is not on the track takes five turns to report. That
    ///   includes the one after the last in a multiple-sector command, which
    ///   leaves the host time to end the command with Force Interrupt.
    ///
    /// The registers and head take their new values when the command starts, so
    /// a Force Interrupt part-way through a seek finds it complete.
    ///
    /// Without this, the default, every command settles after a short fixed
    /// time. The setting is not saved, so set it again after restoring a
    /// controller.
    pub fn set_head_timing(&mut self, timing: HeadTiming) {
        self.head_timing = Some(timing);
    }

    /// Treat a drive holding a one-sided disk as one with a single head, which
    /// ignores the side-select line: whichever side is selected, it reads and
    /// writes the only one there is. A disk with two sides isn't affected.
    ///
    /// Without this, the default, a one-sided disk has nothing on side 1. The
    /// setting is not saved, so set it again after restoring a controller.
    pub fn set_one_headed_drives(&mut self, one_headed: bool) {
        self.one_headed_drives = one_headed;
    }

    /// The side of the disk that is under the selected head.
    fn head(&self) -> usize {
        let one_sided = self.disks[self.drive]
            .as_ref()
            .is_some_and(|disk| disk.sides == 1);
        if self.one_headed_drives && one_sided {
            0
        } else {
            usize::from(self.side)
        }
    }

    /// Put the disk where it is after turning for `cycles` host cycles. The
    /// position is not saved. A host that wants a restored machine to carry on
    /// exactly passes the cycles it has run since power-on.
    pub fn set_disk_position(&mut self, cycles: u64) {
        if let Some(timing) = self.head_timing {
            self.disk_position = (cycles % u64::from(timing.revolution_cycles())) as u32;
        }
    }

    /// Host cycles before the command `cmd` finishes or starts moving data.
    /// `motor_on` and `tracks`, how far the head has to go, are as the command
    /// found them. `held` is how long an earlier command's spin-up holds it.
    fn command_cycles(&self, cmd: u8, motor_on: bool, tracks: u8, held: u32) -> u32 {
        let Some(timing) = self.head_timing else {
            return COMMAND_CYCLES;
        };
        let mut ms = 0;
        if !motor_on && cmd & 0x08 == 0 {
            ms += SPIN_UP_REVOLUTIONS * REVOLUTION_MS;
        }
        let settle = cmd & 0x04 != 0;
        if settle {
            ms += timing.settle_ms;
        }
        if cmd & 0x80 == 0 {
            ms += u32::from(tracks) * timing.step_ms[usize::from(cmd & 0x03)];
            if let Some(disk) = self.disks[self.drive].as_ref().filter(|_| settle) {
                let head_ready = COMMAND_CYCLES + ms * timing.cycles_per_ms;
                let turn = timing.revolution_cycles();
                let sectors = disk.sectors_per_track.max(1) as u32;
                let spacing = turn / sectors;
                let position = (self.disk_position + held + head_ready) % turn;
                let next = position / spacing + 1;
                // The first header comes round again after the last one.
                let header = if next < sectors { next * spacing } else { turn };
                return head_ready + header - position;
            }
        }
        if self.pending == Pending::RecordNotFound {
            ms += SEARCH_REVOLUTIONS * REVOLUTION_MS;
        }
        let header = if matches!(cmd & 0xE0, 0x80 | 0xA0) {
            timing.header_cycles()
        } else {
            0
        };
        COMMAND_CYCLES + ms * timing.cycles_per_ms + header
    }

    /// Host cycles before a multiple-sector command moves its next sector.
    fn next_sector_cycles(&self) -> u32 {
        COMMAND_CYCLES + self.head_timing.map_or(0, HeadTiming::header_cycles)
    }

    /// With head timing set, a multiple-sector command that has passed the last
    /// sector looks for `next` like any other, and ends in Record Not Found
    /// unless the host stops it first with Force Interrupt. Returns whether it
    /// is looking. Without head timing the command ends at once, cleanly.
    fn search_past_last_sector(&mut self, next: u8) -> bool {
        let Some(timing) = self.head_timing else {
            return false;
        };
        self.xfer_sector = next;
        self.sector = next;
        self.drq = false;
        self.status = ST_MOTOR_ON | ST_BUSY;
        self.pending = Pending::RecordNotFound;
        self.busy_cycles = SEARCH_REVOLUTIONS * REVOLUTION_MS * timing.cycles_per_ms;
        true
    }

    /// Drop `DRQ` until the next byte arrives, when the data phase is paced.
    fn await_next_byte(&mut self) {
        if self.byte_cycles > 0 {
            self.drq = false;
            self.status &= !ST_DRQ;
            self.drq_countdown = self.byte_cycles;
        }
    }

    /// After the last data byte of a paced phase, pass the two CRC bytes
    /// before finishing. `INTRQ` then rises after `DRQ` has fallen, so a host
    /// on an edge-triggered interrupt sees it. Returns whether it is waiting.
    fn await_crc(&mut self) -> bool {
        if self.byte_cycles == 0 {
            return false;
        }
        self.drq = false;
        self.status &= !ST_DRQ;
        self.drq_countdown = 2 * self.byte_cycles;
        true
    }

    /// Reset the controller and issue Restore ($03), as used by the BBC
    /// B+ and Master drive latches. The mounted disks and drive and side
    /// selection survive reset. Restore then moves the selected head.
    ///
    /// The [WD177X-00 datasheet] specifies that a low MR pulse resets the
    /// controller and initializes Status. Its release behavior, including
    /// whether the chip issues Restore, needs hardware evidence.
    ///
    /// [WD177X-00 datasheet]: http://www.zimmers.net/anonftp/pub/cbm/documents/chipdata/wd177x/
    pub fn reset(&mut self) {
        let disks = std::mem::take(&mut self.disks);
        let (drive, side, head_track) = (self.drive, self.side, self.head_track);
        *self = Self {
            disks,
            drive,
            side,
            head_track,
            byte_cycles: self.byte_cycles,
            motor_off_cycles: self.motor_off_cycles,
            head_timing: self.head_timing,
            one_headed_drives: self.one_headed_drives,
            ..Self::default()
        };
        self.command(0x03);
    }

    // -- Media --

    /// Insert a disk into a drive (0-3). A higher index is ignored.
    pub fn insert_disk(&mut self, drive: usize, disk: Disk) {
        if let Some(slot) = self.disks.get_mut(drive) {
            *slot = Some(disk);
        }
    }

    /// Remove and return the disk in a drive, if any.
    pub fn eject_disk(&mut self, drive: usize) -> Option<Disk> {
        self.disks.get_mut(drive).and_then(Option::take)
    }

    /// Borrow the disk in a drive (for write-back inspection).
    #[must_use]
    pub fn disk(&self, drive: usize) -> Option<&Disk> {
        self.disks.get(drive).and_then(Option::as_ref)
    }

    /// Mutably borrow the disk in a drive.
    pub fn disk_mut(&mut self, drive: usize) -> Option<&mut Disk> {
        self.disks.get_mut(drive).and_then(Option::as_mut)
    }

    // -- External glue (host decodes its own drive-select latch) --

    /// Select the active drive (0-3). The host decodes its own latch; on the
    /// Einstein the `$23` write picks the drive in bits 0-3.
    pub fn set_drive(&mut self, drive: usize) {
        if drive < self.disks.len() {
            self.drive = drive;
        }
    }

    /// The active drive (0-3).
    #[must_use]
    pub fn drive(&self) -> usize {
        self.drive
    }

    /// Put the head over `track` without a command, and without touching the
    /// track register or the status.
    ///
    /// The controller keeps one head position for all its drives, so a head
    /// seems to move with whichever drive is selected. Each real drive has its
    /// own, which stays put while another drive steps, and software that
    /// remembers each drive's track may not seek when it comes back to one. A
    /// host with more than one drive can keep [`head_track`](Self::head_track)
    /// for the drive it leaves, and give back the one for the drive it selects.
    pub fn set_head_track(&mut self, track: u8) {
        self.head_track = track;
    }

    /// Select the active side (0 or 1). On the Einstein this is `$23` bit 4.
    pub fn set_side(&mut self, side: u8) {
        self.side = u8::from(side != 0);
    }

    /// Take the master-reset pin (`MR`) low. Any command stops, the status
    /// register clears, the sector register returns to 1, and `INTRQ` and
    /// `DRQ` fall. The track register, the head's position, the disks and the
    /// selected drive and side are untouched.
    ///
    /// This operation clears the controller without scheduling Restore.
    /// The Electron Plus 3 drive latch keeps track of the held-low level
    /// and gates register writes. See [`reset`](Self::reset) for the model
    /// that explicitly schedules Restore and the limit of the datasheet
    /// evidence.
    pub fn master_reset(&mut self) {
        self.status = 0;
        self.sector = 1;
        self.intrq = false;
        self.drq = false;
        self.busy_cycles = 0;
        self.pending = Pending::TypeI;
        self.multi = false;
        self.buf.clear();
        self.pos = 0;
        self.drq_countdown = 0;
    }

    // -- Pins --

    /// Interrupt request — asserted at command completion, cleared by reading
    /// the status register or loading a new command.
    #[must_use]
    pub fn intrq(&self) -> bool {
        self.intrq
    }

    /// Data request — asserted while a byte is waiting (read) or expected
    /// (write).
    #[must_use]
    pub fn drq(&self) -> bool {
        self.drq
    }

    // -- Observation (debug / MCP) --

    /// Current status register without the side effects of a port read.
    #[must_use]
    pub fn peek_status(&self) -> u8 {
        self.status
    }

    /// Track register.
    #[must_use]
    pub fn track_register(&self) -> u8 {
        self.track
    }

    /// Physical head position.
    #[must_use]
    pub fn head_track(&self) -> u8 {
        self.head_track
    }

    // -- Register interface (ports $18-$1B on the Einstein) --

    /// Read a controller register: 0 = status, 1 = track, 2 = sector, 3 = data.
    pub fn read(&mut self, reg: u8) -> u8 {
        match reg & 0x03 {
            0 => {
                // Reading status clears INTRQ.
                self.intrq = false;
                self.status
            }
            1 => self.track,
            2 => self.sector,
            3 => self.read_data(),
            _ => unreachable!(),
        }
    }

    /// Write a controller register: 0 = command, 1 = track, 2 = sector,
    /// 3 = data.
    pub fn write(&mut self, reg: u8, value: u8) {
        match reg & 0x03 {
            0 => self.command(value),
            1 => self.track = value,
            2 => self.sector = value,
            3 => self.write_data(value),
            _ => unreachable!(),
        }
    }

    fn read_data(&mut self) -> u8 {
        if self.pending == Pending::Read && self.drq && self.pos < self.buf.len() {
            self.data = self.buf[self.pos];
            self.pos += 1;
            if self.pos < self.buf.len() {
                self.await_next_byte();
            } else if !self.await_crc() {
                self.drq = false;
                self.finish_read_phase();
            }
        }
        self.data
    }

    fn write_data(&mut self, value: u8) {
        self.data = value;
        if self.pending == Pending::WriteTrack && self.drq {
            self.write_track_byte(value);
        }
        if self.pending == Pending::Write && self.drq && self.pos < self.buf.len() {
            self.buf[self.pos] = value;
            self.pos += 1;
            if self.pos < self.buf.len() {
                self.await_next_byte();
            } else if !self.await_crc() {
                self.drq = false;
                self.commit_write_phase();
            }
        }
    }

    // -- Command decode (matches MAME wd_fdc command table) --

    fn command(&mut self, cmd: u8) {
        // Force Interrupt is accepted at any time; every other command is
        // ignored while one is BUSY.
        if cmd & 0xF0 == 0xD0 {
            self.force_interrupt(cmd);
            return;
        }
        let mut spin_up_left = 0;
        if self.status & ST_BUSY != 0 {
            match self.spin_up_until {
                Some(end) if cmd & 0x80 == 0 && self.busy_cycles > end => {
                    spin_up_left = self.busy_cycles - end;
                }
                _ => return,
            }
        }

        if self.motor_off_cycles > 0 {
            self.index_counter = 0;
        }

        let motor_on = self.status & ST_MOTOR_ON != 0;
        let tracks = match cmd & 0xF0 {
            0x00 => self.head_track,
            0x10 => self.head_track.abs_diff(self.data),
            _ => 1,
        };

        // Loading a command clears INTRQ.
        self.intrq = false;
        self.drq = false;
        self.buf.clear();
        self.pos = 0;
        self.multi = false;

        match cmd & 0xF0 {
            0x00 => self.start_restore(cmd),
            0x10 => self.start_seek(cmd),
            0x20 | 0x30 => self.start_step(cmd, None),
            0x40 | 0x50 => self.start_step(cmd, Some(true)),
            0x60 | 0x70 => self.start_step(cmd, Some(false)),
            0x80 | 0x90 => self.start_read_sector(cmd),
            0xA0 | 0xB0 => self.start_write_sector(cmd),
            0xC0 => self.start_read_address(),
            0xE0 => self.start_read_track(),
            0xF0 => self.start_write_track(),
            _ => unreachable!(),
        }
        if cmd & 0x84 == 0x04 && self.track_is_elsewhere() {
            self.pending = Pending::SeekError;
        }
        // Spin-up is a whole number of turns, so it leaves the disk in place.
        let after_spin_up = self.command_cycles(cmd, true, tracks, spin_up_left);
        if !motor_on {
            spin_up_left = self.command_cycles(cmd, false, tracks, 0) - after_spin_up;
        }
        self.busy_cycles = after_spin_up + spin_up_left;
        self.spin_up_until = (spin_up_left > 0 && cmd & 0x80 == 0).then_some(after_spin_up);
    }

    // -- Type I: head movement --

    fn begin_type_i(&mut self, pending: Pending) {
        self.busy_cycles = COMMAND_CYCLES;
        self.status = ST_MOTOR_ON | ST_BUSY;
        self.pending = pending;
    }

    fn start_restore(&mut self, _cmd: u8) {
        self.head_track = 0;
        self.track = 0;
        self.begin_type_i(Pending::TypeI);
    }

    fn start_seek(&mut self, cmd: u8) {
        // Seek to the track held in the data register.
        let target = self.data;
        self.step_in = target >= self.head_track;
        self.head_track = target;
        if cmd & 0x10 != 0 {
            self.track = self.head_track;
        } else {
            // SEEK always updates the track register (it is the whole point);
            // the u bit only differentiates the STEP variants. Keep the
            // register in step with the head.
            self.track = self.head_track;
        }
        self.begin_type_i(Pending::TypeI);
    }

    fn start_step(&mut self, cmd: u8, dir_in: Option<bool>) {
        if let Some(dir) = dir_in {
            self.step_in = dir;
        }
        if self.step_in {
            self.head_track = self.head_track.saturating_add(1);
        } else {
            self.head_track = self.head_track.saturating_sub(1);
        }
        // Bit 4 (u) = update the track register to follow the head.
        if cmd & 0x10 != 0 {
            self.track = self.head_track;
        }
        self.begin_type_i(Pending::TypeI);
    }

    // -- Type II: sector transfer --

    fn start_read_sector(&mut self, cmd: u8) {
        self.multi = cmd & 0x10 != 0;
        self.xfer_sector = self.sector;
        self.busy_cycles = COMMAND_CYCLES;
        self.status = ST_MOTOR_ON | ST_BUSY;

        match self.fetch_sector(self.xfer_sector) {
            Some(bytes) => {
                self.buf = bytes;
                self.pos = 0;
                self.pending = Pending::Read;
            }
            None => self.pending = Pending::RecordNotFound,
        }
    }

    fn start_write_sector(&mut self, cmd: u8) {
        self.multi = cmd & 0x10 != 0;
        self.xfer_sector = self.sector;
        self.busy_cycles = COMMAND_CYCLES;
        self.status = ST_MOTOR_ON | ST_BUSY;

        let protected = self.disks[self.drive]
            .as_ref()
            .is_some_and(|d| d.write_protected);

        if protected {
            self.pending = Pending::WriteProtect;
            return;
        }
        if let Some(recorded) = self.recorded_mut() {
            recorded.writes_deleted = cmd & 0x01 != 0;
        }
        match self.find_sector_to_write(self.xfer_sector) {
            Some(size) => {
                self.buf = vec![0u8; size];
                self.pos = 0;
                self.pending = Pending::Write;
            }
            None => self.pending = Pending::RecordNotFound,
        }
    }

    // -- Type III --

    fn start_read_address(&mut self) {
        self.busy_cycles = COMMAND_CYCLES;
        self.status = ST_MOTOR_ON | ST_BUSY;

        if self.is_recorded() {
            let Some(sector) = self.find_recorded(|_| true) else {
                self.pending = Pending::RecordNotFound;
                return;
            };
            let [id_track, id_side, id_sector, size_code] = sector.id();
            let mut crc = id_field_crc(id_track, id_side, id_sector, size_code);
            if sector.has_id_crc_error() {
                crc = !crc;
            }
            self.buf = vec![
                id_track,
                id_side,
                id_sector,
                size_code,
                (crc >> 8) as u8,
                (crc & 0xFF) as u8,
            ];
            self.pos = 0;
            self.pending = Pending::Read;
            self.sector = id_track;
        } else if let Some(disk) = self.disks[self.drive].as_ref() {
            // Report the first ID field on the current track: the head's track
            // number, the selected side, the lowest sector ID, the size code,
            // and a real CRC over the ID address mark + fields.
            let id_track = self.head_track;
            let id_side = self.head() as u8;
            let id_sector = disk.first_sector_id;
            let size_code = sector_size_code(disk.sector_size);
            let crc = id_field_crc(id_track, id_side, id_sector, size_code);
            self.buf = vec![
                id_track,
                id_side,
                id_sector,
                size_code,
                (crc >> 8) as u8,
                (crc & 0xFF) as u8,
            ];
            self.pos = 0;
            self.pending = Pending::Read;
            // Per the datasheet, Read Address loads the ID's track number into
            // the sector register.
            self.sector = id_track;
        } else {
            self.pending = Pending::RecordNotFound;
        }
    }

    fn start_read_track(&mut self) {
        // Raw-track read is not bit-cell modelled; accept and settle cleanly.
        self.busy_cycles = COMMAND_CYCLES;
        self.status = ST_MOTOR_ON | ST_BUSY;
        self.pending = Pending::Transferred;
    }

    fn start_write_track(&mut self) {
        self.busy_cycles = COMMAND_CYCLES;
        self.status = ST_MOTOR_ON | ST_BUSY;
        self.pending = match &self.disks[self.drive] {
            Some(disk) if disk.write_protected => Pending::WriteProtect,
            Some(_) => Pending::WriteTrack,
            None => Pending::Transferred,
        };
    }

    /// Host cycles Write Track waits for a byte before it gives up: one turn.
    fn track_wait_cycles(&self) -> u32 {
        if self.byte_cycles > 0 {
            TRACK_BYTES as u32 * self.byte_cycles
        } else {
            INDEX_PERIOD
        }
    }

    fn write_track_byte(&mut self, value: u8) {
        self.buf.push(value);
        // $F7 writes the two bytes of a CRC.
        self.pos += if value == 0xF7 { 2 } else { 1 };
        // Every double-density sector needs $F5, so a track without one by
        // half-way is in single density, and full.
        let full =
            self.pos >= TRACK_BYTES || (self.pos >= TRACK_BYTES / 2 && !self.buf.contains(&0xF5));
        if full {
            self.finish_write_track(0);
        } else {
            self.busy_cycles = self.track_wait_cycles();
            self.await_next_byte();
        }
    }

    fn finish_write_track(&mut self, error: u8) {
        self.store_track();
        self.busy_cycles = 0;
        self.drq = false;
        self.status = ST_MOTOR_ON | error;
        self.pending = Pending::Transferred;
        self.intrq = true;
    }

    /// Put the sectors in the bytes Write Track has received onto the disk.
    fn store_track(&mut self) {
        let (track, side) = (self.head_track, self.head());
        let bytes = std::mem::take(&mut self.buf);
        let written = std::mem::take(&mut self.pos);
        let Some(disk) = self.disks[self.drive].as_mut() else {
            return;
        };
        if let Some(index) = disk.track_index(usize::from(track), side)
            && let Some(recorded) = &mut disk.recorded
        {
            let turn = if bytes.contains(&0xF5) {
                TRACK_BYTES
            } else {
                TRACK_BYTES / 2
            };
            let sectors = track_sectors(&bytes)
                .into_iter()
                .filter_map(|laid_out| {
                    let sector = RecordedSector::new(laid_out.header, laid_out.data.to_vec())?;
                    Some(
                        sector
                            .with_deleted_mark(laid_out.deleted)
                            .with_id_crc_error(!laid_out.header_crc)
                            .with_data_crc_error(!laid_out.data_crc),
                    )
                })
                .collect();
            disk.dirty |= written > 0 && recorded.format(index, sectors, written, turn);
            return;
        }
        for LaidOutSector { header, data, .. } in track_sectors(&bytes) {
            if header[0] == track
                && data.len() == disk.sector_size
                && let Some(off) = disk.offset(usize::from(track), side, header[2])
            {
                disk.data[off..off + data.len()].copy_from_slice(data);
                disk.dirty = true;
            }
        }
    }

    // -- Type IV --

    fn force_interrupt(&mut self, _cmd: u8) {
        if self.pending == Pending::WriteTrack {
            // What has been written so far is on the disk.
            self.store_track();
        }
        let transferring = self.status & ST_BUSY != 0
            && !matches!(self.pending, Pending::TypeI | Pending::SeekError);
        self.busy_cycles = 0;
        self.drq = false;
        self.buf.clear();
        self.pos = 0;
        self.multi = false;
        self.intrq = true;
        if transferring {
            // The status is still the stopped command's.
            self.status &= !(ST_BUSY | ST_DRQ);
            self.pending = Pending::Transferred;
            return;
        }
        self.pending = Pending::TypeI;
        // Settle to an idle Type-I status, with Track-0 if applicable. The
        // command does not start a motor that has stopped.
        let stopped = self.motor_off_cycles > 0 && self.status & ST_MOTOR_ON == 0;
        self.status = if stopped { 0 } else { ST_MOTOR_ON };
        if !stopped && self.head_timing.is_some() {
            self.status |= ST_SPIN_UP;
        }
        if self.head_track == 0 {
            self.status |= ST_TRACK0;
        }
    }

    // -- Helpers --

    /// The selected drive's disk, if it holds each track's own sectors.
    fn recorded(&self) -> Option<&RecordedTracks> {
        self.disks[self.drive].as_ref()?.recorded.as_ref()
    }

    fn recorded_mut(&mut self) -> Option<&mut RecordedTracks> {
        self.disks[self.drive].as_mut()?.recorded.as_mut()
    }

    fn is_recorded(&self) -> bool {
        self.recorded().is_some()
    }

    /// Where the track under the head comes in the image.
    fn track_under_head(&self) -> Option<usize> {
        self.disks[self.drive]
            .as_ref()?
            .track_index(usize::from(self.head_track), self.head())
    }

    /// The next recorded sector to pass the head that `wanted` accepts.
    fn find_recorded(
        &mut self,
        wanted: impl Fn(&RecordedSector) -> bool,
    ) -> Option<&RecordedSector> {
        let track = self.track_under_head()?;
        self.recorded_mut()?.find(track, wanted)
    }

    /// The recorded sector that `sector` and the track register ask for.
    fn find_recorded_sector(&mut self, sector: u8) -> Option<&RecordedSector> {
        let track = self.track;
        self.find_recorded(|recorded| {
            let id = recorded.id();
            id[0] == track && id[2] == sector && !recorded.has_id_crc_error()
        })
    }

    /// The recorded sector the head last stopped at.
    fn current_recorded(&self) -> Option<&RecordedSector> {
        self.recorded()?.current(self.track_under_head()?)
    }

    /// The recorded sectors under the head.
    fn recorded_under_head(&self) -> &[RecordedSector] {
        self.track_under_head()
            .and_then(|track| self.recorded()?.track(track))
            .unwrap_or_default()
    }

    /// Whether a disk with recorded IDs has none here that the verify of a Type
    /// I command accepts.
    fn track_is_elsewhere(&self) -> bool {
        self.is_recorded()
            && !self
                .recorded_under_head()
                .iter()
                .any(|sector| sector.id()[0] == self.track && !sector.has_id_crc_error())
    }

    /// CRC Error, if a search of the whole track passed an ID with a bad CRC.
    fn id_crc_status(&self) -> u8 {
        let passed = self
            .recorded_under_head()
            .iter()
            .any(RecordedSector::has_id_crc_error);
        if passed { ST_CRC_ERROR } else { 0 }
    }

    /// Find a sector to write, and return its size.
    fn find_sector_to_write(&mut self, sector: u8) -> Option<usize> {
        if self.is_recorded() {
            return Some(self.find_recorded_sector(sector)?.data().len());
        }
        let disk = self.disks[self.drive].as_ref()?;
        disk.offset(self.head_track as usize, self.head(), sector)?;
        Some(disk.sector_size)
    }

    fn fetch_sector(&mut self, sector: u8) -> Option<Vec<u8>> {
        if self.is_recorded() {
            return Some(self.find_recorded_sector(sector)?.data().to_vec());
        }
        let disk = self.disks[self.drive].as_ref()?;
        let off = disk.offset(self.head_track as usize, self.head(), sector)?;
        Some(disk.data[off..off + disk.sector_size].to_vec())
    }

    /// What the status says of the sector or ID field just read.
    fn read_result(&self) -> u8 {
        let Some(sector) = self.current_recorded() else {
            return 0;
        };
        let mut result = 0;
        if self.buf.len() == ID_FIELD_BYTES {
            if sector.has_id_crc_error() {
                result |= ST_CRC_ERROR;
            }
        } else {
            if sector.has_data_crc_error() {
                result |= ST_CRC_ERROR;
            }
            if sector.is_deleted() {
                result |= ST_RECORD_TYPE;
            }
        }
        result
    }

    /// Called when a read data phase drains; advances to the next sector for a
    /// multi-sector read or settles the command.
    fn finish_read_phase(&mut self) {
        let result = self.read_result();
        if self.multi && result & ST_CRC_ERROR == 0 {
            let next = self.xfer_sector.wrapping_add(1);
            if let Some(bytes) = self.fetch_sector(next) {
                self.xfer_sector = next;
                self.sector = next;
                self.buf = bytes;
                self.pos = 0;
                // Re-enter the data phase: keep BUSY, DRQ re-raised by tick.
                self.busy_cycles = self.next_sector_cycles();
                self.status = ST_MOTOR_ON | ST_BUSY;
                self.pending = Pending::Read;
                return;
            }
            if self.search_past_last_sector(next) {
                return;
            }
        }
        self.status = ST_MOTOR_ON | result;
        self.pending = Pending::Transferred;
        self.intrq = true;
    }

    /// Called when a write data phase fills; commits the buffer to the image and
    /// advances or settles.
    fn commit_write_phase(&mut self) {
        let (track, side, sector) = (self.head_track as usize, self.head(), self.xfer_sector);
        if let Some(disk) = self.disks[self.drive].as_mut() {
            if let Some(off) = disk.offset(track, side, sector) {
                disk.data[off..off + disk.sector_size].copy_from_slice(&self.buf);
                disk.dirty = true;
            } else if let Some(index) = disk.track_index(track, side)
                && let Some(recorded) = &mut disk.recorded
            {
                disk.dirty |= recorded.write_current(index, sector, &self.buf);
            }
        }
        if self.multi {
            let next = sector.wrapping_add(1);
            if let Some(size) = self.find_sector_to_write(next) {
                self.xfer_sector = next;
                self.sector = next;
                self.buf = vec![0; size];
                self.pos = 0;
                self.busy_cycles = self.next_sector_cycles();
                self.status = ST_MOTOR_ON | ST_BUSY;
                self.pending = Pending::Write;
                return;
            }
            if self.search_past_last_sector(next) {
                return;
            }
        }
        self.status = ST_MOTOR_ON;
        self.pending = Pending::Transferred;
        self.intrq = true;
    }

    // -- Timing --

    /// Advance one host cycle. Counts down the active command and synthesises
    /// the idle index pulse.
    pub fn tick(&mut self) {
        if let Some(timing) = self.head_timing {
            self.disk_position = (self.disk_position + 1) % timing.revolution_cycles();
        }
        if self.drq_countdown > 0 {
            self.drq_countdown -= 1;
            if self.drq_countdown == 0 {
                let crc_passed = self.pos >= self.buf.len();
                match self.pending {
                    Pending::Read if crc_passed => self.finish_read_phase(),
                    Pending::Write if crc_passed => self.commit_write_phase(),
                    Pending::Read | Pending::Write | Pending::WriteTrack => {
                        self.drq = true;
                        self.status |= ST_DRQ;
                    }
                    _ => {}
                }
            }
            return;
        }
        if self.busy_cycles > 0 {
            self.busy_cycles -= 1;
            if self.busy_cycles == 0 {
                self.settle();
            }
            return;
        }

        // Idle: synthesise the rotating INDEX pulse, but only in a Type I status.
        // After a Type II or III command the bit is still DRQ.
        self.index_counter = self.index_counter.wrapping_add(1);
        if self.motor_off_cycles > 0 {
            if self.index_counter >= self.motor_off_cycles {
                self.status &= !ST_MOTOR_ON;
                if self.pending == Pending::TypeI {
                    self.status &= !ST_SPIN_UP;
                }
            }
            if self.status & (ST_MOTOR_ON | ST_BUSY) == 0 {
                self.status &= !ST_INDEX;
                return;
            }
        }
        if self.status & ST_BUSY == 0 && self.pending == Pending::TypeI {
            let turning = self.head_timing.is_none() || self.disks[self.drive].is_some();
            if turning && self.index_counter % INDEX_PERIOD < INDEX_WIDTH {
                self.status |= ST_INDEX;
            } else {
                self.status &= !ST_INDEX;
            }
        }
    }

    /// How many cycles can pass before one could change INTRQ or DRQ, if the
    /// host leaves the chip alone. `u32::MAX` when no command is running.
    #[must_use]
    pub fn quiet_cycles(&self) -> u32 {
        match (self.drq_countdown, self.busy_cycles) {
            (0, 0) => u32::MAX,
            (0, countdown) | (countdown, _) => countdown - 1,
        }
    }

    /// Advance `cycles` host cycles, exactly as that many calls to
    /// [`tick`](Self::tick) would. The stretches in which nothing but
    /// counters move take one step each.
    pub fn run(&mut self, mut cycles: u32) {
        while cycles != 0 {
            let counting = self.drq_countdown > 0 || self.busy_cycles > 0;
            let quiet = self.quiet_cycles().min(cycles);
            if counting && quiet > 0 {
                if let Some(timing) = self.head_timing {
                    let revolution = timing.revolution_cycles();
                    self.disk_position = (self.disk_position + quiet % revolution) % revolution;
                }
                if self.drq_countdown > 0 {
                    self.drq_countdown -= quiet;
                } else {
                    self.busy_cycles -= quiet;
                }
                cycles -= quiet;
                continue;
            }
            // With nothing counting down, only the disc and the index counter
            // turn, and the status depends on where they end up.
            if self.drq_countdown == 0
                && self.busy_cycles == 0
                && self.index_counter.checked_add(cycles).is_some()
            {
                if let Some(timing) = self.head_timing {
                    let revolution = timing.revolution_cycles();
                    self.disk_position =
                        (self.disk_position + (cycles - 1) % revolution) % revolution;
                }
                self.index_counter += cycles - 1;
                cycles = 1;
            }
            self.tick();
            cycles -= 1;
        }
    }

    /// Apply the settled status when a command's cycle budget expires.
    fn settle(&mut self) {
        match self.pending {
            Pending::TypeI | Pending::SeekError => {
                self.status = ST_MOTOR_ON;
                if self.pending == Pending::SeekError {
                    self.status |= ST_SEEK_ERROR | self.id_crc_status();
                    self.pending = Pending::TypeI;
                }
                if self.head_timing.is_some() {
                    self.status |= ST_SPIN_UP;
                }
                if self.head_track == 0 {
                    self.status |= ST_TRACK0;
                }
                self.intrq = true;
            }
            Pending::Transferred => {
                self.status = ST_MOTOR_ON;
                self.intrq = true;
            }
            Pending::Read | Pending::Write => {
                // Enter the data phase: keep BUSY and raise DRQ for the host.
                self.status = ST_MOTOR_ON | ST_BUSY | ST_DRQ;
                self.drq = true;
            }
            Pending::WriteTrack if self.drq => self.finish_write_track(ST_LOST_DATA),
            Pending::WriteTrack => {
                self.status = ST_MOTOR_ON | ST_BUSY | ST_DRQ;
                self.drq = true;
                self.busy_cycles = self.track_wait_cycles();
            }
            Pending::RecordNotFound => {
                self.status = ST_MOTOR_ON | ST_RECORD_NOT_FOUND | self.id_crc_status();
                self.intrq = true;
                self.pending = Pending::Transferred;
            }
            Pending::WriteProtect => {
                self.status = ST_MOTOR_ON | ST_WRITE_PROTECT;
                self.intrq = true;
                self.pending = Pending::Transferred;
            }
        }
    }
}

/// A sector laid out in the bytes sent to Write Track.
struct LaidOutSector<'a> {
    /// Track, side, number and size code.
    header: [u8; 4],
    data: &'a [u8],
    /// Whether it has a deleted-data mark.
    deleted: bool,
    /// Whether a CRC was written after the header, and after the data.
    header_crc: bool,
    data_crc: bool,
}

/// The sectors laid out in the bytes sent to Write Track. A sector cut short is
/// left out.
///
/// In double density, `$F5` writes the sync byte that has to come before an address
/// mark. Single density has no sync byte, and `$F8` to `$FE` write the marks
/// themselves. `$F7` writes a CRC.
fn track_sectors(bytes: &[u8]) -> Vec<LaidOutSector<'_>> {
    let double_density = bytes.contains(&0xF5);
    let mut sectors = Vec::new();
    let mut header = None;
    let mut at = 0;
    while at < bytes.len() {
        let mark = !double_density || (at > 0 && bytes[at - 1] == 0xF5);
        let after = &bytes[at + 1..];
        at += 1;
        match bytes[at - 1] {
            0xFE if mark && after.len() >= 4 => {
                let id = [after[0], after[1], after[2], after[3]];
                header = Some((id, after.get(4) == Some(&0xF7)));
                at += 4;
            }
            data_mark @ 0xF8..=0xFB if mark => {
                if let Some((header, header_crc)) = header.take() {
                    let size = recorded::size_of_code(header[3]);
                    let Some(data) = after.get(..size) else {
                        break;
                    };
                    sectors.push(LaidOutSector {
                        header,
                        data,
                        deleted: data_mark < 0xFA,
                        header_crc,
                        data_crc: after.get(size) == Some(&0xF7),
                    });
                    at += size;
                }
            }
            _ => {}
        }
    }
    sectors
}

/// CRC-CCITT (0x1021, init 0xFFFF) over the ID field as the WD177x computes it:
/// the three `A1` sync bytes, the `FE` ID address mark, then track, side,
/// sector and size code. Not load-bearing for a clean image, but it makes Read
/// Address return a byte-correct ID.
fn id_field_crc(track: u8, side: u8, sector: u8, size_code: u8) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for byte in [0xA1, 0xA1, 0xA1, 0xFE, track, side, sector, size_code] {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_geometry_reports_configured_sector_count_and_base() {
        // The backing bytes can be shorter or longer than the geometry.
        for len in [511, 8 * 512 + 512] {
            let disk = Disk::new(vec![0; len], 1, 1, 8, 512);
            assert_eq!(disk.sectors_per_track(), 8);
            assert_eq!(disk.first_sector_id(), 1);
            assert_eq!(disk.with_first_sector_id(0xC1).first_sector_id(), 0xC1);
        }
    }

    const STATUS: u8 = 0;
    const TRACK: u8 = 1;
    const SECTOR: u8 = 2;
    const DATA: u8 = 3;

    /// Run the controller until the active command settles (BUSY clears) or a
    /// safety cap is hit, returning the status. Does not drain data phases.
    fn settle(fdc: &mut Wd1770) -> u8 {
        for _ in 0..COMMAND_CYCLES + 4 {
            fdc.tick();
        }
        fdc.read(STATUS)
    }

    fn test_disk() -> Disk {
        // 40 tracks, single sided, 9 sectors/track, 512 bytes — a CP/M-ish 180K.
        let tracks = 40;
        let spt = 9;
        let size = 512;
        let mut data = vec![0u8; tracks * spt * size];
        // Stamp each sector's first 3 bytes with (track, sector, marker) so a
        // read can be checked against its address.
        for t in 0..tracks {
            for s in 0..spt {
                let off = (t * spt + s) * size;
                data[off] = t as u8;
                data[off + 1] = (s + 1) as u8;
                data[off + 2] = 0xAA;
            }
        }
        Disk::new(data, tracks, 1, spt, size)
    }

    /// A track laid out as the data sheet recommends, and gap bytes to spare.
    fn track_layout(double_density: bool, track: u8, sectors: &[u8], size: usize) -> Vec<u8> {
        let (gap, zeros, sync, header_gap, data_gap) = if double_density {
            (0x4E, 12, 3, 22, 24)
        } else {
            (0xFF, 6, 0, 11, 10)
        };
        let mut bytes = vec![gap; 40];
        for &sector in sectors {
            for field in 0..2 {
                bytes.extend(std::iter::repeat_n(0, zeros));
                bytes.extend(std::iter::repeat_n(0xF5, sync));
                if field == 0 {
                    bytes.extend([0xFE, track, 0, sector, sector_size_code(size), 0xF7]);
                    bytes.extend(std::iter::repeat_n(gap, header_gap));
                } else {
                    bytes.push(0xFB);
                    // A mark's value inside a sector is only data.
                    bytes.extend(std::iter::repeat_n(0xFE, size - 1));
                    bytes.extend([sector, 0xF7]);
                    bytes.extend(std::iter::repeat_n(gap, data_gap));
                }
            }
        }
        bytes.resize(7000, gap);
        bytes
    }

    /// Send bytes to Write Track until it finishes, and count them.
    fn send_track(fdc: &mut Wd1770, bytes: &[u8]) -> usize {
        fdc.write(STATUS, 0xF0);
        let mut sent = 0;
        while !fdc.intrq() {
            if fdc.drq() {
                fdc.write(DATA, bytes[sent]);
                sent += 1;
            } else {
                fdc.tick();
            }
        }
        sent
    }

    #[test]
    fn write_track_formats_in_either_density() {
        for (double_density, count, size) in [(true, 9, 512), (false, 10, 256)] {
            for byte_cycles in [0, 64] {
                let mut fdc = Wd1770::new();
                fdc.set_byte_cycles(byte_cycles);
                let blank = Disk::new(vec![0; 2 * count * size], 2, 1, count, size);
                fdc.insert_disk(0, blank);
                fdc.write(STATUS, 0x50); // step in to track 1
                settle(&mut fdc);

                let sectors: Vec<u8> = (1..=count as u8).collect();
                let bytes = track_layout(double_density, 1, &sectors, size);
                let sent = send_track(&mut fdc, &bytes);
                // Each sector has two CRCs, sent as one byte each.
                let turn = if double_density { 6250 } else { 3125 };
                assert_eq!(sent, turn - 2 * count);
                assert_eq!(fdc.read(STATUS), ST_MOTOR_ON);

                let disk = fdc.disk_mut(0).expect("a disk");
                assert!(disk.take_dirty());
                let (first, second) = disk.data().split_at(count * size);
                assert!(first.iter().all(|&byte| byte == 0));
                for (sector, data) in (1..).zip(second.chunks(size)) {
                    assert!(data[..size - 1].iter().all(|&byte| byte == 0xFE));
                    assert_eq!(data[size - 1], sector);
                }
            }
        }
    }

    #[test]
    fn write_track_leaves_out_sectors_that_do_not_fit() {
        let mut fdc = Wd1770::new();
        fdc.insert_disk(0, test_disk());
        let before = fdc.disk(0).expect("a disk").data().to_vec();
        // The wrong track, a sector past the last, and the wrong size.
        for (track, sector, size) in [(3, 1, 512), (0, 10, 512), (0, 1, 256)] {
            send_track(&mut fdc, &track_layout(true, track, &[sector], size));
            let disk = fdc.disk(0).expect("a disk");
            assert_eq!(disk.data(), before);
            assert!(!disk.is_dirty());
        }
    }

    #[test]
    fn write_track_refuses_a_protected_disk() {
        let mut fdc = Wd1770::new();
        fdc.insert_disk(0, test_disk().write_protected(true));
        assert_eq!(send_track(&mut fdc, &[]), 0);
        assert_eq!(fdc.read(STATUS), ST_MOTOR_ON | ST_WRITE_PROTECT);
    }

    #[test]
    fn write_track_ends_when_the_host_stops() {
        let bytes = track_layout(true, 0, &[1, 2], 512);
        for interrupt in [false, true] {
            for byte_cycles in [0, 64] {
                let mut fdc = Wd1770::new();
                fdc.set_byte_cycles(byte_cycles);
                fdc.insert_disk(0, test_disk());
                fdc.write(STATUS, 0xF0);
                // Stop in the second sector's data.
                for &byte in &bytes[..1000] {
                    while !fdc.drq() {
                        fdc.tick();
                    }
                    fdc.write(DATA, byte);
                }
                if interrupt {
                    fdc.write(STATUS, 0xD0);
                } else {
                    let mut waited = 0;
                    while !fdc.intrq() {
                        fdc.tick();
                        waited += 1;
                        assert!(waited <= 6250 * 64 + 64, "still waiting");
                    }
                    assert_eq!(fdc.read(STATUS), ST_MOTOR_ON | ST_LOST_DATA);
                }
                let data = fdc.disk(0).expect("a disk").data();
                assert_eq!(data[511], 1, "the first sector is on the disk");
                assert_eq!(data[512..515], [0, 2, 0xAA], "the second is as it was");
            }
        }
    }

    #[test]
    fn restore_lands_on_track_zero() {
        let mut fdc = Wd1770::new();
        fdc.write(TRACK, 20);
        fdc.write(STATUS, 0x00); // Restore
        let st = settle(&mut fdc);
        assert_eq!(st & ST_BUSY, 0, "command should have settled");
        assert_eq!(st & ST_TRACK0, ST_TRACK0, "head at track 0");
        assert_eq!(fdc.read(TRACK), 0);
        assert_eq!(fdc.head_track(), 0);
    }

    #[test]
    fn seek_moves_to_data_register_track() {
        let mut fdc = Wd1770::new();
        fdc.write(DATA, 17);
        fdc.write(STATUS, 0x10); // Seek
        let st = settle(&mut fdc);
        assert_eq!(st & ST_BUSY, 0);
        assert_eq!(st & ST_TRACK0, 0, "not at track 0");
        assert_eq!(fdc.read(TRACK), 17);
        assert_eq!(fdc.head_track(), 17);
    }

    #[test]
    fn step_in_out_updates_track_with_u_bit() {
        let mut fdc = Wd1770::new();
        // Step in twice with update.
        fdc.write(STATUS, 0x50); // step-in, u
        settle(&mut fdc);
        fdc.write(STATUS, 0x50);
        settle(&mut fdc);
        assert_eq!(fdc.head_track(), 2);
        assert_eq!(fdc.read(TRACK), 2);
        // Step out without update: head moves, register frozen.
        fdc.write(STATUS, 0x60); // step-out, no u
        settle(&mut fdc);
        assert_eq!(fdc.head_track(), 1);
        assert_eq!(fdc.read(TRACK), 2, "track register frozen without u bit");
    }

    #[test]
    fn read_sector_streams_bytes() {
        let mut fdc = Wd1770::new();
        fdc.insert_disk(0, test_disk());
        fdc.set_drive(0);
        // Seek to track 5.
        fdc.write(DATA, 5);
        fdc.write(STATUS, 0x10);
        settle(&mut fdc);
        // Read sector 3.
        fdc.write(SECTOR, 3);
        fdc.write(STATUS, 0x80); // read sector
        // Settle into the data phase.
        for _ in 0..COMMAND_CYCLES + 2 {
            fdc.tick();
        }
        let st = fdc.read(STATUS);
        assert_eq!(st & (ST_BUSY | ST_DRQ), ST_BUSY | ST_DRQ, "data phase");
        assert!(fdc.drq());
        // First three bytes encode (track, sector, marker).
        assert_eq!(fdc.read(DATA), 5);
        assert_eq!(fdc.read(DATA), 3);
        assert_eq!(fdc.read(DATA), 0xAA);
        // Drain the rest.
        for _ in 0..(512 - 3) {
            fdc.read(DATA);
        }
        assert!(!fdc.drq(), "DRQ drops when the sector is exhausted");
        // Check INTRQ before reading status — a status read clears it.
        assert!(fdc.intrq(), "INTRQ on completion");
        assert_eq!(fdc.read(STATUS) & ST_BUSY, 0, "command settled");
        assert!(!fdc.intrq(), "status read clears INTRQ");
    }

    #[test]
    fn read_sector_no_disk_is_record_not_found() {
        let mut fdc = Wd1770::new();
        fdc.write(SECTOR, 1);
        fdc.write(STATUS, 0x80);
        let st = settle(&mut fdc);
        assert_eq!(st & ST_RECORD_NOT_FOUND, ST_RECORD_NOT_FOUND);
        assert_eq!(st & ST_BUSY, 0);
    }

    #[test]
    fn read_missing_sector_is_record_not_found() {
        let mut fdc = Wd1770::new();
        fdc.insert_disk(0, test_disk());
        fdc.set_drive(0);
        fdc.write(SECTOR, 99); // beyond 9 sectors/track
        fdc.write(STATUS, 0x80);
        let st = settle(&mut fdc);
        assert_eq!(st & ST_RECORD_NOT_FOUND, ST_RECORD_NOT_FOUND);
    }

    #[test]
    fn write_sector_round_trips_through_image() {
        let mut fdc = Wd1770::new();
        fdc.insert_disk(0, test_disk());
        fdc.set_drive(0);
        fdc.write(DATA, 2);
        fdc.write(STATUS, 0x10); // seek track 2
        settle(&mut fdc);
        fdc.write(SECTOR, 4);
        fdc.write(STATUS, 0xA0); // write sector
        for _ in 0..COMMAND_CYCLES + 2 {
            fdc.tick();
        }
        assert!(fdc.drq(), "write data phase requests bytes");
        for i in 0..512u32 {
            fdc.write(DATA, (i & 0xFF) as u8);
        }
        assert!(!fdc.drq());
        assert_eq!(fdc.read(STATUS) & ST_BUSY, 0);
        assert!(fdc.disk(0).expect("drive 0 has a disk").is_dirty());

        // Read it back.
        fdc.write(SECTOR, 4);
        fdc.write(STATUS, 0x80);
        for _ in 0..COMMAND_CYCLES + 2 {
            fdc.tick();
        }
        for i in 0..512u32 {
            assert_eq!(fdc.read(DATA), (i & 0xFF) as u8, "byte {i}");
        }
    }

    #[test]
    fn write_protected_disk_reports_protect() {
        let mut fdc = Wd1770::new();
        fdc.insert_disk(0, test_disk().write_protected(true));
        fdc.set_drive(0);
        fdc.write(SECTOR, 1);
        fdc.write(STATUS, 0xA0); // write sector
        let st = settle(&mut fdc);
        assert_eq!(st & ST_WRITE_PROTECT, ST_WRITE_PROTECT);
        assert!(!fdc.disk(0).expect("drive 0 has a disk").is_dirty());
    }

    #[test]
    fn read_address_returns_id_field() {
        let mut fdc = Wd1770::new();
        fdc.insert_disk(0, test_disk());
        fdc.set_drive(0);
        fdc.write(DATA, 7);
        fdc.write(STATUS, 0x10); // seek track 7
        settle(&mut fdc);
        fdc.write(STATUS, 0xC0); // read address
        for _ in 0..COMMAND_CYCLES + 2 {
            fdc.tick();
        }
        assert!(fdc.drq());
        assert_eq!(fdc.read(DATA), 7, "ID track");
        assert_eq!(fdc.read(DATA), 0, "ID side");
        assert_eq!(fdc.read(DATA), 1, "ID first sector");
        assert_eq!(fdc.read(DATA), sector_size_code(512), "size code");
        let crc_hi = fdc.read(DATA);
        let crc_lo = fdc.read(DATA);
        let expected = id_field_crc(7, 0, 1, sector_size_code(512));
        assert_eq!(u16::from(crc_hi) << 8 | u16::from(crc_lo), expected);
        // Read Address loads the track into the sector register.
        assert_eq!(fdc.read(SECTOR), 7);
    }

    #[test]
    fn force_interrupt_aborts_and_clears_busy() {
        let mut fdc = Wd1770::new();
        fdc.insert_disk(0, test_disk());
        fdc.set_drive(0);
        fdc.write(SECTOR, 1);
        fdc.write(STATUS, 0x80); // start a read
        fdc.tick(); // partway
        fdc.write(STATUS, 0xD0); // force interrupt
        let st = fdc.read(STATUS);
        assert_eq!(st & ST_BUSY, 0, "BUSY cleared immediately");
        assert!(!fdc.drq());
    }

    #[test]
    fn multi_sector_read_advances() {
        let mut fdc = Wd1770::new();
        fdc.insert_disk(0, test_disk());
        fdc.set_drive(0);
        fdc.write(DATA, 1);
        fdc.write(STATUS, 0x10);
        settle(&mut fdc);
        fdc.write(SECTOR, 1);
        fdc.write(STATUS, 0x90); // read multiple, from sector 1
        for _ in 0..COMMAND_CYCLES + 2 {
            fdc.tick();
        }
        // Sector 1: marker bytes then drain.
        assert_eq!(fdc.read(DATA), 1, "track 1");
        assert_eq!(fdc.read(DATA), 1, "sector 1");
        for _ in 0..(512 - 2) {
            fdc.read(DATA);
        }
        // The controller should chain into sector 2 — let it settle the gap.
        for _ in 0..COMMAND_CYCLES + 2 {
            fdc.tick();
        }
        assert!(fdc.drq(), "DRQ raised for the next sector");
        assert_eq!(fdc.read(DATA), 1, "still track 1");
        assert_eq!(fdc.read(DATA), 2, "now sector 2");
    }

    #[test]
    fn idle_status_pulses_index() {
        let mut fdc = Wd1770::new();
        // Settle a restore so we are idle with motor on.
        fdc.write(STATUS, 0x00);
        settle(&mut fdc);
        let mut saw_set = false;
        let mut saw_clear = false;
        for _ in 0..INDEX_PERIOD * 2 {
            fdc.tick();
            if fdc.peek_status() & ST_INDEX != 0 {
                saw_set = true;
            } else {
                saw_clear = true;
            }
        }
        assert!(saw_set && saw_clear, "index bit toggles when idle");
    }

    #[test]
    fn a_master_reset_clears_the_controller_and_restores() {
        let mut fdc = Wd1770::new();
        fdc.insert_disk(0, test_disk());
        fdc.write(1, 9); // track register
        fdc.write(2, 4); // sector register
        fdc.reset();
        assert!(fdc.disk(0).is_some(), "the disc stays in the drive");
        assert_eq!(fdc.read(2), 1, "the sector register is back at power-on");
        assert_ne!(fdc.peek_status() & ST_BUSY, 0, "the Restore is running");
        for _ in 0..10_000 {
            fdc.tick();
        }
        assert!(fdc.intrq(), "the Restore completes");
        assert_eq!(fdc.read(1), 0, "and leaves the track register at zero");
    }

    #[test]
    fn a_paced_read_drops_drq_between_bytes() {
        let mut fdc = Wd1770::new();
        fdc.insert_disk(0, test_disk());
        fdc.set_byte_cycles(10);
        fdc.write(2, 1);
        fdc.write(0, 0x80); // Read Sector
        while !fdc.drq() {
            fdc.tick();
        }
        let first = fdc.read(3);
        assert!(!fdc.drq(), "taking a byte drops DRQ");
        assert_eq!(fdc.peek_status() & ST_DRQ, 0, "and the status bit with it");
        for _ in 0..9 {
            fdc.tick();
            assert!(!fdc.drq(), "the next byte has not arrived");
        }
        fdc.tick();
        assert!(fdc.drq(), "the next byte arrives a byte time later");
        assert_ne!(fdc.peek_status() & ST_DRQ, 0);
        let mut bytes = vec![first];
        while fdc.drq() || fdc.peek_status() & ST_BUSY != 0 {
            if fdc.drq() {
                bytes.push(fdc.read(3));
            } else {
                fdc.tick();
            }
        }
        assert_eq!(
            bytes.len(),
            test_disk().sector_size(),
            "the whole sector, once"
        );
        assert!(fdc.intrq(), "the command ends with INTRQ");
    }

    #[test]
    fn a_paced_read_raises_intrq_after_drq_has_fallen() {
        let mut fdc = Wd1770::new();
        fdc.insert_disk(0, test_disk());
        fdc.set_byte_cycles(10);
        fdc.write(2, 1);
        fdc.write(0, 0x80);
        let mut taken = 0;
        while taken < test_disk().sector_size() {
            if fdc.drq() {
                fdc.read(3);
                taken += 1;
            } else {
                fdc.tick();
            }
        }
        assert!(
            !fdc.drq() && !fdc.intrq(),
            "the line falls after the last byte"
        );
        assert_ne!(fdc.peek_status() & ST_BUSY, 0, "the CRC is still passing");
        for _ in 0..20 {
            fdc.tick();
        }
        assert!(fdc.intrq(), "then INTRQ rises, a fresh edge");
        assert_eq!(fdc.peek_status() & ST_BUSY, 0);
    }

    #[test]
    fn master_reset_stops_a_read_and_keeps_the_track_and_disk() {
        let mut fdc = Wd1770::new();
        fdc.insert_disk(0, test_disk());
        fdc.write(DATA, 5);
        fdc.write(STATUS, 0x10); // Seek to track 5
        settle(&mut fdc);
        fdc.write(SECTOR, 3);
        fdc.write(STATUS, 0x80); // Read Sector
        settle(&mut fdc);
        assert!(fdc.drq(), "the read is in its data phase");

        fdc.master_reset();
        assert!(!fdc.drq() && !fdc.intrq(), "MR drops both pins");
        assert_eq!(fdc.peek_status(), 0, "and clears the status");
        assert_eq!(fdc.read(SECTOR), 1, "the sector register returns to 1");
        assert_eq!(fdc.read(TRACK), 5, "the track register is kept");
        assert_eq!(fdc.head_track(), 5, "the head does not move");
        assert!(fdc.disk(0).is_some(), "the disk stays in the drive");
        for _ in 0..COMMAND_CYCLES * 4 {
            fdc.tick();
        }
        assert_eq!(
            fdc.peek_status() & ST_BUSY,
            0,
            "no Restore follows on a 1770"
        );
        assert_eq!(fdc.read(TRACK), 5);
    }

    #[test]
    fn the_motor_stops_after_the_idle_delay_when_the_host_sets_one() {
        const DELAY: u32 = INDEX_PERIOD * 3;
        let motor_on = |fdc: &Wd1770| fdc.peek_status() & ST_MOTOR_ON != 0;
        let mut fdc = Wd1770::new();
        fdc.set_motor_off_cycles(DELAY);
        for _ in 0..2 {
            fdc.write(STATUS, 0x00); // Restore
            for _ in 0..COMMAND_CYCLES + DELAY - 1 {
                fdc.tick();
                assert!(motor_on(&fdc), "still inside the delay");
            }
            fdc.tick();
            assert!(!motor_on(&fdc), "stopped");
            for _ in 0..INDEX_PERIOD {
                fdc.tick();
                assert_eq!(fdc.peek_status(), ST_TRACK0, "and no index pulses");
            }
            fdc.write(STATUS, 0xD0); // Force Interrupt
            assert!(!motor_on(&fdc), "which does not start the motor");
        }

        let mut fdc = Wd1770::new();
        fdc.write(STATUS, 0x00);
        for _ in 0..DELAY * 2 {
            fdc.tick();
        }
        assert!(motor_on(&fdc), "with no delay set the motor stays on");
    }

    #[test]
    fn disk_reports_its_geometry() {
        let disk = test_disk().write_protected(true);
        assert_eq!((disk.tracks(), disk.sides()), (40, 1));
        assert!(disk.is_write_protected());
    }

    /// Host cycles until a command raises INTRQ.
    fn cycles_to_intrq(fdc: &mut Wd1770, command: u8) -> u32 {
        fdc.write(STATUS, command);
        (1..100_000_000)
            .find(|_| {
                fdc.tick();
                fdc.intrq()
            })
            .expect("the command finishes")
    }

    /// Step, settling and spin-up times from Western Digital's WD177X-00 data
    /// sheet: steps of 6, 12, 2 and 3 ms on the WD1772 and 6, 12, 20 and 30 on
    /// the WD1770, 15 or 30 ms to settle, and six turns to start the motor.
    #[test]
    fn head_timing_follows_the_data_sheet() {
        const MS: u32 = 1_000;
        let wd1772 = (HeadTiming::wd1772(MS), [6, 12, 2, 3], 15);
        let wd1770 = (HeadTiming::wd1770(MS), [6, 12, 20, 30], 30);
        for (timing, steps, settle_ms) in [wd1772, wd1770] {
            let mut fdc = Wd1770::new();
            fdc.set_head_timing(timing);
            fdc.set_motor_off_cycles(1_800 * MS);
            let ms = |cycles: u32| (cycles - COMMAND_CYCLES) / MS;
            assert_eq!(ms(cycles_to_intrq(&mut fdc, 0x00)), 1_200, "spin-up");
            assert_eq!(
                fdc.read(STATUS) & !ST_INDEX,
                0xA4,
                "motor, spun up, track 0"
            );
            for (rate, step_ms) in (0..4).zip(steps) {
                fdc.write(DATA, 10);
                assert_eq!(ms(cycles_to_intrq(&mut fdc, 0x10 | rate)), 10 * step_ms);
                assert_eq!(ms(cycles_to_intrq(&mut fdc, 0x40 | rate)), step_ms, "step");
                assert_eq!(ms(cycles_to_intrq(&mut fdc, rate)), 11 * step_ms, "restore");
            }
            assert_eq!(ms(cycles_to_intrq(&mut fdc, 0x04)), settle_ms, "no disk");
            fdc.insert_disk(0, test_disk());

            for _ in 0..1_801 * MS {
                fdc.tick();
            }
            assert_eq!(fdc.peek_status(), ST_TRACK0, "the motor has stopped");
            assert_eq!(
                ms(cycles_to_intrq(&mut fdc, 0x08)),
                0,
                "h skips the spin-up"
            );
        }
    }

    /// *Strider* (Atari ST, 1989) seeks with `V` set and waits for INTRQ, while
    /// TOS reads Status once a frame and clears it. If every seek took the same
    /// time, INTRQ could fall just before that read every time.
    #[test]
    fn a_verify_ends_as_the_next_sector_header_passes() {
        const MS: u32 = 1_000;
        let spacing = 200 * MS / test_disk().sectors_per_track() as u32;
        let at_header = |cycles: u32| (cycles % (200 * MS)).is_multiple_of(spacing);
        let ready = COMMAND_CYCLES + 15 * MS;
        for start in [0, 1, 7_000, spacing - 1, spacing + 9, 199 * MS] {
            let mut fdc = Wd1770::new();
            fdc.set_head_timing(HeadTiming::wd1772(MS));
            fdc.insert_disk(0, test_disk());
            fdc.set_disk_position(u64::from(start) + 3 * 200 * u64::from(MS));
            // The motor is stopped first, then running, then a spin-up that
            // started for another command is still going.
            let first = cycles_to_intrq(&mut fdc, 0x04);
            assert!((1..=spacing).contains(&(first - 1_200 * MS - ready)));
            assert!(at_header(start + first), "from {start}");
            let second = cycles_to_intrq(&mut fdc, 0x04);
            assert!((1..=spacing).contains(&(second - ready)));
            assert!(at_header(start + first + second), "from {start}");

            let mut fdc = Wd1770::new();
            fdc.set_head_timing(HeadTiming::wd1772(MS));
            fdc.insert_disk(0, test_disk());
            fdc.set_disk_position(u64::from(start));
            fdc.write(STATUS, 0x04);
            for _ in 0..123 {
                fdc.tick();
            }
            let replaced = 123 + cycles_to_intrq(&mut fdc, 0x04);
            assert!(at_header(start + replaced), "from {start}");
        }
    }

    #[test]
    fn a_sector_read_waits_for_the_motor_and_the_head() {
        const MS: u32 = 1_000;
        let mut fdc = Wd1770::new();
        fdc.set_head_timing(HeadTiming::wd1772(MS));
        fdc.insert_disk(0, test_disk());
        fdc.write(SECTOR, 1);
        fdc.write(STATUS, 0x84);
        let cycles = (1..10_000_000)
            .find(|_| {
                fdc.tick();
                fdc.drq()
            })
            .expect("data arrives");
        // The sector's 48 bytes of header and gap pass at 32 µs each.
        assert_eq!(cycles - COMMAND_CYCLES, (1_200 + 15) * MS + 48 * 32);
    }

    /// The data sheet's example: told to read sector 27 of a 26-sector track,
    /// the chip searches for five turns, then sets Record Not Found.
    #[test]
    fn a_multiple_sector_read_searches_five_turns_past_the_last_sector() {
        const MS: u32 = 1_000;
        let mut fdc = Wd1770::new();
        fdc.set_head_timing(HeadTiming::wd1772(MS));
        fdc.insert_disk(0, test_disk());
        let last = test_disk().sectors_per_track() as u8;
        let read_last = |fdc: &mut Wd1770| {
            fdc.write(SECTOR, last);
            fdc.write(STATUS, 0x98);
            while !fdc.drq() {
                fdc.tick();
            }
            for _ in 0..test_disk().sector_size() {
                fdc.read(DATA);
            }
            assert_eq!(fdc.peek_status() & ST_BUSY, ST_BUSY, "still looking");
            assert!(!fdc.intrq());
        };
        read_last(&mut fdc);
        fdc.write(STATUS, 0xD0);
        assert_eq!(fdc.read(STATUS) & (ST_BUSY | ST_RECORD_NOT_FOUND), 0);

        read_last(&mut fdc);
        let turns = (1..10_000_000).find(|_| {
            fdc.tick();
            fdc.intrq()
        });
        assert_eq!(turns, Some(5 * 200 * MS));
        assert_eq!(fdc.read(SECTOR), last + 1);
        assert_eq!(fdc.read(STATUS), ST_MOTOR_ON | ST_RECORD_NOT_FOUND);
    }

    /// *Overdrive* (Phalanx, 1989) sends Restore with the motor stopped, then
    /// Seek 0.1 ms later, and reads from the track it asked for.
    #[test]
    fn a_seek_replaces_a_restore_that_is_waiting_for_the_motor() {
        const MS: u32 = 1_000;
        let mut fdc = Wd1770::new();
        fdc.set_head_timing(HeadTiming::wd1772(MS));
        fdc.write(STATUS, 0x01);
        for _ in 0..100 {
            fdc.tick();
        }
        fdc.write(DATA, 3);
        fdc.write(STATUS, 0x80); // Not a head movement, so ignored.
        let cycles = 100 + cycles_to_intrq(&mut fdc, 0x13);
        assert_eq!((cycles - COMMAND_CYCLES) / MS, 1_200 + 3 * 3);
        assert_eq!((fdc.head_track(), fdc.track_register()), (3, 3));

        // Once the head is moving, a busy chip ignores commands.
        fdc.write(DATA, 40);
        fdc.write(STATUS, 0x13);
        fdc.tick();
        fdc.write(STATUS, 0x03);
        settle(&mut fdc);
        assert_eq!(fdc.head_track(), 40);
    }

    /// A 68000's `clr.w` reads the data register before it writes it. *Froggies
    /// Over the Fence* (Atari ST, 1993) does that while its read is still
    /// looking for the sector, and must not lose a byte.
    #[test]
    fn reading_the_data_register_early_takes_no_byte() {
        let mut fdc = Wd1770::new();
        fdc.insert_disk(0, test_disk());
        fdc.write(DATA, 0x5A);
        fdc.write(SECTOR, 1);
        fdc.write(STATUS, 0x80);
        assert_eq!(fdc.read(DATA), 0x5A, "the register keeps its value");
        while !fdc.drq() {
            fdc.tick();
        }
        let start = [fdc.read(DATA), fdc.read(DATA), fdc.read(DATA)];
        assert_eq!(start, [0, 1, 0xAA], "track, sector and marker");
    }

    /// A small xorshift generator, so a failure repeats.
    struct Random(u64);

    impl Random {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 >> 16
        }

        fn below(&mut self, limit: u64) -> u64 {
            self.next() % limit
        }

        fn byte(&mut self) -> u8 {
            self.next() as u8
        }
    }

    #[test]
    fn running_many_cycles_matches_single_cycles() {
        for seed in 1..=24_u64 {
            let mut random = Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let mut stepped = Wd1770::new();
            // A slow host clock keeps a turn of the disc, and the wait for
            // the motor, within reach.
            if seed % 2 == 0 {
                stepped.set_head_timing(HeadTiming::wd1770(20));
            }
            if seed % 3 == 0 {
                stepped.set_motor_off_cycles(30_000);
            }
            stepped.insert_disk(0, Disk::new(vec![0; 4 * 2 * 256], 1, 4, 2, 256));
            if seed % 4 == 0 {
                stepped.index_counter = u32::MAX - 20_000;
            }
            let mut run = stepped.clone();
            for turn in 0..150 {
                let (register, value) = (random.below(4) as u8, random.byte());
                for fdc in [&mut run, &mut stepped] {
                    match value & 3 {
                        0 => fdc.write(register, value),
                        1 => fdc.write(STATUS, value),
                        _ => {
                            fdc.read(register);
                        }
                    }
                }
                let cycles = [50, 5_000, 50_000][random.below(3) as usize];
                let cycles = random.below(cycles) as u32;
                let quiet = stepped.quiet_cycles();
                let lines = (stepped.intrq(), stepped.drq());
                for cycle in 0..cycles {
                    stepped.tick();
                    if cycle < quiet {
                        assert_eq!(
                            (stepped.intrq(), stepped.drq()),
                            lines,
                            "seed {seed}, turn {turn}, {cycle} of {quiet} quiet cycles"
                        );
                    }
                }
                run.run(cycles);
                assert_eq!(
                    format!("{run:?}"),
                    format!("{stepped:?}"),
                    "seed {seed}, turn {turn}, {cycles} cycles"
                );
            }
        }
    }

    /// A host that gives each drive its own head finds both where it left them.
    #[test]
    fn a_host_can_keep_a_head_for_each_drive() {
        let mut fdc = Wd1770::default();
        for drive in 0..2 {
            // Every byte of a sector is its track number, plus 100 on drive 1.
            let data = (0..40 * 512).map(|i| (i / 512 + 100 * drive) as u8);
            fdc.insert_disk(drive, Disk::new(data.collect(), 40, 1, 1, 512));
        }
        let seek = |fdc: &mut Wd1770, track| {
            fdc.write(3, track);
            fdc.write(0, 0x10);
            fdc.run(COMMAND_CYCLES);
        };
        seek(&mut fdc, 20);
        let left_at = fdc.head_track();
        fdc.set_drive(1);
        fdc.set_head_track(0);
        seek(&mut fdc, 5);
        fdc.set_drive(0);
        let status = fdc.peek_status();
        fdc.set_head_track(left_at);
        assert_eq!((fdc.drive(), fdc.head_track()), (0, 20));
        assert_eq!((fdc.track_register(), fdc.peek_status()), (5, status));

        fdc.write(0, 0x80);
        fdc.run(COMMAND_CYCLES);
        assert_eq!(fdc.read(3), 20, "the track drive 0 was left at");
    }

    /// The Tatung Einstein's ROM waits for an index pulse to tell a loaded
    /// drive from an empty one.
    #[test]
    fn an_empty_drive_with_real_times_gives_no_index_pulses() {
        let pulses = |timing: bool, disk: bool| {
            let mut fdc = Wd1770::new();
            if timing {
                fdc.set_head_timing(HeadTiming::wd1770(4_000));
            }
            if disk {
                fdc.insert_disk(0, Disk::new(vec![0; 10 * 512], 1, 1, 10, 512));
            }
            fdc.write(0, 0x08);
            fdc.run(8_000_000);
            (0..4 * INDEX_PERIOD)
                .filter(|_| {
                    fdc.tick();
                    fdc.read(0) & ST_INDEX != 0
                })
                .count()
        };
        assert_eq!(pulses(true, false), 0);
        assert!(pulses(true, true) > 0);
        assert!(pulses(false, false) > 0, "without real times, as before");
    }
}
