# western-digital-wd1770

The Western Digital WD1770 floppy disk controller and its WD177x/179x
relatives, as a Rust crate you can use on its own.

| Crate | Registry |
|---|---|
| [`emu198x-western-digital-wd1770`](https://github.com/emu198x/western-digital-wd1770/tree/main/crates/emu198x-western-digital-wd1770) | [crates.io](https://crates.io/crates/emu198x-western-digital-wd1770) |

Part of [Emu198x](https://emu198x.github.io/), a family of cycle-accurate
retro-computing emulators. The BBC Micro, the Acorn Electron Plus 3, the
Atari ST, the Commodore 1571 and 1581 drives, the MSX and the Tatung Einstein
use it.

## What it models

The WD1770 is the single-chip member of the WD177x/179x family. It folds the
data separator and write precompensation onto the die. The crate was written
for the Tatung Einstein's built-in 3 inch drive, and its documentation says the
same command set covers the WD1772, WD1793 and WD2797.

The crate models the register interface and the command set at the level
software observes:

- **Type I:** Restore, Seek, Step, Step-In and Step-Out, with the track
  register updated per the `u` bit and the Track-0 flag.
- **Type II:** Read Sector and Write Sector, single and multi-sector.
- **Type III:** Read Address, which returns the 6-byte ID field with a real
  CRC-CCITT, and Write Track, which formats a track in single or double density.
  Read Track is accepted but is not modelled; see Not modelled.
- **Type IV:** Force Interrupt.
- **Status register:** composed per command type, since the chip reuses the
  same bits with different meanings for Type I and Type II or III. Those
  meanings last until the next command, so the index pulse doesn't show after a
  sector read.
- **Pins:** `INTRQ` and `DRQ`.
- **Motor off:** a host can have the motor stop, and Motor On clear, after a
  number of idle host cycles, with `set_motor_off_cycles`. The chip waits 9
  revolutions (Western Digital WD177X-00 data sheet). The motor stays on by
  default.
- **Disks:** up to four drives, each holding a flat, side-interleaved sector
  image with its geometry. Write protection is per disk, and a disk reports
  when a write has changed it.
- **Drives with one head:** with `set_one_headed_drives`, a drive holding a
  one-sided disk ignores the side-select line. Otherwise side 1 of such a disk
  has nothing on it, which is the default.
- **Disks that don't fit a grid:** a disk can instead hold each track's own list
  of sectors, with the IDs, deleted-data marks and CRC errors recorded on them
  (`Disk::from_recorded_tracks`). The chip then finds a sector by its recorded
  track, number and ID CRC, and reports deleted marks, CRC errors and seek
  errors.

The machine steps the chip once per host cycle. It owns no bus and makes no
callbacks: the machine reads and drives its pins between ticks.

The crate models one controller. The source does not say where the WD177x and
WD179x parts differ, and I have not checked every difference. Which part a
behaviour belongs to is not settled; see Uncertainties. One thing I have checked
is when the status bits change meaning: Western Digital's WD177X-00 and WD279X-02
data sheets give the same rules.

## Using it

```rust
use emu198x_western_digital_wd1770::{Disk, Wd1770};

let mut fdc = Wd1770::new();
// 40 tracks, 1 side, 10 sectors of 512 bytes.
fdc.insert_disk(0, Disk::new(vec![0; 40 * 10 * 512], 40, 1, 10, 512));
fdc.write(0, 0x00); // command register: Restore
for _ in 0..200 {
    fdc.tick(); // one host cycle each
}
assert_eq!(fdc.head_track(), 0);
let _status = fdc.read(0);
```

Registers are numbered 0 to 3: status or command, track, sector and data.

The [API documentation](https://docs.rs/emu198x-western-digital-wd1770) is on
docs.rs.

## How it is checked

The unit tests are in
[`src/lib.rs`](https://github.com/emu198x/western-digital-wd1770/blob/main/crates/emu198x-western-digital-wd1770/src/lib.rs),
in the `tests` module, which has no header. The crate's documentation says
the command decode and status semantics were cross-checked against MAME's
`wd_fdc.cpp` command table and its Einstein wiring. MAME is an
implementation, not a measurement of hardware.

| Area | Checked against |
|---|---|
| Restore, Seek, Step | The tests name no source |
| Read Sector, multi-sector reads, Read Address | The tests name no source |
| Write Sector round trip, write protection | The tests name no source |
| Write Track | Special bytes and layout: Western Digital WD177X-00 data sheet |
| Disks with recorded tracks ([`tests/recorded_tracks.rs`](https://github.com/emu198x/western-digital-wd1770/blob/main/crates/emu198x-western-digital-wd1770/tests/recorded_tracks.rs)) | What is compared, and the status bits: Western Digital WD177X-00 data sheet. MAME's `wd_fdc.cpp` agrees, except that it reads on past a data CRC error in a multi-sector read, where the data sheet ends the command |
| Saved form of a flat disk | The layout version 0.1.9 saved |
| Missing disk and missing sector | The tests name no source |
| What status bits 1, 2 and 5 mean after each type of command, and after Force Interrupt ([`tests/status_meanings.rs`](https://github.com/emu198x/western-digital-wd1770/blob/main/crates/emu198x-western-digital-wd1770/tests/status_meanings.rs)) | Western Digital WD177X-00 data sheet. MAME's `wd_fdc.cpp` and VICE's `wd1770.c` agree that the index pulse doesn't show after a data command |
| Master reset, paced data transfer | The tests name no source |
| Motor off when idle | Western Digital WD177X-00 data sheet |

No test here compares the crate with a recording from a real controller.

## Known accuracy bugs

Every Emu198x chip shares one issue tracker, in the
[emulator's repository](https://github.com/emu198x/emu198x/issues?q=is%3Aissue%20is%3Aopen%20label%3Achip%3Awestern-digital-wd1770),
where this chip's issues carry the `chip:western-digital-wd1770` label. This
list was last checked against it on 10 December 2026.

No accuracy bug is confirmed. One open issue asks which of two models is right;
it is under Uncertainties.

## Uncertainties

These are places where I don't know that the crate is right.

- **Whether a Restore runs when the master reset line rises.** The crate has
  two answers. `reset`, used by the BBC B+ and Master 128, pulses the line and
  runs a Restore. `master_reset`, used by the Electron Plus 3, models the line
  held low and runs none, following MAME's handling of parts with motor
  control. Neither has been checked against the datasheet scan, and MAME alone
  is not a hardware answer.
  ([emu198x#2105](https://github.com/emu198x/emu198x/issues/2105))
- **Raw MFM and lost-data behaviour.** The issue tracker lists the fidelity of
  both as separate work that needs its own evidence, and says not to describe
  all register and command timing as already faithful.
  ([emu198x#276](https://github.com/emu198x/emu198x/issues/276))

## Not modelled

- **Index pulses per drive.** The motor-off count assumes a selected drive. A
  real chip counts index pulses, which stop when no drive is selected.
- **Bit-cell timing.** Timing is a relaxed cycle countdown. Each command
  settles after a fixed number of host cycles, not off a real index or byte
  rate. The once-per-revolution `INDEX` pulse is synthesised so that idle
  polling sees a spinning drive. The source says this is enough to seek, read
  and write a sector image, and not enough to reproduce copy protection that
  times the bit stream. A host can pace the data phase with `set_byte_cycles`;
  by default `DRQ` stays high while bytes remain.
- **Lost data.** `LOST DATA`, where the host fails to service `DRQ` in time, is
  raised only when the host stops part-way through Write Track.
- **Recorded IDs on a flat image.** The chip takes every ID to be right for the
  track the head is on, so it never raises CRC error, seek error or the
  deleted-data mark, and it doesn't compare the track register. Only a disk with
  recorded tracks does those.
- **The time a sector takes to come round.** Sectors on a recorded track pass in
  order, one search after another, but the search takes no longer for the ones
  further round.
- **Read Track.** It is accepted and completes cleanly, but returns nothing.
- **Formats a flat image can't hold.** Write Track stores only sectors that fit the
  image's geometry. Sectors it doesn't lay out again stay as they were, where a
  real disk would lose them. On a disk with recorded tracks it replaces the
  track. It doesn't wait for the index hole.

## Reporting a difference from real hardware

Open an issue on
[emu198x/emu198x](https://github.com/emu198x/emu198x/issues/new/choose),
whether you use this crate on its own or inside the emulator. This
repository takes pull requests but not issues, so that every report is in
one place and nobody has to know which chip is at fault before filing.

The most useful reports name the machine and the controller part, include the
program or register sequence, and say what real hardware does and how you
know: a datasheet page, a recording, or a test disk.

## Contributing

See the [contributing guide](https://github.com/emu198x/.github/blob/main/CONTRIBUTING.md).
A fix should cite the hardware source it follows and come with a test that
fails without it.

## Releases and licence

The crate is versioned on its own and bumps only when it changes; see the
[changelog](https://github.com/emu198x/western-digital-wd1770/blob/main/crates/emu198x-western-digital-wd1770/CHANGELOG.md).
Releases go through release-plz: merging its release pull request tags the
crate and publishes it.

Licensed GPL-2.0-or-later.
