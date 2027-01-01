//! Git status in the app state: which repository each folder on screen is in, what Git said about
//! it, and when to ask again. The reading itself is folder/gitstatus.rs.
//!
//! A folder is asked about once it's on screen (never before its list), again when files in it
//! change or the repository does (a commit, a checkout, `git add` in a terminal; at most every
//! two seconds), and never while Glint is hidden or minimised, "Git status" is off, or nothing changes. What
//! comes back for a folder already left is dropped.

use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use super::{wake, AppState, Tab};
use crate::folder::gitstatus::{Folder, Git, News, Reader, Repo, State, Status, Why};
use crate::folder::watch::{self, Watcher};
use crate::folder::{self, Entry, EntryKind};

/// How long ejecting waits for a running Git to be gone.
const EJECT_WAIT: Duration = Duration::from_millis(1500);

/// What a tab knows of the repository its folder is in.
pub struct TabGit {
    pub repo: Repo,
    /// None until Git has answered (or when it couldn't).
    pub status: Option<Arc<Status>>,
}

/// The states of the rows of one listing.
pub struct GitRows<'a> {
    status: &'a Status,
    here: Folder<'a>,
}

impl GitRows<'_> {
    /// The state to show for `e`; None when it's clean. Search results and the items of folders
    /// open in the tree view are looked up in their own folders.
    pub fn of(&self, e: &Entry) -> Option<State> {
        if e.kind == EntryKind::Drive {
            return None;
        }
        match e.target() {
            Some(t) => self.status.folder(Path::new(&folder::parent(t)?)).get(&e.lower),
            None => self.here.get(&e.lower),
        }
    }
}

impl Tab {
    /// The Git states for the listing on screen; None outside a Git folder (and until Git has
    /// answered).
    pub fn git_rows(&self) -> Option<GitRows<'_>> {
        let status = self.git.as_ref()?.status.as_deref()?;
        let dir = Path::new(&self.folder.path);
        (git_place(&self.folder.path) && status.covers(dir)).then(|| GitRows { status, here: status.folder(dir) })
    }
}

/// Whether a location can be in a Git folder at all: not This PC, Home, the Recycle Bin, inside an
/// archive and the like.
fn git_place(path: &str) -> bool {
    watch::can_watch(path) && !folder::is_place(path)
}

/// `dir` below `root`, in lower case with `/` between the parts ("" for the root itself); None
/// when it isn't in it.
fn below(root: &Path, dir: &str) -> Option<String> {
    let norm = |p: &str| p.replace('\\', "/").trim_end_matches('/').to_lowercase();
    let (root, dir) = (norm(&root.to_string_lossy()), norm(dir));
    let rest = dir.strip_prefix(&root)?;
    if rest.is_empty() {
        Some(String::new())
    } else {
        rest.strip_prefix('/').map(str::to_owned)
    }
}

/// Whether a change to `file` (in the Git folder, lower case, `/` between the parts) can change a
/// status. Only these: Git touches other files just by reading, which must not set off another
/// read.
fn git_file_matters(file: &str) -> bool {
    matches!(file, "index" | "head" | "orig_head" | "merge_head" | "cherry_pick_head" | "revert_head" | "commit_editmsg" | "packed-refs" | "config" | "config.worktree" | "info/exclude")
        || file.starts_with("refs/heads/")
        || (file.starts_with("modules/") && (file.ends_with("/index") || file.ends_with("/head")))
}

/// Whether a change somewhere below a repository's root can change what is on screen: `shown` are
/// the folders on screen (see `below`), `changed` the changed item's path below the root.
fn matters(changed: &str, shown: &[String], status: Option<&Status>) -> bool {
    let changed = changed.replace('\\', "/").to_lowercase();
    // the repository's own Git folder, or one of a repository inside it
    if let Some(file) = changed.strip_prefix(".git/") {
        return git_file_matters(file);
    }
    let in_shown = |path: &str| shown.iter().any(|s| s.is_empty() || path.strip_prefix(s.as_str()).is_some_and(|r| r.starts_with('/')));
    if let Some((above, file)) = changed.split_once("/.git/") {
        return in_shown(above) && matches!(file, "index" | "head");
    }
    if changed == ".git" || changed.ends_with("/.git") {
        return false;
    }
    let name = changed.rsplit('/').next().unwrap_or_default();
    // (rules further up apply to the folder on screen too)
    name == ".gitignore" || name == ".gitattributes" || (in_shown(&changed) && !status.is_some_and(|s| s.ignores(&changed)))
}

/// Whether the change may have brought a repository into the work tree, so that it has to be
/// looked through again: a `.git`, or a folder (which may hold one). Not the root's own `.git`.
fn may_bring_a_repository(changed: &str, came: bool, is_folder: impl FnOnce() -> bool) -> bool {
    let changed = changed.replace('\\', "/").to_lowercase();
    if changed.is_empty() {
        return true;
    }
    came && changed != ".git" && !changed.starts_with(".git/") && (changed == ".git" || changed.ends_with("/.git") || is_folder())
}

/// The drive of a path ("E:").
fn drive_of(path: &str) -> Option<String> {
    path.get(..2).filter(|d| d.ends_with(':')).map(str::to_ascii_uppercase)
}

/// What the watch of one repository is looking for.
#[derive(Default)]
struct Interest {
    shown: Vec<String>,
    status: Option<Arc<Status>>,
}

struct RepoWatch {
    repo: Repo,
    /// Everything under the repository's root (its Git folder too).
    tree: Watcher,
    /// The Git folder, when it is elsewhere (a linked worktree, a submodule).
    outside: Option<Watcher>,
    interest: Arc<Mutex<Interest>>,
}

impl RepoWatch {
    /// `moved` is set when the work tree has to be looked through again (`Reader::moved`).
    fn new(repo: Repo, hwnd: &Arc<AtomicIsize>, moved: Arc<AtomicBool>) -> RepoWatch {
        let interest: Arc<Mutex<Interest>> = Arc::default();
        let looked = interest.clone();
        let root = repo.root.clone();
        let filter = Arc::new(move |changed: &str, came: bool| {
            // (no link is followed to see what came)
            if may_bring_a_repository(changed, came, || std::fs::symlink_metadata(root.join(changed)).is_ok_and(|m| m.is_dir())) {
                moved.store(true, Ordering::SeqCst);
            }
            let i = looked.lock().unwrap_or_else(|e| e.into_inner());
            matters(changed, &i.shown, i.status.as_deref())
        });
        let mut tree = Watcher::only(hwnd.clone(), true, filter);
        tree.watch(0, &repo.root.to_string_lossy());
        let outside = below(&repo.root, &repo.git_dir.to_string_lossy()).is_none().then(|| {
            let mut w = Watcher::only(hwnd.clone(), false, Arc::new(|changed: &str, _| git_file_matters(&changed.to_lowercase())));
            // (A relative way out, "..\\..", is made a plain path first.)
            w.watch(0, &folder::normalize(&repo.git_dir.to_string_lossy()));
            w
        });
        RepoWatch { repo, tree, outside, interest }
    }
}

/// The reading threads and the repository watches. Lives in AppState.
pub struct GitReads {
    reader: Option<Reader>,
    tx: Sender<(String, News)>,
    rx: Receiver<(String, News)>,
    /// The folders asked about and still wanted.
    asked: HashSet<String>,
    watches: Vec<RepoWatch>,
    /// Drives being ejected: nothing on them is read or opened until that is over.
    held: Vec<String>,
    /// The window is minimised.
    minimized: bool,
    /// The window's first picture is on screen: Git may start.
    started: bool,
}

impl Default for GitReads {
    fn default() -> GitReads {
        let (tx, rx) = channel();
        GitReads { reader: None, tx, rx, asked: HashSet::new(), watches: Vec::new(), held: Vec::new(), minimized: false, started: false }
    }
}

/// Git from the PATH, looked for once.
fn git() -> Option<Git> {
    static FOUND: OnceLock<Option<Git>> = OnceLock::new();
    FOUND.get_or_init(Git::find).clone()
}

impl GitReads {
    fn is_held(&self, path: &str) -> bool {
        drive_of(path).is_some_and(|d| self.held.contains(&d))
    }

    fn holds(&self, repo: &Repo) -> bool {
        self.is_held(&repo.root.to_string_lossy()) || self.is_held(&repo.git_dir.to_string_lossy())
    }

    fn ask(&mut self, dir: &str, why: Why, hwnd: &Arc<AtomicIsize>) {
        if self.is_held(dir) {
            return;
        }
        let (tx, hwnd) = (self.tx.clone(), hwnd.clone());
        let reader = self.reader.get_or_insert_with(|| {
            Reader::new(git, move |dir, news| {
                if tx.send((dir.to_owned(), news)).is_ok() {
                    wake(&hwnd);
                }
            })
        });
        self.asked.insert(dir.to_owned());
        reader.request(dir, why);
    }

    /// Stops everything: the running Git is ended, nothing is watched.
    fn stop(&mut self) {
        self.reader = None;
        self.asked.clear();
        self.watches.clear();
    }

    /// A drive with a watched repository on it is being ejected (see `Watcher::device_event`).
    pub(super) fn device_event(&self, event: u32, data: isize) -> Vec<String> {
        self.watches.iter().flat_map(|w| [Some(&w.tree), w.outside.as_ref()]).flatten().filter_map(|w| w.device_event(event, data)).collect()
    }
}

impl AppState {
    /// The tabs on screen: the active one, and split view's other half.
    fn git_shown(&self) -> Vec<usize> {
        [Some(self.active), self.split_index()].into_iter().flatten().filter(|&i| i < self.tabs.len()).collect()
    }

    /// The window's first picture is on screen.
    pub(crate) fn git_start(&mut self) {
        self.git.started = true;
        self.sync_git();
    }

    /// The window was minimised, or is back: nothing is asked while nobody can see it, and what is
    /// on screen is asked about again on the way back.
    pub(crate) fn git_minimized(&mut self, minimized: bool) {
        if std::mem::replace(&mut self.git.minimized, minimized) != minimized {
            self.sync_git();
        }
    }

    /// Keeps asking and watching in step with what is on screen. Cheap; called with the folder
    /// watch (`sync_watch`), after every command and whenever background work comes in.
    pub(crate) fn sync_git(&mut self) {
        if !self.settings.git_status {
            self.git.stop();
            for t in &mut self.tabs {
                (t.git, t.git_asked) = (None, None);
            }
            return;
        }
        let shown = if self.hidden || self.git.minimized { Vec::new() } else { self.git_shown() };
        for (i, t) in self.tabs.iter_mut().enumerate() {
            // (A tab that comes back to the screen is asked about again.)
            if !shown.contains(&i) {
                t.git_asked = None;
            }
        }
        if self.hidden || self.git.minimized {
            self.git.stop();
            return;
        }
        for &i in &shown {
            let t = &mut self.tabs[i];
            if !git_place(&t.path) {
                (t.git, t.git_asked) = (None, None);
                continue;
            }
            if t.folder.path != t.path {
                continue; // on its way
            }
            // Out of the repository: what it said has nothing to do with this folder.
            if t.git.as_ref().is_some_and(|g| below(&g.repo.root, &t.folder.path).is_none()) {
                t.git = None;
            }
            // (Once the list is there: opening a folder never waits for this. And once there's a
            // window with its first picture shown: starting Git before that would slow it down.)
            let window = self.git.started && self.hwnd.load(Ordering::SeqCst) != 0;
            if window && t.loading.is_none() && t.git_asked.as_deref() != Some(t.path.as_str()) {
                t.git_asked = Some(t.path.clone());
                let dir = t.path.clone();
                self.git.ask(&dir, Why::Opened, &self.hwnd);
            }
        }
        // Folders left behind: their Git is ended.
        let wanted: HashSet<&str> = shown.iter().filter_map(|&i| self.tabs[i].git_asked.as_deref()).collect();
        let reader = &self.git.reader;
        self.git.asked.retain(|dir| {
            let keep = wanted.contains(dir.as_str());
            if let Some(r) = reader.as_ref().filter(|_| !keep) {
                r.close(dir);
            }
            keep
        });
        self.sync_git_watches(&shown);
    }

    /// One watch for each repository on screen, told which of its folders are.
    fn sync_git_watches(&mut self, shown: &[usize]) {
        if self.hwnd.load(Ordering::SeqCst) == 0 {
            return;
        }
        let tabs: Vec<&Tab> = shown.iter().map(|&i| &self.tabs[i]).filter(|t| t.git.is_some()).collect();
        let repo_of = |t: &Tab| t.git.as_ref().map(|g| g.repo.clone());
        self.git.watches.retain(|w| tabs.iter().any(|t| repo_of(t).as_ref() == Some(&w.repo)));
        for repo in tabs.iter().filter_map(|t| repo_of(t)) {
            if !self.git.holds(&repo) && !self.git.watches.iter().any(|w| w.repo == repo) {
                let moved = self.git.reader.as_ref().map(|r| r.moved(&repo.root)).unwrap_or_default();
                self.git.watches.push(RepoWatch::new(repo, &self.hwnd, moved));
            }
        }
        for w in &self.git.watches {
            let here = tabs.iter().filter(|t| repo_of(t).as_ref() == Some(&w.repo));
            let interest = Interest {
                shown: here.clone().filter_map(|t| below(&w.repo.root, &t.folder.path)).collect(),
                status: here.filter_map(|t| t.git.as_ref()?.status.clone()).next(),
            };
            *w.interest.lock().unwrap_or_else(|e| e.into_inner()) = interest;
        }
    }

    /// Takes in what the reading threads and the repository watches have to say. Returns true when
    /// what is on screen changed.
    pub(super) fn git_news(&mut self) -> bool {
        let mut changed = false;
        while let Ok((dir, news)) = self.git.rx.try_recv() {
            changed |= self.take_git_news(&dir, news);
        }
        let mut again = Vec::new();
        for w in &mut self.git.watches {
            let mut news = !w.tree.take().is_empty();
            if let Some(outside) = &mut w.outside {
                news |= !outside.take().is_empty();
            }
            if news {
                again.push(w.repo.clone());
            }
        }
        for i in self.git_shown() {
            let t = &self.tabs[i];
            if let (Some(g), Some(dir)) = (&t.git, t.git_asked.clone()) {
                if again.contains(&g.repo) && !self.git.holds(&g.repo) {
                    self.git.ask(&dir, Why::Changed, &self.hwnd);
                }
            }
        }
        changed
    }

    /// These drives ("E:") are being ejected: a Git running there is ended before this returns.
    pub(super) fn git_let_go(&mut self, drives: &[String]) {
        for d in drives {
            if !self.git.held.contains(d) {
                self.git.held.push(d.clone());
            }
        }
        if let Some(reader) = &self.git.reader {
            if !reader.stop_where(|p| drive_of(p).is_some_and(|d| drives.contains(&d)), EJECT_WAIT) {
                crate::log::line("git: a read didn't let go of an ejecting drive in time");
            }
        }
    }

    /// Ejecting is over. When it was refused (`still_there`), what is on those drives is asked
    /// about again.
    pub(super) fn git_ejected(&mut self, still_there: bool) {
        if self.git.held.is_empty() {
            return;
        }
        let held = std::mem::take(&mut self.git.held);
        if !still_there {
            return;
        }
        let on = |p: &str| drive_of(p).is_some_and(|d| held.contains(&d));
        for t in &mut self.tabs {
            let repo_there = t.git.as_ref().is_some_and(|g| on(&g.repo.root.to_string_lossy()) || on(&g.repo.git_dir.to_string_lossy()));
            if repo_there || on(&t.path) {
                t.git_asked = None;
            }
        }
        self.sync_git();
    }

    /// News about the folder `dir`, for every tab still waiting to hear of it.
    fn take_git_news(&mut self, dir: &str, news: News) -> bool {
        let mut changed = false;
        for t in self.tabs.iter_mut().filter(|t| t.git_asked.as_deref() == Some(dir)) {
            match &news {
                News::Repo(None) => changed |= t.git.take().is_some(),
                News::Repo(Some(repo)) => {
                    if t.git.as_ref().map(|g| &g.repo) != Some(repo) {
                        changed |= t.git.as_ref().is_some_and(|g| g.status.is_some());
                        t.git = Some(TabGit { repo: repo.clone(), status: None });
                    }
                }
                News::Read(result) => {
                    let Some(g) = &mut t.git else { continue };
                    let status = result.as_ref().ok();
                    if g.status.as_ref() != status {
                        g.status = status.cloned();
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    /// A folder read again turned out to hold a `.git` it didn't have (`git init`, a clone into
    /// it): it is asked about again.
    pub(super) fn git_appeared(t: &mut Tab) {
        if t.git.is_none() && t.folder.entries.iter().any(|e| &*e.lower == ".git") {
            t.git_asked = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    #[test]
    fn only_changes_that_can_matter_set_off_a_read() {
        let status = Status::parse(Path::new("C:\\r"), b"! target/\0");
        let root = [String::new()];
        for changed in ["a.txt", "src\\a.rs", ".git\\index", ".git\\HEAD", ".git\\ORIG_HEAD", ".git\\COMMIT_EDITMSG", ".git\\refs\\heads\\main", ".git\\modules\\x\\HEAD", "sub\\.git\\index", ".gitignore"] {
            assert!(matters(changed, &root, Some(&status)), "{changed}");
        }
        // Git's own reading and locking, and what Git ignores
        for changed in [".git", ".git\\index.lock", ".git\\sharedindex.0a1b", ".git\\objects\\ab\\cd", ".git\\FETCH_HEAD", "sub\\.git", "target", "target\\debug\\x.o"] {
            assert!(!matters(changed, &root, Some(&status)), "{changed}");
        }
        let src = ["src".to_owned()];
        assert!(matters("Src\\deep\\a.rs", &src, None) && matters(".git\\index", &src, None) && matters("docs\\.gitignore", &src, None));
        for changed in ["a.txt", "src", "srcs\\a", "docs\\a.md", "docs\\.git\\HEAD"] {
            assert!(!matters(changed, &src, None), "{changed}");
        }
    }

    #[test]
    fn a_new_folder_or_git_means_looking_through_the_tree_again() {
        let again = |changed: &str, came: bool, folder: bool| may_bring_a_repository(changed, came, || folder);
        assert!(again("", true, false), "changes were missed");
        assert!(again("x\\.git", true, false) && again("x\\.GIT", true, true) && again("new folder", true, true));
        assert!(!again("a.txt", true, false) && !again("folder", false, true) && !again("x\\.git", false, true));
        assert!(!again(".git", true, true) && !again(".git\\objects\\ab", true, true));
    }

    #[test]
    fn an_ejecting_drive_is_left_alone_until_it_is_refused() {
        let mut a = app_in("E:\\r");
        let on_e = Repo { root: "E:\\r".into(), git_dir: "E:\\r\\.git".into() };
        a.take_git_news("E:\\r", News::Repo(Some(on_e.clone())));
        a.git_let_go(&["E:".to_string()]);
        assert!(a.git.holds(&on_e) && a.git.is_held("e:\\r\\sub") && !a.git.is_held("C:\\r"));
        a.git.ask("E:\\r", Why::Opened, &a.hwnd);
        assert!(a.git.reader.is_none(), "nothing is started there");
        a.git_ejected(true);
        assert!(a.git.held.is_empty());
        assert!(a.tab().git_asked.is_none(), "asked again once there is a window");
        a.git_let_go(&["E:".to_string()]);
        a.tab_mut().git_asked = Some("E:\\r".into());
        a.git_ejected(false);
        assert!(a.git.held.is_empty() && a.tab().git_asked.is_some(), "gone: nothing to ask");
    }

    #[test]
    fn folders_below_a_repository() {
        for (root, dir, rel) in [("C:\\r", "c:\\R", Some("")), ("C:\\r", "C:\\r\\A\\b\\", Some("a/b")), ("C:\\", "C:\\x", Some("x")), ("\\\\s\\h\\r", "\\\\s\\h\\r\\x", Some("x")), ("C:\\r", "C:\\rr", None), ("C:\\r", "C:\\", None)] {
            assert_eq!(below(Path::new(root), dir).as_deref(), rel, "{root} {dir}");
        }
        // (An archive is told by its file being there.)
        let zip = std::env::temp_dir().join(format!("glint-git-test-{}.zip", std::process::id()));
        std::fs::write(&zip, "").unwrap();
        assert!(!git_place(&format!("{}\\inside", zip.display())));
        std::fs::remove_file(&zip).unwrap();
        for path in ["", "\\\\server", crate::home::recent::LOCATION] {
            assert!(!git_place(path), "{path}");
        }
        assert!(git_place("C:\\x") && git_place("\\\\wsl.localhost\\Ubuntu\\home"));
    }

    fn app_in(path: &str) -> AppState {
        let mut a = AppState::for_tests(Settings::default());
        let t = a.tab_mut();
        (t.path, t.folder.path) = (path.into(), path.into());
        t.git_asked = Some(path.into());
        a
    }

    fn repo() -> Repo {
        Repo { root: "C:\\r".into(), git_dir: "C:\\r\\.git".into() }
    }

    #[test]
    fn news_is_kept_for_the_folder_on_screen_and_dropped_for_one_left() {
        let mut a = app_in("C:\\r");
        let status = Arc::new(Status::parse(Path::new("C:\\r"), b"? new.txt\0"));
        assert!(!a.take_git_news("C:\\r", News::Repo(Some(repo()))), "nothing to draw yet");
        assert!(a.tab().git_rows().is_none());
        assert!(a.take_git_news("C:\\r", News::Read(Ok(status.clone()))));
        assert!(!a.take_git_news("C:\\r", News::Read(Ok(status.clone()))), "the same again");
        assert!(a.tab().git_rows().is_some());
        assert!(!a.take_git_news("C:\\other", News::Repo(None)), "another folder's news");
        assert!(a.tab().git.is_some());
        // gone to another folder: news of the old one is dropped
        a.tab_mut().git_asked = None;
        assert!(!a.take_git_news("C:\\r", News::Read(Err(crate::folder::gitstatus::NoStatus::TimedOut))));
        assert!(a.tab().git.as_ref().is_some_and(|g| g.status.is_some()));
    }

    #[test]
    fn leaving_the_repository_and_switching_git_status_off_clear_it() {
        let mut a = app_in("C:\\r");
        a.take_git_news("C:\\r", News::Repo(Some(repo())));
        let t = a.tab_mut();
        (t.path, t.folder.path) = ("C:\\r\\sub".into(), "C:\\r\\sub".into());
        a.sync_git();
        assert!(a.tab().git.is_some(), "still inside");
        let t = a.tab_mut();
        (t.path, t.folder.path) = ("C:\\else".into(), "C:\\else".into());
        a.sync_git();
        assert!(a.tab().git.is_none());
        let mut a = app_in("C:\\r");
        a.take_git_news("C:\\r", News::Repo(Some(repo())));
        a.settings.git_status = false;
        a.sync_git();
        assert!(a.tab().git.is_none() && a.tab().git_asked.is_none() && a.git.reader.is_none());
    }

    #[test]
    fn a_minimised_window_lets_go_of_git_and_keeps_what_it_shows() {
        let mut a = app_in("C:\\r");
        a.take_git_news("C:\\r", News::Repo(Some(repo())));
        a.git_minimized(true);
        assert!(a.tab().git.is_some() && a.tab().git_asked.is_none() && a.git.reader.is_none() && a.git.watches.is_empty());
    }
}
