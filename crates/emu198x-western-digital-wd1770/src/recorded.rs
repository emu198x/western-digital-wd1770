//! Disks kept as each track's own list of sectors, with the IDs and marks
//! recorded on them.

/// A sector as it is recorded on a track: its ID field and its data field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedSector {
    id: [u8; 4],
    data: Vec<u8>,
    deleted: bool,
    id_crc_error: bool,
    data_crc_error: bool,
}

impl RecordedSector {
    /// A sound sector with a normal data mark. `id` is the ID field: track,
    /// side, sector and size code. None of it has to match where the sector is.
    ///
    /// Returns `None` unless `data` is as long as the size code says: 128, 256,
    /// 512 or 1,024 bytes. The chip looks at the low two bits of the code.
    #[must_use]
    pub fn new(id: [u8; 4], data: Vec<u8>) -> Option<Self> {
        (data.len() == size_of_code(id[3])).then_some(Self {
            id,
            data,
            deleted: false,
            id_crc_error: false,
            data_crc_error: false,
        })
    }

    /// Give the data field a deleted-data mark, or a normal one.
    #[must_use]
    pub fn with_deleted_mark(mut self, deleted: bool) -> Self {
        self.deleted = deleted;
        self
    }

    /// Say whether the CRC after the ID field is wrong. The chip passes over
    /// such a sector when it looks for one.
    #[must_use]
    pub fn with_id_crc_error(mut self, error: bool) -> Self {
        self.id_crc_error = error;
        self
    }

    /// Say whether the CRC after the data field is wrong.
    #[must_use]
    pub fn with_data_crc_error(mut self, error: bool) -> Self {
        self.data_crc_error = error;
        self
    }

    /// The ID field: track, side, sector and size code.
    #[must_use]
    pub fn id(&self) -> [u8; 4] {
        self.id
    }

    /// The bytes of the data field.
    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Whether the data field has a deleted-data mark.
    #[must_use]
    pub fn is_deleted(&self) -> bool {
        self.deleted
    }

    /// Whether the CRC after the ID field is wrong.
    #[must_use]
    pub fn has_id_crc_error(&self) -> bool {
        self.id_crc_error
    }

    /// Whether the CRC after the data field is wrong.
    #[must_use]
    pub fn has_data_crc_error(&self) -> bool {
        self.data_crc_error
    }
}

/// Bytes in a sector with this size code.
pub(crate) fn size_of_code(code: u8) -> usize {
    128 << (code & 3)
}

/// The tracks of a disk, and where it has turned to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RecordedTracks {
    /// Track-major, then side. Sectors are in the order they pass the head.
    tracks: Vec<Vec<RecordedSector>>,
    /// The place on the track of the next sector to pass the head. It can be
    /// one past the last, and it carries over from track to track.
    next: usize,
    /// Whether the Write Sector in progress writes a deleted-data mark.
    pub(crate) writes_deleted: bool,
}

/// What a saved disk's bytes start with when they hold track lists.
const MAGIC: &[u8] = b"WD177X TRACKS 1\n";

const DELETED: u8 = 0x01;
const ID_CRC_ERROR: u8 = 0x02;
const DATA_CRC_ERROR: u8 = 0x04;

impl RecordedTracks {
    pub(crate) fn new(tracks: Vec<Vec<RecordedSector>>) -> Self {
        Self {
            tracks,
            next: 0,
            writes_deleted: false,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.tracks.len()
    }

    pub(crate) fn track(&self, index: usize) -> Option<&[RecordedSector]> {
        self.tracks.get(index).map(Vec::as_slice)
    }

    /// Let the track turn until a sector that `wanted` accepts has passed the
    /// head, for up to one turn.
    pub(crate) fn find(
        &mut self,
        track: usize,
        wanted: impl Fn(&RecordedSector) -> bool,
    ) -> Option<&RecordedSector> {
        let sectors = self.tracks.get(track)?;
        let count = sectors.len();
        let at = (0..count)
            .map(|ahead| (self.next + ahead) % count)
            .find(|&at| wanted(&sectors[at]))?;
        self.next = at + 1;
        Some(&sectors[at])
    }

    /// The sector [`find`](Self::find) last stopped at.
    pub(crate) fn current(&self, track: usize) -> Option<&RecordedSector> {
        self.tracks.get(track)?.get(self.next.checked_sub(1)?)
    }

    /// Record `data` over the data field of the current sector, if it is still
    /// the sector `number`. Returns whether it was.
    pub(crate) fn write_current(&mut self, track: usize, number: u8, data: &[u8]) -> bool {
        let deleted = self.writes_deleted;
        let current = self.next.checked_sub(1);
        let sector = current.and_then(|at| self.tracks.get_mut(track)?.get_mut(at));
        match sector {
            Some(sector) if sector.id[2] == number && sector.data.len() == data.len() => {
                sector.data.copy_from_slice(data);
                sector.deleted = deleted;
                sector.data_crc_error = false;
                true
            }
            _ => false,
        }
    }

    /// Format a track. `written` is how much of the turn was written, out of
    /// `turn`: the old sectors beyond it stay. Returns whether the track exists.
    pub(crate) fn format(
        &mut self,
        track: usize,
        mut sectors: Vec<RecordedSector>,
        written: usize,
        turn: usize,
    ) -> bool {
        let Some(old) = self.tracks.get_mut(track) else {
            return false;
        };
        let erased = (written * old.len()).div_ceil(turn).min(old.len());
        sectors.extend(old.drain(erased..));
        *old = sectors;
        self.next = 0;
        true
    }

    /// The tracks as bytes, for a saved state.
    pub(crate) fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = MAGIC.to_vec();
        bytes.push(u8::from(self.writes_deleted));
        push_count(&mut bytes, self.next);
        push_count(&mut bytes, self.tracks.len());
        for track in &self.tracks {
            push_count(&mut bytes, track.len());
            for sector in track {
                bytes.extend(sector.id);
                let mut flags = 0;
                for (is_set, flag) in [
                    (sector.deleted, DELETED),
                    (sector.id_crc_error, ID_CRC_ERROR),
                    (sector.data_crc_error, DATA_CRC_ERROR),
                ] {
                    flags |= if is_set { flag } else { 0 };
                }
                bytes.push(flags);
                bytes.extend(&sector.data);
            }
        }
        bytes
    }

    /// Whether these are bytes from [`to_bytes`](Self::to_bytes).
    pub(crate) fn recognises(bytes: &[u8]) -> bool {
        bytes.starts_with(MAGIC)
    }

    /// The tracks that [`to_bytes`](Self::to_bytes) wrote, or `None` if the
    /// bytes are damaged.
    pub(crate) fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let mut rest = bytes.strip_prefix(MAGIC)?;
        let writes_deleted = take(&mut rest, 1)?[0] != 0;
        let next = take_count(&mut rest)?;
        let mut tracks = Vec::new();
        for _ in 0..take_count(&mut rest)? {
            let mut track = Vec::new();
            for _ in 0..take_count(&mut rest)? {
                let id: [u8; 4] = take(&mut rest, 4)?.try_into().ok()?;
                let flags = take(&mut rest, 1)?[0];
                let data = take(&mut rest, size_of_code(id[3]))?.to_vec();
                track.push(RecordedSector {
                    id,
                    data,
                    deleted: flags & DELETED != 0,
                    id_crc_error: flags & ID_CRC_ERROR != 0,
                    data_crc_error: flags & DATA_CRC_ERROR != 0,
                });
            }
            tracks.push(track);
        }
        rest.is_empty().then_some(Self {
            tracks,
            next,
            writes_deleted,
        })
    }
}

/// Counts are four bytes. No track or disk comes near the limit.
fn push_count(bytes: &mut Vec<u8>, count: usize) {
    bytes.extend((count as u32).to_le_bytes());
}

fn take_count(rest: &mut &[u8]) -> Option<usize> {
    let bytes = take(rest, 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes) as usize)
}

fn take<'a>(rest: &mut &'a [u8], count: usize) -> Option<&'a [u8]> {
    let (taken, left) = rest.split_at_checked(count)?;
    *rest = left;
    Some(taken)
}
