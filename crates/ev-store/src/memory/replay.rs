//! Replay locators refer to the authoritative, append-only journal bytes.
use super::{Version, consolidate::StoredRecord};
use crate::{Result, fs, invalid};
use std::{
    fs::{File, Metadata},
    os::unix::fs::{FileExt, MetadataExt},
    path::{Path, PathBuf},
    sync::Arc,
};

pub(super) const PAGE_RECORDS: usize = 128;
pub(super) const PAGE_BYTES: usize = 128 << 10;

#[derive(PartialEq, Eq, Hash)]
pub(super) struct Journal {
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl Journal {
    pub(super) fn new(path: PathBuf, metadata: &Metadata) -> Self {
        Self {
            path,
            device: metadata.dev(),
            inode: metadata.ino(),
        }
    }

    fn open(&self) -> Result<File> {
        let file = fs::open_file(&self.path, fs::OpenMode::ReadOnly)?;
        let metadata = file.metadata()?;
        if (metadata.dev(), metadata.ino()) != (self.device, self.inode) {
            return Err(invalid("memory replay journal was replaced"));
        }
        Ok(file)
    }
}

#[derive(Clone)]
pub(super) struct Locator {
    pub(super) journal: Arc<Journal>,
    offset: u64,
    len: usize,
    member: usize,
    size: usize,
}

impl Locator {
    pub(super) fn new(
        journal: &Arc<Journal>,
        offset: u64,
        len: usize,
        member: usize,
        version: &Version,
    ) -> Self {
        Self {
            journal: Arc::clone(journal),
            offset,
            len,
            member,
            size: record_bytes(version),
        }
    }
}

/// A fixed unread suffix of shared journal locators, without open files or fact payloads.
pub struct Replay {
    unread: im::Vector<Locator>,
    next: u64,
}

impl Replay {
    pub(super) fn new(index: &im::Vector<Locator>, next: usize) -> Self {
        Self {
            unread: index.clone().split_off(next),
            next: next as u64 + 1,
        }
    }

    pub fn has_more(&self) -> bool {
        !self.unread.is_empty()
    }

    pub fn next_seq(&self) -> u64 {
        self.next
    }

    /// Read one typed page, allowing one oversized record to make progress.
    pub fn next_page(&mut self) -> Result<Vec<Version>> {
        let mut budget = PAGE_BYTES;
        let count = self
            .unread
            .iter()
            .take(PAGE_RECORDS)
            .enumerate()
            .take_while(|(i, location)| {
                if *i != 0 && location.size > budget {
                    return false;
                }
                budget = budget.saturating_sub(location.size);
                true
            })
            .count();
        let mut page = Vec::with_capacity(count);
        let mut current: Option<(&Journal, File)> = None;
        let mut decoded = None;
        let mut line = Vec::new();
        for location in self.unread.iter().take(count) {
            if current
                .as_ref()
                .is_none_or(|(journal, _)| *journal != location.journal.as_ref())
            {
                current = Some((&location.journal, location.journal.open()?));
                decoded = None;
            }
            if decoded
                .as_ref()
                .is_none_or(|(offset, _)| *offset != location.offset)
            {
                line.resize(location.len, 0);
                current
                    .as_ref()
                    .unwrap()
                    .1
                    .read_exact_at(&mut line, location.offset)?;
                decoded = Some((
                    location.offset,
                    serde_json::from_slice::<StoredRecord>(&line)?,
                ));
            }
            let mut version = decoded
                .as_mut()
                .unwrap()
                .1
                .take_version(location.member)
                .ok_or_else(|| invalid("memory replay journal record does not match its index"))?;
            version.seq = self.next + page.len() as u64;
            page.push(version);
        }
        // a failed page leaves the cursor untouched.
        self.unread = self.unread.split_off(count);
        self.next += count as u64;
        Ok(page)
    }
}

pub(super) fn record_bytes(version: &Version) -> usize {
    fn source(source: &super::FactSource) -> usize {
        source.session.len()
            + source.turn.len()
            + source.call.len()
            + source.client.len()
            + source.routine.len()
            + source.machine.len()
    }
    let fact = &version.fact;
    size_of::<Version>()
        + fact.id.len()
        + fact.level.len()
        + fact.scope.len()
        + fact.text.len()
        + fact
            .tags
            .iter()
            .map(|tag| size_of::<String>() + tag.len())
            .sum::<usize>()
        + source(&fact.source)
        + version.change.len()
        + source(&version.by)
        + version.reason.len()
}

/// Keep a location into a journal line without including its trailing newline.
pub(super) fn append(path: &Path, bytes: &[u8]) -> Result<(Arc<Journal>, u64, usize)> {
    let (offset, metadata) = fs::append_at(path, bytes)?;
    Ok((
        Arc::new(Journal::new(path.to_path_buf(), &metadata)),
        offset,
        bytes.len() - 1,
    ))
}
