//! Git status for the file list: find the repository, ask `git status`, look rows up by name.
//!
//! A folder someone else made can name programs in its own Git settings, and `git status` would
//! start them; its settings can also name other computers, and merely looking there would tell
//! them who is asking. Everything here is arranged so that neither happens. Nothing is written to
//! the repository, nothing is fetched, nothing is asked and no window is shown.
//!
//! The Git LFS filter is switched off too (it writes into the repository), so a file of its that
//! was only touched is compared with its pointer here, by size and SHA-256.
//!
//! Everything but [`Folder::get`] and [`Reader::request`] blocks: call it off the UI thread.
//!
//! The way the repository's filters are switched off, the Git LFS extension rule, exact renames in a
//! partial clone, the `status` arguments, the letters and the folder ranking, and leaving Sandboxie's
//! folders alone follow Rusty Files (MIT, res/licenses/rustyfiles.txt), crates/rf-win/src/git.rs.

mod sys;

#[cfg(test)]
mod realgit;

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

/// The shortest time between two runs for file changes.
pub const GAP: Duration = Duration::from_secs(2);

/// Git, and everything it started, is ended when a read takes longer than this.
pub const LIMIT: Duration = Duration::from_secs(30);

/// Older Git has no ownership check (2.35.2) or no way to pass settings in the environment.
const OLDEST: (u32, u32, u32) = (2, 35, 2);

/// More output than this is not read.
const MOST_OUTPUT: u64 = 256 * 1024 * 1024;

/// A touched Git LFS file bigger than this isn't checked (it shows as modified), and no more than
/// MOST_HASHED is read for one status.
const MOST_PER_FILE: u64 = 512 * 1024 * 1024;
const MOST_HASHED: u64 = 1024 * 1024 * 1024;

/// A file of the repository's that names places (settings, `commondir`, `.git`, alternates) is read
/// up to here; a bigger one counts as naming another computer.
const MOST_NAMING: u64 = 1024 * 1024;

/// The work tree is looked through for repositories inside it up to this many items and this
/// long. Past either, untracked and ignored things aren't asked for.
const MOST_WALKED: usize = 500_000;
const WALK_LIMIT: Duration = Duration::from_secs(5);

// ---------------------------------------------------------------- states

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum State {
    Modified,
    Added,
    Deleted,
    Renamed,
    Untracked,
    Ignored,
    Conflict,
}

impl State {
    /// The word in the "Git status" column.
    pub fn label(self) -> &'static str {
        match self {
            State::Modified => "Modified",
            State::Added => "Added",
            State::Deleted => "Deleted",
            State::Renamed => "Renamed",
            State::Untracked => "Untracked",
            State::Ignored => "Ignored",
            State::Conflict => "Conflict",
        }
    }

    /// The letter shown after a name when the column is off.
    pub fn letter(self) -> char {
        match self {
            State::Modified => 'M',
            State::Added => 'A',
            State::Deleted => 'D',
            State::Renamed => 'R',
            State::Untracked => 'U',
            State::Ignored => 'I',
            State::Conflict => '!',
        }
    }

    fn rank(self) -> u8 {
        match self {
            State::Conflict => 4,
            State::Modified | State::Added | State::Deleted | State::Renamed => 3,
            State::Untracked => 2,
            State::Ignored => 1,
        }
    }
}

// ---------------------------------------------------------------- finding the repository

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repo {
    /// The folder that holds `.git`.
    pub root: PathBuf,
    /// The Git folder itself. Elsewhere for worktrees and submodules.
    pub git_dir: PathBuf,
}

/// The repository `dir` is in, from the disk alone: no program is started. `None` outside one,
/// inside a `.git` folder, or when the nearest `.git` is broken.
pub fn find_repo(dir: &Path) -> Option<Repo> {
    if !dir.is_absolute() || dir.components().any(|c| c.as_os_str().eq_ignore_ascii_case(".git")) {
        return None;
    }
    for root in dir.ancestors() {
        let dot = root.join(".git");
        // (a link to another computer isn't followed, not even to see what it is)
        if std::fs::read_link(&dot).is_ok_and(|to| foreign(&to.to_string_lossy(), root)) {
            return None;
        }
        let Ok(meta) = std::fs::metadata(&dot) else { continue };
        let git_dir = if meta.is_dir() { dot } else { gitdir_of(root, &dot)? };
        return git_dir.join("HEAD").is_file().then(|| Repo { root: root.to_path_buf(), git_dir });
    }
    None
}

/// Where a `.git` file (worktree, submodule) points.
fn gitdir_of(root: &Path, file: &Path) -> Option<PathBuf> {
    let text = small_text(file)?;
    let target = text.strip_prefix("gitdir: ")?.trim_end_matches(['\r', '\n']);
    // A downloaded file must not send us to another computer.
    if target.is_empty() || foreign(target, root) {
        return None;
    }
    Some(plain(&root.join(target)))
}

/// `path` with its `..` and `.` parts worked out from the names alone (a submodule's Git folder is
/// written that way).
fn plain(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

// ---------------------------------------------------------------- other computers

/// The server a path such as `\\\\server\\share` or `//server/share` is on; `None` for a path on this
/// computer's drives.
fn server_of(path: &str) -> Option<String> {
    let path = path.replace('/', "\\");
    let rest = path.strip_prefix("\\\\")?;
    let rest = match rest.strip_prefix("?\\").or_else(|| rest.strip_prefix(".\\")) {
        // `\\?\C:\...` is this computer; `\\?\UNC\server\...` is not
        Some(long) => long.get(..4).filter(|p| p.eq_ignore_ascii_case("unc\\")).map(|_| &long[4..])?,
        None => rest,
    };
    Some(rest.split('\\').next().unwrap_or_default().to_lowercase())
}

/// Whether `path` is on another computer than the repository at `root` is.
fn foreign(path: &str, root: &Path) -> bool {
    server_of(path).is_some_and(|s| server_of(&root.to_string_lossy()) != Some(s))
}

/// The settings of a config file as (section, variable, value), section and variable in lower
/// case, the name between them left out. As much of Git's syntax as finding paths takes.
fn config_entries(text: &str) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let mut section = String::new();
    let mut chars = text.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if c == '#' || c == ';' {
            chars.by_ref().find(|&c| c == '\n');
        } else if c == '[' {
            chars.next();
            let (mut name, mut quoted, mut in_name) = (String::new(), false, true);
            while let Some(c) = chars.next() {
                match c {
                    '\\' if quoted => {
                        chars.next();
                    }
                    '"' => (quoted, in_name) = (!quoted, false),
                    ']' if !quoted => break,
                    c if in_name && !quoted && !c.is_whitespace() => name.push(c.to_ascii_lowercase()),
                    _ => in_name = false,
                }
            }
            section = name.split('.').next().unwrap_or_default().to_owned();
        } else {
            let mut key = String::new();
            while let Some(c) = chars.next_if(|&c| c != '=' && c != '\n' && c != '#' && c != ';') {
                key.push(c.to_ascii_lowercase());
            }
            let mut value = String::new();
            if chars.next_if_eq(&'=').is_some() {
                // spaces around the value don't count, unless quoted
                let (mut quoted, mut keep) = (false, 0);
                while let Some(c) = chars.next() {
                    match c {
                        '\n' => break,
                        '"' => quoted = !quoted,
                        '#' | ';' if !quoted => {
                            chars.by_ref().find(|&c| c == '\n');
                            break;
                        }
                        '\\' => match chars.next() {
                            Some('\n') => {}
                            Some('\r') => {
                                chars.next_if_eq(&'\n');
                            }
                            Some(n) => {
                                value.push(match n { 'n' => '\n', 't' => '\t', n => n });
                                keep = value.len();
                            }
                            None => {}
                        },
                        c if c.is_whitespace() && !quoted => {
                            if !value.is_empty() {
                                value.push(c);
                            }
                        }
                        c => {
                            value.push(c);
                            keep = value.len();
                        }
                    }
                }
                value.truncate(keep);
            }
            out.push((section.clone(), key.trim().to_owned(), value));
        }
    }
    out
}

/// A file of the repository's as text, empty when it isn't there. `None` when what it names can't
/// be checked: it is bigger than MOST_NAMING, or a link (which isn't followed).
fn small_text(path: &Path) -> Option<String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => return None,
        Ok(_) => {}
        Err(_) => return Some(String::new()),
    }
    let mut bytes = Vec::new();
    if let Ok(file) = std::fs::File::open(path) {
        let _ = file.take(MOST_NAMING + 1).read_to_end(&mut bytes);
    }
    (bytes.len() as u64 <= MOST_NAMING).then(|| String::from_utf8_lossy(&bytes).into_owned())
}

/// Whether the config file `file`, or one it includes, names a place on another computer that Git
/// would look at.
fn config_names_share(file: &Path, root: &Path, depth: u32) -> bool {
    let Some(text) = small_text(file) else { return true };
    config_entries(&text).into_iter().any(|(section, variable, value)| {
        let include = matches!(section.as_str(), "include" | "includeif") && variable == "path";
        let opened = include || (section == "core" && matches!(variable.as_str(), "worktree" | "excludesfile" | "attributesfile"));
        if !opened || value.is_empty() {
            return false;
        }
        if foreign(&value, root) {
            return true;
        }
        // (`~` is the user's own folder; what is there is the user's.)
        include && depth < 10 && !value.starts_with('~') && config_names_share(&file.parent().unwrap_or(root).join(&value), root, depth + 1)
    })
}

/// Whether the repository at `git_dir` names another computer where Git would look while reading a
/// status: its settings, where its common files are, and where it borrows objects from. Git is not
/// started on such a repository.
fn names_share(git_dir: &Path, root: &Path) -> bool {
    let link_away = |path: PathBuf| std::fs::read_link(path).is_ok_and(|to| foreign(&to.to_string_lossy(), root));
    let Some(commondir) = small_text(&git_dir.join("commondir")) else { return true };
    let commondir = commondir.trim_end_matches(['\r', '\n']);
    if !commondir.is_empty() && foreign(commondir, root) {
        return true;
    }
    let common = if commondir.is_empty() { git_dir.to_path_buf() } else { git_dir.join(commondir) };
    if link_away(git_dir.join("HEAD")) || link_away(common.join("objects")) || link_away(common.join("refs")) {
        return true;
    }
    if config_names_share(&common.join("config"), root, 0) || config_names_share(&git_dir.join("config.worktree"), root, 0) {
        return true;
    }
    let mut objects = vec![common.join("objects")];
    let mut looked = 0;
    while let Some(dir) = objects.pop() {
        let Some(alternates) = small_text(&dir.join("info").join("alternates")) else { return true };
        for line in alternates.lines() {
            let line = line.trim_end_matches('\r').trim_matches('"');
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if foreign(&line.replace("\\\\\\\\", "\\\\"), root) || foreign(line, root) {
                return true;
            }
            // (more borrowed places than can be looked at count as a bad one)
            if looked == 20 {
                return true;
            }
            looked += 1;
            objects.push(dir.join(line));
        }
    }
    false
}

/// Whether the repository checked out at `dir` (a submodule, or one that just lies there) would
/// send Git to another computer.
fn submodule_names_share(dir: &Path, root: &Path) -> bool {
    let dot = dir.join(".git");
    let Ok(meta) = std::fs::symlink_metadata(&dot) else { return false };
    // (a link isn't followed to find out)
    if meta.file_type().is_symlink() {
        return true;
    }
    if meta.is_dir() {
        return names_share(&dot, root);
    }
    let Some(text) = small_text(&dot) else { return true };
    let Some(target) = text.strip_prefix("gitdir: ") else { return false };
    let target = target.trim_end_matches(['\r', '\n']);
    foreign(target, root) || names_share(&dir.join(target), root)
}

// ---------------------------------------------------------------- repositories inside

/// The folders in a work tree that hold a `.git` of their own: `git status` looks into those.
#[derive(Debug, Clone, Default, PartialEq)]
struct Nested {
    repos: Vec<PathBuf>,
    /// Everything was looked through.
    whole: bool,
}

/// Looks through the work tree at `root` by names alone, following no link or junction, for at
/// most `most` items and WALK_LIMIT. `None` when cancelled.
fn walk(root: &Path, most: usize, cancel: &Cancel) -> Option<Nested> {
    let until = Instant::now() + WALK_LIMIT;
    let mut found = Nested { repos: Vec::new(), whole: true };
    let mut folders = VecDeque::from([root.to_path_buf()]);
    let mut seen = 0;
    while let Some(folder) = folders.pop_front() {
        if cancel.is_cancelled() {
            return None;
        }
        let Ok(items) = std::fs::read_dir(&folder) else { continue };
        for item in items.flatten() {
            seen += 1;
            if seen > most || (seen % 256 == 0 && (cancel.is_cancelled() || Instant::now() >= until)) {
                found.whole = false;
                return (!cancel.is_cancelled()).then_some(found);
            }
            if item.file_name().eq_ignore_ascii_case(".git") {
                // (the repository's own is checked on every read)
                if folder != root {
                    found.repos.push(folder.clone());
                }
            } else if item.file_type().is_ok_and(|t| t.is_dir()) {
                folders.push_back(item.path());
            }
        }
    }
    Some(found)
}

/// The repositories inside the work tree at `root`. Looked for again only when `moved` was set:
/// by the watch (a folder or a `.git` came) or a fresh open. What they name is for the caller to
/// check, every time.
fn nested(root: &Path, cancel: &Cancel, cache: &Mutex<Cache>) -> Result<Nested, NoStatus> {
    let (moved, known, most) = {
        let mut cache = lock(cache);
        let most = cache.most_walked.unwrap_or(MOST_WALKED);
        let walk = cache.walk(root);
        (walk.moved.clone(), walk.found.clone(), most)
    };
    // (cleared before looking, so what comes meanwhile is looked for next time)
    if let (false, Some(known)) = (moved.swap(false, Ordering::SeqCst), known) {
        return Ok(known);
    }
    let Some(found) = walk(root, most, cancel) else {
        moved.store(true, Ordering::SeqCst);
        return Err(NoStatus::Cancelled);
    };
    lock(cache).walk(root).found = Some(found.clone());
    Ok(found)
}

// ---------------------------------------------------------------- the result

/// What `git status` said, arranged for lookup by folder and name.
#[derive(Debug, Default, PartialEq)]
pub struct Status {
    root: PathBuf,
    fold: bool,
    /// Folder (relative, `/`) -> child name -> what it shows.
    folders: HashMap<String, HashMap<String, State>>,
    /// Untracked and ignored folders that Git lists as a whole: all below them is the same.
    whole: HashMap<String, State>,
}

/// The rows of one folder. Get it once per listing, then ask it for each row.
#[derive(Debug, Clone, Copy)]
pub struct Folder<'a> {
    names: Option<&'a HashMap<String, State>>,
    inherited: Option<State>,
    fold: bool,
}

impl Folder<'_> {
    /// The state of the child `name`; `None` when it is clean. On Windows the case of `name` does
    /// not matter, and a name that is in lower case already costs no memory.
    pub fn get(&self, name: &str) -> Option<State> {
        if let Some(names) = self.names {
            if let Some(&state) = names.get(folded(name, self.fold).as_ref()) {
                return Some(state);
            }
        }
        self.inherited
    }

}

fn folded(name: &str, fold: bool) -> Cow<'_, str> {
    if fold && name.chars().any(char::is_uppercase) {
        Cow::Owned(name.to_lowercase())
    } else {
        Cow::Borrowed(name)
    }
}

fn put(map: &mut HashMap<String, State>, name: &str, state: State) -> bool {
    match map.get_mut(name) {
        Some(old) => {
            // A folder that is both listed and holds changes reads as modified.
            let wins = state.rank() > old.rank() || (state == State::Modified && old.rank() == state.rank());
            if wins {
                *old = state;
            }
            wins
        }
        None => {
            map.insert(name.to_owned(), state);
            true
        }
    }
}

impl Status {
    /// Reads `git status --porcelain=v2 -z`. Records it does not know are skipped.
    pub fn parse(root: &Path, output: &[u8]) -> Status {
        Self::parse_folding(root, output, cfg!(windows))
    }

    fn parse_folding(root: &Path, output: &[u8], fold: bool) -> Status {
        let mut status = Status { root: root.to_path_buf(), fold, ..Status::default() };
        let mut records = output.split(|&b| b == 0);
        while let Some(record) = records.next() {
            // the field `n` of a record, with everything after it (paths may hold spaces)
            let field = |n: usize| record.splitn(n + 1, |&b| b == b' ').nth(n);
            let (state, path) = match record.first() {
                Some(b'1') => {
                    let Some(xy) = field(1).and_then(|f| f.get(..2)) else { continue };
                    let state = if xy.contains(&b'D') {
                        State::Deleted
                    } else if xy.contains(&b'A') {
                        State::Added
                    } else {
                        State::Modified
                    };
                    (state, field(8))
                }
                Some(b'2') => {
                    records.next(); // the old name is a field of its own
                    let copy = field(8).is_some_and(|score| score.starts_with(b"C"));
                    (if copy { State::Added } else { State::Renamed }, field(9))
                }
                Some(b'u') => (State::Conflict, field(10)),
                Some(b'?') => (State::Untracked, record.get(2..)),
                Some(b'!') => (State::Ignored, record.get(2..)),
                _ => continue,
            };
            let Some(path) = path else { continue };
            status.add(&String::from_utf8_lossy(path), state);
        }
        status
    }

    fn add(&mut self, path: &str, state: State) {
        let is_dir = path.ends_with('/');
        let path = folded(path.trim_end_matches('/'), self.fold);
        let mut path: &str = &path;
        if path.is_empty() {
            return;
        }
        if is_dir && matches!(state, State::Untracked | State::Ignored) {
            self.whole.insert(path.to_owned(), state);
        }
        let above = match state {
            State::Conflict | State::Untracked => state,
            _ => State::Modified,
        };
        let mut shown = state;
        loop {
            let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
            let changed = match self.folders.get_mut(parent) {
                Some(map) => put(map, name, shown),
                None => put(self.folders.entry(parent.to_owned()).or_default(), name, shown),
            };
            // ignored things say nothing about the folders above them; and where a folder
            // already shows as much, those above it do too
            if parent.is_empty() || state == State::Ignored || (!changed && shown == above) {
                break;
            }
            path = parent;
            shown = above;
        }
    }

    /// The folder `dir` (inside the repository, as [`find_repo`] was given it).
    pub fn folder(&self, dir: &Path) -> Folder<'_> {
        let none = Folder { names: None, inherited: None, fold: self.fold };
        let Some(rel) = relative(&self.root, dir, self.fold) else { return none };
        let mut inherited = None;
        let mut at = rel.as_str();
        while !at.is_empty() {
            if let Some(&state) = self.whole.get(at) {
                inherited = Some(state);
                break;
            }
            at = at.rsplit_once('/').map_or("", |(parent, _)| parent);
        }
        Folder { names: self.folders.get(&rel), inherited, fold: self.fold }
    }

    /// Whether the folder `dir` is in this repository.
    pub fn covers(&self, dir: &Path) -> bool {
        relative(&self.root, dir, self.fold).is_some()
    }

    /// Whether Git ignores `rel` (below the root, `/` between the parts) or a folder it is in, so
    /// that nothing that happens to it changes what is shown.
    pub fn ignores(&self, rel: &str) -> bool {
        let rel = folded(rel, self.fold);
        let mut at: &str = &rel;
        while !at.is_empty() {
            let (parent, name) = at.rsplit_once('/').unwrap_or(("", at));
            if self.whole.get(at) == Some(&State::Ignored) || self.folders.get(parent).and_then(|f| f.get(name)) == Some(&State::Ignored) {
                return true;
            }
            at = parent;
        }
        false
    }

    /// Nothing to show anywhere.
    #[cfg(test)]
    pub fn is_clean(&self) -> bool {
        self.folders.is_empty()
    }
}

/// `dir` below `root`, `/` between the parts; `None` when it is not below it.
fn relative(root: &Path, dir: &Path, fold: bool) -> Option<String> {
    let mut parts = dir.components();
    for r in root.components() {
        let d = parts.next()?;
        let same = |c: Component| folded(&c.as_os_str().to_string_lossy(), fold).into_owned();
        if r != d && same(r) != same(d) {
            return None;
        }
    }
    let rest: Vec<_> = parts.map(|c| c.as_os_str().to_string_lossy()).collect();
    Some(folded(&rest.join("/"), fold).into_owned())
}

// ---------------------------------------------------------------- the Git program

/// Why there is no status. The list shows nothing for any of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoStatus {
    Cancelled,
    TimedOut,
    /// Git was not allowed to look, or we would not let it.
    Refused(String),
    /// Git failed (a broken repository, say).
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct Git {
    program: PathBuf,
    env: Vec<(OsString, OsString)>,
}

impl Git {
    /// `git` from the PATH; `None` when there is none or it is too old. Folders on the PATH that are
    /// not absolute are skipped, so a `git.exe` in the folder being looked at is never taken.
    pub fn find() -> Option<Git> {
        let path = std::env::var_os("PATH")?;
        Self::find_in(std::env::split_paths(&path))
    }

    fn find_in(folders: impl Iterator<Item = PathBuf>) -> Option<Git> {
        let name = if cfg!(windows) { "git.exe" } else { "git" };
        folders.filter(|f| f.is_absolute()).map(|f| f.join(name)).find(|p| p.is_file()).and_then(|p| Git::at(&p))
    }

    /// The Git program at this absolute path.
    pub fn at(program: &Path) -> Option<Git> {
        if !program.is_absolute() {
            return None;
        }
        let git = Git { program: program.to_path_buf(), env: Vec::new() };
        let mut c = Command::new(program);
        c.arg("--version").current_dir(program.parent()?);
        let out = run(c, None, Instant::now() + LIMIT, &Cancel::default()).ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        (version(&text)? >= OLDEST).then_some(git)
    }

    /// Adds a variable to the environment of every Git command.
    #[cfg(test)]
    pub fn with_env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Git {
        self.env.push((key.into(), value.into()));
        self
    }

    /// A command in `root` that reads no setting of ours from elsewhere, asks nothing, fetches
    /// nothing and starts none of the programs the settings in `overrides` could name.
    fn command(&self, root: &Path, overrides: &[(String, String)]) -> Command {
        let mut c = Command::new(&self.program);
        c.current_dir(root).args(["--no-pager", "--no-optional-locks"]);
        // what could point Git at another repository or add settings
        for name in [
            "GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_NAMESPACE", "GIT_CONFIG", "GIT_CONFIG_PARAMETERS",
            "GIT_EXEC_PATH", "GIT_EXTERNAL_DIFF", "GIT_ATTR_SOURCE", "GIT_SHALLOW_FILE", "GIT_GRAFT_FILE",
            "GIT_TEST_FSMONITOR",
        ] {
            c.env_remove(name);
        }
        c.envs([
            ("LC_ALL", "C"),
            ("GIT_OPTIONAL_LOCKS", "0"),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GIT_ASKPASS", ""),
            ("SSH_ASKPASS", ""),
            ("GCM_INTERACTIVE", "never"),
            ("GIT_NO_LAZY_FETCH", "1"),
            // no transport of any kind: not ssh, not ext::, not a remote helper
            ("GIT_ALLOW_PROTOCOL", "none"),
        ]);
        c.envs(self.env.iter().map(|(k, v)| (k, v)));
        // Settings given this way win over every file, any name can be written in them, and the
        // Git programs that Git starts get them too.
        let fixed = [
            ("core.fsmonitor", "false"),
            ("core.useBuiltinFSMonitor", "false"),
            ("core.untrackedCache", "false"),
            ("core.hooksPath", "/dev/null"),
            ("core.askPass", ""),
            ("credential.helper", ""),
            ("protocol.allow", "never"),
            ("status.submoduleSummary", "false"),
            ("submodule.recurse", "false"),
            ("log.showSignature", "false"),
            ("safe.bareRepository", "explicit"),
        ];
        let all = fixed.into_iter().chain(overrides.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        let mut count = 0;
        for (i, (key, value)) in all.enumerate() {
            c.env(format!("GIT_CONFIG_KEY_{i}"), key).env(format!("GIT_CONFIG_VALUE_{i}"), value);
            count = i + 1;
        }
        c.env("GIT_CONFIG_COUNT", count.to_string());
        c
    }
}

fn version(text: &str) -> Option<(u32, u32, u32)> {
    let mut parts = text.trim().strip_prefix("git version ")?.split(['.', ' ']);
    let mut next = || parts.next().and_then(|p| p.parse().ok());
    Some((next()?, next()?, next().unwrap_or(0)))
}

// ---------------------------------------------------------------- what must be switched off

#[derive(Debug, Default, PartialEq)]
struct Overrides {
    settings: Vec<(String, String)>,
    /// A partial clone: some contents are not on this computer.
    partial: bool,
    /// The Git LFS filter is one of those switched off.
    lfs: bool,
}

/// From `git config --list -z --show-scope --name-only`, which knows every spelling, include and
/// worktree file. Filters and hooks the repository defines are switched off. The user's own
/// (system and global settings) stay.
fn overrides(listing: &[u8]) -> Result<Overrides, NoStatus> {
    let refused = |why: &str| NoStatus::Refused(why.to_owned());
    let mut fields: Vec<&[u8]> = listing.split(|&b| b == 0).collect();
    fields.pop(); // after the last NUL
    if fields.len() % 2 != 0 {
        return Err(refused("the list of settings is cut short"));
    }
    // our own settings are listed last: without them the list is not whole
    if !fields.chunks_exact(2).any(|e| e[0] == b"command" && e[1] == b"core.fsmonitor") {
        return Err(refused("the list of settings is not whole"));
    }
    let entries = fields.chunks_exact(2).map(|e| (!matches!(e[0], b"system" | b"global" | b"command"), e[1]));

    let mut result = Overrides::default();
    let (mut all_filters, mut repo_filters, mut other_filters) = (false, BTreeSet::new(), BTreeSet::new());
    let mut hooks = BTreeSet::new();
    for (repo, key) in entries {
        // Git gives section and variable names in lower case and leaves the name between them.
        let (Some(first), Some(last)) = (key.iter().position(|&b| b == b'.'), key.iter().rposition(|&b| b == b'.')) else {
            continue;
        };
        let (section, variable) = (&key[..first], &key[last + 1..]);
        let name = (first < last).then(|| &key[first + 1..last]);
        result.partial |= variable == b"promisor" || variable == b"partialclonefilter" || key == b"extensions.partialclone";
        // Git LFS runs the programs of its extensions and writes where `lfs.storage` says.
        all_filters |= repo && section == b"lfs" && (key.starts_with(b"lfs.extension.") || key == b"lfs.storage");
        let Some(name) = name else { continue };
        if section == b"filter" || (section == b"hook" && repo) {
            let name = std::str::from_utf8(name).map_err(|_| refused("a filter or hook name cannot be read"))?;
            match (section == b"hook", repo) {
                (true, _) => hooks.insert(name.to_owned()),
                (false, true) => repo_filters.insert(name.to_owned()),
                (false, false) => other_filters.insert(name.to_owned()),
            };
        }
    }
    // the user's LFS filter writes into the repository
    if other_filters.contains("lfs") {
        repo_filters.insert("lfs".to_owned());
    }
    if all_filters {
        repo_filters.append(&mut other_filters);
    }
    result.lfs = repo_filters.contains("lfs");
    for name in repo_filters {
        for (variable, value) in [("clean", ""), ("smudge", ""), ("process", ""), ("required", "false")] {
            result.settings.push((format!("filter.{name}.{variable}"), value.to_owned()));
        }
    }
    for name in hooks {
        result.settings.push((format!("hook.{name}.enabled"), "false".to_owned()));
    }
    Ok(result)
}

/// Every setting we gave must come back under its own name, or something on the way changed it and
/// the switch would do nothing.
fn arrived(listing: &[u8], settings: &[(String, String)]) -> bool {
    let fields: Vec<&[u8]> = listing.split(|&b| b == 0).collect();
    let ours: BTreeSet<&[u8]> = fields.chunks_exact(2).filter(|e| e[0] == b"command").map(|e| e[1]).collect();
    settings.iter().all(|(key, _)| {
        // as Git writes it: section and variable in lower case
        let (section, rest) = key.split_once('.').unwrap_or((key, ""));
        let (name, variable) = rest.rsplit_once('.').unwrap_or(("", rest));
        ours.contains(format!("{section}.{name}.{}", variable.to_lowercase()).as_bytes())
    })
}

// ---------------------------------------------------------------- reading

/// Stops a read, from any thread.
#[derive(Debug, Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// What one read remembers for the next, so it isn't worked out again.
#[derive(Default)]
pub struct Cache {
    /// Touched Git LFS files already read: path -> (size, time of last change, SHA-256).
    hashes: HashMap<PathBuf, (u64, SystemTime, String)>,
    /// Each repository's submodules, as of the index's size and time.
    links: HashMap<PathBuf, ((u64, SystemTime), Vec<String>)>,
    /// The repositories found inside each work tree.
    walks: HashMap<PathBuf, Walk>,
    /// Tests look through less.
    most_walked: Option<usize>,
}

#[derive(Default)]
struct Walk {
    moved: Arc<AtomicBool>,
    found: Option<Nested>,
}

impl Cache {
    fn walk(&mut self, root: &Path) -> &mut Walk {
        self.walks.entry(root.to_path_buf()).or_default()
    }
}

/// Whether `dir` is inside a Sandboxie sandbox. A Git started there is forced into the sandbox and
/// shows a console window in it, so these folders are left alone (as Rusty Files does).
fn in_sandbox(dir: &Path) -> bool {
    let parts: Vec<String> = dir
        .components()
        .filter_map(|c| match c {
            Component::Normal(p) => Some(p.to_string_lossy().to_lowercase()),
            _ => None,
        })
        .collect();
    parts.iter().enumerate().any(|(i, p)| {
        p == "sandbox"
            && [2usize, 3].iter().any(|&skip| {
                let at = i + skip;
                let next = parts.get(at + 1);
                (parts.get(at).is_some_and(|p| p == "drive") && next.is_some_and(|p| p.len() == 1 && p.bytes().all(|b| b.is_ascii_alphabetic())))
                    || (parts.get(at).is_some_and(|p| p == "user") && next.is_some_and(|p| p == "current"))
            })
    })
}

/// The status of `repo`. Blocks for at most about `limit`, then ends the Git process.
pub fn read(git: &Git, repo: &Repo, limit: Duration, cancel: &Cancel, cache: &Mutex<Cache>) -> Result<Status, NoStatus> {
    let deadline = Instant::now() + limit;
    let root = &repo.root;
    let refused = |why: &str| Err(NoStatus::Refused(why.to_owned()));
    if in_sandbox(root) {
        return refused("a Sandboxie sandbox folder");
    }
    // (Before Git is started at all: it reads included settings as soon as it starts.)
    if names_share(&repo.git_dir, root) {
        return refused("its settings name another computer");
    }
    // Git also looks into repositories that lie anywhere inside the work tree.
    let inside = nested(root, cancel, cache)?;
    for dir in &inside.repos {
        if cancel.is_cancelled() {
            return Err(NoStatus::Cancelled);
        }
        if submodule_names_share(dir, root) {
            return refused("a repository inside it names another computer");
        }
    }
    let ask = |mut c: Command, args: &[&str], input: Option<Vec<u8>>| {
        c.args(args);
        let out = run(c, input, deadline, cancel)?;
        if out.success {
            return Ok(out.stdout);
        }
        let error = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        Err(if error.contains("dubious ownership") { NoStatus::Refused(error) } else { NoStatus::Failed(error) })
    };

    // Git's own checks first (who owns the folder), and that it sees the repository we saw: a
    // broken `.git` makes it look further up, and `core.worktree` points it elsewhere.
    let top = ask(git.command(root, &[]), &["rev-parse", "--show-toplevel"], None)?;
    let top = path_from(top.strip_suffix(b"\n").unwrap_or(&top));
    let real = |p: &Path| std::fs::canonicalize(p).map_err(|e| NoStatus::Failed(e.to_string()));
    if real(&top)? != real(root)? {
        return Err(NoStatus::Refused(format!("Git takes {} for the work tree", top.display())));
    }

    const LIST: [&str; 5] = ["config", "--list", "-z", "--show-scope", "--name-only"];
    let off = overrides(&ask(git.command(root, &[]), &LIST, None)?)?;
    if !off.settings.is_empty() && !arrived(&ask(git.command(root, &off.settings), &LIST, None)?, &off.settings) {
        return refused("a filter or hook cannot be switched off");
    }

    // Git opens each checked-out submodule to see which commit it is at.
    let links = submodules(git, repo, &off.settings, cache, &ask)?;
    let submodules = if links.iter().any(|l| submodule_names_share(&root.join(l), root)) { "--ignore-submodules=all" } else { "--ignore-submodules=dirty" };

    // Finding a renamed and changed file needs contents a partial clone may not have.
    let renames = if off.partial { "--find-renames=100%" } else { "--find-renames" };
    // a submodule counts when another commit is checked out in it; Git is not started inside it
    let mut args = vec!["status", "--porcelain=v2", "-z", submodules, renames];
    if inside.whole {
        args.extend(["--untracked-files=normal", "--ignored=matching"]);
    } else {
        // Not everything inside could be looked at: Git is kept out of what it doesn't track.
        // Where a tracked file has become a folder it still looks for a repository there.
        args.push("--untracked-files=no");
        let listed = ask(git.command(root, &off.settings), &["ls-files", "--stage", "-z"], None)?;
        for path in listed.split(|&b| b == 0).filter(|r| !r.starts_with(b"160000 ")).filter_map(|r| r.splitn(2, |&b| b == b'\t').nth(1)) {
            if cancel.is_cancelled() || Instant::now() >= deadline {
                return Err(if cancel.is_cancelled() { NoStatus::Cancelled } else { NoStatus::TimedOut });
            }
            let dir = root.join(path_from(path));
            if std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) && submodule_names_share(&dir, root) {
                return refused("a repository inside it names another computer");
            }
        }
    }
    let mut output = ask(git.command(root, &off.settings), &args, None)?;
    if off.lfs {
        let same = lfs_unchanged(git, root, &off.settings, &output, deadline, cancel, cache, &ask);
        if !same.is_empty() {
            output = without(&output, &same);
        }
    }
    if cancel.is_cancelled() {
        return Err(NoStatus::Cancelled);
    }
    Ok(Status::parse(root, &output))
}

type Ask<'a> = dyn Fn(Command, &[&str], Option<Vec<u8>>) -> Result<Vec<u8>, NoStatus> + 'a;

/// The paths of the repository's submodules. Listed again only when the index changed.
fn submodules(git: &Git, repo: &Repo, settings: &[(String, String)], cache: &Mutex<Cache>, ask: &Ask) -> Result<Vec<String>, NoStatus> {
    let stamp = std::fs::metadata(repo.git_dir.join("index")).ok().and_then(|m| Some((m.len(), m.modified().ok()?)));
    let Some(stamp) = stamp else { return Ok(Vec::new()) };
    if let Some((then, links)) = lock(cache).links.get(&repo.root) {
        if *then == stamp {
            return Ok(links.clone());
        }
    }
    let listed = ask(git.command(&repo.root, settings), &["ls-files", "--stage", "-z"], None)?;
    let links: Vec<String> = listed
        .split(|&b| b == 0)
        .filter(|r| r.starts_with(b"160000 "))
        .filter_map(|r| r.splitn(2, |&b| b == b'\t').nth(1))
        .map(|p| String::from_utf8_lossy(p).into_owned())
        .collect();
    lock(cache).links.insert(repo.root.clone(), (stamp, links.clone()));
    Ok(links)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------------------------------------------------------------- touched Git LFS files

/// The field `n` of a `status` record, with everything after it (paths may hold spaces).
fn record_field(record: &[u8], n: usize) -> Option<&[u8]> {
    record.splitn(n + 1, |&b| b == b' ').nth(n)
}

/// The files `status` calls modified in the work tree only, with the same kind and permissions:
/// (path, the object the index holds).
fn touched(output: &[u8]) -> Vec<(&[u8], &[u8])> {
    let mut records = output.split(|&b| b == 0);
    let mut found = Vec::new();
    while let Some(record) = records.next() {
        if record.first() == Some(&b'2') {
            records.next();
        }
        let field = |n| record_field(record, n).map(|f| f.split(|&b| b == b' ').next().unwrap_or(f));
        if record.first() != Some(&b'1') || field(1) != Some(&b".M"[..]) {
            continue;
        }
        if let (Some(index), Some(tree), Some(object), Some(path)) = (field(4), field(5), field(7), record_field(record, 8)) {
            if index == tree && index.starts_with(b"100") {
                found.push((path, object));
            }
        }
    }
    found
}

/// The SHA-256 and size a Git LFS pointer file gives. Pointers with extensions aren't understood.
fn pointer(blob: &[u8]) -> Option<(String, u64)> {
    let text = std::str::from_utf8(blob).ok().filter(|t| t.len() < 1024)?;
    let mut lines = text.lines();
    lines.next()?.strip_prefix("version https://git-lfs.github.com/spec/")?;
    let (mut oid, mut size) = (None, None);
    for line in lines {
        if let Some(hex) = line.strip_prefix("oid sha256:") {
            oid = (hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then(|| hex.to_ascii_lowercase());
        } else if let Some(n) = line.strip_prefix("size ") {
            size = n.parse().ok();
        } else if !line.is_empty() {
            return None;
        }
    }
    Some((oid?, size?))
}

/// The contents in the output of `cat-file --batch`, by object name.
fn batch(output: &[u8]) -> HashMap<&[u8], &[u8]> {
    let mut out = HashMap::new();
    let mut rest = output;
    while let Some(end) = rest.iter().position(|&b| b == b'\n') {
        let mut head = rest[..end].split(|&b| b == b' ');
        rest = &rest[end + 1..];
        let (Some(name), Some(_kind), Some(size)) = (head.next(), head.next(), head.next()) else { continue };
        let Some(size) = std::str::from_utf8(size).ok().and_then(|s| s.parse::<usize>().ok()) else { break };
        let Some(content) = rest.get(..size) else { break };
        out.insert(name, content);
        rest = rest.get(size + 1..).unwrap_or_default();
    }
    out
}

/// The touched files that are Git LFS files still holding what their pointer says. No filter is
/// run and nothing is written. Anything that goes wrong leaves a file as `status` said.
#[allow(clippy::too_many_arguments)]
fn lfs_unchanged(git: &Git, root: &Path, settings: &[(String, String)], output: &[u8], deadline: Instant, cancel: &Cancel, cache: &Mutex<Cache>, ask: &Ask) -> HashSet<Vec<u8>> {
    let mut same = HashSet::new();
    let touched = touched(output);
    if touched.is_empty() {
        return same;
    }
    // which of them are Git LFS's
    let paths: Vec<u8> = touched.iter().flat_map(|(path, _)| path.iter().copied().chain([0])).collect();
    let Ok(attributes) = ask(git.command(root, settings), &["check-attr", "-z", "--stdin", "filter"], Some(paths)) else { return same };
    let fields: Vec<&[u8]> = attributes.split(|&b| b == 0).collect();
    let lfs: HashSet<&[u8]> = fields.chunks_exact(3).filter(|a| a[2] == b"lfs").map(|a| a[0]).collect();
    let mine: Vec<_> = touched.into_iter().filter(|(path, _)| lfs.contains(path)).collect();
    if mine.is_empty() {
        return same;
    }
    let objects: Vec<u8> = mine.iter().flat_map(|(_, object)| object.iter().copied().chain([b'\n'])).collect();
    let Ok(contents) = ask(git.command(root, settings), &["cat-file", "--batch"], Some(objects)) else { return same };
    let contents = batch(&contents);
    let mut hashed = 0u64;
    for (path, object) in mine {
        if cancel.is_cancelled() || Instant::now() >= deadline {
            break;
        }
        let Some((oid, size)) = contents.get(object).and_then(|blob| pointer(blob)) else { continue };
        // (a link would be followed out of the repository)
        let mut file = root.to_path_buf();
        let parts = String::from_utf8_lossy(path);
        if parts.split('/').any(|part| {
            file.push(part);
            std::fs::symlink_metadata(&file).map_or(true, |m| m.file_type().is_symlink())
        }) {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&file) else { continue };
        let Ok(changed) = meta.modified() else { continue };
        if !meta.is_file() || meta.len() != size || size > MOST_PER_FILE {
            continue;
        }
        let known = lock(cache).hashes.get(&file).filter(|k| k.0 == size && k.1 == changed).map(|k| k.2.clone());
        let found = match known {
            Some(found) => found,
            None => {
                if hashed.saturating_add(size) > MOST_HASHED {
                    continue;
                }
                hashed += size;
                let Some(found) = hash(&file, deadline, cancel) else { continue };
                lock(cache).hashes.insert(file, (size, changed, found.clone()));
                found
            }
        };
        if found == oid {
            same.insert(path.to_vec());
        }
    }
    same
}

/// The SHA-256 of a file, in lower-case hex; `None` when it can't be read in time.
fn hash(file: &Path, deadline: Instant, cancel: &Cancel) -> Option<String> {
    let mut file = std::fs::File::open(file).ok()?;
    let mut code = sys::Sha256::new()?;
    let mut chunk = vec![0u8; 256 * 1024];
    loop {
        if cancel.is_cancelled() || Instant::now() >= deadline {
            return None;
        }
        match file.read(&mut chunk) {
            Ok(0) => return code.finish(),
            Ok(n) => {
                if !code.add(&chunk[..n]) {
                    return None;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
}

/// `status` output without the records of `paths`.
fn without(output: &[u8], paths: &HashSet<Vec<u8>>) -> Vec<u8> {
    let mut records = output.split(|&b| b == 0);
    let mut kept = Vec::with_capacity(output.len());
    while let Some(record) = records.next() {
        if record.is_empty() || record.first() == Some(&b'1') && record_field(record, 8).is_some_and(|p| paths.contains(p)) {
            continue;
        }
        kept.extend_from_slice(record);
        kept.push(0);
        if record.first() == Some(&b'2') {
            if let Some(old) = records.next() {
                kept.extend_from_slice(old);
                kept.push(0);
            }
        }
    }
    kept
}

#[cfg(unix)]
fn path_from(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(OsStr::from_bytes(bytes))
}

#[cfg(not(unix))]
fn path_from(bytes: &[u8]) -> PathBuf {
    PathBuf::from(OsStr::new(String::from_utf8_lossy(bytes).as_ref()))
}

struct Output {
    success: bool,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn drain(mut pipe: impl Read + Send + 'static, most: u64) -> mpsc::Receiver<Option<Vec<u8>>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = (&mut pipe).take(most + 1).read_to_end(&mut bytes);
        let whole = read.is_ok() && bytes.len() as u64 <= most;
        let _ = std::io::copy(&mut pipe, &mut std::io::sink());
        let _ = tx.send(whole.then_some(bytes));
    });
    rx
}

/// Runs a command with no window, giving it `input` or none. At the deadline or on cancel it and everything it
/// started is ended.
fn run(mut c: Command, input: Option<Vec<u8>>, deadline: Instant, cancel: &Cancel) -> Result<Output, NoStatus> {
    if cancel.is_cancelled() {
        return Err(NoStatus::Cancelled);
    }
    c.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    sys::prepare(&mut c);
    let failed = |e: std::io::Error| NoStatus::Failed(e.to_string());
    let mut child = c.spawn().map_err(failed)?;
    let tree = sys::Tree::of(&child);
    if let (Some(bytes), Some(mut pipe)) = (input, child.stdin.take()) {
        // on a thread of its own: Git answers while it is still being told
        std::thread::spawn(move || {
            let _ = pipe.write_all(&bytes);
        });
    }
    let out = child.stdout.take().map(|p| drain(p, MOST_OUTPUT));
    let err = child.stderr.take().map(|p| drain(p, 64 * 1024));

    let stop = |child: &mut Child, why: NoStatus| {
        tree.kill(child);
        let _ = child.wait();
        why
    };
    let why = || {
        if cancel.is_cancelled() {
            Some(NoStatus::Cancelled)
        } else {
            (Instant::now() >= deadline).then_some(NoStatus::TimedOut)
        }
    };
    let mut pause = Duration::from_millis(1);
    let status = loop {
        if let Some(status) = child.try_wait().map_err(failed)? {
            break status;
        }
        if let Some(why) = why() {
            return Err(stop(&mut child, why));
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(10));
    };
    // something Git started may still hold the pipes
    let mut collect = |rx: Option<mpsc::Receiver<Option<Vec<u8>>>>| loop {
        let Some(rx) = &rx else { return Ok(Some(Vec::new())) };
        match rx.recv_timeout(Duration::from_millis(10)) {
            Ok(bytes) => return Ok(bytes),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(None),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(why) = why() {
                    return Err(stop(&mut child, why));
                }
            }
        }
    };
    let stdout = collect(out)?.ok_or_else(|| NoStatus::Failed("too much output".to_owned()))?;
    let stderr = collect(err)?.unwrap_or_default();
    Ok(Output { success: status.success(), stdout, stderr })
}

// ---------------------------------------------------------------- in the background

/// Why a status is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// A folder was opened: run now.
    Opened,
    /// Files changed: at most once every [`GAP`].
    Changed,
}

/// What a reading thread has to say about a folder.
#[derive(Debug)]
pub enum News {
    /// The repository it is in; `None` outside one, and when there is no Git to ask.
    Repo(Option<Repo>),
    /// What Git said, after `Repo`.
    Read(Result<Arc<Status>, NoStatus>),
}

type Done = dyn Fn(&str, News) + Send + Sync;

struct Slot {
    wanted: Option<Why>,
    working: bool,
    started: Option<Instant>,
    cancel: Cancel,
    /// A read is under way: it may hold the folder open, or have a Git that does.
    running: bool,
    /// The repository's root and Git folder, once found.
    on: Vec<PathBuf>,
}

struct Shared {
    git: fn() -> Option<Git>,
    slots: Mutex<HashMap<String, Slot>>,
    wake: Condvar,
    done: Box<Done>,
    cache: Mutex<Cache>,
}

/// Reads statuses on threads of its own: one at a time for each folder asked about. Requests that
/// come while one runs become a single further run. No thread stays once there is nothing to do.
pub struct Reader(Arc<Shared>);

impl Reader {
    /// `git` is asked on a reading thread. `done` is called there too; hand the news to the
    /// window's thread from it.
    pub fn new(git: fn() -> Option<Git>, done: impl Fn(&str, News) + Send + Sync + 'static) -> Reader {
        Reader(Arc::new(Shared { git, slots: Mutex::default(), wake: Condvar::new(), done: Box::new(done), cache: Mutex::default() }))
    }

    /// Asks about the folder `dir` and returns at once.
    pub fn request(&self, dir: &str, why: Why) {
        let mut slots = lock(&self.0.slots);
        let slot = slots.entry(dir.to_owned()).or_insert_with(|| Slot { wanted: None, working: false, started: None, cancel: Cancel::default(), running: false, on: Vec::new() });
        if slot.cancel.is_cancelled() {
            slot.cancel = Cancel::default();
        }
        if slot.wanted != Some(Why::Opened) {
            slot.wanted = Some(why);
        }
        if !slot.working {
            let (shared, dir) = (self.0.clone(), dir.to_owned());
            let spawned = std::thread::Builder::new().name("git status".into()).spawn(move || work(&shared, &dir));
            slot.working = spawned.is_ok();
        }
        self.0.wake.notify_all();
    }

    /// No window shows this folder any more: the running Git is ended and nothing is said.
    pub fn close(&self, dir: &str) {
        let mut slots = lock(&self.0.slots);
        if let Some(slot) = slots.get_mut(dir) {
            slot.wanted = None;
            slot.cancel.cancel();
            if !slot.working {
                slots.remove(dir);
            }
        }
        self.0.wake.notify_all();
    }

    /// Ends the reads that `on` picks, by their folder, repository or Git folder (a drive being
    /// ejected): their Git is killed. Waits at most `wait` until they have let go; false when one
    /// hasn't by then.
    pub fn stop_where(&self, on: impl Fn(&str) -> bool, wait: Duration) -> bool {
        let picked = |dir: &str, slot: &Slot| on(dir) || slot.on.iter().any(|p| on(&p.to_string_lossy()));
        let mut slots = lock(&self.0.slots);
        for (dir, slot) in slots.iter_mut() {
            if picked(dir, slot) {
                slot.wanted = None;
                slot.cancel.cancel();
            }
        }
        self.0.wake.notify_all();
        let busy = |slots: &mut HashMap<String, Slot>| slots.iter().any(|(dir, slot)| slot.running && picked(dir, slot));
        let (_slots, timeout) = self.0.wake.wait_timeout_while(slots, wait, busy).unwrap_or_else(|e| e.into_inner());
        !timeout.timed_out()
    }

    /// The flag to set when a folder or a `.git` comes into the work tree at `root`: the next
    /// read then looks through it again. Set to begin with.
    pub fn moved(&self, root: &Path) -> Arc<AtomicBool> {
        let moved = lock(&self.0.cache).walk(root).moved.clone();
        moved.store(true, Ordering::SeqCst);
        moved
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        for slot in lock(&self.0.slots).values_mut() {
            slot.wanted = None;
            slot.cancel.cancel();
        }
        self.0.wake.notify_all();
    }
}

fn work(shared: &Shared, dir: &str) {
    let mut slots = lock(&shared.slots);
    loop {
        let Some(slot) = slots.get_mut(dir) else { return };
        if std::mem::take(&mut slot.running) {
            shared.wake.notify_all(); // (someone may be waiting for it to let go)
        }
        let Some(why) = slot.wanted else {
            slot.working = false;
            // (Kept unless closed: it remembers when the last run started, for GAP.)
            if slot.cancel.is_cancelled() {
                slots.remove(dir);
            }
            return;
        };
        let due = slot.started.map(|at| at + GAP).filter(|_| why == Why::Changed);
        if let Some(left) = due.and_then(|due| due.checked_duration_since(Instant::now())) {
            slots = shared.wake.wait_timeout(slots, left).unwrap_or_else(|e| e.into_inner()).0;
            continue;
        }
        slot.wanted = None;
        slot.started = Some(Instant::now());
        slot.running = true;
        let cancel = slot.cancel.clone();
        drop(slots);
        // (Git is looked for only once a repository is found.)
        let found = find_repo(Path::new(dir)).and_then(|repo| Some(((shared.git)()?, repo)));
        if let Some((_, repo)) = &found {
            if let Some(slot) = lock(&shared.slots).get_mut(dir) {
                slot.on = vec![repo.root.clone(), repo.git_dir.clone()];
            }
            // A folder just opened is looked through afresh.
            if why == Why::Opened {
                lock(&shared.cache).walk(&repo.root).moved.store(true, Ordering::SeqCst);
            }
        }
        if !cancel.is_cancelled() {
            (shared.done)(dir, News::Repo(found.as_ref().map(|(_, repo)| repo.clone())));
        }
        if let Some((git, repo)) = found {
            let result = read(&git, &repo, LIMIT, &cancel, &shared.cache).map(Arc::new);
            if !cancel.is_cancelled() {
                (shared.done)(dir, News::Read(result));
            }
        }
        slots = lock(&shared.slots);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAW: &[u8] = b"1 .M N... 100644 100644 100644 aaaa bbbb src/a file.rs\0\
1 A. N... 000000 100644 100644 0000 cccc new.txt\0\
1 .D N... 100644 100644 000000 aaaa aaaa gone/x.txt\0\
2 R. N... 100644 100644 100644 aaaa bbbb R100 dir/new name.txt\0dir/old name.txt\0\
u UU N... 100644 100644 100644 100644 a b c deep/er/conflict.txt\0\
1 .M N... 100644 100644 100644 aaaa bbbb deep/other.txt\0\
? deep/loose.txt\0? untracked dir/\0! target/\0! src/x.log\0? Stra\xc3\x9fe\nline.txt\0";

    fn at(status: &Status, dir: &str, name: &str) -> Option<State> {
        status.folder(&Path::new("/r").join(dir)).get(name)
    }

    #[test]
    fn parses_every_kind() {
        let s = Status::parse_folding(Path::new("/r"), RAW, false);
        assert_eq!(at(&s, "src", "a file.rs"), Some(State::Modified));
        assert_eq!(at(&s, "", "new.txt"), Some(State::Added));
        assert_eq!(at(&s, "gone", "x.txt"), Some(State::Deleted));
        assert_eq!(at(&s, "", "gone"), Some(State::Modified), "a folder with a deleted file");
        assert_eq!(at(&s, "dir", "new name.txt"), Some(State::Renamed));
        assert_eq!(at(&s, "dir", "old name.txt"), None);
        assert_eq!(at(&s, "deep/er", "conflict.txt"), Some(State::Conflict));
        assert_eq!(at(&s, "", "deep"), Some(State::Conflict), "conflict wins");
        assert_eq!(at(&s, "deep", "er"), Some(State::Conflict));
        assert_eq!(at(&s, "", "untracked dir"), Some(State::Untracked));
        assert_eq!(at(&s, "untracked dir/sub", "f"), Some(State::Untracked));
        assert_eq!(at(&s, "", "target"), Some(State::Ignored));
        assert_eq!(at(&s, "target/debug", "app"), Some(State::Ignored));
        assert_eq!(at(&s, "src", "x.log"), Some(State::Ignored));
        assert_eq!(at(&s, "", "src"), Some(State::Modified), "ignored does not count upwards");
        assert_eq!(at(&s, "", "Straße\nline.txt"), Some(State::Untracked));
        assert_eq!(at(&s, "src", "clean.rs"), None);
        assert_eq!(s.folder(Path::new("/elsewhere")).get("src"), None);
    }

    #[test]
    fn modified_beats_untracked_in_either_order_and_folders_with_only_untracked_say_so() {
        let m = b"1 .M N... 100644 100644 100644 a b d/m\0".as_slice();
        let u = b"? d/u\0".as_slice();
        for raw in [[m, u].concat(), [u, m].concat()] {
            assert_eq!(at(&Status::parse_folding(Path::new("/r"), &raw, false), "", "d"), Some(State::Modified));
        }
        let s = Status::parse_folding(Path::new("/r"), b"? d/e/u\0", false);
        assert_eq!(at(&s, "", "d"), Some(State::Untracked));
        assert_eq!(at(&s, "d", "clean"), None, "only a folder Git lists as a whole is inherited");
    }

    #[test]
    fn case_is_ignored_when_asked() {
        let s = Status::parse_folding(Path::new("/R"), "1 .M N... 1 1 1 a b Ærø/Fil.TXT\0".as_bytes(), true);
        let folder = s.folder(Path::new("/r/ÆRØ"));
        assert_eq!(folder.get("fil.txt"), Some(State::Modified));
        assert_eq!(folder.get("FIL.txt"), Some(State::Modified));
        assert_eq!(s.folder(Path::new("/r")).get("ærø"), Some(State::Modified));
    }

    #[test]
    fn damaged_records_are_skipped() {
        for raw in [&b""[..], b"1", b"1 M", b"1 .M N 1 1 1 a b", b"2 R.", b"u UU", b"?", b"!", b"# branch.head x", b"\0\0\0", b"? /\0"] {
            assert!(Status::parse(Path::new("/r"), raw).is_clean(), "{raw:?}");
        }
    }

    #[test]
    fn versions() {
        assert_eq!(version("git version 2.51.0.windows.1\r\n"), Some((2, 51, 0)));
        assert_eq!(version("git version 2.99.GIT"), Some((2, 99, 0)));
        assert_eq!(version("git version 2.39.5 (Apple Git-154)"), Some((2, 39, 5)));
        assert_eq!(version("bash: git: not found"), None);
    }

    fn listed(entries: &[(&str, &str)]) -> Result<Overrides, NoStatus> {
        let mut raw = Vec::new();
        for (scope, key) in entries.iter().chain(&[("command", "core.fsmonitor")]) {
            raw.extend([scope.as_bytes(), b"\0", key.as_bytes(), b"\0"].concat());
        }
        overrides(&raw)
    }

    fn filters_off(entries: &[(&str, &str)]) -> Vec<String> {
        let o = listed(entries).unwrap();
        o.settings.iter().filter_map(|(k, _)| Some(k.strip_prefix("filter.")?.strip_suffix(".clean")?.to_owned())).collect()
    }

    #[test]
    fn only_what_the_repository_defines_is_switched_off() {
        let users = [("system", "filter.crypt.clean"), ("global", "filter.lfs.process")];
        assert_eq!(filters_off(&users), ["lfs"], "and the user's Git LFS, which writes into the repository");
        assert!(listed(&users).unwrap().lfs && !listed(&users[..1]).unwrap().lfs);
        let with = [users[0], users[1], ("local", "filter.a=b \"c.d.smudge"), ("worktree", "filter..clean"), ("new", "filter.x.required")];
        assert_eq!(filters_off(&with), ["", "a=b \"c.d", "lfs", "x"]);
        assert!(filters_off(&[("local", "filter.clean"), ("local", "core.bare")]).is_empty());
        for key in ["lfs.extension.x.clean", "lfs.storage"] {
            assert_eq!(filters_off(&[users[0], users[1], ("local", key)]), ["crypt", "lfs"], "{key}");
            assert_eq!(filters_off(&[users[0], ("global", key)]), [""; 0], "{key}");
        }
        let hooks = listed(&[("global", "hook.mine.command"), ("local", "hook.theirs.event"), ("local", "hook.jobs")]).unwrap();
        assert_eq!(hooks.settings, [("hook.theirs.enabled".to_owned(), "false".to_owned())]);
    }

    #[test]
    fn partial_clones_are_seen_and_a_cut_list_is_refused() {
        for key in ["extensions.partialclone", "remote.o.promisor", "remote.o.partialclonefilter"] {
            assert!(listed(&[("local", key)]).unwrap().partial, "{key}");
        }
        assert!(!listed(&[("local", "remote.o.url")]).unwrap().partial);
        assert!(overrides(b"").is_err());
        assert!(overrides(b"local\0filter.ev.clean\0").is_err());
        assert!(overrides(b"command\0core.fsmonitor\0local\0").is_err());
    }

    #[test]
    fn settings_must_arrive_as_sent() {
        let set = vec![("filter.A b.clean".to_owned(), String::new()), ("hook.h.enabled".to_owned(), "false".to_owned())];
        assert!(arrived(b"command\0filter.A b.clean\0command\0hook.h.enabled\0", &set));
        assert!(!arrived(b"command\0filter.a b.clean\0command\0hook.h.enabled\0", &set), "name changed");
        assert!(!arrived(b"local\0filter.A b.clean\0command\0hook.h.enabled\0", &set));
    }

    #[test]
    fn a_share_on_another_computer_is_told_apart() {
        for path in [r"\\evil\s\x", "//evil/s", r"\/evil/s", r"\\?\UNC\evil\s"] {
            assert_eq!(server_of(path).as_deref(), Some("evil"), "{path}");
            assert!(foreign(path, Path::new(r"C:\repo")), "{path}");
            assert!(!foreign(path, Path::new(r"\\EVIL\other\repo")), "the computer the repository is on: {path}");
        }
        for path in [r"C:\x", r"\x", "/home/x", "x/y", r"\\?\C:\x", "https://example.com/x"] {
            assert_eq!(server_of(path), None, "{path}");
        }
    }

    #[test]
    fn config_files_are_read_as_git_reads_them() {
        let text = "\u{feff}# c\n[core] worktree = //a/b # c\n\texcludesFile=\"\\\\\\\\s\\\\x\"  \n[includeIf \"gitdir:C:/a]b/\"]\n  path = ..\\\\in c ; no\n[Include]\n path = one\\\ntwo\r\n[a.b]\n flag\n";
        let got = config_entries(text);
        let got: Vec<(&str, &str, &str)> = got.iter().map(|(a, b, c)| (a.as_str(), b.as_str(), c.as_str())).collect();
        assert_eq!(
            got,
            [("core", "worktree", "//a/b"), ("core", "excludesfile", r"\\s\x"), ("includeif", "path", r"..\in c"), ("include", "path", "onetwo"), ("a", "flag", "")]
        );
    }

    #[test]
    fn lfs_pointers() {
        let oid = "ab".repeat(32);
        let text = format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize 12\n");
        assert_eq!(pointer(text.as_bytes()), Some((oid.clone(), 12)));
        for bad in [text.replace("version", "ver"), text.replace(&oid, "12"), text.replace("size 12", "size x"), format!("{text}ext-0-x sha256:{oid}\n")] {
            assert_eq!(pointer(bad.as_bytes()), None, "{bad}");
        }
    }

    #[test]
    fn only_files_changed_in_the_work_tree_are_looked_at_again() {
        let raw = b"1 .M N... 100644 100644 100644 h i1 a b.bin\x001 M. N... 100644 100644 100644 h i2 staged\x001 .M N... 100644 100644 100755 h i3 mode\x002 R. N... 100644 100644 100644 h i R100 new\0old\x001 .D N... 100644 100644 000000 h i4 gone\0";
        assert_eq!(touched(raw), [(&b"a b.bin"[..], &b"i1"[..])]);
        let left = without(raw, &HashSet::from([b"a b.bin".to_vec()]));
        assert_eq!(left, &raw[raw.iter().position(|&b| b == 0).unwrap() + 1..]);
        assert_eq!(batch(b"i1 blob 3\nab\n\ni2 missing\ni3 blob 0\n\n"), HashMap::from([(&b"i1"[..], &b"ab\n"[..]), (&b"i3"[..], &b""[..])]));
    }

    #[test]
    fn the_way_to_a_submodules_git_folder_is_made_plain() {
        assert_eq!(plain(Path::new("/r/sub/../.git/./modules/sub")), Path::new("/r/.git/modules/sub"));
    }

    /// A folder of its own for a test, removed again when dropped.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Scratch {
            let dir = std::env::temp_dir().join(format!("glint-git-unit-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }

        fn write(&self, path: &str, text: &[u8]) {
            let path = self.0.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_file_too_big_to_check_counts_as_naming_another_computer() {
        let big = vec![b'#'; MOST_NAMING as usize + 1];
        for file in [".git/config", ".git/config.worktree", ".git/commondir", ".git/objects/info/alternates", ".git/more"] {
            let s = Scratch::new("big");
            s.write(".git/config", b"[include]\n\tpath = more\n");
            assert!(!names_share(&s.0.join(".git"), &s.0), "{file}");
            s.write(file, &big);
            assert!(names_share(&s.0.join(".git"), &s.0), "{file}");
        }
        let s = Scratch::new("big-gitdir");
        s.write("sub/.git", b"gitdir: ../x");
        assert!(!submodule_names_share(&s.0.join("sub"), &s.0));
        s.write("sub/.git", &big);
        assert!(submodule_names_share(&s.0.join("sub"), &s.0));
        let s = Scratch::new("many-alternates");
        s.write(".git/objects/info/alternates", "nowhere\n".repeat(21).as_bytes());
        assert!(names_share(&s.0.join(".git"), &s.0));
    }

    #[test]
    fn repositories_inside_a_work_tree_are_found_by_name() {
        let s = Scratch::new("walk");
        s.write(".git/modules/m/.git/x", b"");
        s.write("a/b/.git", b"gitdir: x");
        s.write("c/.GIT/HEAD", b"");
        s.write("c/.GIT/d/.git", b"");
        #[cfg(unix)]
        std::os::unix::fs::symlink(s.0.join("a"), s.0.join("link")).unwrap();
        let found = walk(&s.0, 1000, &Cancel::default()).unwrap();
        let mut repos = found.repos.clone();
        repos.sort();
        assert_eq!(repos, [s.0.join("a").join("b"), s.0.join("c")]);
        assert!(found.whole);
        assert!(!walk(&s.0, 2, &Cancel::default()).unwrap().whole);
        let cancelled = Cancel::default();
        cancelled.cancel();
        assert_eq!(walk(&s.0, 1000, &cancelled), None);
    }

    #[test]
    fn the_work_tree_is_looked_through_again_only_when_told() {
        let s = Scratch::new("again");
        let cache = Mutex::new(Cache::default());
        let look = || nested(&s.0, &Cancel::default(), &cache).unwrap().repos.len();
        assert_eq!(look(), 0);
        s.write("a/.git", b"");
        assert_eq!(look(), 0, "remembered");
        lock(&cache).walk(&s.0).moved.store(true, Ordering::SeqCst);
        assert_eq!(look(), 1);
    }

    #[test]
    fn stopping_a_drive_waits_until_its_read_is_over() {
        static OVER: AtomicBool = AtomicBool::new(false);
        fn slow() -> Option<Git> {
            std::thread::sleep(Duration::from_millis(300));
            OVER.store(true, Ordering::SeqCst);
            None
        }
        let s = Scratch::new("eject");
        s.write(".git/HEAD", b"ref: refs/heads/main\n");
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let reader = Reader::new(slow, move |_, _| {
            let _ = tx.lock().unwrap().send(());
        });
        let dir = s.0.to_string_lossy().into_owned();
        reader.request(&dir, Why::Opened);
        std::thread::sleep(Duration::from_millis(50));
        assert!(reader.stop_where(|p| p == "elsewhere", Duration::ZERO), "another drive's reads go on");
        assert!(reader.stop_where(|p| p == dir, Duration::from_secs(30)));
        assert!(OVER.load(Ordering::SeqCst), "it was waited for");
        assert!(rx.try_recv().is_err(), "and says nothing");
    }

    #[test]
    fn what_is_ignored_changes_nothing() {
        let s = Status::parse_folding(Path::new("/r"), b"! target/\0! src/x.log\0? new/\0", true);
        for rel in ["target", "Target/debug/app", "src/x.log"] {
            assert!(s.ignores(rel), "{rel}");
        }
        for rel in ["", "src", "src/a.rs", "new/f"] {
            assert!(!s.ignores(rel), "{rel}");
        }
    }

    #[test]
    fn a_git_that_is_not_there() {
        assert!(Git::at(Path::new("/no/such/git")).is_none());
        assert!(Git::at(Path::new("git")).is_none(), "not absolute");
        assert!(Git::find_in([PathBuf::from("."), PathBuf::from("/no/such")].into_iter()).is_none());
    }
}
