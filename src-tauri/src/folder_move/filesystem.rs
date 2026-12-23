use super::job::{Job, Stage};
use super::{lexists, missing, one_line, plain, relocated, source_files, FileStage, Progress};
use anyhow::{anyhow, ensure, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, File, FileTimes, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::SystemTime;

#[cfg(windows)]
use std::os::windows::{
    ffi::OsStrExt,
    fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
    io::AsRawHandle,
};
#[cfg(windows)]
use windows::Win32::{Foundation::HANDLE, Storage::FileSystem::*};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Kind {
    File,
    Directory,
    Symlink,
    Junction,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Signature {
    kind: Kind,
    mode: u32,
    pub(super) size: u64,
    pub modified: SystemTime,
    changed: i128,
    pub inode: [u128; 2],
}

impl Signature {
    pub(super) fn is_directory(&self) -> bool {
        self.kind == Kind::Directory
    }

    pub(super) fn is_regular_file(&self) -> bool {
        self.kind == Kind::File
    }

    pub fn same_content_metadata(&self, other: &Self) -> bool {
        (self.kind, self.mode, self.size, self.modified)
            == (other.kind, other.mode, other.size, other.modified)
    }
}

pub(crate) type Tree = BTreeMap<PathBuf, Signature>;
pub(crate) type Links = BTreeMap<PathBuf, Link>;

pub(crate) struct FolderPlan {
    pub entries: Tree,
    pub links: Links,
    pub blockers: Vec<String>,
    pub cross_drive: bool,
}

pub(crate) struct Link {
    destination: PathBuf,
    pub(super) original: PathBuf,
    pub(super) junction: bool,
    pub(super) directory: bool,
    retarget: bool,
}

#[derive(Debug, Serialize)]
pub(crate) struct RecreatedLink {
    pub path: PathBuf,
    pub target: PathBuf,
    pub kind: &'static str,
}

pub(crate) fn absolute(path: &Path) -> io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    if cfg!(windows) {
        return Ok(path);
    }
    let mut normalized = PathBuf::new();
    for part in path.components() {
        if part == std::path::Component::ParentDir {
            normalized.pop();
        } else {
            normalized.push(part);
        }
    }
    Ok(normalized)
}

pub(crate) fn resolve(path: &Path) -> io::Result<PathBuf> {
    fn inner(path: &Path, depth: usize) -> io::Result<PathBuf> {
        match fs::canonicalize(path) {
            Ok(resolved) => Ok(local_link_target(&resolved)),
            Err(error) if missing(&error) && depth < 64 => {
                let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
                    return Err(error);
                };
                if let Ok(link) = fs::read_link(path) {
                    let resolved_parent = inner(parent, depth + 1)?;
                    return inner(
                        &absolute(&resolved_parent.join(local_link_target(&link)))?,
                        depth + 1,
                    );
                }
                Ok(inner(parent, depth + 1)?.join(name))
            }
            Err(error) => Err(error),
        }
    }
    inner(&absolute(path)?, 0)
}

fn local_link_target(path: &Path) -> PathBuf {
    if cfg!(windows) {
        let raw = path.to_string_lossy();
        if raw
            .get(..8)
            .is_some_and(|start| start.eq_ignore_ascii_case("\\\\?\\UNC\\"))
        {
            return PathBuf::from(format!("\\\\{}", &raw[8..]));
        }
        if raw.starts_with("\\\\?\\")
            && raw.as_bytes().get(4).is_some_and(u8::is_ascii_alphabetic)
            && raw.as_bytes().get(5) == Some(&b':')
        {
            return PathBuf::from(&raw[4..]);
        }
    }
    path.to_owned()
}

#[cfg(windows)]
const MOUNT_POINT_TAG: u32 = 0xA0000003;

fn kind(info: &Metadata) -> Kind {
    let file = info.file_type();
    if file.is_symlink() {
        return Kind::Symlink;
    }
    #[cfg(windows)]
    if info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 && file.is_symlink_dir() {
        return Kind::Junction;
    }
    if file.is_dir() {
        Kind::Directory
    } else if file.is_file() {
        Kind::File
    } else {
        Kind::Other
    }
}

pub(crate) fn linked(info: &Metadata) -> bool {
    matches!(kind(info), Kind::Symlink | Kind::Junction)
}

pub(crate) fn is_junction(path: &Path) -> Result<bool> {
    #[cfg(windows)]
    {
        let info = fs::symlink_metadata(path)?;
        if info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0 {
            return Ok(false);
        }
        let file = open_entry(path, 0)?;
        let tag: FILE_ATTRIBUTE_TAG_INFO = file_info(&file, FileAttributeTagInfo)?;
        Ok(tag.ReparseTag == MOUNT_POINT_TAG)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Ok(false)
    }
}

#[cfg(windows)]
fn open_entry(path: &Path, access: u32) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(access)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
}

#[cfg(windows)]
fn file_info<T: Default>(
    file: &File,
    class: FILE_INFO_BY_HANDLE_CLASS,
) -> windows::core::Result<T> {
    let mut info = T::default();
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(file.as_raw_handle()),
            class,
            (&mut info as *mut T).cast(),
            size_of::<T>() as u32,
        )?;
    }
    Ok(info)
}

pub(crate) fn different_volume(source: &Path, target: &Path) -> Result<bool> {
    Ok(signature(&resolve(source)?)?.inode[0] != signature(&resolve(target)?)?.inode[0])
}

pub(crate) fn signature(path: &Path) -> Result<Signature> {
    let info = fs::symlink_metadata(path)?;
    signature_for(path, &info)
}

#[cfg(windows)]
fn signature_for(path: &Path, info: &Metadata) -> Result<Signature> {
    let file = open_entry(path, 0)?;
    let basic: FILE_BASIC_INFO = file_info(&file, FileBasicInfo)?;
    let inode = match file_info::<FILE_ID_INFO>(&file, FileIdInfo) {
        Ok(id) => [
            id.VolumeSerialNumber.into(),
            u128::from_le_bytes(id.FileId.Identifier),
        ],
        Err(_) => {
            let mut id = BY_HANDLE_FILE_INFORMATION::default();
            unsafe {
                GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut id)?;
            }
            [
                id.dwVolumeSerialNumber.into(),
                ((u64::from(id.nFileIndexHigh) << 32) | u64::from(id.nFileIndexLow)).into(),
            ]
        }
    };
    let mut kind = kind(info);
    if info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        let tag: FILE_ATTRIBUTE_TAG_INFO = file_info(&file, FileAttributeTagInfo)?;
        if tag.ReparseTag == MOUNT_POINT_TAG {
            kind = Kind::Junction;
        }
    }
    Ok(Signature {
        kind,
        mode: info.file_attributes() & FILE_ATTRIBUTE_READONLY.0,
        size: info.len(),
        modified: info.modified()?,
        changed: basic.ChangeTime.into(),
        inode,
    })
}

#[cfg(unix)]
fn signature_for(_path: &Path, info: &Metadata) -> Result<Signature> {
    use std::os::unix::fs::MetadataExt;
    Ok(Signature {
        kind: kind(info),
        mode: info.mode(),
        size: info.size(),
        modified: info.modified()?,
        changed: i128::from(info.ctime()) * 1_000_000_000 + i128::from(info.ctime_nsec()),
        inode: [info.dev().into(), info.ino().into()],
    })
}

pub(crate) fn tree(path: &Path, blockers: Option<&mut Vec<String>>) -> Result<Tree> {
    let job = Job::new();
    tree_with(&job, job.threads(), path, blockers)
}

/// Walks one level at a time, so folders and entries are read in parallel. Blockers come sorted.
pub(super) fn tree_with(
    job: &Job,
    threads: usize,
    path: &Path,
    blockers: Option<&mut Vec<String>>,
) -> Result<Tree> {
    let mut entries = Tree::new();
    let mut failed: Vec<(PathBuf, String, anyhow::Error)> = Vec::new();
    let mut level = vec![path.to_owned()];
    let mut walked = 0;
    while !level.is_empty() {
        let listed = job.map(threads, &level, |directory| match fs::read_dir(directory) {
            Ok(children) => children
                .map(|child| {
                    child
                        .map(|child| child.path())
                        .map_err(|error| (directory.clone(), error))
                })
                .collect::<Vec<_>>(),
            Err(error) => vec![Err((directory.clone(), error))],
        })?;
        walked += level.len();
        level.clear();
        let mut items = Vec::new();
        for child in listed.into_iter().flatten() {
            match child {
                Ok(item) => items.push(item),
                Err((directory, error)) => {
                    let message = format!("cannot inventory {}: {error}", directory.display());
                    failed.push((directory, message, error.into()));
                }
            }
        }
        let found = job.map(threads, &items, |item| signature(item))?;
        for (item, info) in items.into_iter().zip(found) {
            match info {
                Ok(info) => {
                    let rest = item.strip_prefix(path)?.to_owned();
                    if info.kind == Kind::Directory {
                        level.push(item);
                    }
                    entries.insert(rest, info);
                }
                Err(error) => {
                    let message = format!("cannot inspect {}: {error}", item.display());
                    failed.push((item, message, error));
                }
            }
        }
        // The total is unknown until the end: folders walked against folders waiting.
        let fraction = walked as f64 / (walked + level.len()) as f64;
        job.step(Stage::Files, fraction * 0.95, entries.len(), 0);
    }
    failed.sort_by(|a, b| a.0.cmp(&b.0));
    match blockers {
        Some(list) => list.extend(failed.into_iter().map(|(_, message, _)| one_line(message))),
        None => {
            if let Some((_, _, error)) = failed.into_iter().next() {
                return Err(error);
            }
        }
    }
    Ok(entries)
}

pub(crate) fn check_windows_locks(path: &Path, entries: &Tree) -> Result<()> {
    #[cfg(windows)]
    {
        let items: Vec<_> = std::iter::once(Path::new(""))
            .chain(entries.keys().map(PathBuf::as_path))
            .enumerate()
            .collect();
        // The first locked item in order wins; nothing after it needs a look.
        let first = AtomicUsize::new(usize::MAX);
        let job = Job::new();
        let failed = job.map(job.threads(), &items, |&(index, item)| {
            if index > first.load(Ordering::Relaxed) {
                return None;
            }
            let path = if item.as_os_str().is_empty() {
                path.to_owned()
            } else {
                path.join(item)
            };
            let error = open_entry(&path, DELETE.0).err()?;
            first.fetch_min(index, Ordering::Relaxed);
            Some(anyhow!(
                "cannot move {}: {}",
                path.display(),
                super::windows_error(&error)
            ))
        })?;
        if let Some(error) = failed.into_iter().flatten().next() {
            return Err(error);
        }
    }
    #[cfg(not(windows))]
    let _ = (path, entries);
    Ok(())
}

fn local_drive(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    path.is_absolute()
        && matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
}

pub(crate) fn link_targets(
    source: &Path,
    target: &Path,
    entries: &Tree,
    blockers: &mut Vec<String>,
) -> Links {
    let mut links = Links::new();
    for (item, info) in entries {
        if !matches!(info.kind, Kind::Junction | Kind::Symlink) {
            continue;
        }
        let path = source.join(item);
        let result = (|| -> Result<Link> {
            let original = fs::read_link(&path)?;
            let raw = local_link_target(&original);
            let old = absolute(&path.parent().unwrap().join(&raw))?;
            let destination = relocated(&old, source, target);
            let junction = info.kind == Kind::Junction;
            ensure!(
                !junction || local_drive(&old) && local_drive(&destination),
                "mklink /J requires a local drive path"
            );
            #[cfg(windows)]
            let directory = junction || fs::symlink_metadata(&path)?.file_type().is_symlink_dir();
            #[cfg(not(windows))]
            let directory = false;
            let retarget = super::path_key(&old) != super::path_key(&destination)
                || super::path_key(&absolute(&target.join(item).parent().unwrap().join(raw))?)
                    != super::path_key(&destination);
            Ok(Link {
                original,
                junction,
                directory,
                destination,
                retarget,
            })
        })();
        match result {
            Ok(link) => {
                links.insert(item.clone(), link);
            }
            Err(error) => blockers.push(one_line(format!(
                "cannot re-create link {}: {error}",
                path.display()
            ))),
        }
    }
    links
}

#[cfg(windows)]
fn wide(path: &Path) -> io::Result<Vec<u16>> {
    let path: Vec<_> = path.as_os_str().encode_wide().collect();
    if path.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "file name contained an unexpected NUL byte",
        ));
    }
    Ok(path.into_iter().chain([0]).collect())
}

pub(crate) fn rename(source: &Path, target: &Path) -> io::Result<()> {
    let exists = || {
        io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("target already exists: {}", target.display()),
        )
    };
    if lexists(target) {
        return Err(exists());
    }
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        let from = wide(source)?;
        let to = wide(target)?;
        crate::accounts::retry(|| {
            unsafe {
                MoveFileExW(
                    PCWSTR(from.as_ptr()),
                    PCWSTR(to.as_ptr()),
                    MOVE_FILE_FLAGS(0),
                )
            }
            .map_err(|error| {
                if matches!(error.code().0 as u32, 0x80070050 | 0x800700B7) {
                    exists()
                } else {
                    io::Error::from_raw_os_error((error.code().0 & 0xffff) as i32)
                }
            })
        })
    }
    #[cfg(not(windows))]
    fs::rename(source, target)
}

fn cross_device(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::CrossesDevices
}

pub(crate) struct Scratch(pub PathBuf);

impl Scratch {
    pub fn new(parent: &Path, prefix: &str) -> Result<Self> {
        loop {
            let mut random = [0; 16];
            getrandom::fill(&mut random).map_err(|e| anyhow!("{e}"))?;
            let path = parent.join(format!("{prefix}{:032x}", u128::from_ne_bytes(random)));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error.into()),
            }
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = remove_tree(&self.0);
    }
}

pub(crate) fn set_stat(source: &Path, target: &Path) -> Result<()> {
    let info = fs::metadata(source)?;
    #[cfg(windows)]
    let file = OpenOptions::new()
        .access_mode(FILE_WRITE_ATTRIBUTES.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(target)?;
    #[cfg(not(windows))]
    let file = File::open(target)?;
    file.set_times(
        FileTimes::new()
            .set_accessed(info.accessed()?)
            .set_modified(info.modified()?),
    )?;
    fs::set_permissions(target, info.permissions())?;
    Ok(())
}

pub(crate) fn copy_file(source: &Path, target: &Path) -> Result<u64> {
    let size = fs::copy(source, target)?;
    set_stat(source, target)?;
    Ok(size)
}

pub(crate) fn atomic_write(
    path: &Path,
    content: &[u8],
    modified: Option<SystemTime>,
) -> Result<()> {
    let stage = Scratch::new(
        path.parent()
            .ok_or_else(|| anyhow!("missing parent for {}", path.display()))?,
        ".frugale-file-",
    )?;
    let tmp = stage.0.join("file");
    let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
    file.write_all(content)?;
    if let Some(modified) = modified {
        file.set_times(FileTimes::new().set_modified(modified))?;
    }
    file.sync_all()?;
    drop(file);
    if let Ok(info) = fs::metadata(path) {
        fs::set_permissions(&tmp, info.permissions())?;
    }
    fs::rename(tmp, path)?;
    Ok(())
}

#[cfg(windows)]
fn create_junction(path: &Path, target: &Path) -> Result<()> {
    use std::ffi::c_void;

    // WinIoCtl.h mount-point REPARSE_DATA_BUFFER. windows gates DeviceIoControl in a feature
    // the Deck does not use, so declare just this synchronous Kernel32 entry point.
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn DeviceIoControl(
            device: HANDLE,
            code: u32,
            input: *const c_void,
            input_len: u32,
            output: *mut c_void,
            output_len: u32,
            returned: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
    }
    const FSCTL_SET_REPARSE_POINT: u32 = 589988;
    ensure!(
        ![path, target]
            .iter()
            .any(|p| p.to_string_lossy().contains(['"', '\r', '\n'])),
        "mklink /J cannot quote this path"
    );
    let target = local_link_target(target);
    let target = absolute(&target)?;
    ensure!(
        local_drive(&target),
        "mklink /J requires a local drive path"
    );
    let print = wide(&target)?;
    let mut substitute: Vec<u16> = "\\??\\".encode_utf16().collect();
    substitute.extend(&print);
    let print_offset = substitute.len() * 2;
    let data_len = 8 + print_offset + print.len() * 2;
    ensure!(data_len + 8 <= 16 * 1024, "junction target is too long");
    let mut buffer = Vec::with_capacity(data_len + 8);
    buffer.extend(MOUNT_POINT_TAG.to_le_bytes());
    for field in [
        data_len,
        0,
        0,
        print_offset - 2,
        print_offset,
        (print.len() - 1) * 2,
    ] {
        buffer.extend((field as u16).to_le_bytes());
    }
    for unit in substitute.into_iter().chain(print) {
        buffer.extend(unit.to_le_bytes());
    }
    fs::create_dir(path)?;
    let result = (|| -> io::Result<()> {
        let f = open_entry(path, GENERIC_WRITE_ACCESS)?;
        let mut returned = 0;
        let ok = unsafe {
            DeviceIoControl(
                HANDLE(f.as_raw_handle()),
                FSCTL_SET_REPARSE_POINT,
                buffer.as_ptr().cast(),
                buffer.len() as u32,
                std::ptr::null_mut(),
                0,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir(path);
    }
    Ok(result?)
}

#[cfg(windows)]
const GENERIC_WRITE_ACCESS: u32 = windows::Win32::Foundation::GENERIC_WRITE.0;

pub(crate) fn create_link(
    path: &Path,
    target: &Path,
    junction: bool,
    directory: bool,
    label: &Path,
) -> Result<()> {
    let result = (|| -> Result<()> {
        #[cfg(windows)]
        {
            use std::os::windows::fs::{symlink_dir, symlink_file};
            if junction {
                create_junction(path, target)?;
            } else if directory {
                symlink_dir(target, path)?;
            } else {
                symlink_file(target, path)?;
            }
        }
        #[cfg(unix)]
        {
            let _ = (junction, directory);
            std::os::unix::fs::symlink(target, path)?;
        }
        Ok(())
    })();
    result.map_err(|error| {
        anyhow!(
            "cannot re-create link {}: {}",
            label.display(),
            one_line(error)
        )
    })
}

fn remove_link(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        let info = fs::symlink_metadata(path)?;
        if info.file_type().is_symlink_dir()
            || info.file_attributes() & FILE_ATTRIBUTE_DIRECTORY.0 != 0
        {
            return fs::remove_dir(path);
        }
    }
    fs::remove_file(path)
}

fn replace_link(path: &Path, staged: &Path, original: &Path, junction: bool) -> Result<()> {
    let saved = fs::read_link(path)?;
    let directory = path.is_dir();
    rename(path, original)?;
    if let Err(error) = rename(staged, path) {
        if rename(original, path).is_err() {
            create_link(path, &saved, junction, directory, path).map_err(|error| {
                anyhow!(
                    "original link lost: {} pointed to {}: {}",
                    path.display(),
                    saved.display(),
                    one_line(error)
                )
            })?;
        }
        return Err(error.into());
    }
    remove_link(original)?;
    Ok(())
}

pub(crate) fn retarget_link(
    path: &Path,
    target: &Path,
    junction: bool,
    directory: bool,
) -> Result<()> {
    let stage = Scratch::new(path.parent().unwrap(), ".frugale-link-")?;
    let new = stage.0.join("new");
    create_link(&new, target, junction, directory, path)?;
    replace_link(path, &new, &stage.0.join("old"), junction)
}

pub(crate) fn require_unchanged_tree(source: &Path, original: &Tree) -> Result<()> {
    ensure!(
        &tree(source, None)? == original,
        "project changed during copy"
    );
    Ok(())
}

fn equal_files(left: &Path, right: &Path) -> io::Result<bool> {
    let (mut left, mut right) = (File::open(left)?, File::open(right)?);
    let mut a = [0; 8192];
    let mut b = [0; 8192];
    let mut remaining = left.metadata()?.len();
    if right.metadata()?.len() != remaining {
        return Ok(false);
    }
    while remaining > 0 {
        let count = remaining.min(a.len() as u64) as usize;
        left.read_exact(&mut a[..count])?;
        right.read_exact(&mut b[..count])?;
        if a[..count] != b[..count] {
            return Ok(false);
        }
        remaining -= count as u64;
    }
    Ok(left.read(&mut a[..1])? == 0 && right.read(&mut b[..1])? == 0)
}

struct FileCounts<'a, 'b> {
    progress: &'a mut Progress<'b>,
    total: usize,
    copied: usize,
    checked: usize,
}

impl<'a, 'b> FileCounts<'a, 'b> {
    fn new(progress: &'a mut Progress<'b>, total: usize) -> Self {
        progress.files(FileStage::Copy, 0, total);
        Self {
            progress,
            total,
            copied: 0,
            checked: 0,
        }
    }

    fn copied(&mut self) {
        self.copied += 1;
        self.progress
            .files(FileStage::Copy, self.copied, self.total);
    }

    fn checking(&mut self) {
        if self.copied == self.total {
            self.progress
                .files(FileStage::Check, self.checked, self.total);
        }
    }

    fn checked(&mut self) {
        self.checked += 1;
        self.checking();
    }
}

#[cfg(test)]
pub(crate) fn verify_copy(
    source: &Path,
    staged: &Path,
    original: &Tree,
    links: &Links,
) -> Result<()> {
    verify_copy_with(source, staged, original, links, || {})
}

fn verify_copy_with(
    source: &Path,
    staged: &Path,
    original: &Tree,
    links: &Links,
    mut checked: impl FnMut(),
) -> Result<()> {
    require_unchanged_tree(source, original)?;
    let copied = tree(staged, None)?;
    ensure!(
        copied.keys().eq(original.keys()),
        "copy is incomplete or project changed during copy"
    );
    for (item, before) in original {
        let from = source.join(item);
        let to = staged.join(item);
        let same_kind = copied[item].kind == before.kind;
        let valid = if let Some(link) = links.get(item) {
            same_kind
                && super::path_key(&absolute(&local_link_target(&fs::read_link(&to)?))?)
                    == super::path_key(&link.destination)
        } else {
            same_kind && (before.kind != Kind::File || equal_files(&from, &to)?)
        };
        ensure!(valid, "copy verification failed: {}", from.display());
        if before.is_regular_file() {
            checked();
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn copy_across_drives(
    source: &Path,
    target: &Path,
    original: &Tree,
    links: &Links,
) -> Result<()> {
    copy_project(
        source,
        target,
        original,
        links,
        &mut Progress::new(1, &mut |_| {}),
    )
    .map(|_| ())
}

pub(super) fn copy_project(
    source: &Path,
    target: &Path,
    original: &Tree,
    links: &Links,
    progress: &mut Progress<'_>,
) -> Result<([u128; 2], Tree)> {
    let mut files = FileCounts::new(progress, source_files(original));
    let temp = Scratch::new(target.parent().unwrap(), ".frugale-move-")?;
    let staged = temp.0.join("project");
    fs::create_dir(&staged)?;
    let mut directories = vec![(source.to_owned(), staged.clone())];
    for (item, before) in original {
        let old = source.join(item);
        let new = staged.join(item);
        let live = signature(&old)?;
        ensure!(
            live.kind == before.kind
                && matches!(live.kind, Kind::Symlink | Kind::Junction) == links.contains_key(item),
            "project changed during copy: {}",
            old.display()
        );
        if let Some(link) = links.get(item) {
            create_link(&new, &link.destination, link.junction, link.directory, &old)?;
        } else if before.kind == Kind::Directory {
            fs::create_dir(&new)?;
            directories.push((old, new));
        } else {
            ensure!(
                before.kind == Kind::File,
                "cannot copy special file: {}",
                old.display()
            );
            copy_file(&old, &new)?;
            files.copied();
        }
    }
    files.checking();
    verify_copy_with(source, &staged, original, links, || files.checked())?;
    for (old, new) in directories.into_iter().rev() {
        if let Err(error) = set_stat(&old, &new) {
            if !cfg!(windows)
                || error
                    .downcast_ref::<io::Error>()
                    .and_then(io::Error::raw_os_error)
                    .is_none()
            {
                return Err(error);
            }
        }
    }
    require_unchanged_tree(source, original)?;
    check_windows_locks(source, original)?;
    let copied = tree(&staged, None)?;
    ensure!(
        copied.keys().eq(original.keys()),
        "copy changed before publication"
    );
    let inode = signature(&staged)?.inode;
    rename(&staged, target)?;
    Ok((inode, copied))
}

#[cfg(test)]
pub(crate) fn move_folder(
    source: &Path,
    target: &Path,
    entries: &Tree,
    links: &Links,
    mut published: impl FnMut(bool) -> Result<()>,
    before_retarget: impl FnMut(&Path) -> Result<()>,
) -> Result<bool> {
    publish_folder(
        source,
        target,
        entries,
        links,
        &mut Progress::new(1, &mut |_| {}),
        |copied| published(copied.is_some()),
        before_retarget,
    )
}

#[cfg(test)]
thread_local! {
    pub(super) static FORCE_COPY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) fn publish_folder(
    source: &Path,
    target: &Path,
    entries: &Tree,
    links: &Links,
    progress: &mut Progress<'_>,
    mut published: impl FnMut(Option<([u128; 2], Tree)>) -> Result<()>,
    mut before_retarget: impl FnMut(&Path) -> Result<()>,
) -> Result<bool> {
    fs::create_dir_all(target.parent().unwrap())?;
    let retargets: Vec<_> = links.iter().filter(|(_, link)| link.retarget).collect();
    let staging = if retargets.is_empty() {
        None
    } else {
        let stage = Scratch::new(target.parent().unwrap(), ".frugale-link-")?;
        for (i, (item, link)) in retargets.iter().enumerate() {
            create_link(
                &stage.0.join(i.to_string()),
                &link.destination,
                link.junction,
                link.directory,
                &source.join(item),
            )?;
        }
        Some(stage)
    };
    let rename_project = || {
        #[cfg(test)]
        if FORCE_COPY.with(|force| force.replace(false)) {
            return Err(io::ErrorKind::CrossesDevices.into());
        }
        rename(source, target)
    };
    match rename_project() {
        Err(error) if cross_device(&error) => {
            let copied = copy_project(source, target, entries, links, progress)?;
            published(Some(copied))?;
            return Ok(true);
        }
        other => other?,
    }
    published(None)?;
    if let Some(stage) = staging {
        for (i, (item, link)) in retargets.into_iter().enumerate() {
            before_retarget(item)?;
            replace_link(
                &target.join(item),
                &stage.0.join(i.to_string()),
                &stage.0.join("old"),
                link.junction,
            )?;
        }
    }
    Ok(false)
}

fn remove_readonly(path: &Path, remove: fn(&Path) -> io::Result<()>) -> io::Result<()> {
    match remove(path) {
        #[cfg(windows)]
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            let info = fs::symlink_metadata(path)?;
            let mut permissions = info.permissions();
            if linked(&info) || !permissions.readonly() {
                return Err(error);
            }
            permissions.set_readonly(false);
            fs::set_permissions(path, permissions)?;
            remove(path)
        }
        result => result,
    }
}

pub(super) fn remove_tree(path: &Path) -> io::Result<()> {
    let info = fs::symlink_metadata(path)?;
    if linked(&info) {
        return remove_link(path);
    }
    if !info.is_dir() {
        return remove_readonly(path, |p| fs::remove_file(p));
    }
    fs::remove_dir_all(path)
}

pub(super) fn remove_copied(target: &Path, copied: &Tree) -> Vec<String> {
    let mut kept = Vec::new();
    if !plain(target, target, true).unwrap_or(false) {
        if lexists(target) {
            kept.push(format!(
                "kept {}: it differs from the copy",
                target.display()
            ));
        }
        return kept;
    }
    let mut inventory_errors = Vec::new();
    let live = match tree(target, Some(&mut inventory_errors)) {
        Ok(live) => live,
        Err(error) => return vec![one_line(error)],
    };
    kept.extend(inventory_errors);
    let mut entries: Vec<_> = live.iter().collect();
    entries.sort_by_key(|(item, _)| std::cmp::Reverse(item.components().count()));
    for (item, info) in entries {
        let path = target.join(item);
        let Some(before) = copied.get(item) else {
            if item
                .parent()
                .is_some_and(|p| p.as_os_str().is_empty() || copied.contains_key(p))
            {
                kept.push(format!(
                    "kept {}: it was not part of the copy",
                    path.display()
                ));
            }
            continue;
        };
        let remove = || -> Result<()> {
            ensure!(
                plain(path.parent().unwrap(), target, true)?,
                "its parent differs from the copy"
            );
            let current = signature(&path)?;
            ensure!(
                current.kind == before.kind
                    && current.inode == before.inode
                    && (info.kind == Kind::Directory || current == *before),
                "it differs from the copy"
            );
            match current.kind {
                Kind::Directory => fs::remove_dir(&path)?,
                Kind::Symlink | Kind::Junction => remove_link(&path)?,
                _ => remove_readonly(&path, |p| fs::remove_file(p))?,
            }
            Ok(())
        };
        if let Err(error) = remove() {
            if !error
                .downcast_ref::<io::Error>()
                .is_some_and(super::missing)
            {
                kept.push(one_line(format!("kept {}: {error}", path.display())));
            }
        }
    }
    if let Err(error) = fs::remove_dir(target) {
        if !super::missing(&error) {
            kept.push(format!(
                "kept {}: it holds files the move did not copy",
                target.display()
            ));
        }
    }
    kept
}

pub(crate) fn cleanup_source(source: &Path, target: &Path, original: &Tree) -> Option<String> {
    require_unchanged_tree(source, original)
        .and_then(|()| Ok(remove_tree(source)?))
        .err()
        .map(|error| {
            format!(
                "source cleanup failed: {}: {error}. Verified copy kept at {}",
                source.display(),
                target.display()
            )
        })
}

pub(crate) fn recreated_links(
    target: &Path,
    links: &Links,
    cross_drive: bool,
) -> Vec<RecreatedLink> {
    let mut links: Vec<_> = links
        .iter()
        .filter(|(_, link)| cross_drive || link.retarget)
        .collect();
    links.sort_by_key(|(item, _)| PathBuf::from(super::path_key(item)));
    links
        .into_iter()
        .map(|(item, link)| RecreatedLink {
            path: target.join(item),
            target: link.destination.clone(),
            kind: if link.junction { "junction" } else { "symlink" },
        })
        .collect()
}

pub(super) struct Destination {
    pub separate: PathBuf,
    root: Signature,
    entries: Tree,
}

fn occupied(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if missing(&error) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn numbered(
    path: &Path,
    directory: bool,
    mut taken: impl FnMut(&Path) -> Result<bool>,
) -> Result<PathBuf> {
    if !taken(path)? {
        return Ok(path.to_owned());
    }
    let name = if directory {
        path.file_name()
    } else {
        path.file_stem()
    }
    .unwrap();
    for number in 2.. {
        let mut candidate = OsString::from(name);
        candidate.push(format!(" ({number})"));
        if let Some(extension) = path.extension().filter(|_| !directory) {
            candidate.push(".");
            candidate.push(extension);
        }
        let candidate = path.with_file_name(candidate);
        if !taken(&candidate)? {
            return Ok(candidate);
        }
    }
    unreachable!()
}

impl Destination {
    pub(super) fn inspect(
        source: &Path,
        target: &Path,
        locations: &super::Locations,
    ) -> Result<Option<Self>> {
        if !occupied(target)? {
            return Ok(None);
        }
        ensure!(
            plain(target, target, true)?,
            "destination is not a plain directory: {}",
            target.display()
        );
        ensure!(
            super::relative(source, target).is_none()
                && super::relative(&locations.home, target).is_none()
                && !super::excluded(target, &locations.home, true),
            "unsafe existing destination: {}",
            target.display()
        );
        let name = source
            .file_name()
            .ok_or_else(|| anyhow!("source has no folder name"))?;
        Ok(Some(Self {
            separate: numbered(&target.join(name), true, occupied)?,
            root: signature(target)?,
            entries: tree(target, None)?,
        }))
    }

    // Source files that meet something here. Only the folders both sides share are looked into, so
    // the cost follows the destination, not the source.
    fn clashes(&self, source: &Path) -> Result<usize> {
        let mut shared = BTreeSet::from([Path::new("")]);
        let mut clashes = 0;
        for (path, info) in &self.entries {
            if !path.parent().is_some_and(|parent| shared.contains(parent)) {
                continue;
            }
            let here = source.join(path);
            let found = match fs::symlink_metadata(&here) {
                Err(error) if missing(&error) => continue,
                other => other?,
            };
            if !found.is_dir() || linked(&found) {
                clashes += 1;
            } else if info.is_directory() {
                shared.insert(path);
            } else {
                clashes += tree(&here, None)?
                    .values()
                    .filter(|info| !info.is_directory())
                    .count();
            }
        }
        Ok(clashes)
    }

    pub(super) fn report(&self, source: &Path, target: &Path) -> Result<serde_json::Value> {
        let clashes = self.clashes(source)?;
        let files = self
            .entries
            .values()
            .filter(|info| !info.is_directory())
            .count();
        Ok(serde_json::json!({
            "path": target, "files": files, "folders": self.entries.len() - files,
            "merge": {"to": target, "files_clashing": clashes, "backup": true},
            "replace": {"to": target, "files_clashing": clashes, "files_replaced": files, "backup": true},
            "separate": {"to": self.separate, "files_clashing": 0, "backup": false},
        }))
    }
}

pub(super) struct Layout {
    pub destination: Option<Tree>,
    destination_root: Option<Signature>,
    merge: bool,
    paths: BTreeMap<PathBuf, PathBuf>,
    groups: Vec<PathBuf>,
}

impl Layout {
    pub(super) fn plan(
        source: &Path,
        target: &Path,
        entries: &Tree,
        existing: Option<&Destination>,
        mode: super::ConflictMode,
        groups: &[super::registry::GroupFolder],
    ) -> Result<Self> {
        let merge = mode == super::ConflictMode::Merge && existing.is_some();
        let mut used = BTreeMap::new();
        if let Some(info) = existing.filter(|_| merge) {
            used.extend(
                info.entries
                    .iter()
                    .map(|(path, info)| (super::path_key(path), info.is_directory())),
            );
        }
        let mut group_paths = Vec::new();
        let mut move_groups = BTreeMap::new();
        for group in groups {
            let path = group.target.strip_prefix(target)?.to_owned();
            ensure!(
                used.insert(super::path_key(&path), true).is_none(),
                "group folder already exists: {}",
                group.target.display()
            );
            if let Some(old) = &group.source {
                if let Some(info) = entries
                    .iter()
                    .find(|(path, _)| super::path_key(path) == super::path_key(old))
                    .map(|(_, info)| info)
                {
                    ensure!(
                        info.is_directory(),
                        "group files path is not a directory: {}",
                        source.join(old).display()
                    );
                    move_groups.insert(super::path_key(old), path.clone());
                }
            }
            group_paths.push(path);
        }
        group_paths.sort();
        let mut reserved = used.clone();
        let mut reserved_groups = BTreeMap::new();
        let mut paths = BTreeMap::<PathBuf, PathBuf>::new();
        for (path, info) in entries {
            let parent = path.parent().unwrap();
            let destination = paths.get(parent).map_or_else(
                || PathBuf::from(path.file_name().unwrap()),
                |parent| parent.join(path.file_name().unwrap()),
            );
            let moved = move_groups.get(&super::path_key(path));
            let new = moved.cloned().unwrap_or(destination);
            if moved.is_some() {
                reserved_groups.insert(path, new.clone());
            }
            reserved
                .entry(super::path_key(&new))
                .or_insert(info.is_directory());
            paths.insert(path.clone(), new);
        }
        paths.clear();
        for (path, info) in entries {
            let parent = path.parent().unwrap();
            let candidate = match reserved_groups.get(path) {
                Some(group) => (*group).clone(),
                None => paths.get(parent).map_or_else(
                    || PathBuf::from(path.file_name().unwrap()),
                    |parent| parent.join(path.file_name().unwrap()),
                ),
            };
            let key = super::path_key(&candidate);
            let joins = info.is_directory()
                && used.get(&key) == Some(&true)
                && (reserved_groups.contains_key(path)
                    || !group_paths
                        .iter()
                        .any(|group| super::path_key(group) == key));
            let new = if joins {
                candidate
            } else {
                numbered(&candidate, info.is_directory(), |name| {
                    let key = super::path_key(name);
                    Ok(used.contains_key(&key)
                        || (name != candidate && reserved.contains_key(&key)))
                })?
            };
            used.insert(super::path_key(&new), info.is_directory());
            paths.insert(path.clone(), new);
        }
        Ok(Self {
            destination: existing.map(|info| info.entries.clone()),
            destination_root: existing.map(|info| info.root.clone()),
            merge,
            paths,
            groups: group_paths,
        })
    }

    pub(super) fn relocate(&self, path: &Path, source: &Path, target: &Path) -> PathBuf {
        if let Some(rest) = super::relative(path, source) {
            for ancestor in rest.ancestors() {
                if let Some(mapped) = self.paths.get(ancestor).or_else(|| {
                    cfg!(windows)
                        .then(|| {
                            self.paths
                                .iter()
                                .find(|(p, _)| super::path_key(p) == super::path_key(ancestor))
                                .map(|(_, p)| p)
                        })
                        .flatten()
                }) {
                    return target
                        .join(mapped)
                        .join(rest.strip_prefix(ancestor).unwrap());
                }
            }
        }
        relocated(path, source, target)
    }

    pub(super) fn check_worktrees(
        &self,
        worktrees: &super::git::Worktrees,
        source: &Path,
        target: &Path,
    ) -> Result<()> {
        if lexists(&source.join(".git")) {
            ensure!(
                !self.merge || !lexists(&target.join(".git")),
                "cannot combine two Git repositories"
            );
            for path in std::iter::once(&worktrees.repo).chain(&worktrees.paths) {
                ensure!(
                    self.relocate(path, source, target) == relocated(path, source, target)
                        && self.relocate(&path.join(".git"), source, target)
                            == relocated(&path.join(".git"), source, target),
                    "cannot rename a Git worktree during a folder merge: {}",
                    path.display()
                );
            }
        }
        Ok(())
    }

    pub(super) fn check_destination(&self, target: &Path) -> Result<()> {
        match &self.destination_root {
            Some(root) => ensure!(
                plain(target, target, true)? && signature(target)? == *root,
                "destination changed while preparing the move: {}",
                target.display()
            ),
            None => ensure!(
                !occupied(target)?,
                "target already exists: {}",
                target.display()
            ),
        }
        Ok(())
    }

    pub(super) fn stage(
        &self,
        source: &Path,
        target: &Path,
        staged: &Path,
        folder: &FolderPlan,
        progress: &mut Progress<'_>,
    ) -> Result<()> {
        fs::create_dir(staged)?;
        let merged = self.destination.as_ref().filter(|_| self.merge);
        let total = source_files(&folder.entries) + merged.map_or(0, source_files);
        let mut files = FileCounts::new(progress, total);
        if let Some(entries) = merged {
            copy_layout(target, staged, entries, None, false, &mut files)?;
        }
        for group in &self.groups {
            fs::create_dir(staged.join(group))?;
        }
        copy_layout(
            source,
            staged,
            &folder.entries,
            Some((self, target)),
            true,
            &mut files,
        )?;
        files.checking();
        if let Some(entries) = merged {
            for (path, _) in entries.iter().rev().filter(|(_, info)| info.is_directory()) {
                set_stat(&target.join(path), &staged.join(path))?;
            }
            set_stat(target, staged)?;
        } else {
            set_stat(source, staged)?;
        }
        Ok(())
    }
}

// Snapshot links as stored. For the published source, rebase links through the final layout.
fn copy_layout(
    source: &Path,
    staged: &Path,
    entries: &Tree,
    layout: Option<(&Layout, &Path)>,
    directory_stats: bool,
    files: &mut FileCounts<'_, '_>,
) -> Result<()> {
    let mut dirs = Vec::new();
    let mut hardlinks = BTreeMap::new();
    for (path, info) in entries {
        let from = source.join(path);
        let to = staged.join(layout.map_or(path, |(layout, _)| &layout.paths[path]));
        ensure!(
            signature(&from)? == *info,
            "project changed during copy: {}",
            from.display()
        );
        match info.kind {
            Kind::Directory => match fs::create_dir(&to) {
                Err(error)
                    if error.kind() == io::ErrorKind::AlreadyExists
                        && layout.is_some()
                        && plain(&to, staged, true)? => {}
                other => {
                    other?;
                    if directory_stats {
                        dirs.push((from, to));
                    }
                }
            },
            Kind::Junction | Kind::Symlink => {
                let raw = fs::read_link(&from)?;
                let link = if let Some((layout, target)) = layout {
                    let old = absolute(&from.parent().unwrap().join(local_link_target(&raw)))?;
                    let new = layout.relocate(&old, source, target);
                    let at = layout.relocate(&from, source, target);
                    if super::path_key(&absolute(
                        &at.parent().unwrap().join(local_link_target(&raw)),
                    )?) == super::path_key(&new)
                    {
                        raw
                    } else {
                        new
                    }
                } else {
                    raw
                };
                #[cfg(windows)]
                let directory = info.kind == Kind::Junction
                    || fs::symlink_metadata(&from)?.file_type().is_symlink_dir();
                #[cfg(not(windows))]
                let directory = false;
                let junction = info.kind == Kind::Junction;
                let link = if junction {
                    local_link_target(&link)
                } else {
                    link
                };
                create_link(&to, &link, junction, directory, &from)?;
            }
            Kind::File => {
                ensure!(!occupied(&to)?, "copy would overwrite {}", to.display());
                if let Some(first) = hardlinks.get(&info.inode) {
                    fs::hard_link(first, &to)?;
                } else {
                    copy_file(&from, &to)?;
                    hardlinks.insert(info.inode, to.clone());
                }
                files.copied();
                // Layout files are checked as they are copied. Show the check count
                // once the final file has been copied.
                files.checking();
                ensure!(
                    equal_files(&from, &to)?,
                    "copy verification failed: {}",
                    from.display()
                );
                files.checked();
            }
            Kind::Other => anyhow::bail!("cannot copy special file: {}", from.display()),
        }
    }
    for (from, to) in dirs.into_iter().rev() {
        set_stat(&from, &to)?;
    }
    require_unchanged_tree(source, entries)
}

pub(super) fn snapshot_tree(
    source: &Path,
    target: &Path,
    entries: &Tree,
    progress: &mut Progress<'_>,
) -> Result<()> {
    fs::create_dir(target)?;
    let mut files = FileCounts::new(progress, source_files(entries));
    copy_layout(source, target, entries, None, true, &mut files)?;
    files.checking();
    set_stat(source, target)
}
