//! Compress > To rar. Only WinRAR can make a .rar, so its own Rar.exe does it, without a window,
//! where WinRAR is installed.

use std::io::Read;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use windows::core::PCWSTR;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, REG_ROUTINE_FLAGS, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY};

use super::{Meter, Packing, CANCELLED};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// WinRAR's Rar.exe, None without WinRAR. (Looked for each time: a few quick local reads, and
/// WinRAR may come or go while Glint runs.)
pub fn exe() -> Option<PathBuf> {
    let said = ["exe64", "exe32"].into_iter().filter_map(|name| installed_at("SOFTWARE\\WinRAR", name)).filter_map(|p| Some(p.parent()?.to_path_buf()));
    let usual = ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"].into_iter().filter_map(std::env::var_os).map(|p| Path::new(&p).join("WinRAR"));
    said.chain(usual).map(|dir| dir.join("Rar.exe")).find(|p| p.is_absolute() && p.is_file())
}

/// A path WinRAR's setup wrote down for the whole PC.
fn installed_at(key: &str, name: &str) -> Option<PathBuf> {
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (key, name) = (wide(key), wide(name));
    let mut text = [0u16; 1024];
    let mut bytes = std::mem::size_of_val(&text) as u32;
    // SAFETY: the names end in 0 and live across the call; `bytes` is the buffer's size.
    unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, PCWSTR(key.as_ptr()), PCWSTR(name.as_ptr()), REG_ROUTINE_FLAGS(RRF_RT_REG_SZ.0 | RRF_SUBKEY_WOW6464KEY.0), None, Some(text.as_mut_ptr().cast()), Some(&mut bytes)).ok().ok()?;
    }
    let len = text.iter().position(|&c| c == 0)?;
    let path = String::from_utf16_lossy(&text[..len]);
    let path = path.trim().trim_matches('"');
    (!path.is_empty()).then(|| PathBuf::from(path))
}

/// Has Rar.exe make `out` (a new file) from `plan`. When it fails or is cancelled, the half-made
/// file is removed again.
pub(super) fn pack(plan: &Packing, out: &Path, password: Option<&str>, meter: &Meter) -> Result<(), String> {
    let rar = exe().ok_or("Only WinRAR can make rar files, and it isn't installed.")?;
    if password.is_some_and(|p| !p.is_empty()) {
        return Err("Glint can't put a password on a rar file.".into());
    }
    // (Rar.exe would add to a file that's there.)
    if out.exists() {
        return Err("There's already a file with that name.".into());
    }
    // Rar.exe packs the folders whole, each item under its own name.
    let tops: Vec<_> = plan.items.iter().filter(|p| !p.name.contains('/')).collect();
    if tops.iter().any(|p| p.path.file_name().is_none_or(|n| n.to_string_lossy() != p.name)) {
        return Err("Two of them have the same name, and a rar file can't hold both. Zip and 7z can.".into());
    }
    let list = List::new(tops.iter().map(|p| p.path.as_path()))?;
    let result = run(&rar, &list.0, out, meter);
    if result.is_err() {
        let _ = std::fs::remove_file(out);
    }
    result
}

/// The items' paths in a temporary text file for Rar.exe (a command line only holds so many).
/// Deleted again when dropped.
struct List(PathBuf);

impl List {
    fn new<'a>(paths: impl Iterator<Item = &'a Path>) -> Result<List, String> {
        use std::os::windows::ffi::OsStrExt;
        static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let file = std::env::temp_dir().join(format!("glint-rar-{}-{n}.txt", std::process::id()));
        let mut text: Vec<u16> = vec![0xFEFF];
        for p in paths {
            text.extend(p.as_os_str().encode_wide());
            text.extend([13, 10]);
        }
        let bytes: Vec<u8> = text.into_iter().flat_map(u16::to_le_bytes).collect();
        let list = List(file);
        std::fs::write(&list.0, bytes).map_err(|e| super::write_error(&list.0, &e))?;
        Ok(list)
    }
}

impl Drop for List {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn run(rar: &Path, list: &Path, out: &Path, meter: &Meter) -> Result<(), String> {
    let mut from = std::ffi::OsString::from("@");
    from.push(list);
    // -cfg-: not the person's own WinRAR defaults (they could delete the files afterwards).
    // -ep1: names from the item on, not its whole path. -scul: the list is UTF-16. -idc: no banner.
    let mut child = Command::new(rar)
        .args(["a", "-cfg-", "-ep1", "-scul", "-idc", "-y"])
        .arg(out)
        .arg(from)
        .current_dir(std::env::temp_dir())
        .env_remove("RAR")
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Failed to start WinRAR ({e})."))?;
    let (tell, told) = mpsc::channel();
    if let Some(mut said) = child.stdout.take() {
        std::thread::spawn(move || {
            let (mut buf, mut seen) = ([0u8; 4096], Percents::default());
            while let Ok(n @ 1..) = said.read(&mut buf) {
                if let Some(p) = seen.take(&buf[..n]) {
                    let _ = tell.send(p);
                }
            }
        });
    }
    let mut last = 0;
    let code = loop {
        let percent = match told.recv_timeout(Duration::from_millis(100)) {
            Ok(p) => told.try_iter().last().unwrap_or(p),
            Err(mpsc::RecvTimeoutError::Timeout) => last,
            // (Its output closed: it's about to end.)
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                std::thread::sleep(Duration::from_millis(20));
                last
            }
        };
        let step = percent.saturating_sub(last);
        last = last.max(percent);
        // (PAUSE holds this thread in the meter; Rar.exe has to stand still too.)
        let held = crate::fileops::copyqueue::is_paused();
        if held {
            stand_still(&child, true);
        }
        let go_on = meter.add((meter.total as u128 * step as u128 / 100) as u64);
        if held {
            stand_still(&child, false);
        }
        if !go_on {
            let _ = child.kill();
            let _ = child.wait();
            return Err(CANCELLED.into());
        }
        match child.try_wait() {
            Ok(Some(status)) => break status.code().unwrap_or(-1),
            Ok(None) => {}
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("WinRAR stopped working ({e})."));
            }
        }
    };
    match code {
        0 => Ok(()),
        // (It leaves out what it can't read and goes on; an archive missing files isn't kept.)
        1 | 6 => Err("Some of the files can't be read. Another app may have them open.".into()),
        5 => Err("Failed to write the rar file. The drive may be full.".into()),
        8 => Err("There isn't enough memory.".into()),
        9 => Err("Failed to make a file in this folder.".into()),
        255 => Err(CANCELLED.into()),
        n => Err(format!("WinRAR failed (code {n}).")),
    }
}

#[link(name = "ntdll")]
extern "system" {
    fn NtSuspendProcess(process: *mut std::ffi::c_void) -> i32;
    fn NtResumeProcess(process: *mut std::ffi::c_void) -> i32;
}

/// Stops Rar.exe where it is, or lets it carry on. (If Windows says no, it just goes on packing.)
fn stand_still(child: &std::process::Child, still: bool) {
    let process = child.as_raw_handle();
    // SAFETY: the handle is our own child's, open as long as `child` lives.
    unsafe {
        let _ = if still { NtSuspendProcess(process) } else { NtResumeProcess(process) };
    }
}

/// Finds the percentages in what Rar.exe writes: it goes back over the last one with backspaces
/// (a "%" in a file's name has none before it).
#[derive(Default)]
struct Percents {
    last: Vec<u8>,
}

impl Percents {
    /// The newest percentage in `bytes`, which follow the ones before.
    fn take(&mut self, bytes: &[u8]) -> Option<u32> {
        let mut found = None;
        for &b in bytes {
            if b == b'%' {
                if let [.., 8, x, y, z] = self.last[..] {
                    let text = [x, y, z];
                    let n = std::str::from_utf8(&text).ok().and_then(|t| t.trim().parse::<u32>().ok()).filter(|n| *n <= 100);
                    found = n.or(found);
                }
                self.last.clear();
            } else {
                self.last.push(b);
                if self.last.len() > 8 {
                    self.last.remove(0);
                }
            }
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentages_are_read_from_what_rar_writes() {
        let mut p = Percents::default();
        assert_eq!(p.take(b"Adding    C:\\x\\50%.txt        \x08\x08\x08\x08  7"), None);
        assert_eq!(p.take(b"%"), Some(7));
        assert_eq!(p.take(b"\x08\x08\x08\x08 42%\x08\x08\x08\x08100%"), Some(100));
    }

    /// With WinRAR on this PC: a real .rar, which Glint then reads.
    #[test]
    fn makes_a_rar_where_winrar_is() {
        if exe().is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("glint-rar-test-{}", std::process::id()));
        let docs = dir.join("D\u{f8}cs");
        std::fs::create_dir_all(docs.join("inner")).unwrap();
        std::fs::write(docs.join("same.txt"), "one").unwrap();
        std::fs::write(docs.join("inner").join("same.txt"), "two").unwrap();
        std::fs::write(dir.join("same.txt"), "three").unwrap();
        // (In a folder beside them, but not picked: it mustn't come along.)
        std::fs::create_dir_all(dir.join("other")).unwrap();
        std::fs::write(dir.join("other").join("same.txt"), "four").unwrap();
        let text = |p: &Path| p.to_string_lossy().into_owned();
        let paths = [text(&docs), text(&dir.join("same.txt"))];
        let plan = super::super::plan_pack(&paths, &std::sync::atomic::AtomicBool::new(false)).unwrap().unwrap();
        let out = dir.join("made.rar");
        super::super::pack_with(&plan, &text(&out), super::super::Format::Rar, None).unwrap();
        // Never added to or replaced.
        assert!(super::super::pack_with(&plan, &text(&out), super::super::Format::Rar, None).is_err());
        assert!(out.is_file());
        let to = dir.join("to");
        std::fs::create_dir_all(&to).unwrap();
        super::super::extract_all(&text(&out), &text(&to), &mut Vec::new()).unwrap();
        let found = walk(&to);
        let _ = std::fs::remove_dir_all(&dir);
        let mut all: Vec<&str> = found.iter().map(String::as_str).collect();
        all.sort();
        assert_eq!(all, ["one", "three", "two"]);
    }

    /// What every file below `dir` holds.
    fn walk(dir: &Path) -> Vec<String> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            if e.path().is_dir() {
                out.extend(walk(&e.path()));
            } else {
                out.push(std::fs::read_to_string(e.path()).unwrap());
            }
        }
        out
    }
}
