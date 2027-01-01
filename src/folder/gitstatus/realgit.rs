//! Tests with the real Git, when it is installed (they pass without doing anything when it isn't).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::Duration;

use super::*;

/// A new, empty repository in a folder of its own, removed again when dropped.
struct Repository {
    git: Git,
    root: PathBuf,
}

impl Repository {
    fn new(name: &str) -> Option<Repository> {
        let git = Git::find()?;
        let root = std::env::temp_dir().join(format!("glint-git-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).ok()?;
        // (the person's own settings stay out of the tests)
        let none = root.with_extension("noconfig").into_os_string();
        let git = git.with_env("GIT_CONFIG_GLOBAL", none).with_env("GIT_CONFIG_NOSYSTEM", "1");
        let repo = Repository { git, root };
        repo.run(&["init", "-q", "-b", "main"]);
        repo.run(&["config", "user.name", "Test"]);
        repo.run(&["config", "user.email", "test@example.com"]);
        repo.run(&["config", "core.autocrlf", "false"]);
        Some(repo)
    }

    /// Git as anyone runs it here, to set a repository up.
    fn run(&self, args: &[&str]) {
        let mut c = Command::new(&self.git.program);
        c.current_dir(&self.root).args(args).envs(self.git.env.iter().map(|(k, v)| (k, v)));
        sys::prepare(&mut c);
        let out = c.output().expect("git runs");
        // (a merge that conflicts says so by failing)
        assert!(out.status.success() || args[0] == "merge", "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn commit(&self) {
        self.run(&["add", "-A"]);
        self.run(&["commit", "-q", "-m", "x"]);
    }

    fn found(&self) -> Repo {
        find_repo(&self.root).expect("a repository")
    }

    fn read(&self) -> Result<Status, NoStatus> {
        read(&self.git, &self.found(), LIMIT, &Cancel::default(), &Mutex::default())
    }

    fn state(&self, status: &Status, dir: &str, name: &str) -> Option<State> {
        status.folder(&if dir.is_empty() { self.root.clone() } else { self.root.join(dir) }).get(name)
    }

    /// Every file under `.git`, with what it holds and when it was last changed.
    fn git_files(&self) -> Vec<(PathBuf, Vec<u8>, std::time::SystemTime)> {
        let mut files = Vec::new();
        let mut folders = vec![self.root.join(".git")];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap().flatten() {
                if entry.path().is_dir() {
                    folders.push(entry.path());
                } else {
                    files.push((entry.path(), std::fs::read(entry.path()).unwrap(), entry.metadata().unwrap().modified().unwrap()));
                }
            }
        }
        files.sort();
        files
    }
}

impl Drop for Repository {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn every_state_and_nothing_written() {
    let Some(r) = Repository::new("states") else { return };
    r.write(".gitignore", "*.log\nbuilt/\n");
    for f in ["changed", "deleted", "old name", "sub/inner", "clash"] {
        r.write(f, &format!("{f}\nfirst\nsecond\nthird\n"));
    }
    r.commit();
    r.run(&["checkout", "-q", "-b", "other"]);
    r.write("clash", "theirs\n");
    r.commit();
    r.run(&["checkout", "-q", "main"]);
    r.write("clash", "ours\n");
    r.commit();
    r.run(&["merge", "-q", "other"]);
    r.write("changed", "more\n");
    r.write("sub/inner", "more\n");
    std::fs::remove_file(r.root.join("deleted")).unwrap();
    r.run(&["mv", "old name", "new name"]);
    r.write("added", "a\n");
    r.run(&["add", "added"]);
    r.write("loose", "u\n");
    r.write("fresh/one", "u\n");
    r.write("x.log", "i\n");
    r.write("built/out", "i\n");
    let before = r.git_files();
    let s = r.read().unwrap();
    assert!(before == r.git_files(), "reading a status writes nothing");
    for (name, state) in [
        ("changed", State::Modified),
        ("sub", State::Modified),
        ("added", State::Added),
        ("loose", State::Untracked),
        ("fresh", State::Untracked),
        ("x.log", State::Ignored),
        ("built", State::Ignored),
        ("new name", State::Renamed),
        ("clash", State::Conflict),
    ] {
        assert_eq!(r.state(&s, "", name), Some(state), "{name}");
    }
    assert_eq!(r.state(&s, "built", "out"), Some(State::Ignored));
    assert_eq!(r.state(&s, "sub", "inner"), Some(State::Modified));
    assert_eq!(r.state(&s, "", ".gitignore"), None);
}

#[test]
fn a_repositorys_own_programs_are_not_run() {
    let Some(r) = Repository::new("filter") else { return };
    r.write(".gitattributes", "*.txt filter=planted\n");
    r.write("a.txt", "one\n");
    r.commit();
    r.run(&["config", "filter.planted.clean", "echo ran > ran; cat"]);
    r.run(&["config", "core.fsmonitor", "echo ran > ran"]);
    r.write("a.txt", "two\n");
    assert_eq!(r.state(&r.read().unwrap(), "", "a.txt"), Some(State::Modified));
    assert!(!r.root.join("ran").exists(), "no program of the repository's was started");
}

#[test]
fn a_repository_that_names_another_computer_is_left_alone() {
    let Some(r) = Repository::new("share") else { return };
    r.write("a", "a\n");
    r.commit();
    assert!(r.read().is_ok());
    let config = r.root.join(".git").join("config");
    let plain = std::fs::read_to_string(&config).unwrap();
    for setting in [
        "[core]\n\texcludesfile = //glint-test.invalid/s/x\n",
        "[core]\n\tattributesfile = \\\\\\\\glint-test.invalid\\\\s\\\\x\n",
        "[core]\n\tworktree = //glint-test.invalid/s\n",
        "[include]\n\tpath = //glint-test.invalid/s/x\n",
        "[includeIf \"onbranch:main\"]\n\tpath = more\n",
    ] {
        r.write(".git/more", "[include]\n\tpath = //glint-test.invalid/s/x\n");
        std::fs::write(&config, format!("{plain}{setting}")).unwrap();
        assert!(matches!(r.read(), Err(NoStatus::Refused(_))), "{setting}");
    }
    std::fs::write(&config, &plain).unwrap();
    r.write(".git/objects/info/alternates", "//glint-test.invalid/s/objects\n");
    assert!(matches!(r.read(), Err(NoStatus::Refused(_))));
}

#[test]
fn a_repository_inside_that_names_another_computer_gets_no_status() {
    let Some(r) = Repository::new("nested") else { return };
    r.write("a", "a\n");
    r.commit();
    let cache = Mutex::default();
    let look = || read(&r.git, &r.found(), LIMIT, &Cancel::default(), &cache);
    let again = || lock(&cache).walk(&r.root).moved.store(true, Ordering::SeqCst);
    assert!(look().is_ok());
    r.write("loose/deep/.git", "gitdir: //glint-test.invalid/s/x\n");
    again();
    assert!(matches!(look(), Err(NoStatus::Refused(_))));
    for (file, text) in [
        ("config", "[include]\n\tpath = //glint-test.invalid/s/x\n"),
        ("commondir", "//glint-test.invalid/s/x\n"),
        ("objects/info/alternates", "//glint-test.invalid/s/objects\n"),
    ] {
        std::fs::remove_dir_all(r.root.join("loose")).unwrap();
        r.write("loose/deep/.git/HEAD", "ref: refs/heads/main\n");
        again();
        assert!(look().is_ok(), "{file}");
        // (a change inside a repository already found needs no new look through the tree)
        r.write(&format!("loose/deep/.git/{file}"), text);
        assert!(matches!(look(), Err(NoStatus::Refused(_))), "{file}");
    }
}

#[test]
fn a_tree_too_big_to_look_through_is_asked_about_tracked_files_only() {
    let Some(r) = Repository::new("toobig") else { return };
    r.write("a", "a\n");
    r.write("b", "b\n");
    r.commit();
    r.write("a", "changed\n");
    r.write("loose/.git", "gitdir: //glint-test.invalid/s/x\n");
    r.write("other", "u\n");
    let cache = Mutex::new(Cache { most_walked: Some(0), ..Cache::default() });
    let look = || read(&r.git, &r.found(), LIMIT, &Cancel::default(), &cache);
    let s = look().unwrap();
    assert_eq!(r.state(&s, "", "a"), Some(State::Modified));
    assert_eq!(r.state(&s, "", "other"), None);
    // a tracked file that became a folder holding such a repository
    std::fs::remove_file(r.root.join("b")).unwrap();
    r.write("b/.git", "gitdir: //glint-test.invalid/s/x\n");
    assert!(matches!(look(), Err(NoStatus::Refused(_))));
}

#[test]
fn a_touched_lfs_file_is_checked_against_its_pointer() {
    let Some(r) = Repository::new("lfs") else { return };
    let content = "the real content\n";
    let mut sha = sys::Sha256::new().unwrap();
    assert!(sha.add(content.as_bytes()));
    let pointer = format!("version https://git-lfs.github.com/spec/v1\noid sha256:{}\nsize {}\n", sha.finish().unwrap(), content.len());
    r.write(".gitattributes", "*.bin filter=lfs -text\n");
    r.write("a.bin", &pointer);
    r.write("plain.txt", &pointer);
    r.commit();
    // the file as Git LFS leaves it in the work tree, and a filter that must not be run
    r.run(&["config", "filter.lfs.clean", "echo ran > ran; cat"]);
    r.write("a.bin", content);
    r.write("plain.txt", content);
    let s = r.read().unwrap();
    assert_eq!(r.state(&s, "", "a.bin"), None, "it holds what the pointer says");
    assert_eq!(r.state(&s, "", "plain.txt"), Some(State::Modified), "not a Git LFS file");
    assert!(!r.root.join("ran").exists());
    for other in ["the real CONTENT\n", "longer than the content was\n"] {
        r.write("a.bin", other);
        assert_eq!(r.state(&r.read().unwrap(), "", "a.bin"), Some(State::Modified), "{other}");
    }
}

#[test]
fn the_reader_says_which_repository_and_then_what_is_in_it() {
    let Some(r) = Repository::new("reader") else { return };
    r.write("a", "a\n");
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let reader = Reader::new(Git::find, move |dir, news| {
        let _ = tx.lock().unwrap().send((dir.to_owned(), news));
    });
    let ask = |dir: &Path| {
        let dir = dir.to_string_lossy().into_owned();
        reader.request(&dir, Why::Opened);
        let (said, news) = rx.recv_timeout(Duration::from_secs(60)).expect("an answer");
        assert_eq!(said, dir);
        news
    };
    assert!(matches!(ask(&r.root), News::Repo(Some(repo)) if repo == r.found()));
    let News::Read(Ok(status)) = rx.recv_timeout(Duration::from_secs(60)).unwrap().1 else { panic!("a status") };
    assert_eq!(r.state(&status, "", "a"), Some(State::Untracked));
    assert!(matches!(ask(&std::env::temp_dir().join("glint-no-such-folder")), News::Repo(None)));
}

#[test]
fn a_cancelled_or_late_read_says_so() {
    let Some(r) = Repository::new("late") else { return };
    let cancel = Cancel::default();
    cancel.cancel();
    assert_eq!(read(&r.git, &r.found(), LIMIT, &cancel, &Mutex::default()), Err(NoStatus::Cancelled));
    assert_eq!(read(&r.git, &r.found(), Duration::ZERO, &Cancel::default(), &Mutex::default()), Err(NoStatus::TimedOut));
}
