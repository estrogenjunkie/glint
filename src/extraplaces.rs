//! The sidebar's extra places: Network (the computers Windows sees), a page for each colour tag, and
//! the cloud and Linux folders this PC has. They're paths like any other to tabs and the sidebar:
//! Network by the name Windows gives it, a tag's page as "glint:tag:red".
//!
//! **Network** lists the computers in Windows' own Network folder ([`read_network`]), and a computer
//! (`\\SERVER`) the folders it shares ([`read_server`]). Both can take many seconds, so they only
//! ever run on the folder-reading threads. Their items are [`EntryKind::Drive`]s, as This PC's are:
//! things to go into, which no file command (cut, rename, delete, drag) ever touches.
//!
//! **A tag's page** ([`read_tag`]) lists every item with that tag, from the tags this window knows
//! (tags.rs). Like search results, its entries are the files themselves with their full path as
//! `target`, so opening, copying, deleting and the right-click menu act on the real file. Its path is
//! Glint's own and means nothing to Windows: never hand it to a Windows call.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::channel;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use windows::core::{Error, HRESULT, PCWSTR, PWSTR};
use windows::Win32::Foundation::{ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, HANDLE, WIN32_ERROR};
use windows::Win32::NetworkManagement::WNet::{
    WNetCloseEnum, WNetEnumResourceW, WNetOpenEnumW, NETRESOURCEW, RESOURCETYPE_DISK, RESOURCEUSAGE_CONTAINER, RESOURCE_GLOBALNET, WNET_OPEN_ENUM_USAGE,
};
use windows::Win32::System::Com::{CoTaskMemFree, IBindCtx};
use windows::Win32::System::Registry::{RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ};
use windows::Win32::UI::Shell::{BHID_EnumItems, IEnumShellItems, IShellItem, SHCreateItemFromParsingName, SHLoadIndirectString, SIGDN, SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_NORMALDISPLAY};

use crate::fileops::same_path;
use crate::folder::{self, wide, Entry, EntryKind, Folder};
use crate::recent;
use crate::shell::{self, ComGuard};
use crate::tags::{self, Tag};

/// Network's path in Glint: Windows' own name for Explorer's Network.
pub const NETWORK: &str = "::{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}";
/// What it's called on screen.
pub const NETWORK_NAME: &str = "Network";
/// What a tag's page starts with; the colour follows, in lower case.
const TAG_PAGE: &str = "glint:tag:";
/// What a tag's page is called on screen, before the colour: "Tag: Red".
const TAG_NAME: &str = "Tag: ";
/// What Windows calls the made-up computer the Linux systems' folders are on.
const LINUX_SERVER: &str = "\\\\wsl.localhost";

/// What the list says when there's nothing to show.
pub const NO_COMPUTERS: &str = "No computers found on the network";
pub const NO_SHARES: &str = "No shared folders here";
/// What a computer and a shared folder are called in the Type column.
pub const COMPUTER: &str = "Computer";
pub const SHARE: &str = "Shared folder";

/// How long Network gets before it shows what was found so far.
const NETWORK_WAIT: Duration = Duration::from_secs(30);
/// How long a tag's page waits for items on network drives and USB sticks before it shows them as
/// they're written, without their sizes and dates.
const FAR_WAIT: Duration = Duration::from_millis(1500);

/// Whether `path` is the Network page.
pub fn is_network(path: &str) -> bool {
    path.eq_ignore_ascii_case(NETWORK)
}

/// The path of a tag's page.
pub fn tag_page(tag: Tag) -> String {
    format!("{TAG_PAGE}{}", tag.word())
}

/// The tag whose page `path` is.
pub fn tag_of(path: &str) -> Option<Tag> {
    let colour = path.get(..TAG_PAGE.len()).filter(|p| p.eq_ignore_ascii_case(TAG_PAGE)).and_then(|_| path.get(TAG_PAGE.len()..))?;
    Tag::from_word(colour)
}

/// Whether `path` is a tag's page. (Also one with a colour there isn't, from a settings file changed
/// by hand: it's still not a path for Windows.)
pub fn is_tag_page(path: &str) -> bool {
    path.get(..TAG_PAGE.len()).is_some_and(|p| p.eq_ignore_ascii_case(TAG_PAGE))
}

/// Whether `path` is a computer on the network itself, `\\SERVER`, not a folder on it.
pub fn is_server(path: &str) -> bool {
    path.strip_prefix("\\\\").map(|p| p.trim_end_matches('\\')).is_some_and(|name| !name.is_empty() && !name.contains(['\\', '/']) && name != "?" && name != ".")
}

/// Whether `path` lists computers or what one shares, which are things to go into, not files.
pub fn is_machines(path: &str) -> bool {
    is_network(path) || is_server(path)
}

/// What Network or a tag's page is called on screen; None for every other path.
pub fn name_of(path: &str) -> Option<String> {
    if is_network(path) {
        return Some(NETWORK_NAME.into());
    }
    if same_path(path, LINUX_SERVER) {
        return Some("Linux".into());
    }
    tag_of(path).map(|tag| format!("{TAG_NAME}{}", tag.name()))
}

/// The place something typed into the path box means: Network's or a tag page's path, or what the
/// path box shows there ("Network", "Tag: Red").
pub fn typed(text: &str) -> Option<String> {
    let t = text.trim();
    if is_network(t) || t.eq_ignore_ascii_case(NETWORK_NAME) {
        return Some(NETWORK.into());
    }
    let colour = t.get(..TAG_NAME.trim_end().len()).filter(|p| p.eq_ignore_ascii_case(TAG_NAME.trim_end())).and_then(|p| Tag::from_word(t[p.len()..].trim()));
    tag_of(t).or(colour).map(tag_page)
}

/// The folder above `path` for Up and the path bar: a shared folder is in its computer, and a computer
/// in Network. (folder.rs `parent` leaves shared folders at the top: nothing can be made, moved or
/// watched in a computer itself.)
pub fn above(path: &str) -> Option<String> {
    if is_server(path) {
        return Some(if same_path(path.trim_end_matches('\\'), LINUX_SERVER) { String::new() } else { NETWORK.into() });
    }
    let up = folder::parent(path)?;
    if up.is_empty() {
        if let Some((server, _)) = path.strip_prefix("\\\\").and_then(|p| p.split_once('\\')) {
            let server = format!("\\\\{server}");
            if is_server(&server) {
                return Some(server);
            }
        }
    }
    Some(up)
}

/// Whether an entry is a computer on the network or one of its shared folders.
pub fn is_machine(e: &Entry) -> bool {
    e.kind == EntryKind::Drive && matches!(&*e.type_name, COMPUTER | SHARE)
}

/// Whether entry `index` of a tag's page is on a drive that didn't answer: whether it's a file or a
/// folder was only guessed from its name, so opening it lets the folder read find out (app.rs,
/// `open_entry`). (What a disk lists always has attributes.)
pub fn guessed(f: &Folder, index: usize) -> bool {
    is_tag_page(&f.path) && f.entries.get(index).is_some_and(|e| e.attributes == 0)
}

/// Reads Network, a computer's shared folders or a tag's page (on a folder-reading thread); None for
/// every other path.
pub fn read(path: &str) -> Option<Folder> {
    if is_network(path) {
        return Some(read_network());
    }
    if is_server(path) {
        return Some(read_server(path));
    }
    if let Some(tag) = tag_of(path) {
        return Some(read_tag(tag));
    }
    is_tag_page(path).then(|| Folder { path: path.to_string(), error: Some("There's no tag of that colour.".into()), ..Default::default() })
}

/// An entry for a computer or a shared folder.
fn machine(name: &str, path: &str, type_name: &str) -> Entry {
    Entry {
        name: name.into(),
        lower: name.to_lowercase().into(),
        kind: EntryKind::Drive,
        size: 0,
        modified: 0,
        created: 0,
        attributes: 0x10, // FILE_ATTRIBUTE_DIRECTORY
        ext: "".into(),
        type_name: Arc::from(type_name),
        target: Some(path.to_string()),
        free: 0,
    }
}

// ---------------------------------------------------------------- Network

/// One look at the network. Every read that comes while it runs waits for the same one, so F5 pressed
/// again and again on a network that hangs doesn't pile up threads.
struct Look {
    started: Instant,
    /// The computers found so far; how it ended, once it has (a Windows error code, 0 for none).
    found: Mutex<(Vec<Entry>, Option<u32>)>,
    done: Condvar,
}

static LOOKING: Mutex<Option<Arc<Look>>> = Mutex::new(None);

/// The computers Windows sees on the network. Windows is asked on a thread of its own, which is left
/// behind when it hasn't answered in time.
fn read_network() -> Folder {
    let mut f = Folder { path: NETWORK.into(), ..Default::default() };
    let look = {
        let mut looking = LOOKING.lock().unwrap_or_else(PoisonError::into_inner);
        match looking.as_ref().filter(|l| l.started.elapsed() < NETWORK_WAIT && l.found.lock().is_ok_and(|x| x.1.is_none())) {
            Some(l) => l.clone(),
            None => {
                let l = Arc::new(Look { started: Instant::now(), found: Default::default(), done: Condvar::new() });
                let mine = l.clone();
                if !shell::background("look at network", move || look_at_network(&mine)) {
                    f.error = Some("Failed to look at the network. Refresh to try again.".into());
                    return f;
                }
                *looking = Some(l.clone());
                l
            }
        }
    };
    let left = NETWORK_WAIT.saturating_sub(look.started.elapsed());
    let found = look.found.lock().unwrap_or_else(PoisonError::into_inner);
    let (found, _) = look.done.wait_timeout_while(found, left, |x| x.1.is_none()).unwrap_or_else(PoisonError::into_inner);
    f.entries = found.0.clone();
    if f.entries.is_empty() {
        f.error = match found.1 {
            Some(0) => None,
            Some(_) => Some("Windows failed to list the network. Refresh to try again.".into()),
            None => Some("The network took too long to answer. Refresh to try again.".into()),
        };
    }
    f
}

/// Goes through Windows' Network folder, putting each computer in `look` as it comes. Stops when
/// nobody waits for it any more.
fn look_at_network(look: &Look) {
    let _com = ComGuard::init();
    let put = |item: &IShellItem| {
        // (Printers, routers and media players are in there too: they have no `\\NAME`.)
        let Some(path) = display_name(item, SIGDN_DESKTOPABSOLUTEPARSING).filter(|p| is_server(p)) else { return };
        let name = display_name(item, SIGDN_NORMALDISPLAY).filter(|n| !n.is_empty()).unwrap_or_else(|| folder::file_name(&path).to_string());
        let mut found = look.found.lock().unwrap_or_else(PoisonError::into_inner);
        if !found.0.iter().any(|e| e.target.as_deref().is_some_and(|t| same_path(t, &path))) {
            found.0.push(machine(&name, &path, COMPUTER));
        }
    };
    let list = || -> windows::core::Result<()> {
        let w = wide(NETWORK);
        // SAFETY: COM calls in this thread's apartment; `w` is NUL-terminated and outlives the call.
        unsafe {
            let network: IShellItem = SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None::<&IBindCtx>)?;
            let items: IEnumShellItems = network.BindToHandler(None::<&IBindCtx>, &BHID_EnumItems)?;
            while look.started.elapsed() < NETWORK_WAIT {
                let mut next = [None];
                let mut got = 0u32;
                items.Next(&mut next, Some(&mut got))?;
                match next[0].take().filter(|_| got == 1) {
                    Some(item) => put(&item),
                    None => break,
                }
            }
        }
        Ok(())
    };
    let ended = list().err().map_or(0, |e| e.code().0 as u32);
    if ended != 0 {
        crate::log::line(&format!("network: Windows' list ended with error {ended:#010x}"));
    }
    look.found.lock().unwrap_or_else(PoisonError::into_inner).1 = Some(ended);
    look.done.notify_all();
}

/// One of the names Windows has for a shell item.
fn display_name(item: &IShellItem, which: SIGDN) -> Option<String> {
    // SAFETY: a live item; the text Windows hands over is ours to free, once, after it's copied.
    unsafe {
        let p = item.GetDisplayName(which).ok()?;
        let text = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        text
    }
}

/// The folders the computer `\\SERVER` shares, without the hidden ones for its administrators.
fn read_server(path: &str) -> Folder {
    let server = path.trim_end_matches('\\');
    let mut f = Folder { path: path.to_string(), ..Default::default() };
    if same_path(server, LINUX_SERVER) {
        // (From the registry: asking that "computer" itself would start Linux.)
        f.entries = linux_systems().iter().map(|x| machine(&x.name, &x.path, SHARE)).collect();
        return f;
    }
    match shares(server) {
        Ok(found) => f.entries = found.iter().map(|p| machine(folder::file_name(p), p, SHARE)).collect(),
        Err(e) => f.error = Some(folder::explain(e.0, &Error::from_hresult(HRESULT::from_win32(e.0)).message())),
    }
    f
}

/// Whether a share found on a computer is listed: not the hidden ones, whose names end in "$"
/// (C$, ADMIN$, IPC$).
fn is_listed(share: &str) -> bool {
    share.trim_start_matches('\\').contains('\\') && !share.ends_with('$')
}

/// The paths of the folders `server` shares. Waits for it as long as Windows does.
fn shares(server: &str) -> Result<Vec<String>, WIN32_ERROR> {
    let mut name = wide(server);
    let ask = NETRESOURCEW { dwScope: RESOURCE_GLOBALNET, dwType: RESOURCETYPE_DISK, dwUsage: RESOURCEUSAGE_CONTAINER.0, lpRemoteName: PWSTR(name.as_mut_ptr()), ..Default::default() };
    let mut list = HANDLE::default();
    // SAFETY: `ask` and the name in it outlive the call; `list` is a valid out-pointer.
    let e = unsafe { WNetOpenEnumW(RESOURCE_GLOBALNET, RESOURCETYPE_DISK, WNET_OPEN_ENUM_USAGE(0), Some(&ask), &mut list) };
    if e != ERROR_SUCCESS {
        return Err(e);
    }
    let mut out: Vec<String> = Vec::new();
    // (u64s, so the NETRESOURCEWs in it are aligned.)
    let mut buf = vec![0u64; 4096];
    let ended = loop {
        let (mut count, mut bytes) = (u32::MAX, (buf.len() * 8) as u32);
        // SAFETY: `list` is the live list from above; `buf` holds `bytes` bytes.
        let e = unsafe { WNetEnumResourceW(list, &mut count, buf.as_mut_ptr().cast(), &mut bytes) };
        if e != ERROR_SUCCESS {
            break e;
        }
        for i in 0..count as usize {
            // SAFETY: Windows put `count` NETRESOURCEWs at the start of `buf`, whose texts are in it too.
            let share = unsafe {
                let r = &*buf.as_ptr().cast::<NETRESOURCEW>().add(i);
                if r.lpRemoteName.is_null() { None } else { r.lpRemoteName.to_string().ok() }
            };
            if let Some(p) = share.filter(|p| is_listed(p) && !out.contains(p)) {
                out.push(p);
            }
        }
    };
    // SAFETY: closes the list opened above, once.
    let _ = unsafe { WNetCloseEnum(list) };
    if ended == ERROR_NO_MORE_ITEMS || !out.is_empty() { Ok(out) } else { Err(ended) }
}

// ---------------------------------------------------------------- a tag's page

/// Every item with `tag`. What's gone from this PC's own disks is left out; what's on a network drive
/// or a USB stick that's away (or doesn't answer in time) shows as it's written.
fn read_tag(tag: Tag) -> Folder {
    let mut f = Folder { path: tag_page(tag), ..Default::default() };
    let mut types = crate::folder::Types::default();
    let mut own: HashMap<u8, bool> = HashMap::new();
    let mut far = Vec::new();
    for path in tags::with_tag(&tags::shown(), tag) {
        let here = match path.as_bytes() {
            [letter, b':', b'\\', ..] if letter.is_ascii_alphabetic() => *own.entry(letter.to_ascii_uppercase()).or_insert_with(|| tags::own_disk(*letter)),
            _ => false,
        };
        if !here {
            far.push(path);
        } else if let Some(e) = recent::item_entry(&path, &mut types, None) {
            f.entries.push(e);
        } else if !tags::is_gone(&path) {
            f.entries.push(recent::unchecked_entry(&path, None)); // there, but it can't be looked at
        }
    }
    let answers = ask_far(&far);
    f.entries.extend(far.iter().map(|p| answers.get(p).cloned().unwrap_or_else(|| recent::unchecked_entry(p, None))));
    f
}

/// Which drive or share a path is on, in lower case: "e:", "\\nas\photos".
fn volume(path: &str) -> String {
    let end = match path.strip_prefix("\\\\") {
        Some(rest) => rest.match_indices('\\').nth(1).map_or(path.len(), |(i, _)| i + 2),
        None => path.find('\\').unwrap_or(path.len()),
    };
    path[..end].to_lowercase()
}

/// The volumes being asked right now: their threads may hang on a server that's away, and aren't
/// joined by another one each time the page is read.
static ASKED: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// Looks at items on network drives and USB sticks, each volume on a thread of its own, for as long
/// as FAR_WAIT: the ones that answered, by path.
fn ask_far(paths: &[String]) -> HashMap<String, Entry> {
    let mut by_volume: HashMap<String, Vec<String>> = HashMap::new();
    for p in paths {
        by_volume.entry(volume(p)).or_default().push(p.clone());
    }
    let (tx, rx) = channel();
    for (volume, paths) in by_volume {
        if !ASKED.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_with(Default::default).insert(volume.clone()) {
            continue;
        }
        let (tx, v) = (tx.clone(), volume.clone());
        let started = shell::background("look at tagged items", move || {
            let mut types = crate::folder::Types::default();
            for p in paths {
                let e = recent::item_entry(&p, &mut types, None);
                // (Nobody waits any more: the rest needn't be asked.)
                if tx.send((p, e)).is_err() {
                    break;
                }
            }
            if let Some(asked) = ASKED.lock().unwrap_or_else(PoisonError::into_inner).as_mut() {
                asked.remove(&v);
            }
        });
        if !started {
            if let Some(asked) = ASKED.lock().unwrap_or_else(PoisonError::into_inner).as_mut() {
                asked.remove(&volume);
            }
        }
    }
    drop(tx);
    let until = Instant::now() + FAR_WAIT;
    let mut out = HashMap::new();
    // Ends when every volume has answered (all senders gone) or the time is up.
    while let Ok((p, e)) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
        if let Some(e) = e {
            out.insert(p, e);
        }
    }
    out
}

// ---------------------------------------------------------------- cloud and Linux folders

/// A cloud or Linux folder of this PC.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Extra {
    /// What the sidebar calls it: "OneDrive - Personal", "Ubuntu".
    pub name: String,
    /// Its folder: "C:\Users\...\OneDrive", "\\wsl.localhost\Ubuntu".
    pub path: String,
    pub linux: bool,
}

/// The cloud and Linux folders this PC has. May take a while: never call it on the UI thread.
pub fn find_extras() -> Vec<Extra> {
    let mut found = onedrives();
    found.extend(other_clouds());
    found.retain(|x| std::path::Path::new(&x.path).is_dir());
    found.extend(linux_systems()); // (not looked at: that would start Linux)
    in_order(found)
}

/// The cloud folders A to Z, then the Linux ones; each folder once.
fn in_order(found: Vec<Extra>) -> Vec<Extra> {
    let mut out: Vec<Extra> = Vec::new();
    for x in found {
        if !out.iter().any(|o| same_path(&o.path, &x.path)) {
            out.push(x);
        }
    }
    out.sort_by(|a, b| a.linux.cmp(&b.linux).then_with(|| folder::natural_cmp(&a.name.to_lowercase(), &b.name.to_lowercase())));
    out
}

/// The OneDrive accounts signed in on this PC.
fn onedrives() -> Vec<Extra> {
    const ACCOUNTS: &str = "Software\\Microsoft\\OneDrive\\Accounts";
    subkeys(HKEY_CURRENT_USER, ACCOUNTS)
        .into_iter()
        .filter_map(|account| {
            let key = format!("{ACCOUNTS}\\{account}");
            // (An account signed out of keeps its key, without a folder.)
            let path = text_value(HKEY_CURRENT_USER, &key, "UserFolder")?;
            let company = text_value(HKEY_CURRENT_USER, &key, "DisplayName");
            Some(Extra { name: onedrive_name(&account, company.as_deref(), &path), path, linux: false })
        })
        .collect()
}

/// What a OneDrive is called, as File Explorer has it: by its account's key ("Personal",
/// "Business1"), and the company's name for a work account.
fn onedrive_name(account: &str, company: Option<&str>, path: &str) -> String {
    if account.eq_ignore_ascii_case("Personal") {
        return "OneDrive - Personal".into();
    }
    match company {
        Some(c) => format!("OneDrive - {c}"),
        None => folder::file_name(path).to_string(),
    }
}

/// The folders of other cloud programs (Dropbox, iCloud Drive...), from the list Windows keeps of
/// those that show their files in File Explorer.
fn other_clouds() -> Vec<Extra> {
    const ROOTS: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Explorer\\SyncRootManager";
    let Some(me) = crate::fastbin::user_sid() else { return Vec::new() };
    subkeys(HKEY_LOCAL_MACHINE, ROOTS)
        .into_iter()
        // (OneDrive is listed there too, once for each synced library.)
        .filter(|id| !id.to_lowercase().starts_with("onedrive"))
        .filter_map(|id| {
            let key = format!("{ROOTS}\\{id}");
            // (Every user's folder is listed: only this one's.)
            let path = text_value(HKEY_LOCAL_MACHINE, &format!("{key}\\UserSyncRoots"), &me)?;
            let name = text_value(HKEY_LOCAL_MACHINE, &key, "DisplayNameResource").and_then(|n| resolved(&n)).unwrap_or_else(|| folder::file_name(&path).to_string());
            Some(Extra { name, path, linux: false })
        })
        .collect()
}

/// A name as Windows keeps some of them, "@some.dll,-101": the text it stands for (None if Windows
/// can't find it). Any other name is itself.
fn resolved(name: &str) -> Option<String> {
    if !name.starts_with('@') {
        return Some(name.to_string());
    }
    let w = wide(name);
    let mut buf = [0u16; 260];
    // SAFETY: `w` is NUL-terminated; `buf` is writable and its length passed.
    unsafe { SHLoadIndirectString(PCWSTR(w.as_ptr()), &mut buf, None) }.ok()?;
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len])).filter(|t| !t.trim().is_empty())
}

/// The Linux systems (WSL) installed for this user, from the registry: none of them is started.
fn linux_systems() -> Vec<Extra> {
    const LXSS: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Lxss";
    let names = subkeys(HKEY_CURRENT_USER, LXSS).into_iter().filter_map(|id| text_value(HKEY_CURRENT_USER, &format!("{LXSS}\\{id}"), "DistributionName"));
    in_order(names.filter(|n| !is_docker(n)).map(|n| Extra { path: format!("{LINUX_SERVER}\\{n}"), name: n, linux: true }).collect())
}

/// Docker Desktop's own Linux systems hold nothing for the person ("docker-desktop",
/// "docker-desktop-data").
fn is_docker(name: &str) -> bool {
    name.to_lowercase().starts_with("docker-desktop")
}

/// The names of the keys inside a registry key (none if it isn't there).
fn subkeys(root: HKEY, path: &str) -> Vec<String> {
    let w = wide(path);
    let mut key = HKEY::default();
    // SAFETY: `w` is NUL-terminated; `key` is a valid out-pointer.
    if unsafe { RegOpenKeyExW(root, PCWSTR(w.as_ptr()), None, KEY_READ, &mut key) } != ERROR_SUCCESS {
        return Vec::new();
    }
    let mut out = Vec::new();
    for i in 0.. {
        let mut name = [0u16; 256]; // (a key's name is 255 letters at most)
        let mut len = name.len() as u32;
        // SAFETY: `key` is open; `name` holds `len` letters.
        if unsafe { RegEnumKeyExW(key, i, Some(PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None) } != ERROR_SUCCESS {
            break;
        }
        out.push(String::from_utf16_lossy(&name[..len as usize]));
    }
    // SAFETY: closes the key opened above, once.
    let _ = unsafe { RegCloseKey(key) };
    out
}

/// A text value of a registry key (None if there's none, or it's empty).
fn text_value(root: HKEY, path: &str, name: &str) -> Option<String> {
    let (p, n) = (wide(path), wide(name));
    let mut buf = vec![0u16; 2048];
    let mut bytes = (buf.len() * 2) as u32;
    // SAFETY: both names are NUL-terminated; `buf` holds `bytes` bytes.
    let e = unsafe { RegGetValueW(root, PCWSTR(p.as_ptr()), PCWSTR(n.as_ptr()), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut bytes)) };
    if e != ERROR_SUCCESS {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len])).filter(|t| !t.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_place_is_told_from_a_folder() {
        assert!(is_network(&NETWORK.to_lowercase()));
        assert_eq!(tag_of(&tag_page(Tag::Red)), Some(Tag::Red));
        assert_eq!(tag_of("GLINT:TAG:Blue"), Some(Tag::Blue));
        assert_eq!((tag_of("glint:tag:pink"), tag_of("glint:tag:"), tag_of("C:\\glint")), (None, None, None));
        assert!(is_tag_page("glint:tag:pink"), "no such tag, but no path for Windows either");
        for server in ["\\\\NAS", "\\\\nas\\", "\\\\192.168.1.5", "\\\\wsl.localhost"] {
            assert!(is_server(server), "{server}");
        }
        for other in ["\\\\nas\\photos", "\\\\?\\C:\\x", "\\\\.\\pipe\\x", "\\\\?", "\\\\.", "\\\\", "", "C:\\", "nas", NETWORK] {
            assert!(!is_server(other), "{other}");
        }
    }

    #[test]
    fn what_the_path_box_shows_goes_there_again() {
        for tag in Tag::ALL {
            let page = tag_page(tag);
            assert_eq!(typed(&name_of(&page).unwrap()), Some(page.clone()));
            assert_eq!(typed(&page), Some(page));
        }
        assert_eq!(typed(" network ").as_deref(), Some(NETWORK));
        assert_eq!(typed("tag:red").as_deref(), Some("glint:tag:red"));
        assert_eq!((typed("Tag: Pink"), typed("Tag"), typed("Networks"), typed("t\u{e4}g:red"), typed("")), (None, None, None, None, None));
        assert_eq!(name_of("C:\\Network"), None);
    }

    #[test]
    fn up_goes_from_a_shared_folder_to_its_computer_and_to_network() {
        assert_eq!(above("\\\\NAS\\Photos\\2026").as_deref(), Some("\\\\NAS\\Photos"));
        assert_eq!(above("\\\\NAS\\Photos").as_deref(), Some("\\\\NAS"));
        assert_eq!(above("\\\\NAS").as_deref(), Some(NETWORK));
        assert_eq!(above(NETWORK).as_deref(), Some(""));
        assert_eq!(above("\\\\wsl.localhost\\Ubuntu").as_deref(), Some("\\\\wsl.localhost"));
        assert_eq!(above("\\\\wsl.localhost").as_deref(), Some(""), "not one of the network's computers");
        // Everything else as before.
        assert_eq!(above(&tag_page(Tag::Red)).as_deref(), Some(""));
        assert_eq!(above("\\\\?\\C:\\").as_deref(), Some(""));
        assert_eq!(above("C:\\Users").as_deref(), Some("C:\\"));
        assert_eq!((above("C:\\").as_deref(), above("")), (Some(""), None));
    }

    #[test]
    fn hidden_shares_are_left_out() {
        assert!(is_listed("\\\\NAS\\Photos") && is_listed("\\\\NAS\\a$b"));
        assert!(!is_listed("\\\\NAS\\C$") && !is_listed("\\\\NAS\\IPC$") && !is_listed("\\\\NAS"));
        let e = machine("NAS", "\\\\NAS", COMPUTER);
        assert!(e.is_container() && is_machine(&e));
        assert_eq!(e.path_in(NETWORK), "\\\\NAS");
    }

    #[test]
    fn items_are_asked_for_by_the_drive_or_share_they_are_on() {
        assert_eq!(volume("E:\\Photos\\a.jpg"), "e:");
        assert_eq!(volume("\\\\NAS\\Photos\\2026\\a.jpg"), "\\\\nas\\photos");
        assert_eq!(volume("\\\\NAS\\Photos"), "\\\\nas\\photos");
        assert_eq!(volume("odd"), "odd");
    }

    #[test]
    fn a_tags_page_lists_what_is_there_with_full_paths() {
        let dir = std::env::temp_dir().join(format!("glint-tagpage-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Red folder")).unwrap();
        std::fs::write(dir.join("red.txt"), "x").unwrap();
        let s = |name: &str| dir.join(name).to_string_lossy().into_owned();
        let file = dir.join("tags.txt");
        let mut t = tags::Tags::at(file);
        t.set(&[s("red.txt"), s("Red folder"), s("gone.txt")], Some(Tag::Red));
        t.set(&[s("blue.txt")], Some(Tag::Blue));
        let f = folder::read(&tag_page(Tag::Red));
        assert_eq!(f.path, "glint:tag:red");
        let mut there: Vec<String> = f.entries.iter().filter(|e| e.attributes != 0).filter_map(|e| e.target.clone()).collect();
        there.sort();
        assert_eq!(there, [s("Red folder"), s("red.txt")]);
        assert!(!f.entries.iter().any(|e| &*e.name == "blue.txt"));
        assert!(folder::read("glint:tag:pink").error.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cloud_folders_come_first_and_only_once() {
        let x = |name: &str, path: &str, linux| Extra { name: name.into(), path: path.into(), linux };
        let found = vec![
            x("Ubuntu", "\\\\wsl.localhost\\Ubuntu", true),
            x("OneDrive - Personal", "C:\\Users\\me\\OneDrive", false),
            x("Dropbox", "C:\\Users\\me\\Dropbox", false),
            x("Again", "c:\\users\\ME\\onedrive", false),
            x("Debian", "\\\\wsl.localhost\\Debian", true),
        ];
        let names: Vec<String> = in_order(found).into_iter().map(|x| x.name).collect();
        assert_eq!(names, ["Dropbox", "OneDrive - Personal", "Debian", "Ubuntu"]);
    }

    #[test]
    fn onedrives_are_named_as_in_file_explorer() {
        assert_eq!(onedrive_name("Personal", Some("Personal"), "C:\\o"), "OneDrive - Personal");
        assert_eq!(onedrive_name("Business1", Some("Contoso"), "C:\\o"), "OneDrive - Contoso");
        assert_eq!(onedrive_name("Business1", None, "C:\\Users\\me\\OneDrive - Fabrikam"), "OneDrive - Fabrikam");
        assert!(is_docker("docker-desktop-data") && !is_docker("Ubuntu-24.04"));
        assert_eq!(resolved("Dropbox").as_deref(), Some("Dropbox"));
    }
}
