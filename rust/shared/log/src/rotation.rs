//! Rotation and append are serialized by the writer thread. Each protocol
//! owns a distinct set of paths in the instance's private log directory.
use crate::FileSettings;
use std::{
    collections::{hash_map::Entry, HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

const MIB: u64 = 1024 * 1024;
const TAIL_SHARE: u64 = 4;
const MAX_TAIL_BYTES: u64 = 256 * 1024;

// SQL tracing may see many short-lived threads over the life of a server.
const MAX_OPEN: usize = 64;

struct Active {
    file: File,
    bytes: u64,
    last_write: u64,
}

pub(crate) struct Files {
    directory: PathBuf,
    settings: FileSettings,
    active: HashMap<PathBuf, Active>,
    groups: HashSet<PathBuf>,
    sequence: u64,
}

impl Files {
    pub(crate) fn new(directory: PathBuf, settings: FileSettings) -> Self {
        Self {
            directory,
            settings,
            active: HashMap::new(),
            groups: HashSet::new(),
            sequence: 0,
        }
    }

    pub(crate) fn update(&mut self, settings: FileSettings) {
        self.settings = settings;
        // Evicting an idle handle must not exempt its archives from pruning.
        for relative in &self.groups {
            if let Ok(path) = log_path(&self.directory, relative) {
                let _ = prune(&path, settings.log_max_files);
            }
        }
    }

    pub(crate) fn append(&mut self, relative: PathBuf, record: &[u8]) -> io::Result<()> {
        let limit = u64::from(self.settings.log_max_size_mb) * MIB;
        let keep = self.settings.log_max_files;
        if self.active.len() >= MAX_OPEN && !self.active.contains_key(&relative) {
            let (oldest, _) = self
                .active
                .iter()
                .min_by_key(|(_, file)| file.last_write)
                .unwrap();
            self.active.remove(&oldest.clone());
        }
        let mut entry = match self.active.entry(relative) {
            Entry::Occupied(entry) => entry,
            Entry::Vacant(entry) => {
                let path = log_path(&self.directory, entry.key())?;
                let file = Active::open(&path)?;
                if self.groups.insert(entry.key().clone()) {
                    let _ = prune(&path, keep);
                }
                entry.insert_entry(file)
            }
        };
        let size = entry.get().bytes;
        let len = record.len() as u64;
        // A single oversized record stays intact. The next record archives it.
        if size > 0 && size.saturating_add(len) > limit {
            let (relative, old) = entry.remove_entry();
            drop(old);
            let path = log_path(&self.directory, &relative)?;
            if rotate(&path, keep).is_err() {
                crop(
                    &path,
                    (limit / TAIL_SHARE)
                        .min(MAX_TAIL_BYTES)
                        .min(limit.saturating_sub(len)),
                )?;
            }
            entry = self
                .active
                .entry(relative)
                .insert_entry(Active::open(&path)?);
        }
        if let Err(error) = entry.get_mut().file.write_all(record) {
            // Reopen after a partial write and recheck the on-disk length.
            entry.remove();
            return Err(error);
        }
        self.sequence = self.sequence.wrapping_add(1);
        entry.get_mut().last_write = self.sequence;
        entry.get_mut().bytes += len;
        Ok(())
    }
}

impl Active {
    fn open(path: &Path) -> io::Result<Self> {
        let file = options(path)?.create(true).append(true).open(path)?;
        let bytes = file.metadata()?.len();
        Ok(Self {
            file,
            bytes,
            last_write: 0,
        })
    }
}

fn log_path(root: &Path, relative: &Path) -> io::Result<PathBuf> {
    let parent = relative.parent().ok_or(ErrorKind::InvalidInput)?;
    if !(parent.as_os_str().is_empty() || parent == Path::new("sqlite"))
        || relative.extension().is_none_or(|ext| ext != "log")
        || relative.file_stem().and_then(|s| s.to_str()).is_none()
    {
        return Err(ErrorKind::InvalidInput.into());
    }
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        const OWNER_DIRECTORY_MODE: u32 = 0o700;
        builder.mode(OWNER_DIRECTORY_MODE);
    }
    let mut ensure_directory = |directory: &Path| -> io::Result<()> {
        builder.recursive(true).create(directory)?;
        if !fs::symlink_metadata(directory)?.is_dir() {
            return Err(ErrorKind::PermissionDenied.into());
        }
        Ok(())
    };
    ensure_directory(root)?;
    if !parent.as_os_str().is_empty() {
        ensure_directory(&root.join(parent))?;
    }
    Ok(root.join(relative))
}

fn regular(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(true),
        Ok(_) => Err(ErrorKind::PermissionDenied.into()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn options(path: &Path) -> io::Result<OpenOptions> {
    regular(path)?;
    let mut options = File::options();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        const OWNER_FILE_MODE: u32 = 0o600;
        options.mode(OWNER_FILE_MODE).custom_flags(libc::O_NOFOLLOW);
    }
    Ok(options)
}

fn archive(path: &Path, index: u32) -> PathBuf {
    path.with_extension(format!("{index}.log"))
}

fn prune(path: &Path, keep: u32) -> io::Result<()> {
    let prefix = format!("{}.", path.file_stem().unwrap().to_string_lossy());
    let mut last = 0;
    for entry in fs::read_dir(path.parent().unwrap())? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(number) = name
            .to_str()
            .and_then(|s| s.strip_prefix(&prefix))
            .and_then(|s| s.strip_suffix(".log"))
        else {
            continue;
        };
        if number.is_empty()
            || number.starts_with('0')
            || !number.bytes().all(|b| b.is_ascii_digit())
        {
            continue;
        }
        let index = number.parse().unwrap_or(u32::MAX);
        last = last.max(index);
        if index >= keep && entry.file_type()?.is_file() {
            fs::remove_file(entry.path())?;
        }
    }
    let old = path.with_extension("old.log");
    if regular(&old)? {
        let index = last.saturating_add(1);
        if index < keep {
            fs::rename(old, archive(path, index))?;
        } else {
            fs::remove_file(old)?;
        }
    }
    Ok(())
}

fn rotate(path: &Path, keep: u32) -> io::Result<()> {
    if keep <= 1 {
        return options(path)?.write(true).open(path)?.set_len(0);
    }
    let last = archive(path, keep - 1);
    if regular(&last)? {
        fs::remove_file(last)?;
    }
    for index in (1..keep - 1).rev() {
        let source = archive(path, index);
        if regular(&source)? {
            fs::rename(source, archive(path, index + 1))?;
        }
    }
    if regular(path)? {
        fs::rename(path, archive(path, 1))?;
    }
    Ok(())
}

// If a rename fails, preserve a bounded tail of complete lines in place.
fn crop(path: &Path, max: u64) -> io::Result<()> {
    let mut file = options(path)?.read(true).write(true).open(path)?;
    let size = file.metadata()?.len();
    let mut tail = vec![0; size.min(max) as usize];
    file.seek(SeekFrom::End(-(tail.len() as i64)))?;
    file.read_exact(&mut tail)?;
    let start = tail
        .iter()
        .position(|b| *b == b'\n')
        .map_or(tail.len(), |i| i + 1);
    file.rewind()?;
    file.write_all(&tail[start..])?;
    file.set_len((tail.len() - start) as u64)
}
