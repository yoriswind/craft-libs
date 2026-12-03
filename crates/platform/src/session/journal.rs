//! Native editing-session recovery. Complete checkpoints and individual journal
//! records are published independently under fresh names. An interrupted write
//! cannot replace a previously committed record.
//!
//! Use one app-private directory per editing session. The caller supplies a
//! stable stream identity and owns the encoding and application of edit and
//! cursor records. This layer supplies ordered bytes, not command replay.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

use super::checkpoint::{self, Payload};

/// Bounds for loading a checkpoint and its recent journal.
#[derive(Clone, Copy)]
pub struct Limits {
    /// Snapshot and history limits for a complete checkpoint.
    pub checkpoint: checkpoint::Limits,
    /// Maximum encoded bytes in one edit or cursor record.
    pub record_bytes: usize,
    /// Maximum number of journal files examined in this directory.
    pub files: usize,
    /// Maximum total bytes loaded for records following the recovered checkpoint.
    pub replay_bytes: usize,
}

/// The app operation whose versioned bytes a record contains.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// A newly committed edit and its resulting history state.
    Edit,
    /// A change to the active position within existing history.
    Cursor,
}

/// One verified record after the checkpoint.
#[derive(Debug)]
pub struct Entry {
    /// The position in this journal, independent of the app's history cursor.
    pub position: u64,
    /// The operation represented in the payload.
    pub event: Event,
    /// App-owned record and version.
    pub payload: Payload,
}

/// A full checkpoint and the contiguous journal prefix following it.
#[derive(Debug)]
pub struct Recovery {
    /// The journal position covered by this checkpoint.
    pub checkpoint_position: u64,
    /// The current document data at that position.
    pub snapshot: Payload,
    /// The history and cursor at that position.
    pub history: Payload,
    /// Verified records in the order the app must apply them.
    pub entries: Vec<Entry>,
    /// Position of an unreadable or missing record or checkpoint, if any.
    ///
    /// A damaged journal can be recovered through the verified prefix. The
    /// returned writer refuses more writes to the damaged stream.
    pub interrupted_at: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Base,
    Record(Event),
}

impl Kind {
    fn extension(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::Record(Event::Edit) => "edit",
            Self::Record(Event::Cursor) => "cursor",
        }
    }

    fn from_extension(extension: &str) -> Option<Self> {
        match extension {
            "base" => Some(Self::Base),
            "edit" => Some(Self::Record(Event::Edit)),
            "cursor" => Some(Self::Record(Event::Cursor)),
            _ => None,
        }
    }
}

/// A single writer holding the exclusive lock for an app-private journal directory.
pub struct Journal {
    directory: PathBuf,
    identity: [u8; 32],
    _lease: File,
    limits: Limits,
    checkpoint_position: Option<u64>,
    position: u64,
    files: usize,
    replay_bytes: usize,
    writable: bool,
}

impl Journal {
    /// Claim an existing private directory and read its latest usable checkpoint.
    /// Use the same nonempty identity whenever reopening that directory. The lock
    /// file is retained so every opener contends on the same filesystem object.
    pub fn open(directory: &Path, identity: &str, limits: Limits) -> io::Result<(Self, Option<Recovery>)> {
        if identity.is_empty() || limits.files < 5 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a recovery journal needs an identity and room for two checkpoints and rollover",
            ));
        }
        if !fs::symlink_metadata(directory)?.is_dir() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "expected an existing private journal directory"));
        }
        let lease = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(directory.join("journal.lock"))?;
        match lease.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(io::Error::new(io::ErrorKind::WouldBlock, "an editor already owns this journal")),
            Err(TryLockError::Error(error)) => return Err(error),
        }
        let mut journal = Self {
            directory: directory.to_owned(),
            identity: *blake3::hash(identity.as_bytes()).as_bytes(),
            _lease: lease,
            limits,
            checkpoint_position: None,
            position: 0,
            files: 0,
            replay_bytes: 0,
            writable: true,
        };
        let recovery = journal.load()?;
        Ok((journal, recovery))
    }

    /// Publish a complete checkpoint at the latest committed position. The first
    /// checkpoint is at zero. Rollover leaves all previous recovery files intact.
    pub fn checkpoint(&mut self, snapshot: &Payload, history: &Payload) -> io::Result<u64> {
        self.ensure_writable()?;
        if self.checkpoint_position == Some(self.position)
            || snapshot.bytes.len() > self.limits.checkpoint.snapshot_bytes
            || history.bytes.len() > self.limits.checkpoint.history_bytes
        {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "checkpoint already covers this position or exceeds its byte bounds"));
        }
        self.publish(self.position, Kind::Base, snapshot, Some(history))?;
        self.checkpoint_position = Some(self.position);
        self.replay_bytes = 0;
        Ok(self.position)
    }

    /// Publish one edit or cursor change after the current committed position.
    /// A failed publish leaves the earlier committed prefix untouched.
    pub fn record(&mut self, event: Event, payload: &Payload) -> io::Result<u64> {
        self.ensure_writable()?;
        if self.checkpoint_position.is_none() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "publish a checkpoint before recording edits"));
        }
        let replay_bytes = self.replay_bytes.checked_add(payload.bytes.len()).filter(|size| *size <= self.limits.replay_bytes);
        let Some(replay_bytes) = replay_bytes.filter(|_| payload.bytes.len() <= self.limits.record_bytes) else {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "journal needs a checkpoint rollover before accepting this record"));
        };
        if self.files + 1 >= self.limits.files {
            return Err(io::Error::other("publish a rollover checkpoint before the journal fills"));
        }
        let position = self.position.checked_add(1).ok_or_else(|| io::Error::other("journal position exhausted"))?;
        self.publish(position, Kind::Record(event), payload, None)?;
        self.replay_bytes = replay_bytes;
        self.position = position;
        Ok(position)
    }

    /// Retire files already covered by the next-to-latest verified checkpoint.
    ///
    /// Both newest complete checkpoints are reread before removal. Keep their
    /// required records so recovery can still use the previous checkpoint if
    /// the newest is unreadable. Return the number successfully removed.
    /// Directory publication has the durability guarantees of the filesystem
    /// and craft-atomic, including its platform-specific directory flush.
    pub fn retire_covered(&mut self) -> io::Result<usize> {
        if !self.writable {
            return Err(io::Error::other("cannot retire files from an interrupted journal"));
        }
        let Some(current) = self.checkpoint_position else { return Ok(0) };
        let files = self.scan()?;
        self.complete_checkpoint(current)?;
        let previous = files.iter().filter(|(position, kind)| *kind == Kind::Base && *position < current).map(|(position, _)| *position).max();
        let Some(previous) = previous else { return Ok(0) };
        self.complete_checkpoint(previous)?;

        let mut retired = 0;
        for (position, kind) in files {
            let covered = match kind {
                Kind::Base => position < previous,
                Kind::Record(_) => position <= previous,
            };
            if covered {
                let limits = match kind {
                    Kind::Base => self.limits.checkpoint,
                    Kind::Record(_) => checkpoint::Limits { snapshot_bytes: self.limits.record_bytes, history_bytes: 0 },
                };
                // A mismatched or unreadable file is preserved for diagnosis.
                if self.read(position, kind, limits).is_ok_and(|entry| entry.history.is_ok()) {
                    fs::remove_file(self.path(position, kind))?;
                    self.files -= 1;
                    retired += 1;
                }
            }
        }
        Ok(retired)
    }

    fn complete_checkpoint(&self, position: u64) -> io::Result<(Payload, Payload)> {
        let content = self.read(position, Kind::Base, self.limits.checkpoint)?;
        let history = content.history?.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "journal checkpoint has no history"))?;
        Ok((content.snapshot, history))
    }

    fn ensure_writable(&self) -> io::Result<()> {
        if !self.writable || self.files >= self.limits.files {
            return Err(io::Error::other("journal cannot accept writes after an interruption or at its file limit"));
        }
        Ok(())
    }

    fn publish(&mut self, position: u64, kind: Kind, snapshot: &Payload, history: Option<&Payload>) -> io::Result<()> {
        let path = self.path(position, kind);
        let result = checkpoint::save_new(&path, &self.binding(position, kind), snapshot, history);
        if result.is_err() {
            // The underlying filesystem may have placed all or part of a file.
            // Require a recovery read before attempting another write.
            self.writable = false;
        } else {
            self.files += 1;
        }
        result
    }

    fn path(&self, position: u64, kind: Kind) -> PathBuf {
        self.directory.join(format!("{position:020}.{}", kind.extension()))
    }

    fn binding(&self, position: u64, kind: Kind) -> String {
        let mut hash = blake3::Hasher::new();
        hash.update(b"craft-editing-session-journal-v1");
        hash.update(&self.identity);
        hash.update(&position.to_le_bytes());
        hash.update(kind.extension().as_bytes());
        hash.finalize().to_hex().to_string()
    }

    fn read(&self, position: u64, kind: Kind, limits: checkpoint::Limits) -> io::Result<checkpoint::Checkpoint> {
        let path = self.path(position, kind);
        if !fs::symlink_metadata(&path)?.is_file() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "journal entry is not a regular file"));
        }
        checkpoint::read(File::open(path)?, &self.binding(position, kind), limits)
    }

    fn scan(&self) -> io::Result<Vec<(u64, Kind)>> {
        let mut files = Vec::new();
        for file in fs::read_dir(&self.directory)? {
            let file = file?;
            let name = file.file_name();
            let Some((stem, extension)) = name.to_str().and_then(|name| name.split_once('.')) else { continue };
            let (Ok(position), Some(kind)) = (stem.parse::<u64>(), Kind::from_extension(extension)) else { continue };
            if stem != format!("{position:020}") {
                continue;
            }
            if files.len() >= self.limits.files {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "journal directory exceeds its file bound"));
            }
            files.push((position, kind));
        }
        Ok(files)
    }

    fn load(&mut self) -> io::Result<Option<Recovery>> {
        let files = self.scan()?;
        self.files = files.len();
        let mut bases = Vec::new();
        let mut records = Vec::new();
        for (position, kind) in files {
            match kind {
                Kind::Base => bases.push(position),
                Kind::Record(event) => records.push((position, event)),
            }
        }
        if self.files == 0 {
            return Ok(None);
        }

        bases.sort_unstable();
        let mut interrupted_at = None;
        let mut base = None;
        for position in bases.into_iter().rev() {
            if let Ok((snapshot, history)) = self.complete_checkpoint(position) {
                base = Some((position, snapshot, history));
                break;
            }
            interrupted_at = Some(position);
        }
        let (checkpoint_position, snapshot, history) =
            base.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "journal has no usable checkpoint"))?;
        self.checkpoint_position = Some(checkpoint_position);
        self.position = checkpoint_position;

        records.sort_unstable_by_key(|(position, _)| *position);
        let mut entries = Vec::new();
        let mut records = records.into_iter().filter(|(position, _)| *position > checkpoint_position).peekable();
        while let Some((position, event)) = records.next() {
            let expected = self.position + 1;
            if position != expected || records.peek().is_some_and(|(next, _)| *next == position) {
                interrupted_at = Some(expected);
                break;
            }
            let maximum = self.limits.record_bytes.min(self.limits.replay_bytes - self.replay_bytes);
            let Ok(contents) = self.read(position, Kind::Record(event), checkpoint::Limits { snapshot_bytes: maximum, history_bytes: 0 }) else {
                interrupted_at = Some(position);
                break;
            };
            if !matches!(contents.history, Ok(None)) {
                interrupted_at = Some(position);
                break;
            }
            self.replay_bytes += contents.snapshot.bytes.len();
            self.position = position;
            entries.push(Entry { position, event, payload: contents.snapshot });
        }
        self.writable = interrupted_at.is_none();
        Ok(Some(Recovery { checkpoint_position, snapshot, history, entries, interrupted_at }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: Limits =
        Limits { checkpoint: checkpoint::Limits { snapshot_bytes: 128, history_bytes: 128 }, record_bytes: 64, files: 16, replay_bytes: 128 };

    fn payload(bytes: &[u8]) -> Payload {
        Payload { version: 1, bytes: bytes.to_vec() }
    }

    #[test]
    fn recovers_edits_and_cursor_changes_then_rolls_over() {
        let dir = craft_testkit::TempDir::new("journal-rollover").unwrap();
        let (mut journal, initial) = Journal::open(dir.path(), "doc-1", LIMITS).unwrap();
        assert!(initial.is_none());
        assert_eq!(journal.checkpoint(&payload(b"initial"), &payload(b"initial-history")).unwrap(), 0);
        assert_eq!(journal.record(Event::Edit, &payload(b"brush outcome")).unwrap(), 1);
        assert_eq!(journal.record(Event::Cursor, &payload(b"undo")).unwrap(), 2);
        drop(journal);

        let (mut journal, recovery) = Journal::open(dir.path(), "doc-1", LIMITS).unwrap();
        let recovery = recovery.unwrap();
        assert_eq!(recovery.snapshot, payload(b"initial"));
        assert_eq!(recovery.entries[0].event, Event::Edit);
        assert_eq!(recovery.entries[0].payload, payload(b"brush outcome"));
        assert_eq!(recovery.entries[1].event, Event::Cursor);
        assert_eq!(recovery.entries[1].payload, payload(b"undo"));
        assert_eq!(journal.checkpoint(&payload(b"rolled"), &payload(b"rolled-history")).unwrap(), 2);
        assert!(journal.path(0, Kind::Base).is_file());
        assert!(journal.path(1, Kind::Record(Event::Edit)).is_file());
        drop(journal);

        let (_, recovery) = Journal::open(dir.path(), "doc-1", LIMITS).unwrap();
        let recovery = recovery.unwrap();
        assert_eq!(recovery.checkpoint_position, 2);
        assert_eq!(recovery.history, payload(b"rolled-history"));
        assert!(recovery.entries.is_empty());
    }

    #[test]
    fn torn_rollover_preserves_the_previous_checkpoint_and_committed_prefix() {
        let dir = craft_testkit::TempDir::new("journal-interrupted").unwrap();
        let (mut journal, _) = Journal::open(dir.path(), "doc-1", LIMITS).unwrap();
        journal.checkpoint(&payload(b"original"), &payload(b"original-history")).unwrap();
        journal.record(Event::Edit, &payload(b"verified edit")).unwrap();
        let interrupted = journal.path(1, Kind::Base);
        fs::write(&interrupted, b"partial checkpoint").unwrap();
        assert!(journal.checkpoint(&payload(b"rollover"), &payload(b"new-history")).is_err());
        drop(journal);

        let (mut journal, recovery) = Journal::open(dir.path(), "doc-1", LIMITS).unwrap();
        let recovery = recovery.unwrap();
        assert_eq!(recovery.snapshot, payload(b"original"));
        assert_eq!(recovery.entries.len(), 1);
        assert_eq!(recovery.entries[0].payload, payload(b"verified edit"));
        assert_eq!(recovery.interrupted_at, Some(1));
        assert!(journal.record(Event::Cursor, &payload(b"must not commit")).is_err());
        assert_eq!(fs::read(interrupted).unwrap(), b"partial checkpoint");
    }

    #[test]
    fn a_full_journal_can_roll_over_and_retain_a_recoverable_previous_generation() {
        let dir = craft_testkit::TempDir::new("journal-retire").unwrap();
        let limits = Limits { files: 5, ..LIMITS };
        let (mut journal, _) = Journal::open(dir.path(), "doc-1", limits).unwrap();
        journal.checkpoint(&payload(b"first"), &payload(b"first-history")).unwrap();
        journal.record(Event::Edit, &payload(b"first edit")).unwrap();
        journal.checkpoint(&payload(b"second"), &payload(b"second-history")).unwrap();
        assert_eq!(journal.retire_covered().unwrap(), 0);
        journal.record(Event::Cursor, &payload(b"undo at position two")).unwrap();
        assert!(journal.record(Event::Edit, &payload(b"wait for checkpoint")).is_err());
        journal.checkpoint(&payload(b"third"), &payload(b"third-history")).unwrap();
        assert_eq!(journal.retire_covered().unwrap(), 2);
        assert!(!journal.path(0, Kind::Base).exists());
        assert!(!journal.path(1, Kind::Record(Event::Edit)).exists());
        let latest = journal.path(2, Kind::Base);
        drop(journal);

        fs::write(latest, b"damaged").unwrap();
        let (_, recovery) = Journal::open(dir.path(), "doc-1", limits).unwrap();
        let recovery = recovery.unwrap();
        assert_eq!(recovery.snapshot, payload(b"second"));
        assert_eq!(recovery.history, payload(b"second-history"));
        assert_eq!(recovery.entries.len(), 1);
        assert_eq!(recovery.entries[0].payload, payload(b"undo at position two"));
        assert_eq!(recovery.interrupted_at, Some(2));
    }

    #[test]
    fn binds_records_to_the_session_and_refuses_a_second_writer() {
        let dir = craft_testkit::TempDir::new("journal-owner").unwrap();
        let other = craft_testkit::TempDir::new("journal-foreign").unwrap();
        let (mut journal, _) = Journal::open(dir.path(), "doc-1", LIMITS).unwrap();
        assert!(matches!(Journal::open(dir.path(), "doc-1", LIMITS), Err(error) if error.kind() == io::ErrorKind::WouldBlock));
        journal.checkpoint(&payload(b"first"), &payload(b"first-history")).unwrap();
        let (mut foreign, _) = Journal::open(other.path(), "doc-2", LIMITS).unwrap();
        foreign.checkpoint(&payload(b"second"), &payload(b"second-history")).unwrap();
        foreign.record(Event::Edit, &payload(b"foreign edit")).unwrap();
        let kind = Kind::Record(Event::Edit);
        fs::copy(foreign.path(1, kind), journal.path(1, kind)).unwrap();
        drop(journal);

        let (_, recovery) = Journal::open(dir.path(), "doc-1", LIMITS).unwrap();
        let recovery = recovery.unwrap();
        assert!(recovery.entries.is_empty());
        assert_eq!(recovery.interrupted_at, Some(1));
    }
}
