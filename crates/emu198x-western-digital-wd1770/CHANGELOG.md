# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.12](https://github.com/emu198x/western-digital-wd1770/compare/emu198x-western-digital-wd1770-v0.1.11...emu198x-western-digital-wd1770-v0.1.12) - 2027-01-02

### Fixed

- keep the index pulse out of the status after a sector read

## [0.1.11](https://github.com/emu198x/western-digital-wd1770/compare/emu198x-western-digital-wd1770-v0.1.10...emu198x-western-digital-wd1770-v0.1.11) - 2027-01-02

### Added

- let a host give each drive its own head position

## [0.1.10](https://github.com/emu198x/western-digital-wd1770/compare/emu198x-western-digital-wd1770-v0.1.9...emu198x-western-digital-wd1770-v0.1.10) - 2026-12-31

### Added

- read and write disks whose sectors do not fit a grid

## [0.1.9](https://github.com/emu198x/western-digital-wd1770/compare/emu198x-western-digital-wd1770-v0.1.8...emu198x-western-digital-wd1770-v0.1.9) - 2026-12-29

### Fixed

- give no index pulses from an empty drive

## [0.1.8](https://github.com/emu198x/western-digital-wd1770/compare/emu198x-western-digital-wd1770-v0.1.7...emu198x-western-digital-wd1770-v0.1.8) - 2026-12-29

### Performance

- run a busy WD1770 through many cycles at once

## [0.1.7](https://github.com/emu198x/western-digital-wd1770/compare/emu198x-western-digital-wd1770-v0.1.6...emu198x-western-digital-wd1770-v0.1.7) - 2026-12-29

### Performance

- run an idle WD1770 through many cycles at once

## [0.1.6](https://github.com/emu198x/western-digital-wd1770/compare/emu198x-western-digital-wd1770-v0.1.5...emu198x-western-digital-wd1770-v0.1.6) - 2026-12-26

### Added

- format disks with Write Track

## [0.1.5](https://github.com/emu198x/western-digital-wd1770/compare/emu198x-western-digital-wd1770-v0.1.4...emu198x-western-digital-wd1770-v0.1.5) - 2026-12-24

### Fixed

- end a verify when the next sector header passes

## [0.1.4](https://github.com/emu198x/western-digital-wd1770/compare/emu198x-western-digital-wd1770-v0.1.3...emu198x-western-digital-wd1770-v0.1.4) - 2026-12-24

### Fixed

- keep a sector's first bytes when the host touches the chip early

## [0.1.3](https://github.com/emu198x/western-digital-wd1770/compare/emu198x-western-digital-wd1770-v0.1.2...emu198x-western-digital-wd1770-v0.1.3) - 2026-12-24

### Added

- let a machine ask for real head and motor times

## [0.1.2](https://github.com/emu198x/western-digital-wd1770/compare/emu198x-western-digital-wd1770-v0.1.1...emu198x-western-digital-wd1770-v0.1.2) - 2026-12-24

### Added

- let a machine have the drive motor stop when idle

## [0.1.1]

### Added

- `Disk::sectors_per_track` and `Disk::first_sector_id` expose the configured
  sector geometry so a mounted disk can be exported with its original layout.

## 0.1.0

### Added

- First release under the `emu198x-western-digital-wd1770` name. Until now the crate was
  `western-digital-wd1770`, versioned with the Emu198x suite and unpublished.
- `Wd1770::set_byte_cycles` paces the data phase. Taking a byte drops `DRQ`
  until the next one arrives, and `INTRQ` follows the two CRC bytes, so a host
  on an edge-triggered interrupt such as the BBC B+'s NMI sees every edge.
  Zero, the default, keeps the old behaviour.
- `Disk::sides` reports how many sides a disk has.
- `Wd1770::reset` pulses the master-reset pin: the controller clears and runs
  a Restore, keeping its disks and drive selection.
- `Wd1770::master_reset` takes the master-reset pin low with no Restore to
  follow, as MAME reads it for the WD1770. Any command stops, the status
  clears and the sector register returns to 1; the track register is kept.
  The Electron Plus 3 needs this reading, the BBC B+ the one in `reset`.
- `Disk::tracks` and `Disk::is_write_protected` report the rest of a disk's
  geometry, for exporting it as the image it came from.

### Changed

- The serialised state gains the byte time and the countdown to the next
  byte, so snapshots that hold a `Wd1770` change shape.
