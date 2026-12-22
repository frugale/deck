use super::{lexists, missing, one_line, plain, relocated};
use anyhow::{anyhow, ensure, Result};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs::{self, File, FileTimes, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[cfg(windows)]
use std::os::windows::{
    ffi::OsStrExt,
    fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
    io::AsRawHandle,
};
#[cfg(windows)]
use windows::Win32::{Foundation::HANDLE, Storage::FileSystem::*};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    File,
    Directory,
    Symlink,
    Junction,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Signature {
    kind: Kind,
    mode: u32,
    size: u64,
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

pub(crate) fn tree(path: &Path, mut blockers: Option<&mut Vec<String>>) -> Result<Tree> {
    let mut entries = Tree::new();
    let mut pending = vec![path.to_owned()];
    while let Some(directory) = pending.pop() {
        let children = match fs::read_dir(&directory) {
            Ok(children) => children,
            Err(error) => {
                if let Some(list) = &mut blockers {
                    list.push(one_line(format!(
                        "cannot inventory {}: {error}",
                        directory.display()
                    )));
                    continue;
                }
                return Err(error.into());
            }
        };
        for child in children {
            let item = match child {
                Ok(child) => child.path(),
                Err(error) => {
                    if let Some(list) = &mut blockers {
                        list.push(one_line(format!(
                            "cannot inventory {}: {error}",
                            directory.display()
                        )));
                        continue;
                    }
                    return Err(error.into());
                }
            };
            match signature(&item) {
                Ok(info) => {
                    if info.kind == Kind::Directory {
                        pending.push(item.clone());
                    }
                    entries.insert(item.strip_prefix(path)?.to_owned(), info);
                }
                Err(error) => {
                    if let Some(list) = &mut blockers {
                        list.push(one_line(format!(
                            "cannot inspect {}: {error}",
                            item.display()
                        )));
                    } else {
                        return Err(error);
                    }
                }
            }
        }
    }
    Ok(entries)
}

pub(crate) fn check_windows_locks(path: &Path, entries: &Tree) -> Result<()> {
    #[cfg(windows)]
    for item in std::iter::once(Path::new("")).chain(entries.keys().map(PathBuf::as_path)) {
        let path = if item.as_os_str().is_empty() {
            path.to_owned()
        } else {
            path.join(item)
        };
        open_entry(&path, DELETE.0).map_err(|error| {
            anyhow!(
                "cannot move {}: {}",
                path.display(),
                super::windows_error(&error)
            )
        })?;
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

pub(crate) fn verify_copy(
    source: &Path,
    staged: &Path,
    original: &Tree,
    links: &Links,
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
    }
    Ok(())
}

pub(crate) fn copy_across_drives(
    source: &Path,
    target: &Path,
    original: &Tree,
    links: &Links,
) -> Result<()> {
    copy_project(source, target, original, links).map(|_| ())
}

fn copy_project(
    source: &Path,
    target: &Path,
    original: &Tree,
    links: &Links,
) -> Result<([u128; 2], Tree)> {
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
        }
    }
    verify_copy(source, &staged, original, links)?;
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
        |copied| published(copied.is_some()),
        before_retarget,
    )
}

pub(super) fn publish_folder(
    source: &Path,
    target: &Path,
    entries: &Tree,
    links: &Links,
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
    match rename(source, target) {
        Err(error) if cross_device(&error) => {
            let copied = copy_project(source, target, entries, links)?;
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
