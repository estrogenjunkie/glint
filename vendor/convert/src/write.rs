//! Writing a new file safely: to a temporary name first, then given its real name without ever
//! replacing a file that is already there.

use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// A temporary file in the target folder. Dropping it without [`Temp::publish`] removes it.
///
/// On Windows it is also marked to be deleted when its last handle closes, and held open until
/// it is named: so none is left behind when the program is killed. Where the disk won't take the
/// mark, only the removal on drop is left.
pub(crate) struct Temp {
    path: PathBuf,
    file: Option<File>,
    /// Marked to go with its last handle.
    marked: bool,
}

impl Temp {
    pub(crate) fn create(dir: &Path) -> io::Result<Temp> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        loop {
            let n = COUNT.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!(".converting-{}-{n}.tmp", std::process::id()));
            let mut open = OpenOptions::new();
            open.write(true).create_new(true);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                /// GENERIC_WRITE and DELETE: marking the file takes the second.
                const WRITE_AND_DELETE: u32 = 0x4000_0000 | 0x0001_0000;
                open.access_mode(WRITE_AND_DELETE);
                // (out of sight in a file list until it has its name)
                open.attributes(windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_HIDDEN.0);
            }
            match open.open(&path) {
                Ok(file) => {
                    let marked = mark(&file, true).is_ok();
                    return Ok(Temp { path, file: Some(file), marked });
                }
                // left over from an earlier run that was killed
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// A handle to the file inside `child`, for it to write through (a marked file can't be
    /// opened by name). 0 when it has to open the path itself: then the mark is taken off.
    #[cfg(windows)]
    pub(crate) fn hand_to(&mut self, child: &std::process::Child) -> u64 {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::{DuplicateHandle, DUPLICATE_SAME_ACCESS, HANDLE};
        use windows::Win32::System::Threading::GetCurrentProcess;
        if let Some(file) = &self.file {
            let mut there = HANDLE::default();
            // SAFETY: both process handles and the file's are alive; `there` is a valid out-value.
            let done = unsafe {
                DuplicateHandle(GetCurrentProcess(), HANDLE(file.as_raw_handle()), HANDLE(child.as_raw_handle()), &mut there, 0, false, DUPLICATE_SAME_ACCESS)
            };
            if done.is_ok() {
                return there.0 as u64;
            }
            if self.marked && mark(file, false).is_ok() {
                self.marked = false;
            }
        }
        0
    }

    #[cfg(not(windows))]
    pub(crate) fn hand_to(&mut self, _: &std::process::Child) -> u64 {
        0
    }

    pub(crate) fn file(&mut self) -> io::Result<&mut File> {
        self.file.as_mut().ok_or_else(|| io::Error::other("the temporary file is closed"))
    }

    /// Gives the finished file the name `stem.ext`, or `stem (2).ext`, `stem (3).ext` and so on
    /// when that is taken.
    pub(crate) fn publish(mut self, dir: &Path, stem: &OsStr, ext: &str) -> io::Result<PathBuf> {
        if let Some(file) = self.file.take() {
            // it stays from here on (a file still marked would vanish under its new name)
            if self.marked {
                mark(&file, false)?;
                self.marked = false;
            }
            show(&file)?;
            file.sync_all()?;
        }
        for n in 1u32..=100_000 {
            let path = dir.join(candidate_name(stem, ext, n));
            match rename_new(&self.path, &path) {
                Ok(()) => {
                    self.path = PathBuf::new();
                    return Ok(path);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(io::ErrorKind::AlreadyExists, "every numbered name is taken"))
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        // close before removing: Windows keeps an open file
        self.file = None;
        if !self.path.as_os_str().is_empty() {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Marks an open file to be deleted when its last handle closes (also when that is Windows
/// closing them for a program that was killed), or takes the mark off again.
#[cfg(windows)]
fn mark(file: &File, delete: bool) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO};
    let info = FILE_DISPOSITION_INFO { DeleteFile: delete };
    let size = std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32;
    // SAFETY: a live handle, and the struct this class wants, of its size.
    unsafe { SetFileInformationByHandle(HANDLE(file.as_raw_handle()), FileDispositionInfo, &info as *const _ as *const _, size) }.map_err(|e| io::Error::from_raw_os_error(e.code().0 & 0xFFFF))
}

/// Makes the file an ordinary one, no longer hidden.
#[cfg(windows)]
fn show(file: &File) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{FileBasicInfo, SetFileInformationByHandle, FILE_ATTRIBUTE_ARCHIVE, FILE_BASIC_INFO};
    // (0 for the times leaves them as they are)
    let info = FILE_BASIC_INFO { FileAttributes: FILE_ATTRIBUTE_ARCHIVE.0, ..Default::default() };
    let size = std::mem::size_of::<FILE_BASIC_INFO>() as u32;
    // SAFETY: a live handle, and the struct this class wants, of its size.
    unsafe { SetFileInformationByHandle(HANDLE(file.as_raw_handle()), FileBasicInfo, &info as *const _ as *const _, size) }.map_err(|e| io::Error::from_raw_os_error(e.code().0 & 0xFFFF))
}

#[cfg(not(windows))]
fn show(_: &File) -> io::Result<()> {
    Ok(())
}

/// (Elsewhere, only in the tests, there is no such mark.)
#[cfg(not(windows))]
fn mark(_: &File, _: bool) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

// The naming rule below follows `candidate_name` in Rusty Files (crates/rf-convert/src/lib.rs).
// MIT License, Copyright (c) 2026 Özer Güzel (gelenmedya). See licenses/rusty-files.txt.

/// The `n`th name to try. A name too long for a folder (255 UTF-16 units on Windows, 255 bytes
/// elsewhere) is cut in the stem.
pub(crate) fn candidate_name(stem: &OsStr, ext: &str, n: u32) -> OsString {
    let tail = if n <= 1 { format!(".{ext}") } else { format!(" ({n}).{ext}") };
    let size = |c: char| if cfg!(windows) { c.len_utf16() } else { c.len_utf8() };
    let text = stem.to_string_lossy();
    let mut room = 255usize.saturating_sub(tail.len());
    let mut end = 0;
    for (i, c) in text.char_indices() {
        if size(c) > room {
            break;
        }
        room -= size(c);
        end = i + c.len_utf8();
    }
    let mut name = if end == text.len() {
        // unchanged, so a name that is not valid Unicode keeps its bytes
        stem.to_os_string()
    } else {
        // Windows drops dots and spaces at the end of a name
        OsString::from(text[..end].trim_end_matches(['.', ' ']))
    };
    if name.is_empty() {
        name = OsString::from("picture");
    }
    name.push(tail);
    name
}

/// Renames `from` to `to`, failing with `AlreadyExists` when `to` is there.
#[cfg(windows)]
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    }
    /// The path in the form that may be longer than 260 characters.
    fn wide(p: &Path) -> io::Result<Vec<u16>> {
        let full = std::path::absolute(p)?;
        let text: Vec<u16> = full.as_os_str().encode_wide().collect();
        let starts = |s: &str| text.len() >= s.len() && s.encode_utf16().zip(&text).all(|(a, b)| a == *b);
        let mut out: Vec<u16> = if starts(r"\\?\") || starts(r"\\.\") {
            text
        } else if starts(r"\\") {
            r"\\?\UNC\".encode_utf16().chain(text.into_iter().skip(2)).collect()
        } else {
            r"\\?\".encode_utf16().chain(text).collect()
        };
        out.push(0);
        Ok(out)
    }
    let (from, to) = (wide(from)?, wide(to)?);
    // no MOVEFILE_REPLACE_EXISTING: an existing file is never written over
    // SAFETY: both names are NUL-terminated and live for the call.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(windows))]
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    match std::fs::hard_link(from, to) {
        Ok(()) => std::fs::remove_file(from),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(e),
        // a file system without hard links: take the name first, then move over it
        Err(_) => {
            OpenOptions::new().write(true).create_new(true).open(to)?;
            std::fs::rename(from, to).inspect_err(|_| {
                let _ = std::fs::remove_file(to);
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_go_before_the_extension() {
        assert_eq!(candidate_name(OsStr::new("a.b"), "png", 1), "a.b.png");
        assert_eq!(candidate_name(OsStr::new("a.b"), "png", 3), "a.b (3).png");
        assert_eq!(candidate_name(OsStr::new(""), "png", 1), "picture.png");
    }

    #[test]
    fn a_name_too_long_is_cut_in_the_stem() {
        let long = "é".repeat(400);
        let name = candidate_name(OsStr::new(&long), "webp", 12).into_string().unwrap();
        let length = if cfg!(windows) { name.encode_utf16().count() } else { name.len() };
        assert!(length <= 255 && name.ends_with(" (12).webp"), "{name}");
    }
}
