// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Bounded-cost file fingerprints for local change detection, not integrity verification.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const SAMPLE_SIZE: usize = 1024;
type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

/// Hash a file's length and the SHA-256 digests of its first, middle and last
/// 1 KiB. Files no larger than 3 KiB are hashed completely. For larger files,
/// at most 3 KiB of content is read, regardless of the total length.
///
/// This is a sampled change detector: edits outside the sample windows can
/// have the same digest. The validation cache separately checks timestamps,
/// size and (on Unix) permission/change metadata. Not a cryptographic proof
/// of the complete file's contents.
pub fn sampled_file_hash(path: impl AsRef<Path>) -> io::Result<[u8; 32]> {
    let path = path.as_ref();
    let metadata = fs::metadata(path)?;
    sampled_file_hash_with_metadata(path, &metadata)
}

fn verify_same_file(before: &fs::Metadata, after: &fs::Metadata) -> io::Result<()> {
    if !after.is_file() || before.len() != after.len() || before.modified()? != after.modified()? {
        return Err(io::Error::other("file changed during hashing"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if before.dev() != after.dev()
            || before.ino() != after.ino()
            || before.ctime() != after.ctime()
            || before.ctime_nsec() != after.ctime_nsec()
        {
            return Err(io::Error::other("file changed during hashing"));
        }
    }
    Ok(())
}

fn sampled_file_hash_with_metadata(path: &Path, expected: &fs::Metadata) -> io::Result<[u8; 32]> {
    if !expected.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular file",
        ));
    }
    let mut file = File::open(path)?;
    let before = file.metadata()?;
    verify_same_file(expected, &before)?;
    let digest = sample(&mut file, before.len())?;
    verify_same_file(&before, &file.metadata()?)?;
    Ok(digest)
}

fn sample(reader: &mut (impl Read + Seek), len: u64) -> io::Result<[u8; 32]> {
    let mut hash = Sha256::new();
    hash.update(b"build-wrapper/sampled-file/v1");
    hash.update(len.to_le_bytes());
    let mut buffer = [0; SAMPLE_SIZE * 3];
    if len <= buffer.len() as u64 {
        reader.seek(SeekFrom::Start(0))?;
        let bytes = &mut buffer[..len as usize];
        reader.read_exact(bytes)?;
        hash.update(Sha256::digest(bytes));
    } else {
        let size = SAMPLE_SIZE as u64;
        for offset in [0, (len - size) / 2, len - size] {
            reader.seek(SeekFrom::Start(offset))?;
            let bytes = &mut buffer[..SAMPLE_SIZE];
            reader.read_exact(bytes)?;
            hash.update(offset.to_le_bytes());
            hash.update(Sha256::digest(bytes));
        }
    }
    Ok(hash.finalize().into())
}

/// Exact content identity for the wrapper executable and declarative config.
/// Self-installation can replace its file with an identical executable, so
/// metadata cannot be substituted for an exact executable content identity.
pub(crate) fn full_file_hash(path: &Path) -> io::Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let before = file.metadata()?;
    verify_same_file(&before, &fs::metadata(path)?)?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 65536];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    verify_same_file(&before, &file.metadata()?)?;
    verify_same_file(&before, &fs::metadata(path)?)?;
    Ok(hash.finalize().into())
}

pub(crate) fn hex_digest(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut result = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        result.push(HEX[(byte >> 4) as usize] as char);
        result.push(HEX[(byte & 15) as usize] as char);
    }
    result
}

// A persistent memo is an optimization, never a substitute for checking
// the current metadata. On platforms without Unix change/identity metadata
// do not reuse samples across scans.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct FileStamp {
    len: u64,
    modified: u128,
    #[cfg(unix)]
    identity: (u64, u64, u32, i64, i64),
}

impl FileStamp {
    fn new(metadata: &fs::Metadata) -> io::Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Ok(Self {
            len: metadata.len(),
            modified: metadata
                .modified()?
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(io::Error::other)?
                .as_nanos(),
            #[cfg(unix)]
            identity: (
                metadata.dev(),
                metadata.ino(),
                metadata.mode(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            ),
        })
    }

    fn reusable(&self) -> bool {
        #[cfg(unix)]
        {
            let Ok(now) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) else {
                return false;
            };
            self.reusable_at(now.as_nanos())
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    #[cfg(unix)]
    fn reusable_at(&self, now: u128) -> bool {
        // Avoid reuse within the filesystem timestamp tick, including coarse
        // second-level timestamps. Compare both times at full precision so
        // eligibility does not depend on where within a second we started.
        const SECOND: u128 = 1_000_000_000;
        let (_, _, _, changed_secs, changed_nanos) = self.identity;
        if changed_secs < 0 || !(0..1_000_000_000).contains(&changed_nanos) {
            return false;
        }
        let changed = changed_secs as u128 * SECOND + changed_nanos as u128;
        now.checked_sub(2 * SECOND)
            .is_some_and(|cutoff| changed.max(self.modified) <= cutoff)
    }
}

#[derive(Serialize, Deserialize)]
struct SampleRecord {
    stamp: FileStamp,
    digest: [u8; 32],
    #[serde(default)]
    full: bool,
    #[serde(skip)]
    used: bool,
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct SampleCache {
    entries: BTreeMap<PathBuf, SampleRecord>,
    #[serde(skip)]
    pub(crate) reused: usize,
    #[serde(skip)]
    pub(crate) read: usize,
}

impl SampleCache {
    fn sample(&mut self, path: &Path, metadata: &fs::Metadata, full: bool) -> Fallible<[u8; 32]> {
        let stamp = FileStamp::new(metadata)?;
        if path.to_str().is_some()
            && stamp.reusable()
            && let Some(record) = self.entries.get_mut(path)
            && record.stamp == stamp
            && record.full == full
        {
            record.used = true;
            self.reused += 1;
            return Ok(record.digest);
        }
        let digest = if full {
            let digest = full_file_hash(path)?;
            verify_same_file(metadata, &fs::metadata(path)?)?;
            digest
        } else {
            sampled_file_hash_with_metadata(path, metadata)?
        };
        self.read += 1;
        if path.to_str().is_some() {
            self.entries.insert(
                path.to_owned(),
                SampleRecord {
                    stamp,
                    digest,
                    full,
                    used: true,
                },
            );
        }
        Ok(digest)
    }

    pub(crate) fn begin_scan(&mut self) {
        for record in self.entries.values_mut() {
            record.used = false;
        }
    }

    pub(crate) fn diagnostic_files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        self.entries
            .iter()
            .filter(|(_, record)| record.used)
            .filter_map(|(path, record)| {
                serde_json::to_vec(&(&record.stamp, &record.digest))
                    .ok()
                    .map(|value| (path.clone(), value))
            })
            .collect()
    }

    pub(crate) fn prune(&mut self) {
        self.entries.retain(|_, record| record.used);
    }
}

#[derive(Default)]
pub(crate) struct Fingerprint<'a> {
    digest: Sha256,
    samples: Option<&'a RefCell<SampleCache>>,
    exact_config: bool,
}
impl<'a> Fingerprint<'a> {
    pub(crate) fn with_samples(samples: &'a RefCell<SampleCache>) -> Self {
        Self {
            samples: Some(samples),
            ..Self::default()
        }
    }

    /// Declarative package/configuration inventories depend on exact content
    /// and permissions, not on timestamps of files rewritten identically.
    /// Source and tool fingerprints retain the normal metadata checks.
    pub(crate) fn exact_configuration<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let previous = self.exact_config;
        self.exact_config = true;
        let result = f(self);
        self.exact_config = previous;
        result
    }

    pub(crate) fn checkpoint(&self) -> String {
        hex_digest(&self.digest.clone().finalize())
    }

    pub(crate) fn bytes(&mut self, value: &[u8]) {
        self.digest.update((value.len() as u64).to_le_bytes());
        self.digest.update(value);
    }
    pub(crate) fn path(&mut self, path: &Path) {
        self.bytes(path.as_os_str().as_encoded_bytes());
    }
    pub(crate) fn finish(self) -> String {
        hex_digest(&self.digest.finalize())
    }
    fn stamp(&mut self, metadata: &fs::Metadata) -> Fallible<()> {
        self.bytes(&metadata.len().to_le_bytes());
        self.bytes(
            &metadata
                .modified()?
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
                .to_le_bytes(),
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            self.bytes(&metadata.mode().to_le_bytes());
            self.bytes(&metadata.ctime().to_le_bytes());
            self.bytes(&metadata.ctime_nsec().to_le_bytes());
        }
        Ok(())
    }
    pub(crate) fn file(&mut self, path: &Path, content: bool) -> Fallible<()> {
        let metadata = fs::symlink_metadata(path)?;
        self.file_with_metadata(path, &metadata, content)
    }
    pub(crate) fn file_with_metadata(
        &mut self,
        path: &Path,
        metadata: &fs::Metadata,
        content: bool,
    ) -> Fallible<()> {
        self.path(path);
        if metadata.is_symlink() {
            self.bytes(b"symlink");
            self.path(&fs::read_link(path)?);
            let resolved = path.canonicalize()?;
            if !resolved.is_file() {
                return Err("untracked directory symlink".into());
            }
            return self.file(&resolved, content);
        }
        if !metadata.is_file() {
            return Err("not a regular file".into());
        }
        if self.exact_config && content {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                self.bytes(&metadata.mode().to_le_bytes());
            }
            let digest = match self.samples {
                Some(samples) => samples.borrow_mut().sample(path, metadata, true)?,
                None => {
                    let digest = full_file_hash(path)?;
                    verify_same_file(metadata, &fs::metadata(path)?)?;
                    digest
                }
            };
            self.bytes(&digest);
            return Ok(());
        }
        self.stamp(metadata)?;
        if content {
            let digest = match self.samples {
                Some(samples) => samples.borrow_mut().sample(path, metadata, false)?,
                None => sampled_file_hash_with_metadata(path, metadata)?,
            };
            self.bytes(&digest);
        }
        Ok(())
    }
    pub(crate) fn optional(&mut self, path: &Path, content: bool) -> Fallible<()> {
        self.path(path);
        match fs::symlink_metadata(path) {
            Ok(metadata) => self.file_with_metadata(path, &metadata, content),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                self.bytes(b"absent");
                Ok(())
            }
            Err(err) => Err(err.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    struct Counted {
        cursor: Cursor<Vec<u8>>,
        bytes: usize,
    }
    impl Read for Counted {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.cursor.read(buf)?;
            self.bytes += n;
            Ok(n)
        }
    }
    impl Seek for Counted {
        fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
            self.cursor.seek(position)
        }
    }
    fn digest(bytes: Vec<u8>) -> ([u8; 32], usize) {
        let len = bytes.len() as u64;
        let mut reader = Counted {
            cursor: Cursor::new(bytes),
            bytes: 0,
        };
        let result = sample(&mut reader, len).unwrap();
        (result, reader.bytes)
    }
    #[cfg(unix)]
    #[test]
    fn sample_reuse_guard_uses_full_timestamp_precision() {
        let mut stamp = FileStamp {
            len: 1,
            modified: 100_100_000_000,
            identity: (1, 1, 0, 100, 900_000_000),
        };
        // ctime is the more recent timestamp.
        assert!(!stamp.reusable_at(102_899_999_999));
        assert!(stamp.reusable_at(102_900_000_000));
        // mtime is the more recent timestamp.
        stamp.modified = 100_950_000_000;
        assert!(!stamp.reusable_at(102_949_999_999));
        assert!(stamp.reusable_at(102_950_000_000));
        // Future timestamps, invalid ctime and a clock before the guard
        // interval must not make a memo eligible for reuse.
        assert!(!stamp.reusable_at(99_000_000_000));
        assert!(!stamp.reusable_at(1_000_000_000));
        stamp.identity.3 = -1;
        assert!(!stamp.reusable_at(200_000_000_000));
        stamp.identity.3 = 100;
        stamp.identity.4 = 1_000_000_000;
        assert!(!stamp.reusable_at(200_000_000_000));
    }

    #[test]
    fn large_file_reads_three_kib_and_detects_each_sample_and_length() {
        let data = vec![0; 128 * 1024];
        let (original, count) = digest(data.clone());
        assert_eq!(count, 3072);
        for offset in [0, data.len() / 2, data.len() - 1] {
            let mut changed = data.clone();
            changed[offset] = 1;
            assert_ne!(digest(changed).0, original);
        }
        let mut longer = data.clone();
        longer.push(0);
        assert_ne!(digest(longer).0, original);
        let mut unsampled = data;
        unsampled[4096] = 1;
        assert_eq!(
            digest(unsampled).0,
            original,
            "sampled hashes are not full integrity checks"
        );
    }
    #[test]
    fn small_files_are_read_completely() {
        for n in [0, 1, 1024, 1025, 2048, 3072, 3073] {
            let data = vec![0; n];
            let (original, count) = digest(data.clone());
            assert_eq!(count, n.min(3072));
            if n > 0 {
                let mut changed = data;
                changed[n / 2] = 1;
                assert_ne!(digest(changed).0, original);
            }
        }
    }
}
