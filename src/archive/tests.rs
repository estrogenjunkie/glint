use super::*;

thread_local! {
    /// How many files the tests on this thread unpack at once, whatever drive they're on (None: as
    /// Glint does, which is one at a time for a few small files).
    pub(super) static WORKERS: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// Removes what earlier test runs left in the temporary folder (once per run): their
/// glint-archive-tests\<process id> folders, which nothing removed at the end, and any
/// glint-archive-test-*-<process id> folder a stopped run left. Only those over ten minutes old,
/// so a run going on at the same time keeps its own.
fn clear_old_runs() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let me = std::process::id().to_string();
        let old = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > Duration::from_secs(600));
        let temp = std::env::temp_dir();
        if let Ok(runs) = std::fs::read_dir(temp.join("glint-archive-tests")) {
            for run in runs.flatten() {
                if run.file_name().to_string_lossy() != me && old(&run.path()) {
                    let _ = std::fs::remove_dir_all(run.path());
                }
            }
        }
        if let Ok(all) = std::fs::read_dir(&temp) {
            for e in all.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with("glint-archive-test-") && !name.ends_with(&format!("-{me}")) && old(&e.path()) {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        }
    });
}

fn scratch(name: &str) -> PathBuf {
    clear_old_runs();
    // (Its own per process: two test runs at once never share a folder.)
    let dir = std::env::temp_dir().join("glint-archive-tests").join(std::process::id().to_string()).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

pub(crate) fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn make_zip(path: &Path) {
    use zip::write::SimpleFileOptions;
    let mut w = zip::ZipWriter::new(File::create(path).expect("create"));
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    w.start_file("readme.txt", opts).expect("start");
    w.write_all(b"hello readme").expect("write");
    w.add_directory("docs/", opts).expect("dir");
    w.start_file("docs/a.txt", opts).expect("start");
    w.write_all(&b"aaaa".repeat(1000)).expect("write");
    w.add_directory("empty/", opts).expect("dir");
    // Folders only implied by this name: src, src\main.
    w.start_file("src/main/b.rs", opts).expect("start");
    w.write_all(b"fn main() {}").expect("write");
    w.start_file("../evil.txt", opts).expect("start");
    w.write_all(b"evil").expect("write");
    w.start_file("C:/abs.txt", opts).expect("start");
    w.write_all(b"evil").expect("write");
    w.finish().expect("finish");
}

fn make_7z(path: &Path) {
    use sevenz_rust2::{ArchiveEntry, ArchiveWriter, SourceReader};
    let mut w = ArchiveWriter::create(path).expect("create");
    w.push_archive_entry(ArchiveEntry::new_file("readme.txt"), Some(&b"hello seven"[..])).expect("file");
    w.push_archive_entry::<&[u8]>(ArchiveEntry::new_directory("docs"), None).expect("dir");
    w.push_archive_entry(ArchiveEntry::new_file("docs/a.txt"), Some(&b"aaaa"[..])).expect("file");
    w.push_archive_entry(ArchiveEntry::new_file("docs/zero.txt"), Some(&b""[..])).expect("file");
    // Solid: three files in one block, the middle one implying deep\er.
    w.push_archive_entries(
        vec![ArchiveEntry::new_file("deep/x.txt"), ArchiveEntry::new_file("deep/er/y.txt"), ArchiveEntry::new_file("deep/z.txt")],
        vec![SourceReader::new(&b"xx"[..]), SourceReader::new(&b"yyy"[..]), SourceReader::new(&b"zzzz"[..])],
    )
    .expect("solid");
    w.finish().expect("finish");
}

pub(crate) fn names(f: &Folder) -> Vec<String> {
    let mut v: Vec<String> = f.entries.iter().map(|e| format!("{}{}", e.name, if e.kind == EntryKind::Folder { "\\" } else { "" })).collect();
    v.sort();
    v
}

#[test]
fn archive_split() {
    let dir = scratch("split");
    let zip = dir.join("A.ZIP");
    make_zip(&zip);
    let z = s(&zip);
    assert_eq!(split(&z), Some((z.clone(), String::new())));
    assert_eq!(split(&format!("{z}\\docs\\a.txt")), Some((z.clone(), "docs\\a.txt".to_string())));
    assert_eq!(split(&format!("{z}\\docs\\")), Some((z.clone(), "docs".to_string())));
    assert_eq!(split(&s(&dir)), None);
    assert_eq!(split("C:\\Windows\\notepad.exe"), None);
    // A folder named like an archive is just a folder.
    std::fs::create_dir_all(dir.join("folder.7z")).expect("mkdir");
    assert_eq!(split(&s(&dir.join("folder.7z").join("x"))), None);
    assert!(is_archive_name("x.Zip") && is_archive_name("y.7Z") && !is_archive_name("zip") && is_archive_name("a.rar") && !is_archive_name("a.tar"));
}

#[test]
fn archive_zip_listing() {
    let dir = scratch("ziplist");
    let zip = dir.join("t.zip");
    make_zip(&zip);
    let z = s(&zip);
    let root = read(&z, "", &z);
    assert_eq!(root.error, None);
    // "../evil.txt" is left out; "C:/abs.txt" stays inside the folder, as C_\abs.txt.
    assert_eq!(names(&root), ["C_\\", "docs\\", "empty\\", "readme.txt", "src\\"]);
    let readme = root.entries.iter().find(|e| e.name == "readme.txt".into()).expect("readme");
    assert_eq!(readme.size, 12);
    assert!(readme.modified > 0);
    assert_eq!(names(&read(&z, "docs", "")), ["a.txt"]);
    assert_eq!(read(&z, "DOCS", "").entries[0].size, 4000);
    assert_eq!(names(&read(&z, "src", "")), ["main\\"]);
    assert_eq!(names(&read(&z, "src\\main", "")), ["b.rs"]);
    assert!(read(&z, "empty", "").entries.is_empty() && read(&z, "empty", "").error.is_none());
    assert!(read(&z, "nope", "").error.is_some());
    assert_eq!(read(&z, "readme.txt", "").error.as_deref(), Some(folder::NOT_A_FOLDER));
}

#[test]
fn archive_zip_extract() {
    let dir = scratch("zipx");
    let zip = dir.join("t.zip");
    make_zip(&zip);
    let z = s(&zip);
    let out = dir.join("out");
    std::fs::create_dir_all(&out).expect("mkdir");
    let o = s(&out);
    let tops = extract(&z, &["docs\\a.txt".to_string()], &o).expect("extract file");
    assert_eq!(tops, [s(&out.join("a.txt"))]);
    assert_eq!(std::fs::read(out.join("a.txt")).expect("read"), b"aaaa".repeat(1000));
    let tops = extract(&z, &["src".to_string(), "empty".to_string()], &o).expect("extract folder");
    assert_eq!(tops, [s(&out.join("src")), s(&out.join("empty"))]);
    assert_eq!(std::fs::read(out.join("src").join("main").join("b.rs")).expect("read"), b"fn main() {}");
    assert!(out.join("empty").is_dir());
    assert_eq!(unpack_size(&z, &["src".to_string(), "docs".to_string()]), Ok(12 + 4000));
    // The names that climb out can't be asked for, and nothing landed outside.
    assert!(extract(&z, &["..\\evil.txt".to_string()], &o).is_err());
    assert!(extract(&z, &["C:\\abs.txt".to_string()], &o).is_err());
    assert!(!dir.join("evil.txt").exists());
    // The whole archive (C:/abs.txt comes out as C_\abs.txt).
    let all = dir.join("all");
    std::fs::create_dir_all(&all).expect("mkdir");
    let tops = extract(&z, &[String::new()], &s(&all)).expect("extract all");
    assert_eq!(tops.len(), 5);
    assert!(all.join("readme.txt").is_file() && !dir.join("evil.txt").exists());
}

#[test]
fn archive_zip_password_and_damage() {
    let dir = scratch("zipbad");
    let zip = dir.join("t.zip");
    make_zip(&zip);
    let bytes = std::fs::read(&zip).expect("read");
    // Mark every entry as encrypted (bit 0 of the flags, in both the local and central headers).
    let mut locked = bytes.clone();
    for i in 0..locked.len().saturating_sub(10) {
        if locked[i..i + 4] == *b"PK\x03\x04" {
            locked[i + 6] |= 1;
        } else if locked[i..i + 4] == *b"PK\x01\x02" {
            locked[i + 8] |= 1;
        }
    }
    let lz = dir.join("locked.zip");
    std::fs::write(&lz, &locked).expect("write");
    let l = s(&lz);
    assert_eq!(names(&read(&l, "", "")).len(), 5);
    let err = extract(&l, &["readme.txt".to_string()], &s(&dir)).expect_err("needs a password");
    assert!(err.contains("password"), "{err}");

    // Cut in half, garbage, empty, and the data of one file scrambled.
    for (name, data) in [("half.zip", bytes[..bytes.len() / 2].to_vec()), ("junk.zip", vec![0x55; 3000]), ("empty.zip", Vec::new())] {
        let p = dir.join(name);
        std::fs::write(&p, data).expect("write");
        assert_eq!(read(&s(&p), "", "").error.as_deref(), Some(DAMAGED_ZIP), "{name}");
        assert!(extract(&s(&p), &["readme.txt".to_string()], &s(&dir)).is_err());
    }
    let mut scrambled = bytes.clone();
    let at = scrambled.windows(4).position(|w| w == b"PK\x03\x04").expect("header") + 30 + "readme.txt".len();
    for b in &mut scrambled[at..at + 8] {
        *b ^= 0xA5;
    }
    let p = dir.join("scrambled.zip");
    std::fs::write(&p, scrambled).expect("write");
    assert!(extract(&s(&p), &["readme.txt".to_string()], &s(&dir)).is_err());
    assert!(!dir.join("readme.txt").exists(), "a half-written file is removed");
    assert!(read(&s(&dir.join("missing.zip")), "", "").error.is_some());
}

#[test]
fn archive_7z() {
    let dir = scratch("seven");
    let p = dir.join("t.7z");
    make_7z(&p);
    let a = s(&p);
    let root = read(&a, "", &a);
    assert_eq!(root.error, None);
    assert_eq!(names(&root), ["deep\\", "docs\\", "readme.txt"]);
    assert_eq!(names(&read(&a, "docs", "")), ["a.txt", "zero.txt"]);
    assert_eq!(names(&read(&a, "deep", "")), ["er\\", "x.txt", "z.txt"]);
    assert_eq!(names(&read(&a, "deep\\er", "")), ["y.txt"]);
    let out = dir.join("out");
    std::fs::create_dir_all(&out).expect("mkdir");
    let o = s(&out);
    extract(&a, &["readme.txt".to_string()], &o).expect("file");
    assert_eq!(std::fs::read(out.join("readme.txt")).expect("read"), b"hello seven");
    extract(&a, &["deep\\er".to_string(), "docs".to_string()], &o).expect("folders");
    assert_eq!(std::fs::read(out.join("er").join("y.txt")).expect("read"), b"yyy");
    assert_eq!(std::fs::read(out.join("docs").join("a.txt")).expect("read"), b"aaaa");
    assert_eq!(std::fs::read(out.join("docs").join("zero.txt")).expect("read"), b"");
    extract(&a, &["deep\\z.txt".to_string()], &o).expect("last in a solid block");
    assert_eq!(std::fs::read(out.join("z.txt")).expect("read"), b"zzzz");
    // What a take-out unpacks: a folder's files, and in a solid block what comes before them.
    assert_eq!(unpack_size(&a, &["docs".to_string()]), Ok(4));
    assert_eq!(unpack_size(&a, &["deep\\er".to_string()]), Ok(2 + 3));
    assert_eq!(unpack_size(&a, &["deep\\z.txt".to_string(), "readme.txt".to_string()]), Ok(2 + 3 + 4 + 11));

    let bytes = std::fs::read(&p).expect("read");
    for (name, data) in [("half.7z", bytes[..bytes.len() / 2].to_vec()), ("junk.7z", vec![0x55; 3000]), ("tail.7z", { let mut b = bytes.clone(); let n = b.len(); for x in &mut b[n - 40..] { *x ^= 0x5A; } b })] {
        let q = dir.join(name);
        std::fs::write(&q, data).expect("write");
        assert!(read(&s(&q), "", "").error.is_some(), "{name}");
    }
    // Scrambled packed data: listing works (the header is fine), unpacking fails cleanly.
    let mut packed = bytes.clone();
    for b in &mut packed[32..40] {
        *b ^= 0xA5;
    }
    let q = dir.join("packed.7z");
    std::fs::write(&q, packed).expect("write");
    if read(&s(&q), "", "").error.is_none() {
        assert!(extract(&s(&q), &["readme.txt".to_string()], &s(&dir)).is_err());
    }
}

#[test]
fn archive_device_names() {
    assert_eq!(clean_name("docs/NUL").as_deref(), Some("docs\\_NUL"));
    assert_eq!(clean_name("com1.txt").as_deref(), Some("_com1.txt"));
    assert_eq!(clean_name("aux .tar.gz").as_deref(), Some("_aux .tar.gz"));
    assert_eq!(clean_name("con./x").as_deref(), Some("_con.\\x"));
    assert_eq!(clean_name("lpt\u{b9}").as_deref(), Some("_lpt\u{b9}"));
    assert_eq!(clean_name("nul/conout$").as_deref(), Some("_nul\\_conout$"));
    for name in ["null.txt", "com10", "comx", "lpt", "console", "a/nul_b", "auxiliary.c", "conin"] {
        assert_eq!(clean_name(name).as_deref(), Some(name.replace('/', "\\").as_str()), "{name}");
    }
}

#[test]
fn archive_names_windows_does_not_allow() {
    assert_eq!(clean_name("logs/2024-05-01 10:30.log").as_deref(), Some("logs\\2024-05-01 10_30.log"));
    assert_eq!(clean_name("C:/abs.txt").as_deref(), Some("C_\\abs.txt"));
    assert_eq!(clean_name("what?<now>|\"*.txt").as_deref(), Some("what__now____.txt"));
    assert_eq!(clean_name("a\u{1}b\0").as_deref(), Some("a_b_"));
    assert_eq!(clean_name("x/../y"), None);
    assert_eq!(zip_name("caf\u{e9}/\u{65e5}.txt".as_bytes()), "caf\u{e9}/\u{65e5}.txt");
    // Not UTF-8: read in the PC's old code page, so nothing is lost.
    let old = zip_name(b"\x80bc.txt");
    assert!(old.ends_with("bc.txt") && old.chars().count() == 7, "{old}");
    // (Unless that code page is UTF-8 itself, as Windows' "use Unicode UTF-8" option and Wine make it.)
    // SAFETY: plain call, no arguments.
    if unsafe { windows::Win32::Globalization::GetOEMCP() } != windows::Win32::Globalization::CP_UTF8 {
        assert!(!old.contains('\u{fffd}'), "{old}");
    }
}

/// A small folder tree to pack: text, a bigger file, an empty file, an empty folder, a
/// folder in a folder, and an old date.
fn make_tree(root: &Path) -> PathBuf {
    let top = root.join("Stuff");
    std::fs::create_dir_all(top.join("sub").join("deeper")).expect("mkdir");
    std::fs::create_dir_all(top.join("empty")).expect("mkdir");
    std::fs::write(top.join("a.txt"), b"hello archive").expect("write");
    std::fs::write(top.join("sub").join("big.bin"), (0..200_000u32).flat_map(|i| (i % 251).to_le_bytes()).collect::<Vec<u8>>()).expect("write");
    std::fs::write(top.join("sub").join("deeper").join("zero.txt"), b"").expect("write");
    let old = UNIX_EPOCH + Duration::from_secs(1_500_000_000);
    File::options().write(true).open(top.join("a.txt")).expect("open").set_modified(old).expect("time");
    top
}

/// Every file and folder under `dir` as (path inside, contents; None for folders), sorted.
pub(crate) fn tree(dir: &Path) -> Vec<(String, Option<Vec<u8>>)> {
    let mut out = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).expect("read dir") {
            let p = e.expect("entry").path();
            let rel = s(p.strip_prefix(dir).expect("inside"));
            if p.is_dir() {
                out.push((rel, None));
                todo.push(p);
            } else {
                out.push((rel, Some(std::fs::read(&p).expect("read"))));
            }
        }
    }
    out.sort();
    out
}

fn modified(p: &Path) -> u64 {
    std::fs::metadata(p).expect("meta").modified().expect("time").duration_since(UNIX_EPOCH).expect("after 1970").as_secs()
}

#[test]
fn archive_pack_and_unpack_round_trip() {
    let dir = scratch("roundtrip");
    let top = make_tree(&dir);
    let never = AtomicBool::new(false);
    for format in [Format::Zip, Format::SevenZ] {
        let plan = plan_pack(&[s(&top)], &never).expect("plan").expect("not stopped");
        assert_eq!(plan.total, 13 + 800_000);
        let out = dir.join(format!("Stuff{}", format.ext()));
        pack(&plan, &s(&out), format).expect("pack");
        // Nothing is replaced: packing to the same name again fails, and leaves the archive.
        assert!(pack(&plan, &s(&out), format).is_err());
        assert!(out.is_file());
        // Glint reads it like any other.
        assert_eq!(names(&read(&s(&out), "Stuff", "")), ["a.txt", "empty\\", "sub\\"]);
        let back = dir.join(format!("back{}", format.ext().replace('.', "-")));
        std::fs::create_dir_all(&back).expect("mkdir");
        let mut made = Vec::new();
        extract_all(&s(&out), &s(&back), &mut made).expect("extract");
        assert_eq!(made, [s(&back.join("Stuff"))]);
        assert_eq!(tree(&back.join("Stuff")), tree(&top), "{format:?}");
        // The file's date came along (a zip keeps it to two seconds).
        assert!(modified(&back.join("Stuff").join("a.txt")).abs_diff(1_500_000_000) <= 2, "{format:?}");
    }
}

#[test]
fn names_ending_in_a_dot_or_space_are_packed() {
    let dir = scratch("odd-names");
    let top = dir.join("odd ");
    let verbatim = |p: &Path| PathBuf::from(format!("\\\\?\\{}", p.display()));
    std::fs::create_dir_all(verbatim(&top)).expect("mkdir");
    std::fs::write(verbatim(&top.join("notes.")), b"dot").expect("write");
    std::fs::write(verbatim(&dir.join("alone.")), b"alone").expect("write");
    let never = AtomicBool::new(false);
    for format in [Format::Zip, Format::SevenZ] {
        let plan = plan_pack(&[s(&top), s(&dir.join("alone."))], &never).expect("plan").expect("not stopped");
        let out = dir.join(format!("odd{}", format.ext()));
        pack(&plan, &s(&out), format).unwrap_or_else(|e| panic!("{format:?}: {e}"));
        assert!(std::fs::metadata(&out).expect("made").len() > 0);
        let _ = std::fs::remove_file(&out);
    }
}

#[test]
fn archive_names_are_numbered_never_replaced() {
    let dir = scratch("numbered");
    let top = make_tree(&dir);
    std::fs::write(dir.join("note.txt"), b"one").expect("write");
    let never = AtomicBool::new(false);
    let plan = plan_pack(&[s(&top), s(&dir.join("note.txt"))], &never).expect("plan").expect("not stopped");
    let zip = dir.join("x.zip");
    pack(&plan, &s(&zip), Format::Zip).expect("pack");
    let out = dir.join("out");
    std::fs::create_dir_all(&out).expect("mkdir");
    std::fs::write(out.join("note.txt"), b"already here").expect("write");
    for _ in 0..2 {
        extract_all(&s(&zip), &s(&out), &mut Vec::new()).expect("extract");
    }
    assert_eq!(std::fs::read(out.join("note.txt")).expect("read"), b"already here", "not replaced");
    assert_eq!(std::fs::read(out.join("note (2).txt")).expect("read"), b"one");
    assert_eq!(std::fs::read(out.join("note (3).txt")).expect("read"), b"one");
    assert!(out.join("Stuff").join("sub").join("big.bin").is_file() && out.join("Stuff (2)").join("a.txt").is_file());

    // Two items of the same name (from different folders) both go in.
    std::fs::create_dir_all(dir.join("other")).expect("mkdir");
    std::fs::write(dir.join("other").join("note.txt"), b"two").expect("write");
    let plan = plan_pack(&[s(&dir.join("note.txt")), s(&dir.join("other").join("note.txt"))], &never).expect("plan").expect("not stopped");
    let names: Vec<&str> = plan.items.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["note.txt", "note (2).txt"]);

    let taken = |n: &str| ["Photos", "Photos (2)"].contains(&n);
    assert_eq!(extract_folder_name("Photos.zip", taken), "Photos (3)");
    assert_eq!(extract_folder_name("my.backup.7Z", |_| false), "my.backup");
    assert_eq!(extract_folder_name("game.part1.rar", |_| false), "game");
    assert_eq!(extract_folder_name("Game.PART03.RAR", |_| false), "Game");
    assert_eq!(extract_folder_name("my.party.rar", |_| false), "my.party");
    assert_eq!(extract_folder_name("x.part2.zip", |_| false), "x.part2");
    assert_eq!(extract_folder_name("Holiday.7z.001", |_| false), "Holiday");
    assert_eq!(extract_folder_name("Holiday.zip.003", |_| false), "Holiday");
    assert_eq!(extract_folder_name(".zip", |_| false), ".zip");
    assert_eq!(free_name("a.tar.gz", false, |n| n == "a.tar.gz"), "a.tar (2).gz");
    assert_eq!(free_name("v1.2", true, |n| n == "v1.2"), "v1.2 (2)");
    assert_eq!(pack_name(&[s(&dir.join("note.txt"))]), "note");
    assert_eq!(pack_name(&[s(&top)]), "Stuff");
    assert_eq!(pack_name(&[s(&top), s(&dir.join("note.txt"))]), "numbered");
    assert_eq!(pack_name(&["C:\\a.txt".to_string(), "C:\\b.txt".to_string()]), "Archive");
}

#[test]
fn archive_a_cancelled_pack_leaves_nothing() {
    let dir = scratch("cancel");
    let top = make_tree(&dir);
    let never = AtomicBool::new(false);
    let plan = plan_pack(&[s(&top)], &never).expect("plan").expect("not stopped");
    let stop = AtomicBool::new(true);
    assert!(plan_pack(&[s(&top)], &stop).expect("plan").is_none(), "stopped while looking");
    let label = "archive test: cancelled pack".to_string();
    let ticket = crate::fileops::copyqueue::Ticket::join(label.clone());
    assert!(ticket.wait_turn());
    let id = crate::fileops::copyqueue::shown().into_iter().find(|t| t.label == label).expect("listed").id;
    crate::fileops::copyqueue::cancel(id);
    for format in [Format::Zip, Format::SevenZ] {
        let out = dir.join(format!("gone{}", format.ext()));
        assert_eq!(pack(&plan, &s(&out), format).expect_err("cancelled"), CANCELLED);
        assert!(!out.exists(), "the half-made file is removed");
    }
    drop(ticket);
}

#[test]
fn archive_temp_dir() {
    let dir = scratch("temp");
    let p = dir.join("t.zip");
    make_zip(&p);
    let t = temp_dir_for(&s(&p)).expect("temp");
    assert!(Path::new(&t).is_dir());
    // Each take-out gets a new, empty folder, next to the earlier ones.
    std::fs::write(Path::new(&t).join("a.txt"), b"a").expect("write");
    let again = temp_dir_for(&s(&p)).expect("again");
    assert_ne!(t, again);
    assert_eq!(Path::new(&t).parent(), Path::new(&again).parent());
    assert!(std::fs::read_dir(&again).expect("list").next().is_none());
    assert!(t.contains("Glint\\archives\\"));
}

// ---------------------------------------------------------------- awkward archives

/// A fresh folder for one test under the temporary folder (with the process id in its name),
/// removed again at the end.
pub(crate) struct Scratch(pub(crate) PathBuf);

impl Scratch {
    pub(crate) fn new(name: &str) -> Scratch {
        clear_old_runs();
        let dir = std::env::temp_dir().join(format!("glint-archive-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        Scratch(dir)
    }

    pub(crate) fn join(&self, part: &str) -> PathBuf {
        self.0.join(part)
    }

    /// A new, empty folder in it.
    pub(crate) fn dir(&self, part: &str) -> PathBuf {
        let dir = self.0.join(part);
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A zip of these entries, named exactly so (a name ending in `/` or `\` is a folder).
pub(crate) fn zip_with(path: &Path, entries: &[(&str, &[u8])]) {
    use zip::write::SimpleFileOptions;
    let mut w = zip::ZipWriter::new(File::create(path).expect("create"));
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, data) in entries {
        if name.ends_with(['/', '\\']) {
            w.add_directory(*name, opts).expect("dir");
        } else {
            w.start_file(*name, opts).expect("start");
            w.write_all(data).expect("write");
        }
    }
    w.finish().expect("finish");
}

/// A 7z of these entries, named exactly so (a name ending in `/` is a folder), each file
/// packed on its own.
fn seven_with(path: &Path, entries: &[(&str, &[u8])]) {
    use sevenz_rust2::{ArchiveEntry, ArchiveWriter};
    let mut w = ArchiveWriter::create(path).expect("create");
    for (name, data) in entries {
        match name.strip_suffix('/') {
            Some(dir) => {
                w.push_archive_entry::<&[u8]>(ArchiveEntry::new_directory(dir), None).expect("dir");
            }
            None => {
                w.push_archive_entry(ArchiveEntry::new_file(name), Some(*data)).expect("file");
            }
        }
    }
    w.finish().expect("finish");
}

/// Either kind of archive of these entries.
pub(crate) fn archive_with(path: &Path, entries: &[(&str, &[u8])]) {
    match kind_of(&s(path)) {
        Some(Kind::Zip) => zip_with(path, entries),
        _ => seven_with(path, entries),
    }
}

/// Replaces every `from` in the file with `to` (as long), as a hex editor would.
pub(crate) fn patch(path: &Path, from: &[u8], to: &[u8]) {
    assert_eq!(from.len(), to.len());
    let mut bytes = std::fs::read(path).expect("read");
    let mut i = 0;
    let mut patched = 0;
    while i + from.len() <= bytes.len() {
        if &bytes[i..i + from.len()] == from {
            bytes[i..i + from.len()].copy_from_slice(to);
            patched += 1;
        }
        i += 1;
    }
    assert!(patched > 0, "nothing to patch");
    std::fs::write(path, bytes).expect("write");
}

/// What `tree` should find: (path inside, contents; None for folders), sorted.
pub(crate) fn expected(items: &[(&str, Option<&[u8]>)]) -> Vec<(String, Option<Vec<u8>>)> {
    let mut v: Vec<(String, Option<Vec<u8>>)> = items.iter().map(|(p, d)| (p.to_string(), d.map(<[u8]>::to_vec))).collect();
    v.sort();
    v
}

pub(crate) fn names_in(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).expect("list").map(|e| e.expect("entry").file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

#[test]
fn a_zip_named_with_backslashes_opens_like_one_named_with_slashes() {
    // Old Windows zip tools wrote `\` between folders, and folders as "docs\empty\".
    let t = Scratch::new("backslash");
    let zip = t.join("old.zip");
    zip_with(&zip, &[("docs\\a.txt", b"a"), ("docs\\sub\\b.txt", b"bb"), ("docs\\empty\\", b""), ("top.txt", b"top")]);
    let z = s(&zip);
    assert_eq!(names(&read(&z, "", "")), ["docs\\", "top.txt"]);
    assert_eq!(names(&read(&z, "docs", "")), ["a.txt", "empty\\", "sub\\"]);
    let empty = read(&z, "docs\\empty", "");
    assert!(empty.error.is_none() && empty.entries.is_empty(), "{:?}", empty.error);
    let out = t.dir("out");
    extract_all(&z, &s(&out), &mut Vec::new()).expect("extract");
    let want = expected(&[
        ("docs", None),
        ("docs\\a.txt", Some(b"a")),
        ("docs\\empty", None),
        ("docs\\sub", None),
        ("docs\\sub\\b.txt", Some(b"bb")),
        ("top.txt", Some(b"top")),
    ]);
    assert_eq!(tree(&out), want);
}

#[test]
fn names_that_climb_out_or_point_elsewhere_never_land_outside() {
    let t = Scratch::new("slip");
    let tricks: &[(&str, &[u8])] = &[
        ("../up1.txt", b"x"),
        ("..\\up2.txt", b"x"),
        ("a/../../up3.txt", b"x"),
        ("a\\..\\..\\up4.txt", b"x"),
        ("/abs.txt", b"1"),
        ("\\\\server\\share\\unc.txt", b"2"),
        ("C:\\Windows\\drive.txt", b"3"),
        ("D:rel.txt", b"4"),
        ("\\\\?\\C:\\long.txt", b"5"),
        ("./dot.txt", b"6"),
        ("x/./y.txt", b"7"),
        ("ads.txt::$DATA", b"8"),
    ];
    // What stays: every name inside the folder it's taken out to.
    let want = expected(&[
        ("abs.txt", Some(b"1")),
        ("server", None),
        ("server\\share", None),
        ("server\\share\\unc.txt", Some(b"2")),
        ("C_", None),
        ("C_\\Windows", None),
        ("C_\\Windows\\drive.txt", Some(b"3")),
        ("D_rel.txt", Some(b"4")),
        ("_", None),
        ("_\\C_", None),
        ("_\\C_\\long.txt", Some(b"5")),
        ("dot.txt", Some(b"6")),
        ("x", None),
        ("x\\y.txt", Some(b"7")),
        ("ads.txt__$DATA", Some(b"8")),
    ]);
    for ext in [".zip", ".7z"] {
        let archive = t.join(&format!("tricks{ext}"));
        archive_with(&archive, tricks);
        let a = s(&archive);
        assert!(read(&a, "", "").entries.iter().all(|e| e.name != "..".into() && !e.name.contains(['/', '\\', ':'])), "{ext}");
        // Extract here, and everything taken out at once (open, copy or drag).
        let here = t.dir(&format!("here{ext}"));
        let dest = here.join("dest");
        std::fs::create_dir(&dest).expect("mkdir");
        extract_all(&a, &s(&dest), &mut Vec::new()).expect("extract here");
        assert_eq!(tree(&dest), want, "{ext}");
        assert_eq!(names_in(&here), ["dest"], "nothing beside it ({ext})");
        let taken = t.dir(&format!("taken{ext}"));
        let dest = taken.join("dest");
        std::fs::create_dir(&dest).expect("mkdir");
        extract(&a, &[String::new()], &s(&dest)).expect("take out");
        assert_eq!(tree(&dest), want, "{ext}");
        assert_eq!(names_in(&taken), ["dest"], "nothing beside it ({ext})");
    }
    // Nothing climbed up to the test's own folder either.
    assert_eq!(names_in(&t.0), ["here.7z", "here.zip", "taken.7z", "taken.zip", "tricks.7z", "tricks.zip"]);
}

#[test]
fn names_ending_in_dots_or_spaces_are_named_as_windows_writes_them() {
    // A Mac or Linux zip can have "more " or "docs." for a folder: Windows drops the dots and
    // spaces at the end of a name, so the list shows (and opens) it as it will be written.
    let t = Scratch::new("trailing");
    let zip = t.join("odd.zip");
    zip_with(&zip, &[("report.txt ", b"space"), ("docs./a.txt", b"a"), ("more /b.txt", b"b"), ("vol. 2 . . /c.txt", b"c")]);
    let z = s(&zip);
    assert_eq!(names(&read(&z, "", "")), ["docs\\", "more\\", "report.txt", "vol. 2\\"]);
    assert_eq!(names(&read(&z, "docs", "")), ["a.txt"]);
    assert_eq!(names(&read(&z, "more", "")), ["b.txt"]);
    let out = t.dir("out");
    extract_all(&z, &s(&out), &mut Vec::new()).expect("extract");
    let want = expected(&[
        ("docs", None),
        ("docs\\a.txt", Some(b"a")),
        ("more", None),
        ("more\\b.txt", Some(b"b")),
        ("report.txt", Some(b"space")),
        ("vol. 2", None),
        ("vol. 2\\c.txt", Some(b"c")),
    ]);
    assert_eq!(tree(&out), want);
    // A name that is nothing but dots and spaces can't be written at all: it's left out, like "..".
    assert_eq!(clean_name("x/.../y.txt"), None);
    assert_eq!(clean_name(".. /z.txt"), None);
    assert_eq!(clean_name(". ."), None);
    assert_eq!(clean_name("a. b").as_deref(), Some("a. b"));
}

#[test]
fn the_same_name_twice_shows_twice_and_each_comes_out_with_its_own_data() {
    // One name three times (added again and again), and names that differ only in capitals
    // (from a Linux zip): Windows keeps one of each name, so the later ones are numbered, in the
    // list and wherever they're taken out to, each with its own data.
    let t = Scratch::new("twice");
    let dup = t.join("dup.zip");
    zip_with(&dup, &[("a.txt", b"one"), ("b.txt", b"two!"), ("c.txt", b"three"), ("A.TXT", b"CAPS"), ("a (2).txt", b"really (2)"), ("docs/Same.txt", b"first"), ("docs/same.TXT", b"second!")]);
    patch(&dup, b"b.txt", b"a.txt");
    patch(&dup, b"c.txt", b"a.txt");
    let seven = t.join("dup.7z");
    seven_with(&seven, &[("a.txt", b"one"), ("a.txt", b"two!"), ("a.txt", b"three"), ("A.TXT", b"CAPS"), ("a (2).txt", b"really (2)"), ("docs/Same.txt", b"first"), ("docs/same.TXT", b"second!")]);
    // The first keeps its name; the others take the next numbers free, never one the archive
    // already uses ("a (2).txt" is a real one here).
    let want: &[(&str, &[u8])] = &[
        ("a.txt", b"one"),
        ("a (3).txt", b"two!"),
        ("a (4).txt", b"three"),
        ("A (5).TXT", b"CAPS"),
        ("a (2).txt", b"really (2)"),
        ("docs\\Same.txt", b"first"),
        ("docs\\same (2).TXT", b"second!"),
    ];
    for archive in [&dup, &seven] {
        let a = s(archive);
        let mut listed: Vec<(String, u64)> = read(&a, "", "").entries.iter().map(|e| (e.name.to_string(), e.size)).collect();
        listed.sort();
        let mut top: Vec<(String, u64)> = want.iter().filter(|(p, _)| !p.contains('\\')).map(|(p, d)| (p.to_string(), d.len() as u64)).chain([("docs".to_string(), 0)]).collect();
        top.sort();
        assert_eq!(listed, top, "{a}");
        assert_eq!(names(&read(&a, "docs", "")), ["Same.txt", "same (2).TXT"], "{a}");
        // Each one taken out on its own (open, copy, drag) brings its own data.
        for (i, (path, data)) in want.iter().enumerate() {
            let taken = t.dir(&format!("one-{}-{i}", folder::file_name(&a)));
            let tops = extract(&a, &[path.to_string()], &s(&taken)).expect("take out");
            assert_eq!(tops, [s(&taken.join(folder::file_name(path)))], "{a} {path}");
            assert_eq!(std::fs::read(&tops[0]).expect("read"), *data, "{a} {path}");
        }
        // All of them at once, to one folder: none is written over another.
        let together = t.dir(&format!("together-{}", folder::file_name(&a)));
        let all: Vec<String> = want.iter().map(|(p, _)| p.to_string()).collect();
        extract(&a, &all, &s(&together)).expect("take out all");
        assert_eq!(names_in(&together).len(), want.len(), "{a}");
        assert_eq!(unpack_size(&a, &all), Ok(want.iter().map(|(_, d)| d.len() as u64).sum()), "{a}");
        // Extract here: every one, as listed.
        let here = t.dir(&format!("here-{}", folder::file_name(&a)));
        extract_all(&a, &s(&here), &mut Vec::new()).expect("extract here");
        let mut expect: Vec<(String, Option<Vec<u8>>)> = want.iter().map(|(p, d)| (p.to_string(), Some(d.to_vec()))).chain([("docs".to_string(), None)]).collect();
        expect.sort();
        assert_eq!(tree(&here), expect, "{a}");
        // Taking one out where its name is already used is refused: what's there stays.
        let busy = t.dir(&format!("busy-{}", folder::file_name(&a)));
        std::fs::write(busy.join("a (3).txt"), b"mine").expect("write");
        assert!(extract(&a, &["a (3).txt".to_string()], &s(&busy)).is_err(), "{a}");
        assert_eq!(std::fs::read(busy.join("a (3).txt")).expect("read"), b"mine", "{a}");
    }
}

#[test]
fn the_same_name_twice_in_a_streamed_or_stored_zip_comes_out_too() {
    // A zip written as a stream keeps its sizes after the data, not in the entry's header; and
    // one stored without packing. The second of a name is read from where its header is.
    let t = Scratch::new("twicestream");
    for (name, method) in [("stream.zip", zip::CompressionMethod::Deflated), ("stored.zip", zip::CompressionMethod::Stored)] {
        let mut w = zip::ZipWriter::new_stream(Vec::new());
        let opts = zip::write::SimpleFileOptions::default().compression_method(method);
        for (n, data) in [("x.txt", &b"first one"[..]), ("y.txt", &b"second, longer one"[..])] {
            w.start_file(n, opts).expect("start");
            w.write_all(data).expect("write");
        }
        let path = t.join(name);
        std::fs::write(&path, w.finish().expect("finish").into_inner()).expect("write");
        patch(&path, b"y.txt", b"x.txt");
        let a = s(&path);
        assert_eq!(names(&read(&a, "", "")), ["x (2).txt", "x.txt"], "{name}");
        let out = t.dir(&format!("out-{name}"));
        extract(&a, &["x.txt".to_string(), "x (2).txt".to_string()], &s(&out)).expect("take out");
        assert_eq!(tree(&out), expected(&[("x (2).txt", Some(b"second, longer one")), ("x.txt", Some(b"first one"))]), "{name}");
    }
}

/// A 7-Zip "-mm=LZMA" zip of a.txt (see every_packing_method_comes_out).
const LZMA_ZIP: &[u8] = &[
    0x50, 0x4b, 0x03, 0x04, 0x3f, 0x00, 0x02, 0x00, 0x0e, 0x00, 0x9b, 0x62, 0x7b, 0x5d, 0xdb, 0xdd, 0x1a, 0x76, 0x40, 0x00, 0x00, 0x00, 0x0c, 0x03, 0x00, 0x00, 0x05, 0x00, 0x00, 0x00, 0x61, 0x2e,
    0x74, 0x78, 0x74, 0x17, 0x01, 0x05, 0x00, 0x5d, 0x00, 0x10, 0x00, 0x00, 0x00, 0x38, 0x18, 0x48, 0x99, 0xcd, 0x5c, 0x1c, 0x25, 0x4c, 0xde, 0x39, 0xaa, 0x55, 0x76, 0x36, 0x40, 0x37, 0x41, 0x1d,
    0x7a, 0x17, 0xd8, 0x28, 0x05, 0x34, 0xd5, 0x36, 0x4a, 0x77, 0xc2, 0x49, 0x93, 0x81, 0xe4, 0x97, 0x88, 0x0b, 0x35, 0xc6, 0x73, 0xef, 0xc7, 0xee, 0x1a, 0xfc, 0x97, 0x82, 0x75, 0x2d, 0xfe, 0xfb,
    0x96, 0x9f, 0x00, 0x50, 0x4b, 0x01, 0x02, 0x3f, 0x03, 0x3f, 0x00, 0x02, 0x00, 0x0e, 0x00, 0x9b, 0x62, 0x7b, 0x5d, 0xdb, 0xdd, 0x1a, 0x76, 0x40, 0x00, 0x00, 0x00, 0x0c, 0x03, 0x00, 0x00, 0x05,
    0x00, 0x24, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x20, 0x80, 0xa4, 0x81, 0x00, 0x00, 0x00, 0x00, 0x61, 0x2e, 0x74, 0x78, 0x74, 0x0a, 0x00, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00,
    0x18, 0x00, 0x3c, 0x3a, 0xba, 0xbe, 0x69, 0x7e, 0xdd, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x50, 0x4b, 0x05, 0x06, 0x00, 0x00,
    0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x57, 0x00, 0x00, 0x00, 0x63, 0x00, 0x00, 0x00, 0x00, 0x00,
];

#[test]
fn every_packing_method_comes_out() {
    // Zips packed with BZip2, LZMA, XZ, Zstandard or PPMd (7-Zip and WinRAR can make all of
    // them), opened and taken out, both from the list and from each one's own header.
    let t = Scratch::new("methods");
    let data = b"some text to pack, again and again. ".repeat(500);
    for (name, method) in [
        ("bzip2.zip", zip::CompressionMethod::Bzip2),
        ("xz.zip", zip::CompressionMethod::Xz),
        ("zstd.zip", zip::CompressionMethod::Zstd),
        ("ppmd.zip", zip::CompressionMethod::Ppmd),
        ("stream-zstd.zip", zip::CompressionMethod::Zstd),
    ] {
        let opts = zip::write::SimpleFileOptions::default().compression_method(method);
        let bytes = if name.starts_with("stream") {
            let mut w = zip::ZipWriter::new_stream(Vec::new());
            w.start_file("a.txt", opts).expect("start");
            w.write_all(&data).expect("write");
            w.finish().expect("finish").into_inner()
        } else {
            let mut w = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
            w.start_file("a.txt", opts).expect("start");
            w.write_all(&data).expect("write");
            w.finish().expect("finish").into_inner()
        };
        let path = t.join(name);
        std::fs::write(&path, bytes).expect("write");
        let a = s(&path);
        assert_eq!(names(&read(&a, "", "")), ["a.txt"], "{name}");
        let out = t.dir(&format!("out-{name}"));
        extract_all(&a, &s(&out), &mut Vec::new()).expect(name);
        assert_eq!(std::fs::read(out.join("a.txt")).expect("read"), data, "{name}");
    }
    // LZMA as 7-Zip writes it (the crate can't pack LZMA): a 7-Zip "-mm=LZMA" zip of "a.txt".
    let path = t.join("lzma.zip");
    std::fs::write(&path, LZMA_ZIP).expect("write");
    let out = t.dir("out-lzma");
    extract_all(&s(&path), &s(&out), &mut Vec::new()).expect("lzma");
    assert_eq!(std::fs::read(out.join("a.txt")).expect("read"), b"packed with LZMA, end marker and all.\r\n".repeat(20));
}

#[test]
fn a_file_named_like_a_folder_beside_it_gets_its_own_name() {
    // A zip can hold a file "docs" and a folder "docs": on disk they can't both be "docs".
    let t = Scratch::new("filefolder");
    let zip = t.join("both.zip");
    zip_with(&zip, &[("docs", b"a file"), ("docs/in.txt", b"inside")]);
    let z = s(&zip);
    assert_eq!(names(&read(&z, "", "")), ["docs (2)", "docs\\"]);
    let here = t.dir("here");
    extract_all(&z, &s(&here), &mut Vec::new()).expect("extract");
    assert_eq!(tree(&here), expected(&[("docs", None), ("docs (2)", Some(b"a file")), ("docs\\in.txt", Some(b"inside"))]));
}

/// A zip of these entries, as bytes (to go inside another one).
pub(crate) fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
    use zip::write::SimpleFileOptions;
    let mut w = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, data) in entries {
        w.start_file(*name, opts).expect("start");
        w.write_all(data).expect("write");
    }
    w.finish().expect("finish").into_inner()
}

/// outer.zip > sub > mid.zip > level2 > deep.zip > deep.txt (names with # and, where the disk
/// takes them, emoji): (the outer zip, the mid and deep zips' names, the deep zip's bytes).
fn three_deep(t: &Scratch) -> (PathBuf, String, String, Vec<u8>) {
    let fancy = crate::search::odd_names_work(&t.0);
    let deep_name = if fancy { "deep \u{1f600} #3.zip" } else { "deep #3.zip" }.to_string();
    let mid_name = "mid #2.zip".to_string();
    let deep = zip_bytes(&[("deep.txt", b"at the bottom"), ("more/x.txt", b"x")]);
    let mid = zip_bytes(&[(&format!("level2/{deep_name}"), &deep), ("two.txt", b"two")]);
    let outer = t.join("outer #1.zip");
    zip_with(&outer, &[(&format!("sub/{mid_name}"), &mid), ("one.txt", b"one")]);
    (outer, mid_name, deep_name, deep)
}

#[test]
fn an_archive_inside_an_archive_is_read_at_its_path_there() {
    let t = Scratch::new("nested");
    let (outer, mid, deep, deep_bytes) = three_deep(&t);
    let o = s(&outer);
    let deepest = format!("{o}\\sub\\{mid}\\level2\\{deep}");
    // Every level, by its whole path: the outer zip is the archive, the rest is inside it.
    assert_eq!(split(&deepest), Some((o.clone(), format!("sub\\{mid}\\level2\\{deep}"))));
    assert_eq!(names(&folder::read(&deepest)), ["deep.txt", "more\\"]);
    assert_eq!(names(&folder::read(&format!("{deepest}\\MORE"))), ["x.txt"]);
    assert_eq!(folder::read(&deepest).path, deepest);
    // Up from each level, and what's there.
    let mut at = format!("{deepest}\\more");
    let mut seen = Vec::new();
    while at != s(&t.0) {
        let listed = folder::read(&at);
        assert_eq!(listed.error, None, "{at}");
        seen.push(names(&listed));
        at = folder::parent(&at).expect("a parent");
    }
    let want: Vec<Vec<String>> = vec![
        vec!["x.txt".into()],
        vec!["deep.txt".into(), "more\\".into()],
        vec![deep.clone()],
        vec!["level2\\".into(), "two.txt".into()],
        vec![mid.clone()],
        vec!["one.txt".into(), "sub\\".into()],
    ];
    assert_eq!(seen, want);
    // Up from the top of the outer zip is the folder the zip is in.
    assert_eq!(folder::parent(&o), Some(s(&t.0)));
    // A file in the deepest one is a file, not a folder.
    assert_eq!(folder::read(&format!("{deepest}\\deep.txt")).error.as_deref(), Some(folder::NOT_A_FOLDER));
    assert_eq!(folder::read(&format!("{o}\\sub\\{mid}\\two.txt")).error.as_deref(), Some(folder::NOT_A_FOLDER));
    // Taking things out of the deepest one: a file, a folder, and the deep zip itself whole.
    let out = t.dir("out");
    let tops = extract(&o, &[format!("sub\\{mid}\\level2\\{deep}\\deep.txt"), format!("sub\\{mid}\\level2\\{deep}\\more")], &s(&out)).expect("take out");
    assert_eq!(tops, [s(&out.join("deep.txt")), s(&out.join("more"))]);
    assert_eq!(std::fs::read(out.join("deep.txt")).expect("read"), b"at the bottom");
    assert_eq!(std::fs::read(out.join("more").join("x.txt")).expect("read"), b"x");
    let whole = t.dir("whole");
    extract(&o, &[format!("sub\\{mid}\\level2\\{deep}")], &s(&whole)).expect("take out the zip");
    assert_eq!(std::fs::read(whole.join(&deep)).expect("read"), deep_bytes);
    assert_eq!(unpack_size(&o, &[format!("sub\\{mid}\\level2\\{deep}\\deep.txt")]), Ok(13));
    // Read again (as Back and Forward do): the copy taken out the first time is used.
    assert_eq!(names(&folder::read(&deepest)), ["deep.txt", "more\\"]);
    // A name that only looks like an archive, and one that isn't there.
    assert!(folder::read(&format!("{o}\\sub\\nope.zip")).error.is_some());
    assert!(folder::read(&format!("{o}\\sub\\{mid}\\nope.7z\\x")).error.is_some());
}

#[test]
fn a_changed_outer_archive_shows_its_new_inner_archive() {
    let t = Scratch::new("nestedchange");
    let outer = t.join("o.zip");
    zip_with(&outer, &[("in.zip", &zip_bytes(&[("old.txt", b"old")]))]);
    let o = s(&outer);
    assert_eq!(names(&folder::read(&format!("{o}\\in.zip"))), ["old.txt"]);
    std::fs::remove_file(&outer).expect("remove");
    zip_with(&outer, &[("in.zip", &zip_bytes(&[("new.txt", b"newer")]))]);
    File::options().write(true).open(&outer).expect("open").set_modified(UNIX_EPOCH + Duration::from_secs(1_600_000_000)).expect("time");
    assert_eq!(names(&folder::read(&format!("{o}\\in.zip"))), ["new.txt"]);
}

#[test]
fn a_7z_inside_a_zip_inside_a_7z_opens_too() {
    let t = Scratch::new("nestedmix");
    let seven_inner = t.join("inner.7z");
    seven_with(&seven_inner, &[("x/y.txt", b"why")]);
    let zip = zip_bytes(&[("inner.7z", &std::fs::read(&seven_inner).expect("read"))]);
    let outer = t.join("outer.7z");
    seven_with(&outer, &[("dir/", b""), ("dir/mid.zip", &zip)]);
    let o = s(&outer);
    let at = format!("{o}\\dir\\mid.zip\\inner.7z\\x");
    assert_eq!(names(&folder::read(&at)), ["y.txt"]);
    let out = t.dir("out");
    extract(&o, &["dir\\mid.zip\\inner.7z\\x\\y.txt".to_string()], &s(&out)).expect("take out");
    assert_eq!(std::fs::read(out.join("y.txt")).expect("read"), b"why");
}

#[test]
fn the_7z_packer_is_sized_by_what_it_packs() {
    const K: u64 = 1024;
    const M: u64 = 1024 * K;
    // Small: the next power of two up, 64 KB at least, one packer and no thread pool.
    assert_eq!(lzma2_setup(0, 8, 8 << 20), (64 * 1024, 1));
    assert_eq!(lzma2_setup(1, 8, 8 << 20), (64 * 1024, 1));
    assert_eq!(lzma2_setup(64 * K, 8, 8 << 20), (64 * 1024, 1));
    assert_eq!(lzma2_setup(64 * K + 1, 8, 8 << 20), (128 * 1024, 1));
    assert_eq!(lzma2_setup(3 * M, 8, 8 << 20), (4 << 20, 1));
    assert_eq!(lzma2_setup(8 * M, 8, 8 << 20), (8 << 20, 1));
    // Big: level 6's own 8 MB at most, and a thread for each 8 MB piece, up to 8 (and the cores).
    assert_eq!(lzma2_setup(8 * M + 1, 8, 8 << 20), (8 << 20, 2));
    assert_eq!(lzma2_setup(20 * M, 8, 8 << 20), (8 << 20, 3));
    assert_eq!(lzma2_setup(64 * M, 8, 8 << 20), (8 << 20, 8));
    assert_eq!(lzma2_setup(64 * M, 32, 8 << 20), (8 << 20, 8));
    assert_eq!(lzma2_setup(u64::MAX, 8, 8 << 20), (8 << 20, 8));
    assert_eq!(lzma2_setup(64 * M, 4, 8 << 20), (8 << 20, 4));
    assert_eq!(lzma2_setup(64 * M, 2, 8 << 20), (8 << 20, 2));
    assert_eq!(lzma2_setup(64 * M, 1, 8 << 20), (8 << 20, 1));
    assert_eq!(lzma2_setup(64 * M, 0, 8 << 20), (8 << 20, 1));
    // One big file is more than 8 pieces: up to 16 threads, never more.
    assert_eq!(lzma2_setup(28_000 * M, 15, 8 << 20), (8 << 20, 15));
    assert_eq!(lzma2_setup(28_000 * M, 64, 8 << 20), (8 << 20, 16));

    // And it's what a packed 7z says it was packed with: one byte, an empty folder, a few KB.
    let t = Scratch::new("dict");
    std::fs::write(t.join("one.txt"), b"1").expect("write");
    let empty = t.dir("Empty");
    let small = t.dir("Small #1");
    std::fs::write(small.join("a.txt"), "words ".repeat(20_000)).expect("write");
    let never = AtomicBool::new(false);
    for (name, what, dict) in [("one", s(&t.join("one.txt")), Some(64 * 1024)), ("empty", s(&empty), None), ("small", s(&small), Some(128 * 1024))] {
        let plan = plan_pack(std::slice::from_ref(&what), &never).expect("plan").expect("not stopped");
        let out = t.join(&format!("{name}.7z"));
        pack(&plan, &s(&out), Format::SevenZ).expect("pack");
        let (a, _) = open_7z(&s(&out)).expect("open");
        let dicts: Vec<u32> = a.blocks.iter().flat_map(|b| &b.coders).map(|c| lzma2_dict(c.properties())).collect();
        assert_eq!(dicts, dict.into_iter().collect::<Vec<u32>>(), "{name}");
        let back = t.dir(&format!("back-{name}"));
        extract_all(&s(&out), &s(&back), &mut Vec::new()).expect("extract");
        if name == "one" {
            assert_eq!(tree(&back), expected(&[("one.txt", Some(b"1"))]));
        } else {
            assert_eq!(tree(&back.join(folder::file_name(&what))), tree(Path::new(&what)), "{name}");
        }
    }
}

/// The dictionary size an LZMA2 coder's one property byte gives.
fn lzma2_dict(props: &[u8]) -> u32 {
    let p = u32::from(props[0]);
    (2 | (p & 1)) << (p / 2 + 11)
}

#[test]
fn folders_named_alike_but_for_capitals_are_one_folder() {
    let t = Scratch::new("capitals");
    let zip = t.join("caps.zip");
    zip_with(&zip, &[("Docs/a.txt", b"a"), ("DOCS/b.txt", b"b"), ("docs/Sub/c.txt", b"c"), ("docs/SUB/d.txt", b"d")]);
    let z = s(&zip);
    assert_eq!(names(&read(&z, "", "")), ["Docs\\"]);
    assert_eq!(names(&read(&z, "dOcS", "")), ["Sub\\", "a.txt", "b.txt"]);
    assert_eq!(names(&read(&z, "DOCS\\sub", "")), ["c.txt", "d.txt"]);
    let want = expected(&[
        ("Docs", None),
        ("Docs\\Sub", None),
        ("Docs\\Sub\\c.txt", Some(b"c")),
        ("Docs\\Sub\\d.txt", Some(b"d")),
        ("Docs\\a.txt", Some(b"a")),
        ("Docs\\b.txt", Some(b"b")),
    ]);
    let taken = t.dir("taken");
    assert_eq!(extract(&z, &["docs".to_string()], &s(&taken)), Ok(vec![s(&taken.join("Docs"))]));
    assert_eq!(tree(&taken), want);
    let here = t.dir("here");
    let mut made = Vec::new();
    extract_all(&z, &s(&here), &mut made).expect("extract here");
    assert_eq!(made, [s(&here.join("Docs"))]);
    assert_eq!(tree(&here), want);
}

#[test]
fn empty_archives_open_as_empty_folders() {
    let t = Scratch::new("emptyarch");
    for ext in [".zip", ".7z"] {
        let archive = t.join(&format!("nothing{ext}"));
        archive_with(&archive, &[]);
        let a = s(&archive);
        let root = read(&a, "", "");
        assert_eq!((root.error.as_deref(), root.entries.len()), (None, 0), "{ext}");
        let out = t.dir(&format!("out{ext}"));
        let mut made = Vec::new();
        assert_eq!(extract_all(&a, &s(&out), &mut made), Ok(()), "{ext}");
        assert!(made.is_empty() && names_in(&out).is_empty(), "{ext}");
        // Only an empty folder and an empty file: both come out.
        let hollow = t.join(&format!("hollow{ext}"));
        archive_with(&hollow, &[("empty/", b""), ("zero.txt", b"")]);
        let out = t.dir(&format!("hollow-out{ext}"));
        let mut made = Vec::new();
        extract_all(&s(&hollow), &s(&out), &mut made).expect("extract");
        assert_eq!(tree(&out), expected(&[("empty", None), ("zero.txt", Some(b""))]), "{ext}");
        assert_eq!(made.len(), 2, "{ext}");
    }
    // A file of no bytes at all isn't an archive: said in words, for both kinds.
    for name in ["blank.zip", "blank.7z"] {
        let p = t.join(name);
        std::fs::write(&p, b"").expect("write");
        let error = read(&s(&p), "", "").error.expect("an error");
        assert!(error.contains("damaged"), "{name}: {error}");
    }
}

#[test]
fn a_damaged_file_stops_extract_here_without_a_half_written_one() {
    let t = Scratch::new("midbad");
    // Big enough that its packed data is long, and doesn't pack to nothing.
    let noise: Vec<u8> = (0..300_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
    let zip = t.join("bad.zip");
    zip_with(&zip, &[("good.txt", b"good"), ("bad.bin", &noise), ("after.txt", b"after")]);
    let mut bytes = std::fs::read(&zip).expect("read");
    let header = bytes.windows(4).enumerate().filter(|(_, w)| *w == b"PK\x03\x04").map(|(i, _)| i).nth(1).expect("second header");
    let name_len = u16::from_le_bytes([bytes[header + 26], bytes[header + 27]]) as usize;
    let extra_len = u16::from_le_bytes([bytes[header + 28], bytes[header + 29]]) as usize;
    let data = header + 30 + name_len + extra_len;
    for b in &mut bytes[data + 5_000..data + 5_064] {
        *b ^= 0x5A;
    }
    std::fs::write(&zip, bytes).expect("write");
    let out = t.dir("out");
    let mut made = Vec::new();
    let err = extract_all(&s(&zip), &s(&out), &mut made).expect_err("damaged");
    assert!(err.contains("bad.bin"), "{err}");
    // What came before is whole; the damaged one isn't left half-written; nothing after it.
    assert_eq!(tree(&out), expected(&[("good.txt", Some(b"good"))]));
    assert_eq!(made.len(), 3, "every top item is known, to be cleaned up");
}

#[test]
fn one_locked_entry_stops_extract_here_before_anything_is_written() {
    let t = Scratch::new("onelocked");
    let zip = t.join("half.zip");
    zip_with(&zip, &[("plain.txt", b"plain"), ("secret.txt", b"secret")]);
    // Marks only secret.txt as needing a password (bit 0 of its flags, in both of its headers).
    let mut bytes = std::fs::read(&zip).expect("read");
    for i in 0..bytes.len().saturating_sub(50) {
        let name_at = match &bytes[i..i + 4] {
            b"PK\x03\x04" => i + 30,
            b"PK\x01\x02" => i + 46,
            _ => continue,
        };
        if bytes[name_at..].starts_with(b"secret.txt") {
            let flags = if bytes[i + 2] == 3 { i + 6 } else { i + 8 };
            bytes[flags] |= 1;
        }
    }
    std::fs::write(&zip, bytes).expect("write");
    let z = s(&zip);
    assert_eq!(names(&read(&z, "", "")), ["plain.txt", "secret.txt"]);
    let taken = t.dir("taken");
    extract(&z, &["plain.txt".to_string()], &s(&taken)).expect("the other one comes out");
    assert_eq!(std::fs::read(taken.join("plain.txt")).expect("read"), b"plain");
    let err = extract(&z, &["secret.txt".to_string()], &s(&taken)).expect_err("locked");
    assert!(err.contains("password"), "{err}");
    let here = t.dir("here");
    let err = extract_all(&z, &s(&here), &mut Vec::new()).expect_err("locked");
    assert!(err.contains("password"), "{err}");
    assert!(names_in(&here).is_empty(), "nothing written");
}

#[test]
fn taking_thousands_of_items_out_at_once_stays_quick() {
    // Every file of a big zip folder selected and dragged or copied out: each one asked for
    // mustn't mean a pass through the whole archive (that held the window for minutes).
    let t = Scratch::new("thousands");
    let mut w = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for i in 0..10_000 {
        w.start_file(format!("many/file {i:05}.txt"), opts).expect("start");
        w.write_all(i.to_string().as_bytes()).expect("write");
    }
    let zip = t.join("many.zip");
    std::fs::write(&zip, w.finish().expect("finish").into_inner()).expect("write");
    let z = s(&zip);
    let wanted: Vec<String> = (0..3_000).map(|i| format!("many\\file {i:05}.txt")).collect();
    let started = Instant::now();
    let bytes: u64 = (0..3_000u32).map(|i| i.to_string().len() as u64).sum();
    assert_eq!(unpack_size(&z, &wanted), Ok(bytes));
    assert!(started.elapsed() < Duration::from_secs(3), "sizing up took {:?}", started.elapsed());
    let out = t.dir("out");
    let some: Vec<String> = (0..300).map(|i| format!("many\\FILE {:05}.txt", i * 33)).collect();
    let started = Instant::now();
    let tops = extract(&z, &some, &s(&out)).expect("take out");
    assert!(started.elapsed() < Duration::from_secs(5), "taking out took {:?}", started.elapsed());
    // In the order asked for, each with its own content.
    assert_eq!(tops.len(), 300);
    assert_eq!(tops[1], s(&out.join("file 00033.txt")));
    assert_eq!(std::fs::read(out.join("file 09867.txt")).expect("read"), b"9867");
    assert_eq!(names_in(&out).len(), 300);
}

#[test]
fn a_cancelled_extract_leaves_no_file_that_looks_finished() {
    let t = Scratch::new("cancelx");
    let big: Vec<u8> = (0..600_000u32).map(|i| (i % 251) as u8).collect();
    for ext in [".zip", ".7z"] {
        let archive = t.join(&format!("big{ext}"));
        archive_with(&archive, &[("big.bin", &big), ("sub/small.txt", b"small"), ("sub/later.bin", &big)]);
        let dest = t.dir(&format!("dest{ext}"));
        let label = format!("archive test: cancelled extract {ext} {}", std::process::id());
        let ticket = crate::fileops::copyqueue::Ticket::join(label.clone());
        assert!(ticket.wait_turn());
        let id = crate::fileops::copyqueue::shown().into_iter().find(|t| t.label == label).expect("listed").id;
        crate::fileops::copyqueue::cancel(id);
        let mut made = Vec::new();
        assert_eq!(extract_all(&s(&archive), &s(&dest), &mut made), Err(CANCELLED.to_string()), "{ext}");
        drop(ticket);
        // No file is left holding only part of what it should.
        assert!(tree(&dest).iter().all(|(_, data)| data.is_none()), "{ext}: {:?}", names_in(&dest));
        // Every top item it made is known, so the job takes them all away again.
        assert_eq!(made, [s(&dest.join("big.bin")), s(&dest.join("sub"))], "{ext}");
    }
}

#[test]
fn extract_here_numbers_what_is_in_the_way_and_leaves_it_alone() {
    let t = Scratch::new("inway");
    let zip = t.join("x.zip");
    zip_with(&zip, &[("docs/a.txt", b"new a"), ("note.txt", b"new note"), ("Photos/", b""), ("ro.txt", b"new ro")]);
    let dest = t.dir("dest");
    // A file named like the archive's folder, a folder named like its file, a read-only file,
    // and a folder in other capitals.
    std::fs::write(dest.join("docs"), b"my docs").expect("write");
    std::fs::create_dir(dest.join("note.txt")).expect("mkdir");
    std::fs::write(dest.join("note.txt").join("inside.txt"), b"mine").expect("write");
    std::fs::write(dest.join("RO.TXT"), b"read-only").expect("write");
    let mut p = std::fs::metadata(dest.join("RO.TXT")).expect("meta").permissions();
    p.set_readonly(true);
    std::fs::set_permissions(dest.join("RO.TXT"), p.clone()).expect("read-only");
    std::fs::create_dir(dest.join("photos")).expect("mkdir");
    let mut made = Vec::new();
    extract_all(&s(&zip), &s(&dest), &mut made).expect("extract");
    assert_eq!(made, ["docs (2)", "note (2).txt", "Photos (2)", "ro (2).txt"].map(|n| s(&dest.join(n))));
    assert_eq!(std::fs::read(dest.join("docs")).expect("read"), b"my docs");
    assert_eq!(std::fs::read(dest.join("note.txt").join("inside.txt")).expect("read"), b"mine");
    assert_eq!(std::fs::read(dest.join("RO.TXT")).expect("read"), b"read-only");
    assert_eq!(std::fs::read(dest.join("docs (2)").join("a.txt")).expect("read"), b"new a");
    assert_eq!(std::fs::read(dest.join("note (2).txt")).expect("read"), b"new note");
    assert_eq!(std::fs::read(dest.join("ro (2).txt")).expect("read"), b"new ro");
    assert!(dest.join("Photos (2)").is_dir() && names_in(&dest.join("photos")).is_empty());
    p.set_readonly(false);
    let _ = std::fs::set_permissions(dest.join("RO.TXT"), p);
}

#[test]
fn odd_names_go_in_and_come_out_exactly() {
    let t = Scratch::new("oddnames");
    let mut names_used = vec!["100% #done.md", "spaces  inside .txt", "x.tar.gz", ".starts-with-a-dot", "UPPER.TXT", "a;b,c=d+e[1]{2}~.txt"];
    let mut top_name = "Odd #1".to_string();
    // Accents, other alphabets and emoji, where the disk can take them (not under Wine run
    // without a UTF-8 locale).
    let beyond_ascii = crate::search::odd_names_work(&t.0);
    if beyond_ascii {
        names_used.extend([
            "na\u{ef}ve r\u{e9}sum\u{e9}.txt",
            "\u{65e5}\u{672c}\u{8a9e}\u{306e}\u{30d5}\u{30a1}\u{30a4}\u{30eb}.txt",
            "emoji \u{1f600}\u{1f389}.txt",
            "\u{395}\u{3bb}\u{3bb}\u{3b7}\u{3bd}\u{3b9}\u{3ba}\u{3ac} \u{3a3}\u{3a3}.txt",
            "stra\u{df}e.txt",
        ]);
        top_name.push_str(" caf\u{e9}");
    }
    let top = t.dir(&top_name);
    for (i, n) in names_used.iter().enumerate() {
        std::fs::write(top.join(n), format!("file {i}")).expect("write");
    }
    let deep = top.join("a#b#c").join(if beyond_ascii { "\u{1f4c1} folder" } else { "#folder" });
    std::fs::create_dir_all(&deep).expect("mkdir");
    std::fs::write(deep.join("x#y.txt"), b"deep").expect("write");
    let never = AtomicBool::new(false);
    for format in [Format::Zip, Format::SevenZ] {
        let plan = plan_pack(&[s(&top)], &never).expect("plan").expect("not stopped");
        let out = t.join(&format!("odd{}", format.ext()));
        pack(&plan, &s(&out), format).expect("pack");
        let inside = read(&s(&out), &top_name, "");
        let mut want: Vec<String> = names_used.iter().map(|n| n.to_string()).chain(["a#b#c\\".to_string()]).collect();
        want.sort();
        assert_eq!(names(&inside), want, "{format:?}");
        let back = t.dir(&format!("back{}", format.ext()));
        extract_all(&s(&out), &s(&back), &mut Vec::new()).expect("extract");
        assert_eq!(tree(&back.join(&top_name)), tree(&top), "{format:?}");
    }
}

#[test]
fn paths_longer_than_260_characters_go_in_and_come_out() {
    let t = Scratch::new("long");
    // Eight folders of 40 characters and a 60-character name: far past the old limit.
    let mut deep = t.join("Deep");
    for i in 0..8 {
        deep = deep.join(format!("{i}-{}", "f".repeat(38)));
    }
    std::fs::create_dir_all(&deep).expect("mkdir");
    let name = format!("{}.txt", "n".repeat(56));
    std::fs::write(deep.join(&name), b"far down").expect("write");
    assert!(s(&deep.join(&name)).len() > 400);
    let never = AtomicBool::new(false);
    for format in [Format::Zip, Format::SevenZ] {
        let plan = plan_pack(&[s(&t.join("Deep"))], &never).expect("plan").expect("not stopped");
        // The archive itself sits deep down too, and is read there like any other.
        let out = deep.join(format!("deep{}", format.ext()));
        pack(&plan, &s(&out), format).expect("pack");
        let inner: Vec<String> = (0..8).map(|i| format!("{i}-{}", "f".repeat(38))).collect();
        let at = format!("{}\\Deep\\{}", s(&out), inner.join("\\"));
        assert_eq!(split(&at), Some((s(&out), format!("Deep\\{}", inner.join("\\")))));
        assert_eq!(names(&read(&s(&out), &format!("Deep\\{}", inner.join("\\")), &at)), [name.clone()], "{format:?}");
        let back = t.dir(&format!("back{}", format.ext()));
        extract_all(&s(&out), &s(&back), &mut Vec::new()).expect("extract");
        assert_eq!(std::fs::read(back.join("Deep").join(inner.iter().collect::<PathBuf>()).join(&name)).expect("read"), b"far down", "{format:?}");
        std::fs::remove_file(&out).expect("remove");
    }
    // A name longer than Windows allows in one folder: a plain error, and nothing half-written.
    let zip = t.join("toolong.zip");
    zip_with(&zip, &[("ok.txt", b"ok"), (&format!("{}.txt", "n".repeat(300)), b"too long")]);
    let out = t.dir("toolong");
    let err = extract_all(&s(&zip), &s(&out), &mut Vec::new()).expect_err("too long");
    assert!(err.contains("Failed to write"), "{err}");
    assert_eq!(tree(&out), expected(&[("ok.txt", Some(b"ok"))]));
}

#[test]
fn a_folder_packed_into_itself_doesnt_hold_its_own_archive() {
    let never = AtomicBool::new(false);
    for format in [Format::Zip, Format::SevenZ] {
        let t = Scratch::new(&format!("itself{}", format.ext()));
        let top = make_tree(&t.0);
        let before = tree(&top);
        // The archive goes inside the very folder being packed (as from search results).
        let plan = plan_pack(&[s(&top)], &never).expect("plan").expect("not stopped");
        let out = top.join(format!("Stuff{}", format.ext()));
        pack(&plan, &s(&out), format).expect("pack");
        assert_eq!(names(&read(&s(&out), "Stuff", "")), ["a.txt", "empty\\", "sub\\"], "{format:?}");
        let back = t.dir("back");
        extract_all(&s(&out), &s(&back), &mut Vec::new()).expect("extract");
        assert_eq!(tree(&back.join("Stuff")), before, "{format:?}");
        // Packed again: now the first archive is there to go in, whole.
        let plan = plan_pack(&[s(&top)], &never).expect("plan").expect("not stopped");
        let again = top.join(format!("Stuff (2){}", format.ext()));
        pack(&plan, &s(&again), format).expect("pack again");
        let first = std::fs::read(&out).expect("read");
        let twice = t.dir("twice");
        extract_all(&s(&again), &s(&twice), &mut Vec::new()).expect("extract");
        assert_eq!(std::fs::read(twice.join("Stuff").join(format!("Stuff{}", format.ext()))).expect("read"), first, "{format:?}");
    }
}

#[test]
fn a_locked_or_vanished_file_stops_the_pack_and_leaves_no_archive() {
    use std::os::windows::fs::OpenOptionsExt;
    let t = Scratch::new("lockpack");
    let top = make_tree(&t.0);
    let never = AtomicBool::new(false);
    for format in [Format::Zip, Format::SevenZ] {
        let plan = plan_pack(&[s(&top)], &never).expect("plan").expect("not stopped");
        // Another program has sub\big.bin open, sharing it with nobody.
        let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(top.join("sub").join("big.bin")).expect("lock");
        let out = t.join(&format!("locked{}", format.ext()));
        let err = pack(&plan, &s(&out), format).expect_err("locked");
        assert!(err.contains("big.bin") && err.contains("Failed to read"), "{format:?}: {err}");
        assert!(!out.exists(), "{format:?}");
        drop(lock);
        // A file deleted since it was found.
        std::fs::rename(top.join("a.txt"), t.join("a.txt")).expect("move away");
        let out = t.join(&format!("vanished{}", format.ext()));
        let err = pack(&plan, &s(&out), format).expect_err("gone");
        assert!(err.contains("a.txt") && err.contains("isn't there any more"), "{format:?}: {err}");
        assert!(!out.exists(), "{format:?}");
        std::fs::rename(t.join("a.txt"), top.join("a.txt")).expect("move back");
    }
}

#[test]
fn a_file_that_changed_size_since_it_was_found_is_packed_as_it_is_now() {
    let never = AtomicBool::new(false);
    for format in [Format::Zip, Format::SevenZ] {
        let t = Scratch::new(&format!("resized{}", format.ext()));
        let top = make_tree(&t.0);
        let plan = plan_pack(&[s(&top)], &never).expect("plan").expect("not stopped");
        // Emptied, and cut short, after being found.
        std::fs::write(top.join("a.txt"), b"").expect("empty");
        std::fs::write(top.join("sub").join("big.bin"), b"ten bytes!").expect("shorten");
        let out = t.join(&format!("now{}", format.ext()));
        pack(&plan, &s(&out), format).expect("pack");
        let back = t.dir("back");
        extract_all(&s(&out), &s(&back), &mut Vec::new()).expect("extract");
        assert_eq!(tree(&back.join("Stuff")), tree(&top), "{format:?}");
    }
}

#[test]
fn packing_only_empty_things_makes_an_archive_that_opens() {
    let t = Scratch::new("emptypack");
    let nothing = t.dir("Nothing");
    let zero = t.join("zero.txt");
    std::fs::write(&zero, b"").expect("write");
    let never = AtomicBool::new(false);
    for format in [Format::Zip, Format::SevenZ] {
        for (i, what) in [vec![s(&nothing)], vec![s(&zero)], vec![s(&nothing), s(&zero)]].into_iter().enumerate() {
            let plan = plan_pack(&what, &never).expect("plan").expect("not stopped");
            let out = t.join(&format!("empty{i}{}", format.ext()));
            pack(&plan, &s(&out), format).expect("pack");
            let root = read(&s(&out), "", "");
            assert_eq!(root.error, None, "{format:?} {what:?}");
            let back = t.dir(&format!("back{i}{}", format.ext()));
            extract_all(&s(&out), &s(&back), &mut Vec::new()).expect("extract");
            let want: Vec<_> = what.iter().map(|p| (folder::file_name(p).to_string(), if p.ends_with(".txt") { Some(Vec::new()) } else { None })).collect();
            let mut want = want;
            want.sort();
            assert_eq!(tree(&back), want, "{format:?} {what:?}");
        }
    }
}

/// An empty file with 8 or more folders after it: the 7z couldn't be opened. Packed in the order they
/// are picked in, and again after a change to the archive.
#[test]
fn an_empty_file_before_many_folders_still_opens() {
    let t = Scratch::new("emptyfirst");
    let zero = t.join("zero.txt");
    std::fs::write(&zero, b"").expect("write");
    let full = t.join("full.txt");
    std::fs::write(&full, b"some words").expect("write");
    let dirs: Vec<String> = (0..17).map(|i| s(&t.dir(&format!("Folder {i:02}")))).collect();
    let never = AtomicBool::new(false);
    for format in [Format::Zip, Format::SevenZ] {
        for n in [6, 7, 8, 15, 16, 17] {
            let mut what = vec![s(&zero), s(&full)];
            what.extend_from_slice(&dirs[..n]);
            let plan = plan_pack(&what, &never).expect("plan").expect("not stopped");
            let out = t.join(&format!("{n}{}", format.ext()));
            pack(&plan, &s(&out), format).expect("pack");
            assert_eq!(read(&s(&out), "", "").error, None, "{format:?}, {n} folders");
            let back = t.dir(&format!("back{n}{}", format.ext()));
            extract_all(&s(&out), &s(&back), &mut Vec::new()).expect("extract");
            let mut want: Vec<_> = what[2..].iter().map(|p| (folder::file_name(p).to_string(), None)).collect();
            want.push(("full.txt".to_string(), Some(b"some words".to_vec())));
            want.push(("zero.txt".to_string(), Some(Vec::new())));
            want.sort();
            assert_eq!(tree(&back), want, "{format:?}, {n} folders");
            // A new folder in it: the archive is made again.
            let new = Change::New { into: String::new(), folder: true };
            change(&s(&out), &new, &never).expect("change").expect("something to do");
            let root = read(&s(&out), "", "");
            assert_eq!((root.error, root.entries.len()), (None, n + 3), "{format:?}, {n} folders, one added");
        }
    }
}

#[test]
fn an_old_dos_name_is_read_in_the_pcs_code_page_and_comes_out() {
    let t = Scratch::new("oem");
    let zip = t.join("old.zip");
    zip_with(&zip, &[("caf#.txt", b"coffee")]);
    // An "\u{e9}" as old DOS code page 437 wrote it, with no UTF-8 flag.
    patch(&zip, b"caf#.txt", b"caf\x82.txt");
    let z = s(&zip);
    let listed = read(&z, "", "");
    assert_eq!(listed.entries.len(), 1);
    let name = listed.entries[0].name.clone();
    assert!(name.starts_with("caf") && name.ends_with(".txt") && name.chars().count() == 8, "{name}");
    // (Taken out only where the disk can take such a name: not under Wine without a UTF-8 locale.)
    if !crate::search::odd_names_work(&t.0) {
        return;
    }
    let taken = t.dir("taken");
    extract(&z, &[name.to_string()], &s(&taken)).expect("take out");
    assert_eq!(std::fs::read(taken.join(&*name)).expect("read"), b"coffee");
    let here = t.dir("here");
    extract_all(&z, &s(&here), &mut Vec::new()).expect("extract");
    assert_eq!(tree(&here), vec![(name.to_string(), Some(b"coffee".to_vec()))]);
}

/// `n` bytes that look random (and don't shrink), the same each time for one `seed`.
fn noise(n: usize, seed: u64) -> Vec<u8> {
    let mut x = seed | 1;
    let mut out = Vec::with_capacity(n + 8);
    while out.len() < n {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend_from_slice(&x.to_le_bytes());
    }
    out.truncate(n);
    out
}

/// The 7z coder each file of `a` is packed with: "copy", "lzma2", or "" for no data.
fn coders(a: &sevenz_rust2::Archive) -> Vec<(String, &'static str)> {
    let mut out: Vec<(String, &'static str)> = a
        .files
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let block = a.stream_map.file_block_index.get(i).copied().flatten().map(|b| &a.blocks[b]);
            let how = match block.map(|b| b.coders[0].encoder_method_id().to_vec()) {
                None => "",
                Some(id) if id == [0x00] => "copy",
                Some(id) if id == [0x21] => "lzma2",
                Some(_) => "other",
            };
            (f.name.clone(), how)
        })
        .collect();
    out.sort();
    out
}

#[test]
fn photos_videos_and_data_that_doesnt_shrink_are_stored_in_a_7z_and_come_out_exactly() {
    let t = Scratch::new("stored");
    // (Emoji where the disk takes them: not under Wine without a UTF-8 locale.)
    let fancy = crate::search::odd_names_work(&t.0);
    let d = if fancy { "Mixed \u{1f4f7}" } else { "Mixed #1" };
    let clip = if fancy { "\u{1f600} clip.mp4" } else { "a clip.mp4" };
    let top = t.dir(d);
    std::fs::write(top.join("PHOTO.JPG"), noise(300_000, 1)).expect("write");
    std::fs::write(top.join(clip), noise(2_000_000, 2)).expect("write");
    std::fs::write(top.join("inner.zip"), zip_bytes(&[("a.txt", b"inside")])).expect("write");
    // Random data with a name that says nothing, big enough to be tried, and text named the same.
    std::fs::write(top.join("noise.bin"), noise(3_000_000, 3)).expect("write");
    std::fs::write(top.join("words.bin"), "plain words again and again ".repeat(100_000)).expect("write");
    // Text first, random after: the samples see both, and it shrinks.
    let mut half = "half text ".repeat(150_000).into_bytes();
    half.extend(noise(1_500_000, 4));
    std::fs::write(top.join("half.dat"), &half).expect("write");
    // Small text, a file only named ".jpg", and nothing at all.
    std::fs::write(top.join("notes.txt"), b"notes").expect("write");
    std::fs::write(top.join(".jpg"), "not a photo ".repeat(100)).expect("write");
    std::fs::write(top.join("empty.png"), b"").expect("write");
    let never = AtomicBool::new(false);
    let plan = plan_pack(&[s(&top)], &never).expect("plan").expect("not stopped");
    let out = t.join("mixed.7z");
    pack(&plan, &s(&out), Format::SevenZ).expect("pack");
    let (a, _) = open_7z(&s(&out)).expect("open");
    let want: Vec<(String, &str)> = vec![
        (d.to_string(), ""),
        (format!("{d}/.jpg"), "lzma2"),
        (format!("{d}/PHOTO.JPG"), "copy"),
        (format!("{d}/empty.png"), ""),
        (format!("{d}/half.dat"), "lzma2"),
        (format!("{d}/inner.zip"), "copy"),
        (format!("{d}/noise.bin"), "copy"),
        (format!("{d}/notes.txt"), "lzma2"),
        (format!("{d}/words.bin"), "lzma2"),
        (format!("{d}/{clip}"), "copy"),
    ];
    let mut want = want;
    want.sort();
    assert_eq!(coders(&a), want);
    // Stored ones take no more room than they hold, and everything comes out as it went in.
    assert!(std::fs::metadata(&out).expect("size").len() < 300_000 + 2_000_000 + 3_000_000 + 1_600_000 + 10_000);
    let back = t.dir("back");
    extract_all(&s(&out), &s(&back), &mut Vec::new()).expect("extract");
    assert_eq!(tree(&back.join(d)), tree(&top));
    // One out of the middle of a stored block, and the zip inside opened where it is.
    let one = t.dir("one");
    extract(&s(&out), &[format!("{d}\\noise.bin")], &s(&one)).expect("take out");
    assert_eq!(std::fs::read(one.join("noise.bin")).expect("read"), noise(3_000_000, 3));
    assert_eq!(names(&read(&s(&out), &format!("{d}\\inner.zip"), "")), ["a.txt"]);
}

#[test]
fn a_solid_block_gives_every_thread_two_pieces() {
    const M: u64 = 1024 * 1024;
    const D: u32 = 8 << 20;
    assert_eq!(solid_block(0, D), 64 * M);
    assert_eq!(solid_block(1, D), 64 * M);
    assert_eq!(solid_block(4, D), 64 * M);
    assert_eq!(solid_block(8, D), 128 * M);
    assert_eq!(solid_block(15, D), 240 * M);
    assert_eq!(solid_block(16, D), 256 * M);
    assert_eq!(solid_block(64, D), 256 * M);
}

#[test]
fn pieces_that_dont_shrink_go_into_the_7z_as_they_are_and_come_back_whole() {
    use sevenz_rust2::encoder_options::Lzma2Options;
    // Random (stored), zeros (packed), random again, and a short random end: on 4 threads, with
    // 1 MB pieces.
    let mut data = noise(6 << 20, 21);
    data.extend(vec![0u8; 3 << 20]);
    data.extend(noise(5 << 20, 22));
    data.extend(noise(300_000, 23));
    let mut w = sevenz_rust2::ArchiveWriter::new(io::Cursor::new(Vec::new())).expect("writer");
    let mut options = Lzma2Options::from_level_mt(3, 4, 0);
    options.set_dictionary_size(1 << 20);
    w.set_content_methods(vec![options.into()]);
    let entry = sevenz_rust2::ArchiveEntry { name: "mixed.bin".into(), has_stream: true, ..Default::default() };
    w.push_archive_entries(vec![entry], vec![sevenz_rust2::SourceReader::new(io::Cursor::new(&data[..]))]).expect("pack");
    let packed = w.finish().expect("finish").into_inner();
    // The random parts went in as they are (a few bytes per 64 KB more), the zeros shrank to
    // almost nothing.
    let random = (11 << 20) + 300_000;
    assert!(packed.len() < random + random / 100, "{} bytes", packed.len());
    assert!(packed.len() > random, "{} bytes", packed.len());
    let mut back = Vec::new();
    let mut r = sevenz_rust2::ArchiveReader::new(io::Cursor::new(packed), sevenz_rust2::Password::empty()).expect("reader");
    r.for_each_entries(|_, rd| {
        rd.read_to_end(&mut back)?;
        Ok(true)
    })
    .expect("unpack");
    assert!(back == data);
}

#[test]
fn the_quick_try_tells_data_that_shrinks_from_data_that_doesnt() {
    let t = Scratch::new("try");
    let file = |name: &str, data: &[u8]| {
        let p = t.join(name);
        std::fs::write(&p, data).expect("write");
        let size = data.len() as u64;
        (p, size)
    };
    let (p, n) = file("noise", &noise(2 << 20, 9));
    assert!(barely_shrinks(&p, n));
    let (p, n) = file("zeros", &vec![0u8; 2 << 20]);
    assert!(!barely_shrinks(&p, n));
    // Random but for a repeated middle: one sample shrinks, so all of it is packed.
    let mut mid = noise(2 << 20, 10);
    mid[(1 << 20) - 40_000..(1 << 20) + 40_000].fill(b'x');
    let (p, n) = file("middle", &mid);
    assert!(!barely_shrinks(&p, n));
    // Gone, or shorter than it was: never stored on a guess.
    assert!(!barely_shrinks(&t.join("nothing here"), 2 << 20));
    let (p, _) = file("short", b"tiny");
    assert!(!barely_shrinks(&p, 2 << 20));
    let (p, _) = file("empty", b"");
    assert!(!barely_shrinks(&p, 2 << 20));
}

#[test]
fn a_7z_entry_has_the_times_the_disk_has_without_asking_it_again() {
    let t = Scratch::new("times");
    let top = make_tree(&t.0);
    let never = AtomicBool::new(false);
    let plan = plan_pack(&[s(&top)], &never).expect("plan").expect("not stopped");
    assert!(plan.items.len() >= 6);
    for p in &plan.items {
        let mine = sevenz_entry(p);
        let theirs = sevenz_rust2::ArchiveEntry::from_path(&p.path, p.name.clone());
        let fields = |e: &sevenz_rust2::ArchiveEntry| {
            (e.name.clone(), e.has_stream, e.is_directory, e.has_last_modified_date, u64::from(e.last_modified_date), e.has_creation_date, u64::from(e.creation_date), e.has_access_date)
        };
        assert_eq!(fields(&mine), fields(&theirs), "{}", p.name);
        // (Reading the disk again may have moved the access time on.)
        assert!(!mine.has_access_date || u64::from(mine.access_date) > 0, "{}", p.name);
    }
    // And the packed archive says so: a.txt's old time.
    let out = t.join("times.7z");
    pack(&plan, &s(&out), Format::SevenZ).expect("pack");
    let (a, _) = open_7z(&s(&out)).expect("open");
    let f = a.files.iter().find(|f| f.name == "Stuff/a.txt").expect("a.txt");
    assert!(f.has_last_modified_date && f.has_creation_date);
    assert_eq!(SystemTime::from(f.last_modified_date), UNIX_EPOCH + Duration::from_secs(1_500_000_000));
    let d = a.files.iter().find(|f| f.name == "Stuff/empty").expect("empty");
    assert!(d.is_directory && !d.has_stream && d.has_last_modified_date);
}

#[test]
fn dragging_out_checks_the_size_first_and_makes_nothing_when_it_is_too_much() {
    let t = Scratch::new("atmost");
    let smile = if crate::search::odd_names_work(&t.0) { "\u{1f600}.txt" } else { "smile.txt" };
    for ext in ["zip", "7z"] {
        let path = t.join(&format!("a.{ext}"));
        archive_with(&path, &[("docs/a.txt", b"aaaa"), ("docs/b.txt", b"bb"), ("big.txt", &[b'x'; 5000]), (smile, b"smile")]);
        let a = s(&path);
        let home = temp_home(&a).expect("home");
        let before = std::fs::read_dir(&home).map_or(0, |d| d.count());
        let err = extract_at_most(&a, &["big.txt".to_string()], 4999, "Too much.").expect_err("too big");
        assert_eq!(err, "Too much.");
        assert_eq!(std::fs::read_dir(&home).map_or(0, |d| d.count()), before, "{ext}: no folder made");
        let err = extract_at_most(&a, &["nope.txt".to_string()], u64::MAX, "Too much.").expect_err("missing");
        assert!(err.contains("nope.txt"), "{err}");
        let (dir, tops) = extract_at_most(&a, &["docs".to_string(), smile.to_string()], 4 + 2 + 5, "Too much.").expect("fits");
        assert_eq!(tops, [folder::join(&dir, "docs"), folder::join(&dir, smile)]);
        assert_eq!(std::fs::read(Path::new(&dir).join("docs").join("b.txt")).expect("read"), b"bb");
        // Again: a new folder, nothing replaced.
        let (again, _) = extract_at_most(&a, &["docs".to_string()], 6, "Too much.").expect("again");
        assert_ne!(again, dir);
    }
    // From an archive inside one: counted and taken out of the inner one.
    let (outer, mid, deep, _) = three_deep(&t);
    let o = s(&outer);
    let item = format!("sub\\{mid}\\level2\\{deep}\\deep.txt");
    let (dir, tops) = extract_at_most(&o, std::slice::from_ref(&item), 13, "Too much.").expect("deep");
    assert_eq!(std::fs::read(&tops[0]).expect("read"), b"at the bottom");
    assert!(tops[0].starts_with(&dir));
    assert_eq!(extract_at_most(&o, &[item], 12, "Too much."), Err("Too much.".to_string()));
}

/// How long packing and unpacking a fixed set takes (not run by default): 50 MB of text and
/// 100 MB of random bytes, made in the temporary folder. Run on a real PC with
/// `cargo test --release archive_timing -- --ignored --nocapture`.
#[test]
#[ignore]
fn archive_timing_of_a_fixed_set() {
    let t = Scratch::new("timing");
    let src = t.dir("set");
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let words = ["the", "file", "folder", "window", "glint", "archive", "packed", "small", "quick", "brown", "fox", "jumps", "over", "lazy", "dog", "explorer", "copy", "paste", "rename", "delete", "photo", "music", "report", "notes", "draft", "final", "version", "2026", "settings", "theme"];
    for n in 0..10 {
        let mut text = String::with_capacity(5 << 20);
        while text.len() < 5 << 20 {
            let r = next();
            text.push_str(words[(r % words.len() as u64) as usize]);
            text.push(if r >> 60 == 0 { '\n' } else { ' ' });
        }
        std::fs::write(src.join(format!("text{n}.txt")), text).expect("write");
    }
    for n in 0..4 {
        let bytes: Vec<u8> = (0..(25 << 20) / 8).flat_map(|_| next().to_le_bytes()).collect();
        std::fs::write(src.join(format!("random{n}.bin")), bytes).expect("write");
    }
    let never = AtomicBool::new(false);
    let plan = plan_pack(&[s(&src)], &never).expect("plan").expect("not stopped");
    for format in [Format::Zip, Format::SevenZ] {
        let out = t.join(&format!("set{}", format.ext()));
        let start = Instant::now();
        pack(&plan, &s(&out), format).expect("pack");
        let packed = start.elapsed();
        let size = std::fs::metadata(&out).map_or(0, |m| m.len());
        let back = t.dir(&format!("back{}", format.ext()));
        let start = Instant::now();
        extract_all(&s(&out), &s(&back), &mut Vec::new()).expect("extract");
        eprintln!("{format:?}: {} MB packed in {packed:?} to {} MB, unpacked in {:?}", plan.total >> 20, size >> 20, start.elapsed());
    }
}

#[test]
fn extract_selected_takes_files_and_folders_with_all_inside() {
    let t = Scratch::new("extractsome");
    for ext in [".zip", ".7z"] {
        let archive = t.join(&format!("x{ext}"));
        archive_with(&archive, &[("top.txt", b"top"), ("docs/a.txt", b"a"), ("docs/deep/b.txt", b"b"), ("docs/empty/", b""), ("other/c.txt", b"c")]);
        let a = s(&archive);
        // Two files from inside a folder: they land right in the folder picked.
        let out = t.dir(&format!("files{ext}"));
        let mut made = Vec::new();
        extract_some(&a, &["docs\\a.txt".to_string(), "docs\\deep\\b.txt".to_string()], &s(&out), &mut made).expect("files");
        assert_eq!(made, [s(&out.join("a.txt")), s(&out.join("b.txt"))], "{ext}");
        assert_eq!(tree(&out), [("a.txt".to_string(), Some(b"a".to_vec())), ("b.txt".to_string(), Some(b"b".to_vec()))], "{ext}");
        // A folder brings everything in it, empty folders too; the rest stays in the archive.
        let out = t.dir(&format!("folder{ext}"));
        let mut made = Vec::new();
        extract_some(&a, &["DOCS".to_string()], &s(&out), &mut made).expect("folder");
        assert_eq!(made, [s(&out.join("docs"))], "{ext}");
        assert_eq!(names_in(&out), ["docs"], "{ext}");
        assert_eq!(std::fs::read(out.join("docs").join("deep").join("b.txt")).expect("read"), b"b");
        assert!(out.join("docs").join("empty").is_dir(), "{ext}");
        // What isn't in it: nothing is written.
        let out = t.dir(&format!("missing{ext}"));
        let wrong = extract_some(&a, &["nope.txt".to_string()], &s(&out), &mut Vec::new());
        assert_eq!(wrong, Err("\u{201c}nope.txt\u{201d} isn't in this archive.".to_string()), "{ext}");
        assert!(names_in(&out).is_empty());
        // Extract all: everything, from wherever in the archive it's asked.
        let out = t.dir(&format!("all{ext}"));
        let mut made = Vec::new();
        extract_whole(&a, "docs\\deep", &s(&out), &mut made).expect("all");
        assert_eq!(names_in(&out), ["docs", "other", "top.txt"], "{ext}");
        assert_eq!(std::fs::read(out.join("other").join("c.txt")).expect("read"), b"c");
    }
}

#[test]
fn extract_selected_numbers_names_taken_and_does_it_twice() {
    let t = Scratch::new("extractsometaken");
    let zip = t.join("x.zip");
    zip_with(&zip, &[("docs/a.txt", b"new a"), ("docs/sub/b.txt", b"new b"), ("note.txt", b"new note")]);
    let z = s(&zip);
    let dest = t.dir("dest");
    std::fs::write(dest.join("NOTE.TXT"), b"mine").expect("write");
    std::fs::create_dir(dest.join("sub")).expect("mkdir");
    let picked = ["note.txt".to_string(), "docs\\sub".to_string()];
    let mut made = Vec::new();
    extract_some(&z, &picked, &s(&dest), &mut made).expect("first");
    // (In the archive's order.)
    assert_eq!(made, [s(&dest.join("sub (2)")), s(&dest.join("note (2).txt"))]);
    // Twice: the next free names, and nothing earlier is touched.
    let mut again = Vec::new();
    extract_some(&z, &picked, &s(&dest), &mut again).expect("second");
    assert_eq!(again, [s(&dest.join("sub (3)")), s(&dest.join("note (3).txt"))]);
    assert_eq!(std::fs::read(dest.join("NOTE.TXT")).expect("read"), b"mine");
    assert!(names_in(&dest.join("sub")).is_empty());
    assert_eq!(std::fs::read(dest.join("sub (3)").join("b.txt")).expect("read"), b"new b");
    // Extract all over what's there now: numbered as Extract here numbers.
    let mut all = Vec::new();
    extract_whole(&z, "", &s(&dest), &mut all).expect("all");
    assert_eq!(all, [s(&dest.join("docs")), s(&dest.join("note (4).txt"))]);
}

#[test]
fn extract_selected_and_all_reach_into_an_archive_in_the_archive() {
    let t = Scratch::new("extractsomenested");
    let inner = zip_bytes(&[("in/deep.txt", b"deep"), ("top.txt", b"inner top")]);
    let outer = t.join("o.7z");
    archive_with(&outer, &[("sub/inner.zip", &inner), ("outer.txt", b"outer")]);
    let o = s(&outer);
    let out = t.dir("some");
    let mut made = Vec::new();
    extract_some(&o, &["sub\\inner.zip\\in".to_string()], &s(&out), &mut made).expect("some");
    assert_eq!(made, [s(&out.join("in"))]);
    assert_eq!(std::fs::read(out.join("in").join("deep.txt")).expect("read"), b"deep");
    // Extract all inside the inner archive: all of that one, not the outer.
    let out = t.dir("all");
    extract_whole(&o, "sub\\inner.zip\\in", &s(&out), &mut Vec::new()).expect("all");
    assert_eq!(names_in(&out), ["in", "top.txt"]);
    // The inner archive itself, selected in the outer one, comes out whole.
    let out = t.dir("whole");
    extract_some(&o, &["sub\\inner.zip".to_string()], &s(&out), &mut Vec::new()).expect("whole");
    assert_eq!(std::fs::read(out.join("inner.zip")).expect("read"), inner);
}

#[test]
fn extract_selected_keeps_odd_and_long_names() {
    let t = Scratch::new("extractsomeodd");
    let mut odd = vec!["#1 report.txt".to_string(), "a".repeat(120) + ".txt"];
    if crate::search::odd_names_work(&t.0) {
        odd.extend(["\u{130}stanbul \u{f1}and\u{fa} \u{1F600}.txt".to_string(), "\u{5e9}\u{5dc}\u{5d5}\u{5dd}.txt".to_string()]);
    }
    let deep = format!("{}/{}", "folder ".repeat(12).trim(), odd[0]);
    let mut entries: Vec<(String, Vec<u8>)> = odd.iter().map(|n| (n.clone(), n.as_bytes().to_vec())).collect();
    entries.push((deep.clone(), b"deep".to_vec()));
    let refs: Vec<(&str, &[u8])> = entries.iter().map(|(n, d)| (n.as_str(), d.as_slice())).collect();
    let zip = t.join("odd #.zip");
    zip_with(&zip, &refs);
    let out = t.dir("out");
    let mut wanted = odd.clone();
    wanted.push(deep.split('/').next().expect("folder").to_string());
    extract_some(&s(&zip), &wanted, &s(&out), &mut Vec::new()).expect("extract");
    for n in &odd {
        assert_eq!(std::fs::read(out.join(n)).expect("read"), n.as_bytes(), "{n}");
    }
    let long = out.join(deep.replace('/', "\\"));
    assert!(s(&long).chars().count() > 150);
    assert_eq!(std::fs::read(&long).expect("read"), b"deep");
}

#[test]
fn a_cancelled_extract_selected_says_what_it_made() {
    let t = Scratch::new("extractsomecancel");
    let big: Vec<u8> = (0..600_000u32).map(|i| (i % 251) as u8).collect();
    let archive = t.join("big.zip");
    archive_with(&archive, &[("sub/big.bin", &big), ("sub/later.bin", &big), ("left.txt", b"left")]);
    let dest = t.dir("dest");
    let label = format!("archive test: cancelled extract selected {}", std::process::id());
    let ticket = crate::fileops::copyqueue::Ticket::join(label.clone());
    assert!(ticket.wait_turn());
    let id = crate::fileops::copyqueue::shown().into_iter().find(|t| t.label == label).expect("listed").id;
    crate::fileops::copyqueue::cancel(id);
    let mut made = Vec::new();
    assert_eq!(extract_some(&s(&archive), &["sub".to_string()], &s(&dest), &mut made), Err(CANCELLED.to_string()));
    drop(ticket);
    assert!(tree(&dest).iter().all(|(_, data)| data.is_none()), "{:?}", names_in(&dest));
    assert_eq!(made, [s(&dest.join("sub"))]);
}

#[test]
fn reading_an_archive_folder_notes_when_it_cant_be_changed() {
    let t = Scratch::new("cantchange");
    let outer = t.join("o #1.zip");
    zip_with(&outer, &[("sub/inner.zip", &zip_bytes(&[("in/deep.txt", b"deep")])), ("a.txt", b"a")]);
    let o = s(&outer);
    // A folder of the archive itself: it can be changed.
    let plain = format!("{o}\\sub");
    assert_eq!(read(&o, "sub", &plain).error, None);
    assert_eq!(cant_change(&plain), None);
    // A folder of the archive inside it: not, whatever the capitals or a \ at the end.
    let nested = format!("{o}\\sub\\inner.zip\\in");
    assert_eq!(names(&read(&o, "sub\\inner.zip\\in", &nested)), ["deep.txt"]);
    assert_eq!(cant_change(&nested.to_uppercase()), Some(NESTED_NOTE));
    assert_eq!(cant_change(&format!("{nested}\\")), Some(NESTED_NOTE));
    // That's true: the change itself is refused there.
    let refused = change(&o, &Change::Remove(vec!["sub\\inner.zip\\in\\deep.txt".into()]), &AtomicBool::new(false));
    assert!(refused.is_err());
    // An archive with a password-protected item: the same, until it's read without one.
    let half = t.join("half.zip");
    zip_with(&half, &[("plain.txt", b"plain"), ("secret.txt", b"secret")]);
    let mut bytes = std::fs::read(&half).expect("read");
    for i in 0..bytes.len().saturating_sub(50) {
        let name_at = match &bytes[i..i + 4] {
            b"PK\x03\x04" => i + 30,
            b"PK\x01\x02" => i + 46,
            _ => continue,
        };
        if bytes[name_at..].starts_with(b"secret.txt") {
            let flags = if bytes[i + 2] == 3 { i + 6 } else { i + 8 };
            bytes[flags] |= 1;
        }
    }
    std::fs::write(&half, bytes).expect("write");
    let h = s(&half);
    read(&h, "", &h);
    assert_eq!(cant_change(&h), Some(edit::LOCKED));
    assert_eq!(change(&h, &Change::Remove(vec!["plain.txt".into()]), &AtomicBool::new(false)).err().as_deref(), Some(edit::LOCKED));
    std::fs::remove_file(&half).expect("remove");
    zip_with(&half, &[("plain.txt", b"plain")]);
    read(&h, "", &h);
    assert_eq!(cant_change(&h), None);
    // Not read: nothing is known, so nothing is greyed out.
    assert_eq!(cant_change(&format!("{o}\\elsewhere")), None);
}

// ------------------------------------------------------------ passwords

/// A test archive from testdata (see NOTICE.txt there), copied to `dir`.
fn fixture(dir: &Path, name: &str) -> String {
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join("archive").join("testdata").join(name);
    let to = dir.join(name);
    std::fs::copy(&from, &to).unwrap_or_else(|e| panic!("{name}: {e}"));
    s(&to)
}

/// Every file under `dir`, as (path inside it with `\`, contents).
fn files_under(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).expect("list") {
            let p = e.expect("entry").path();
            if p.is_dir() {
                todo.push(p);
            } else {
                let rel = p.strip_prefix(dir).expect("under").to_string_lossy().replace('/', "\\");
                out.insert(rel, std::fs::read(&p).expect("read"));
            }
        }
    }
    out
}

fn numbers() -> Vec<u8> {
    (1..=3000).map(|n| format!("{n}\n")).collect::<String>().into_bytes()
}

/// The zips and 7z files 7-Zip made: every way of locking reads back the same files, after the
/// password is asked for, and a wrong one writes nothing.
#[test]
fn locked_zip_and_7z_from_7zip() {
    for (name, hides_names) in [("zipcrypto.zip", false), ("aes128.zip", false), ("aes192.zip", false), ("aes256.zip", false), ("locked.7z", false), ("hidden.7z", true)] {
        let dir = scratch(&format!("pw-{name}"));
        let a = fixture(&dir, name);
        let _ = take_ask();
        // Listing: needs the password only when the names are hidden too.
        let listed = read(&a, "", &a);
        if hides_names {
            assert_eq!(listed.error.as_deref(), Some("\u{201c}hidden.7z\u{201d} has a password."), "{name}");
            assert_eq!(listed.ask, Some(Ask { archive: a.clone(), name: name.to_string(), wrong: false }), "{name}");
            set_password(&a, "nope");
            let again = read(&a, "", &a);
            assert_eq!(again.error.as_deref(), Some("Wrong password for \u{201c}hidden.7z\u{201d}."), "{name}");
            assert!(again.ask.as_ref().is_some_and(|k| k.wrong), "{name}");
            assert_eq!(password_for(&a), None, "a wrong password is forgotten");
        } else {
            assert!(listed.error.is_none(), "{name}: {:?}", listed.error);
            let names: Vec<&str> = listed.entries.iter().map(|e| &*e.name).collect();
            assert!(names.contains(&"Grüße") && names.contains(&"readme.txt"), "{name}: {names:?}");
            // Extracting without a password: asked for, nothing written.
            let out = dir.join("out0");
            std::fs::create_dir(&out).expect("dir");
            let err = extract_all(&a, &s(&out), &mut Vec::new()).expect_err("needs a password");
            assert_eq!(err, format!("\u{201c}{name}\u{201d} has a password."));
            assert_eq!(take_ask().map(|k| k.wrong), Some(false), "{name}");
            assert!(files_under(&out).is_empty(), "{name}");
            // A wrong one: said so, nothing written.
            set_password(&a, "Secret124");
            let out = dir.join("out1");
            std::fs::create_dir(&out).expect("dir");
            let err = extract_all(&a, &s(&out), &mut Vec::new()).expect_err("wrong password");
            assert_eq!(err, format!("Wrong password for \u{201c}{name}\u{201d}."), "{name}");
            assert_eq!(take_ask().map(|k| k.wrong), Some(true), "{name}");
            assert!(files_under(&out).is_empty(), "{name}: {:?}", files_under(&out).keys().collect::<Vec<_>>());
        }
        set_password(&a, "Secret123");
        assert!(read(&a, "", &a).error.is_none(), "{name}");
        let out = dir.join("out");
        std::fs::create_dir(&out).expect("dir");
        extract_all(&a, &s(&out), &mut Vec::new()).unwrap_or_else(|e| panic!("{name}: {e}"));
        let got = files_under(&out);
        assert_eq!(got.get("readme.txt").map(Vec::as_slice), Some(&b"hello world\n"[..]), "{name}");
        assert_eq!(got.get("Grüße\\日本語 ✓.txt").map(Vec::as_slice), Some("Привет мир\n".as_bytes()), "{name}: {:?}", got.keys().collect::<Vec<_>>());
        assert_eq!(got.get("numbers.txt"), Some(&numbers()), "{name}");
        // One item, as opening it does (to the temporary folder).
        let one = dir.join("one");
        std::fs::create_dir(&one).expect("dir");
        extract(&a, &["Grüße\\日本語 ✓.txt".to_string()], &s(&one)).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(std::fs::read(one.join("日本語 ✓.txt")).expect("out"), "Привет мир\n".as_bytes(), "{name}");
        // Changing a locked archive is still refused, in plain words.
        assert!(change(&a, &Change::Remove(vec!["readme.txt".into()]), &AtomicBool::new(false)).is_err(), "{name}");
        assert!(take_ask().is_none() || hides_names, "{name}");
    }
}

/// Rar files (RAR 4, 5 and 7, names hidden or not, a mix of locked and plain files, Unicode
/// names, solid): listed, asked about, unpacked.
/// Copies the parts of a split rar test set (split\\<set>.part1.rar...) into `dir`, up to `upto`;
/// returns the first part.
fn split_fixture(dir: &Path, set: &str, upto: usize) -> String {
    for n in 1..=upto {
        let name = format!("{set}.part{n}.rar");
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join("archive").join("testdata").join("split").join(&name);
        std::fs::copy(&from, dir.join(&name)).unwrap_or_else(|e| panic!("{name}: {e}"));
    }
    s(&dir.join(format!("{set}.part1.rar")))
}

#[test]
fn split_rar_files_are_read_from_all_their_parts() {
    // (What WinRAR packed: big.bin runs over all four parts.)
    let mut x = 1u32;
    let big: Vec<u8> = (0..150_000)
        .map(|_| {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (x >> 16) as u8
        })
        .collect();
    assert_eq!(&big[..4], &[0xc6, 0x7e, 0x81, 0x6b]);
    for (set, password, hides_names) in [("vol5", None, false), ("vol5solid", None, false), ("vol5locked", Some("Secret123"), false), ("vol5hidden", Some("Secret123"), true)] {
        let dir = scratch(&format!("split-{set}"));
        let first = split_fixture(&dir, set, 4);
        let _ = take_ask();
        if hides_names {
            let listed = read(&first, "", &first);
            assert_eq!(listed.error, Some(format!("\u{201c}{set}.part1.rar\u{201d} has a password.")), "{set}");
            set_password(&first, "nope");
            assert_eq!(read(&first, "", &first).error, Some(format!("Wrong password for \u{201c}{set}.part1.rar\u{201d}.")), "{set}");
        } else if password.is_some() {
            let out = dir.join("out0");
            std::fs::create_dir(&out).expect("dir");
            let err = extract_all(&first, &s(&out), &mut Vec::new()).expect_err("needs a password");
            assert_eq!(err, format!("\u{201c}{set}.part1.rar\u{201d} has a password."), "{set}");
            assert!(files_under(&out).is_empty(), "{set}");
        }
        if let Some(p) = password {
            set_password(&first, p);
        }
        let listed = read(&first, "", &first);
        assert!(listed.error.is_none(), "{set}: {:?}", listed.error);
        let mut names: Vec<&str> = listed.entries.iter().map(|e| &*e.name).collect();
        names.sort_unstable();
        assert_eq!(names, vec!["Grüße", "big.bin", "small.txt"], "{set}");
        assert_eq!(listed.entries.iter().find(|e| e.name == "big.bin".into()).map(|e| e.size), Some(150_000), "{set}");
        // Everything, from the first part.
        let out = dir.join("out");
        std::fs::create_dir(&out).expect("dir");
        extract_all(&first, &s(&out), &mut Vec::new()).unwrap_or_else(|e| panic!("{set}: {e}"));
        let got = files_under(&out);
        assert!(got.get("big.bin") == Some(&big), "{set}: big.bin");
        assert_eq!(got.get("small.txt").map(Vec::as_slice), Some(&b"hello split\n"[..]), "{set}");
        assert_eq!(got.get("Grüße\\日本語.txt").map(Vec::as_slice), Some(&b"unicode ok\n"[..]), "{set}: {:?}", got.keys().collect::<Vec<_>>());
        // One file, through a later part (opened like the first: the same files).
        let third = s(&dir.join(format!("{set}.part3.rar")));
        if let Some(p) = password {
            set_password(&third, p);
        }
        let listed = read(&third, "", &third);
        assert!(listed.error.is_none(), "{set} part3: {:?}", listed.error);
        assert_eq!(listed.entries.len(), 3, "{set} part3");
        let one = dir.join("one");
        std::fs::create_dir(&one).expect("dir");
        extract_some(&third, &["small.txt".to_string()], &s(&one), &mut Vec::new()).unwrap_or_else(|e| panic!("{set}: {e}"));
        assert_eq!(std::fs::read(one.join("small.txt")).ok().as_deref(), Some(&b"hello split\n"[..]), "{set}");
        // Its fingerprint's data: the whole big.bin.
        let mut data = Vec::new();
        read_file(&format!("{first}\\big.bin"), &mut |d| {
            data.extend_from_slice(d);
            true
        })
        .unwrap_or_else(|e| panic!("{set}: {e}"));
        assert!(data == big, "{set}: read_file");
        // Rar files are never changed, split or not.
        assert_eq!(cant_change(&first), Some(edit::RAR), "{set}");
    }
}

#[test]
fn a_missing_part_is_named() {
    let dir = scratch("split-missing");
    let first = split_fixture(&dir, "vol5", 3);
    // Not listed with files missing: said.
    let listed = read(&first, "", &first);
    assert_eq!(listed.error.as_deref(), Some("\u{201c}vol5.part4.rar\u{201d} is missing."));
    let out = dir.join("out");
    std::fs::create_dir(&out).expect("dir");
    let err = extract_some(&first, &["big.bin".to_string()], &s(&out), &mut Vec::new()).expect_err("part 4 is missing");
    assert_eq!(err, "\u{201c}vol5.part4.rar\u{201d} is missing.");
    assert!(files_under(&out).is_empty());
    assert_eq!(read_file(&format!("{first}\\big.bin"), &mut |_| true), Err("\u{201c}vol5.part4.rar\u{201d} is missing.".to_string()));
}

#[test]
fn the_first_part_of_a_split_rar_is_found_by_its_name() {
    assert_eq!(first_part("C:\\x\\game.part3.rar").as_deref(), Some("C:\\x\\game.part1.rar"));
    assert_eq!(first_part("C:\\x\\game.part03.rar").as_deref(), Some("C:\\x\\game.part01.rar"));
    assert_eq!(first_part("C:\\x\\Game.PART12.RAR").as_deref(), Some("C:\\x\\Game.PART01.rar"));
    assert_eq!(first_part("C:\\x\\game.rar"), None);
    assert_eq!(first_part("C:\\x\\part2.rar"), None);
    assert_eq!(first_part("C:\\x\\game.part.rar"), None);
    assert_eq!(first_part("C:\\x\\game.zip"), None);
}

#[test]
fn a_file_inside_is_read_as_it_comes_out() {
    // (file, password, a file in it)
    let cases = [
        ("zipcrypto.zip", "Secret123", "Grüße\\日本語 ✓.txt"),
        ("aes256.zip", "Secret123", "numbers.txt"),
        ("locked.7z", "Secret123", "numbers.txt"),
        ("hidden.7z", "Secret123", "Grüße\\日本語 ✓.txt"),
        ("rar5-plain.rar", "", "tiny.txt"),
        ("rar5-solid.rar", "", "tiny.txt"),
        ("rar5-locked.rar", "password", "hello.txt"),
        ("rar4-locked.rar", "password", "file1.txt"),
        ("rar4-unicode.rar", "test", "新建文本文档.txt"),
    ];
    for (name, password, inside) in cases {
        let dir = scratch(&format!("readfile-{name}"));
        let a = fixture(&dir, name);
        let path = format!("{a}\\{inside}");
        let read_all = || {
            let mut got = Vec::new();
            read_file(&path, &mut |d| {
                got.extend_from_slice(d);
                true
            })
            .map(|()| got)
        };
        if !password.is_empty() && !name.contains("hidden") {
            // No password typed yet: asked for, nothing handed over.
            let _ = take_ask();
            assert_eq!(read_all(), Err(format!("\u{201c}{name}\u{201d} has a password.")), "{name}");
            assert_eq!(take_ask().map(|k| k.wrong), Some(false), "{name}");
            set_password(&a, "wrong one");
            assert_eq!(read_all(), Err(format!("Wrong password for \u{201c}{name}\u{201d}.")), "{name}");
        }
        if !password.is_empty() {
            set_password(&a, password);
        }
        // The same bytes as extracting it gives.
        let out = dir.join("out");
        std::fs::create_dir(&out).expect("dir");
        extract_some(&a, &[inside.to_string()], &s(&out), &mut Vec::new()).unwrap_or_else(|e| panic!("{name}: {e}"));
        let extracted = std::fs::read(out.join(folder::file_name(inside))).expect("extracted");
        assert_eq!(read_all().unwrap_or_else(|e| panic!("{name}: {e}")), extracted, "{name}");
        // Stopping: said, and nothing more is handed over.
        let mut pieces = 0;
        let stopped = read_file(&path, &mut |_| {
            pieces += 1;
            false
        });
        assert_eq!(stopped, Err(CANCELLED.to_string()), "{name}");
        assert!(pieces <= 1, "{name}");
        // Not a file in it.
        assert!(read_file(&format!("{a}\\no such file.txt"), &mut |_| true).is_err(), "{name}");
    }
}

#[test]
fn rar_files_with_and_without_passwords() {
    // (file, password, hides names, a file in it and what it holds when known)
    let cases: [(&str, Option<&str>, bool, &str, Option<&[u8]>); 9] = [
        ("rar5-plain.rar", None, false, "tiny.txt", None),
        ("rar5-solid.rar", None, false, "tiny.txt", None),
        ("rar5-locked.rar", Some("password"), false, "hello.txt", None),
        ("rar5-hidden.rar", Some("password"), true, "hello.txt", None),
        ("rar7-hidden.rar", Some("Password"), true, "tmp\\rars-threshold2-8191\\random.bin", None),
        ("rar4-locked.rar", Some("password"), false, "file1.txt", Some(b"file1\n")),
        ("rar4-hidden.rar", Some("password"), true, "file1.txt", Some(b"file1\n")),
        ("rar4-unicode.rar", Some("test"), false, "新建文本文档.txt", Some(b"aaaaaaaaaa")),
        ("rar4-mixed.rar", Some("known-pass"), false, "3Sec.txt", None),
    ];
    for (name, password, hides_names, inside, holds) in cases {
        let dir = scratch(&format!("pw-{name}"));
        let a = fixture(&dir, name);
        let _ = take_ask();
        let listed = read(&a, "", &a);
        if hides_names {
            assert_eq!(listed.error.as_deref(), Some(format!("\u{201c}{name}\u{201d} has a password.").as_str()), "{name}");
            assert!(listed.ask.as_ref().is_some_and(|k| !k.wrong), "{name}");
            set_password(&a, "wrong one");
            assert_eq!(read(&a, "", &a).error.as_deref(), Some(format!("Wrong password for \u{201c}{name}\u{201d}.").as_str()), "{name}");
        } else {
            assert!(listed.error.is_none(), "{name}: {:?}", listed.error);
        }
        if let (Some(_), false) = (password, hides_names) {
            let out = dir.join("out0");
            std::fs::create_dir(&out).expect("dir");
            let err = extract_some(&a, &[inside.to_string()], &s(&out), &mut Vec::new()).expect_err("needs a password");
            assert_eq!(err, format!("\u{201c}{name}\u{201d} has a password."), "{name}");
            set_password(&a, "wrong one");
            let err = extract_some(&a, &[inside.to_string()], &s(&out), &mut Vec::new()).expect_err("wrong");
            assert_eq!(err, format!("Wrong password for \u{201c}{name}\u{201d}."), "{name}");
            assert!(files_under(&out).is_empty(), "{name}: {:?}", files_under(&out).keys().collect::<Vec<_>>());
        }
        if let Some(p) = password {
            set_password(&a, p);
        }
        let root = read(&a, "", &a);
        assert!(root.error.is_none(), "{name}: {:?}", root.error);
        let out = dir.join("out");
        std::fs::create_dir(&out).expect("dir");
        extract_all(&a, &s(&out), &mut Vec::new()).unwrap_or_else(|e| panic!("{name}: {e}"));
        let got = files_under(&out);
        let file = got.get(inside).unwrap_or_else(|| panic!("{name}: {:?}", got.keys().collect::<Vec<_>>()));
        assert!(!file.is_empty(), "{name}");
        if let Some(holds) = holds {
            assert_eq!(file.as_slice(), holds, "{name}");
        }
        // Rar files are never changed.
        assert_eq!(change(&a, &Change::Remove(vec![inside.into()]), &AtomicBool::new(false)).err().as_deref(), Some(edit::RAR), "{name}");
        assert_eq!(cant_change(&a), Some(edit::RAR), "{name}");
    }
    // A plain file of a half-locked rar comes out without a password.
    let dir = scratch("pw-rar-mixed-plain");
    let a = fixture(&dir, "rar4-mixed.rar");
    extract_some(&a, &["1File.txt".to_string()], &s(&dir), &mut Vec::new()).expect("plain file");
    assert!(dir.join("1File.txt").is_file());
}

/// Zip and 7z files cut into parts: the parts come out the same size, and Glint reads the set
/// back whole from any part (list, extract, read one file), with a password too.
#[test]
fn packing_into_parts_reads_back_whole() {
    let dir = scratch("parts-pack");
    let top = dir.join("Holiday");
    std::fs::create_dir_all(&top).expect("dirs");
    let big = noise(400_000, 7);
    std::fs::write(top.join("big.bin"), &big).expect("write");
    std::fs::write(top.join("notes.txt"), "cut into parts").expect("write");
    let plan = plan_pack(&[s(&top)], &AtomicBool::new(false)).expect("plan").expect("not stopped");
    for format in [Format::Zip, Format::SevenZ] {
        for password in [None, Some("pässwörd 1")] {
            let tag = format!("{format:?} {password:?}");
            let out = s(&dir.join(format!("Holiday{}", format.ext())));
            pack_with(&plan, &out, format, password).unwrap_or_else(|e| panic!("{tag}: {e}"));
            let whole = std::fs::read(&out).expect("packed");
            let parts = cut_into_parts(&out, 3).unwrap_or_else(|e| panic!("{tag}: {e}"));
            assert_eq!(parts, part_names(&out, 3), "{tag}");
            assert!(!Path::new(&out).exists(), "{tag}: the whole one became the parts");
            let sizes: Vec<u64> = parts.iter().map(|p| std::fs::metadata(p).expect("part").len()).collect();
            assert_eq!(sizes[0], sizes[1], "{tag}");
            assert!(sizes[2] <= sizes[0] && sizes[0] - sizes[2] < 3, "{tag}: {sizes:?}");
            // Put together again they're the file as it was made.
            let joined: Vec<u8> = parts.iter().flat_map(|p| std::fs::read(p).expect("part")).collect();
            assert_eq!(joined, whole, "{tag}");
            if let Some(pw) = password {
                set_password(&parts[0], pw);
            }
            // Listed from the first part (and, without a password, from a later one too).
            let firsts: &[&String] = if password.is_some() { &[&parts[0]] } else { &[&parts[0], &parts[1]] };
            for first in firsts {
                let listed = read(first, "", first);
                assert!(listed.error.is_none(), "{tag}: {:?}", listed.error);
                assert_eq!(cant_change(first), Some(edit::SPLIT), "{tag}");
            }
            let back = dir.join("back");
            let _ = std::fs::remove_dir_all(&back);
            std::fs::create_dir(&back).expect("dir");
            extract_all(&parts[0], &s(&back), &mut Vec::new()).unwrap_or_else(|e| panic!("{tag}: {e}"));
            let got = files_under(&back);
            assert_eq!(got.get("Holiday\\big.bin"), Some(&big), "{tag}: {:?}", got.keys().collect::<Vec<_>>());
            assert_eq!(got.get("Holiday\\notes.txt").map(Vec::as_slice), Some(&b"cut into parts"[..]), "{tag}");
            // One file read straight out of the set.
            let mut read_back = Vec::new();
            read_file(&format!("{}\\Holiday\\big.bin", parts[0]), &mut |d| {
                read_back.extend_from_slice(d);
                true
            })
            .unwrap_or_else(|e| panic!("{tag}: {e}"));
            assert_eq!(read_back, big, "{tag}");
            for p in &parts {
                std::fs::remove_file(p).expect("remove");
            }
        }
    }
    // A missing last part: said, not a crash.
    let out = s(&dir.join("Short.7z"));
    pack_with(&plan, &out, Format::SevenZ, None).expect("pack");
    let parts = cut_into_parts(&out, 4).expect("cut");
    std::fs::remove_file(&parts[3]).expect("remove");
    assert_eq!(read(&parts[0], "", &parts[0]).error.as_deref(), Some(DAMAGED_SPLIT));
    // A missing middle or first part: named.
    std::fs::remove_file(&parts[1]).expect("remove");
    assert_eq!(read(&parts[0], "", &parts[0]).error.as_deref(), Some("\u{201c}Short.7z.002\u{201d} is missing."));
    std::fs::remove_file(&parts[0]).expect("remove");
    assert_eq!(read(&parts[2], "", &parts[2]).error.as_deref(), Some("\u{201c}Short.7z.001\u{201d} is missing."));
}

#[test]
fn split_names_are_known() {
    assert_eq!(split_base("Holiday.7z.002"), Some("Holiday.7z"));
    assert_eq!(split_base("C:\\x\\Holiday.zip.001"), Some("C:\\x\\Holiday.zip"));
    assert_eq!(split_base("Holiday.7z"), None);
    assert_eq!(split_base("notes.txt.001"), None);
    assert_eq!(split_base("Holiday.7z.01"), None);
    assert_eq!(kind_of("Holiday.7z.003"), Some(Kind::SevenZ));
    assert_eq!(kind_of("Holiday.zip.010"), Some(Kind::Zip));
    assert_eq!(part_names("a.zip", 2), vec!["a.zip.001".to_string(), "a.zip.002".to_string()]);
    // A file smaller than the parts asked for: one byte each, no empty parts.
    let dir = scratch("parts-tiny");
    let f = s(&dir.join("t.zip"));
    std::fs::write(&f, b"abc").expect("write");
    let parts = cut_into_parts(&f, 10).expect("cut");
    assert_eq!(parts.len(), 3);
    assert_eq!(std::fs::read(&parts[2]).expect("part"), b"c");
    // By size: 10 bytes in parts of 4 is 4 + 4 + 2; one that fits stays as it is.
    let f = s(&dir.join("ten.7z"));
    std::fs::write(&f, b"0123456789").expect("write");
    let parts = cut_by_size(&f, 4).expect("cut");
    assert_eq!(parts.iter().map(|p| std::fs::read(p).expect("part")).collect::<Vec<_>>(), vec![b"0123".to_vec(), b"4567".to_vec(), b"89".to_vec()]);
    let f = s(&dir.join("small.7z"));
    std::fs::write(&f, b"abc").expect("write");
    assert_eq!(cut_by_size(&f, 4).expect("one part"), vec![f.clone()]);
    // Too many parts: refused, the file left whole.
    let f = s(&dir.join("many.zip"));
    std::fs::write(&f, vec![1u8; 2000]).expect("write");
    assert!(cut_by_size(&f, 1).is_err());
    assert_eq!(std::fs::metadata(&f).expect("whole").len(), 2000);
}

/// Zip and 7z files Glint makes with a password: locked (a 7z's names too), and they read back.
#[test]
fn packing_with_a_password() {
    let dir = scratch("pw-pack");
    let top = dir.join("Trip ✓");
    std::fs::create_dir_all(top.join("empty")).expect("dirs");
    std::fs::write(top.join("notes.txt"), "packed with a password").expect("write");
    std::fs::write(top.join("numbers.txt"), numbers()).expect("write");
    std::fs::write(top.join("photo.jpg"), [7u8; 5000]).expect("write");
    let plan = plan_pack(&[s(&top)], &AtomicBool::new(false)).expect("plan").expect("not stopped");
    for format in [Format::Zip, Format::SevenZ] {
        let out = s(&dir.join(format!("Trip{}", format.ext())));
        pack_with(&plan, &out, format, Some("pässwörd 1")).unwrap_or_else(|e| panic!("{format:?}: {e}"));
        let listed = read(&out, "", &out);
        match format {
            Format::Zip => assert!(listed.error.is_none(), "zip names stay readable"),
            _ => assert_eq!(listed.error.as_deref(), Some("\u{201c}Trip.7z\u{201d} has a password.")),
        }
        let back = dir.join(format!("back-{}", &format.ext()[1..]));
        std::fs::create_dir(&back).expect("dir");
        if format == Format::Zip {
            assert!(extract_all(&out, &s(&back), &mut Vec::new()).is_err(), "locked");
        }
        set_password(&out, "pässwörd 1");
        extract_all(&out, &s(&back), &mut Vec::new()).unwrap_or_else(|e| panic!("{format:?}: {e}"));
        let got = files_under(&back);
        assert_eq!(got.get("Trip ✓\\notes.txt").map(Vec::as_slice), Some(&b"packed with a password"[..]), "{format:?}: {:?}", got.keys().collect::<Vec<_>>());
        assert_eq!(got.get("Trip ✓\\numbers.txt"), Some(&numbers()), "{format:?}");
        assert_eq!(got.get("Trip ✓\\photo.jpg").map(Vec::len), Some(5000), "{format:?}");
        assert!(back.join("Trip ✓").join("empty").is_dir(), "{format:?}");
    }
    // Only folders: the 7z's names are still locked.
    let empty = dir.join("Only folders");
    std::fs::create_dir_all(empty.join("a").join("b")).expect("dirs");
    let plan = plan_pack(&[s(&empty)], &AtomicBool::new(false)).expect("plan").expect("not stopped");
    let out = s(&dir.join("Only folders.7z"));
    pack_with(&plan, &out, Format::SevenZ, Some("x")).expect("pack");
    assert!(read(&out, "", &out).error.is_some_and(|e| e.contains("has a password")));
    set_password(&out, "x");
    assert!(read(&out, "", &out).error.is_none());
    // No password (or an empty one): as before.
    let out = s(&dir.join("Open.7z"));
    pack_with(&plan, &out, Format::SevenZ, Some("")).expect("pack");
    assert!(read(&out, "", &out).error.is_none());
}

/// "Use multiple cores" follows the PC's real core count: one or two cores pack on one (the same
/// as off, no hidden pieces), more keep one core free.
#[test]
fn multiple_cores_leaves_one_free_and_never_assumes_more() {
    assert_eq!(cores_to_pack_on(0), 1);
    assert_eq!(cores_to_pack_on(1), 1);
    assert_eq!(cores_to_pack_on(2), 1);
    assert_eq!(cores_to_pack_on(4), 3);
    assert_eq!(cores_to_pack_on(16), 15);
}

/// "Use all cores": a zip packed several files at once is the same as one packed one by one -
/// every file, folder, date and password - with big files going through hidden pieces next to the
/// new zip, which are all gone after. A 7z packs either way too.
#[test]
fn zip_packed_on_all_cores_is_the_same_as_on_one() {
    let dir = scratch("all-cores");
    let top = dir.join("Many");
    std::fs::create_dir_all(top.join("deep").join("deeper")).expect("mkdir");
    std::fs::create_dir_all(top.join("empty")).expect("mkdir");
    for i in 0..60u32 {
        let at = if i % 3 == 0 { top.join("deep") } else { top.clone() };
        std::fs::write(at.join(format!("file {i:02}.txt")), format!("{i} ").repeat(i as usize * 50)).expect("write");
    }
    std::fs::write(top.join("deep").join("deeper").join("zero.txt"), b"").expect("write");
    // Bigger than a piece kept in memory: packed into a hidden file first.
    let big: Vec<u8> = (0..(9u32 << 20)).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    std::fs::write(top.join("big one.bin"), &big).expect("write");
    std::fs::write(top.join("deep").join("big two.bin"), &big[..(9 << 20) - 7]).expect("write");
    let never = AtomicBool::new(false);
    let plan = plan_pack(&[s(&top)], &never).expect("plan").expect("not stopped");
    for all in [true, false] {
        set_pack_all_cores(all);
        for format in [Format::Zip, Format::SevenZ] {
            let out = dir.join(format!("Many {all}{}", format.ext()));
            pack(&plan, &s(&out), format).unwrap_or_else(|e| panic!("{all} {format:?}: {e}"));
            let back = dir.join(format!("back {all} {}", format.ext().replace('.', "")));
            std::fs::create_dir_all(&back).expect("mkdir");
            extract_all(&s(&out), &s(&back), &mut Vec::new()).expect("extract");
            assert_eq!(tree(&back.join("Many")), tree(&top), "{all} {format:?}");
        }
        // Locked: every file opens with the password, in the plan's order.
        let out = dir.join(format!("Locked {all}.zip"));
        pack_with(&plan, &s(&out), Format::Zip, Some("pässword")).expect("pack");
        let mut z = zip::ZipArchive::new(File::open(&out).expect("open")).expect("zip");
        let names: Vec<String> = z.file_names().map(|n| n.expect("name").into_owned()).collect();
        let wanted: Vec<String> = plan.items.iter().map(|p| if p.is_dir { format!("{}/", p.name) } else { p.name.clone() }).collect();
        assert_eq!(names.len(), wanted.len());
        for i in 0..z.len() {
            let mut f = z.by_index_decrypt(i, "pässword".as_bytes()).expect("opens");
            let mut got = Vec::new();
            f.read_to_end(&mut got).expect("read");
            let name = f.name().expect("name").to_string();
            assert_eq!(name, wanted[i], "same order");
            if !f.is_dir() {
                let on_disk = dir.join(name.replace('/', "\\"));
                assert_eq!(got, std::fs::read(&on_disk).expect("read"), "{name}");
            }
        }
    }
    set_pack_all_cores(false);
    let left: Vec<String> = std::fs::read_dir(&dir).expect("list").filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".part")).collect();
    assert!(left.is_empty(), "pieces left behind: {left:?}");
}

/// CANCEL while a zip is being packed on several cores, with big files in hidden pieces next to
/// it: the zip and every piece are gone after.
#[test]
fn zip_cancelled_while_packing_on_all_cores_leaves_nothing() {
    let dir = scratch("all-cores-cancel");
    let top = dir.join("Big");
    std::fs::create_dir_all(&top).expect("mkdir");
    let mut seed = 7u32;
    let big: Vec<u8> = (0..(24u32 << 20))
        .map(|_| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 24) as u8
        })
        .collect();
    for i in 0..8 {
        std::fs::write(top.join(format!("big {i}.bin")), &big).expect("write");
    }
    for i in 0..40 {
        std::fs::write(top.join(format!("small {i}.txt")), format!("{i} ").repeat(2000)).expect("write");
    }
    let never = AtomicBool::new(false);
    let plan = plan_pack(&[s(&top)], &never).expect("plan").expect("not stopped");
    set_pack_all_cores(true);
    let label = format!("archive test: cancelled on all cores {}", std::process::id());
    let ticket = crate::fileops::copyqueue::Ticket::join(label.clone());
    assert!(ticket.wait_turn());
    let id = crate::fileops::copyqueue::shown().into_iter().find(|t| t.label == label).expect("listed").id;
    let out = dir.join("Big.zip");
    let parts = |dir: &Path| -> Vec<String> {
        std::fs::read_dir(dir).expect("list").filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".part")).collect()
    };
    let watch = dir.clone();
    let canceller = std::thread::spawn(move || {
        let start = Instant::now();
        // CANCEL once a piece is being packed next to the zip.
        while parts(&watch).is_empty() && start.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let seen = !parts(&watch).is_empty();
        crate::fileops::copyqueue::cancel(id);
        seen
    });
    let result = pack(&plan, &s(&out), Format::Zip);
    let seen = canceller.join().expect("canceller");
    drop(ticket);
    assert!(seen, "a piece was being packed when CANCEL came");
    assert_eq!(result.expect_err("cancelled"), CANCELLED);
    assert!(!out.exists(), "the half-made zip is removed");
    let left = parts(&dir);
    assert!(left.is_empty(), "pieces left behind: {left:?}");
}

/// "Use multiple cores" is off until the person turns it on: a new install packs on one core.
#[test]
fn multiple_cores_is_off_by_default() {
    assert!(!crate::settings::Settings::default().pack_all_cores);
}

#[test]
fn cutting_by_size_never_removes_a_part_file_already_there() {
    let dir = scratch("cut-keeps-later-part");
    let zip = dir.join("Docs.zip");
    std::fs::write(&zip, vec![7u8; 5000]).unwrap();
    std::fs::write(dir.join("Docs.zip.004"), b"keep me").unwrap();
    let parts = cut_by_size(&s(&zip), 1024).expect("cut");
    assert_eq!(std::fs::read(dir.join("Docs.zip.004")).unwrap(), b"keep me");
    let names: Vec<String> = parts.iter().map(|p| crate::folder::file_name(p).to_string()).collect();
    assert_eq!(names, ["Docs (2).zip.001", "Docs (2).zip.002", "Docs (2).zip.003", "Docs (2).zip.004", "Docs (2).zip.005"]);
    let total: u64 = parts.iter().map(|p| std::fs::metadata(p).unwrap().len()).sum();
    assert_eq!(total, 5000);
    assert!(!zip.exists());
    // Cut into a set number of parts: the same.
    let other = dir.join("Other.7z");
    std::fs::write(&other, vec![1u8; 300]).unwrap();
    std::fs::write(dir.join("Other.7z.001"), b"mine").unwrap();
    let parts = cut_into_parts(&s(&other), 3).expect("cut");
    assert_eq!(std::fs::read(dir.join("Other.7z.001")).unwrap(), b"mine");
    assert_eq!(crate::folder::file_name(&parts[0]), "Other (2).7z.001");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_small_file_late_in_a_split_or_solid_rar_counts_what_comes_before_it() {
    for set in ["vol5", "vol5solid"] {
        let dir = scratch(&format!("cost-{set}"));
        let first = split_fixture(&dir, set, 4);
        // The last file comes after big.bin (150,000 bytes), which is unpacked to get to it.
        let (_, items) = list(&first).expect("list");
        let last = items.iter().filter(|i| !i.is_dir).max_by_key(|i| i.index).expect("a file");
        let all: u64 = items.iter().filter(|i| !i.is_dir).map(|i| i.size).sum();
        let cost = unpack_size(&first, std::slice::from_ref(&last.path)).expect("size");
        assert_eq!(cost, all, "{set}: {}", last.path);
        assert!(cost >= 150_000, "{set}: {cost}");
        assert_eq!(extract_at_most(&first, std::slice::from_ref(&last.path), 1000, "too much").map(|_| ()), Err("too much".to_string()), "{set}");
        let _ = std::fs::remove_dir_all(&dir);
    }
    // One solid rar on its own: the same (its files after the first need those before them).
    let dir = scratch("cost-solid");
    let a = fixture(&dir, "rar5-solid.rar");
    let (opened, items) = list(&a).expect("list");
    let Opened::Rar(set) = &opened else { panic!("a rar") };
    assert!(set.solid());
    if let Some(last) = items.iter().filter(|i| !i.is_dir).max_by_key(|i| i.index) {
        let all: u64 = items.iter().filter(|i| !i.is_dir && i.index <= last.index).map(|i| i.size).sum();
        assert_eq!(unpack_size_in(&opened, &items, std::slice::from_ref(&last.path)), all);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn multi_core_zip_packs_big_files_only_a_little_ahead_of_the_writer() {
    let gb = 1024 * 1024 * 1024u64;
    // 16 files of 2 GB: one being written, nothing more packed ahead on the disk.
    let big = big_ahead_sums(&[2 * gb; 16]);
    assert!(may_pack(0, 0, 16, &big));
    assert!(!may_pack(1, 0, 16, &big), "a second 2 GB copy would sit next to the zip");
    assert!(may_pack(5, 5, 16, &big), "the next one to go in always may");
    // Small files (packed in memory): as far ahead as before.
    let small = big_ahead_sums(&[1024; 40]);
    assert!(may_pack(15, 0, 16, &small) && !may_pack(16, 0, 16, &small));
    // Middling ones: a few at once.
    let mid = big_ahead_sums(&[300 * 1024 * 1024; 20]);
    assert!(may_pack(5, 0, 16, &mid) && !may_pack(7, 0, 16, &mid));
}

#[test]
fn a_stray_later_part_doesnt_block_a_complete_split_archive() {
    let dir = scratch("stray-part");
    let a = dir.join("Holiday.7z");
    let noise: Vec<u8> = (0..20_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
    archive_with(&a, &[("photo.bin", &noise), ("note.txt", b"sun")]);
    let len = std::fs::metadata(&a).unwrap().len();
    let parts = cut_by_size(&s(&a), len * 2 / 3).expect("cut");
    assert_eq!(parts.len(), 2);
    std::fs::write(dir.join("Holiday.7z.004"), b"old leftover").unwrap();
    let first = s(&dir.join("Holiday.7z.001"));
    let listed = read(&first, "", &first);
    assert!(listed.error.is_none(), "{:?}", listed.error);
    assert_eq!(listed.entries.len(), 2);
    // A part really missing in the middle is still named.
    std::fs::rename(dir.join("Holiday.7z.002"), dir.join("Holiday.7z.003")).unwrap();
    assert_eq!(read(&first, "", &first).error.as_deref(), Some("\u{201c}Holiday.7z.002\u{201d} is missing."));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_file_that_was_empty_when_found_but_grew_is_packed_as_it_is_now() {
    let dir = scratch("grew");
    let top = dir.join("Logs");
    std::fs::create_dir_all(&top).unwrap();
    std::fs::write(top.join("log.txt"), b"").unwrap();
    std::fs::write(top.join("other.txt"), b"x").unwrap();
    let plan = plan_pack(&[s(&top)], &AtomicBool::new(false)).expect("plan").expect("not stopped");
    std::fs::write(top.join("log.txt"), b"hello").unwrap();
    for format in [Format::Zip, Format::SevenZ] {
        let out = dir.join(format!("Logs{}", format.ext()));
        pack(&plan, &s(&out), format).expect("pack");
        let back = dir.join(format!("back{}", format.ext().replace('.', "")));
        std::fs::create_dir_all(&back).unwrap();
        extract_all(&s(&out), &s(&back), &mut Vec::new()).expect("extract");
        assert_eq!(std::fs::read(back.join("Logs").join("log.txt")).unwrap(), b"hello", "{format:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_take_out_folder_is_made_even_when_its_archives_folder_was_just_cleared_away() {
    // The start-up clean-up (`forget_old_versions`, on its own thread, or another Glint starting)
    // removes an archive's folder once it's empty: one just made for a take-out can go before its
    // numbered folder is made in it.
    let dir = scratch("take-out-race");
    let home = dir.join("0123456789ab");
    let _ = std::fs::remove_dir_all(&home);
    let made = fresh_folder_in(&home).expect("a folder all the same");
    assert!(Path::new(&made).is_dir(), "{made}");
    assert_eq!(crate::folder::file_name(&made), "1");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Balanced and Fastest pack with a small dictionary (256 KB at most), so a block's pieces are small.
#[test]
fn balanced_and_fastest_use_a_small_dictionary() {
    const M: u64 = 1024 * 1024;
    assert_eq!(lzma2_setup(64 * M, 15, 256 << 10), (256 << 10, 15));
    assert_eq!(lzma2_setup(100 * 1024, 15, 256 << 10), (128 << 10, 1));
    assert_eq!(solid_block(15, 256 << 10), 64 * M);
}

/// Speed check of Compress to 7z on a PC, not run with the others: `GLINT_SPEED_DIR=<empty test
/// folder> cargo test --release speed_check -- --ignored --nocapture`. It makes about 1 GB of
/// made-up files there (sound, random bytes, tables and 2,000 small files), packs them with each
/// "7z packing" choice on all cores, prints MB/s and the size left, unpacks one of them to check
/// it, and deletes everything it made.
#[test]
#[ignore]
fn speed_check() {
    use crate::settings::PackSpeed;
    let Ok(dir) = std::env::var("GLINT_SPEED_DIR") else { return };
    let root = Path::new(&dir).join("speed-check");
    let data = root.join("data");
    std::fs::create_dir_all(&data).expect("make the test folder");
    let mut seed: u32 = 0x1234_5678;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    const MB: usize = 1 << 20;
    for i in 0..8 {
        let mut v = Vec::with_capacity(64 * MB);
        let (f1, f2) = (0.01 + f64::from(rnd() % 100) * 0.0005, 0.002 + f64::from(rnd() % 100) * 0.0001);
        let mut t = 0f64;
        while v.len() < 64 * MB {
            t += 1.0;
            let n = f64::from(rnd() % 64) - 32.0;
            v.extend_from_slice(&(((t * f1).sin() * 7000.0 + (t * f2).sin() * 4000.0 + n) as i16).to_le_bytes());
            v.extend_from_slice(&(((t * f1 + 0.5).sin() * 6000.0 + (t * f2).cos() * 3000.0 + n) as i16).to_le_bytes());
        }
        std::fs::write(data.join(format!("music_{i}.wav")), &v).expect("write");
    }
    for i in 0..4 {
        let v: Vec<u8> = (0..16 * MB).flat_map(|_| rnd().to_le_bytes()).collect();
        std::fs::write(data.join(format!("packed_{i}.dat")), &v).expect("write");
        let mut text = String::with_capacity(64 * MB);
        let mut row = 0;
        while text.len() < 64 * MB {
            row += 1;
            text += &format!("prop_{:05}\t{row}\t{:.3}\t{:.3}\t{}\n", rnd() % 3000, f64::from(rnd() % 10000) / 7.0, f64::from(rnd() % 500) * 0.25, ["rock", "tree", "car", "lamp"][(rnd() % 4) as usize]);
        }
        std::fs::write(data.join(format!("props_{i}.txt")), &text).expect("write");
    }
    let small = data.join("small");
    std::fs::create_dir_all(&small).expect("make");
    for i in 0..2000 {
        let text: String = (0..200).map(|j| format!("line {j} of file {i}: {}\n", rnd() % 1000)).collect();
        std::fs::write(small.join(format!("note_{i}.txt")), text).expect("write");
    }
    let never = AtomicBool::new(false);
    let plan = plan_pack(&[s(&data)], &never).expect("plan").expect("not stopped");
    println!("made-up test files: {:.0} MB | PC cores {}", plan.total as f64 / 1e6, std::thread::available_parallelism().map_or(1, |n| n.get()));
    set_pack_all_cores(true);
    for (name, speed) in [("Smallest", PackSpeed::Smallest), ("Balanced", PackSpeed::Balanced), ("Fastest", PackSpeed::Fastest)] {
        set_pack_speed(speed);
        let out = root.join(format!("{name}.7z"));
        let began = Instant::now();
        pack(&plan, &s(&out), Format::SevenZ).expect("pack");
        let secs = began.elapsed().as_secs_f64();
        let size = std::fs::metadata(&out).expect("size").len();
        let mut checked = "-";
        if speed == PackSpeed::Balanced {
            let back = root.join("back");
            extract_all(&s(&out), &s(&back), &mut Vec::new()).expect("unpack");
            assert_eq!(tree(&back.join("data")), tree(&data), "unpacked files differ");
            std::fs::remove_dir_all(&back).expect("clean up");
            checked = "unpacked, same";
        }
        println!("{name:<10} {:>7.1} MB/s  {:>5.1}% of the size left  {checked}", plan.total as f64 / 1e6 / secs, size as f64 * 100.0 / plan.total as f64);
        std::fs::remove_file(&out).expect("clean up");
    }
    set_pack_speed(PackSpeed::Balanced);
    set_pack_all_cores(false);
    std::fs::remove_dir_all(&root).expect("clean up");
}

#[test]
fn count_says_what_opening_the_archive_shows() {
    let dir = std::env::temp_dir().join(format!("glint-archive-count-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let counted = |path: &str| count(path, Box::new(|| false));
    // Two files, a folder only its files name, and one with an entry of its own: four at the top.
    let zip = dir.join("Photos \u{1F600} #1.zip").to_string_lossy().into_owned();
    let mut w = zip::ZipWriter::new(File::create(&zip).unwrap());
    let plain = zip::write::SimpleFileOptions::default();
    for name in ["a.txt", "b.txt", "Beach/1.jpg", "beach/2.jpg", "Beach/deep/3.jpg"] {
        w.start_file(name, plain).unwrap();
        w.write_all(b"x").unwrap();
    }
    w.add_directory("empty/", plain).unwrap();
    w.finish().unwrap();
    assert_eq!(counted(&zip), Contents::Items(4));
    assert_eq!(read(&zip, "", &zip).entries.len(), 4, "the same as opening it");
    // Nothing in it; not an archive; not there.
    let empty = dir.join("empty.zip").to_string_lossy().into_owned();
    zip::ZipWriter::new(File::create(&empty).unwrap()).finish().unwrap();
    assert_eq!(counted(&empty), Contents::Items(0));
    for name in ["junk.zip", "junk.7z", "junk.rar"] {
        let junk = dir.join(name).to_string_lossy().into_owned();
        std::fs::write(&junk, vec![0x55u8; 5000]).unwrap();
        assert_eq!(counted(&junk), Contents::Unknown, "{name}");
        std::fs::write(&junk, b"").unwrap();
        assert_eq!(counted(&junk), Contents::Unknown, "an empty {name}");
    }
    assert_eq!(counted(&format!("{zip}.gone.zip")), Contents::Unknown);
    // Stopped before it's read, and nothing of that is left for the next one.
    assert_eq!(count(&zip, Box::new(|| true)), Contents::Stopped);
    assert_eq!(counted(&zip), Contents::Items(4));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn count_never_asks_for_a_password() {
    let dir = std::env::temp_dir().join(format!("glint-archive-count-locked-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let put = |name: &str, bytes: &[u8]| {
        let path = dir.join(name).to_string_lossy().into_owned();
        std::fs::write(&path, bytes).unwrap();
        path
    };
    // The names are locked too: no number, and nobody is asked.
    for path in [put("hidden.7z", include_bytes!("testdata/hidden.7z")), put("hidden.rar", include_bytes!("testdata/rar5-hidden.rar")), put("hidden4.rar", include_bytes!("testdata/rar4-hidden.rar"))] {
        assert_eq!(count(&path, Box::new(|| false)), Contents::Locked, "{path}");
        assert_eq!(take_ask(), None, "{path}");
        assert!(!has_password(&path));
    }
    // Only the files are locked: their names can be counted, as opening it lists them.
    for path in [put("locked.7z", include_bytes!("testdata/locked.7z")), put("locked.rar", include_bytes!("testdata/rar5-locked.rar")), put("aes.zip", include_bytes!("testdata/aes256.zip")), put("plain.rar", include_bytes!("testdata/rar5-plain.rar"))] {
        let shown = read(&path, "", &path);
        assert_eq!(shown.error, None);
        assert_eq!(count(&path, Box::new(|| false)), Contents::Items(shown.entries.len()), "{path}");
        assert_eq!(take_ask(), None, "{path}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn counting_gives_up_at_its_limits() {
    let watch = |left: u64, secs: u64| WATCH.with(|w| *w.borrow_mut() = Some(Watch { until: Instant::now() + Duration::from_secs(secs), left, stop: Box::new(|| false), ended: None }));
    let end = || WATCH.with(|w| w.borrow_mut().take()).and_then(|w| w.ended);
    watch(10, 60);
    assert_eq!((watched(7).ok(), watched(7).ok(), watched(7).ok()), (Some(7), Some(3), None), "as much as is left");
    assert_eq!(end(), Some(Contents::Unknown));
    watch(1000, 0);
    assert!(watched(1).is_err(), "out of time");
    assert_eq!(end(), Some(Contents::Unknown));
    assert_eq!(watched(5_000_000).ok(), Some(5_000_000), "no limits otherwise");
}

/// With "Use Zstandard" on, a zip and a 7z hold it and unpack to the same files, locked or not.
#[test]
fn zstandard_zip_and_7z_unpack_to_the_same_files() {
    let t = Scratch::new("zstandard");
    let top = t.dir("In");
    std::fs::write(top.join("words.txt"), "some words that repeat ".repeat(50_000)).expect("write");
    std::fs::write(top.join("small.txt"), "a").expect("write");
    let never = AtomicBool::new(false);
    let plan = plan_pack(&[s(&top)], &never).expect("plan").expect("not stopped");
    set_pack_zstandard(true);
    let made: Vec<_> = [Format::Zip, Format::SevenZ].into_iter().map(|format| {
        let out = t.join(&format!("open{}", format.ext()));
        pack(&plan, &s(&out), format).expect("pack");
        let locked = t.join(&format!("locked{}", format.ext()));
        pack_with(&plan, &s(&locked), format, Some("pw")).expect("pack locked");
        out
    }).collect();
    set_pack_zstandard(false);
    let mut zip = zip::ZipArchive::new(File::open(&made[0]).expect("open")).expect("zip");
    assert_eq!(zip.by_name("In/words.txt").expect("entry").compression(), zip::CompressionMethod::Zstd);
    let a = sevenz_rust2::Archive::open(&made[1]).expect("open");
    assert!(a.blocks.iter().all(|b| b.coders.iter().all(|c| c.encoder_method_id() == sevenz_rust2::EncoderMethod::ID_ZSTD)));
    for (i, out) in made.iter().enumerate() {
        assert!(std::fs::metadata(out).expect("size").len() < 100_000);
        let back = t.dir(&format!("back{i}"));
        extract_all(&s(out), &s(&back), &mut Vec::new()).expect("unpack");
        assert_eq!(tree(&back.join("In")), tree(&top));
    }
}

/// How long unpacking takes, and clicking through the folders of an archive. Only when asked for:
/// `GLINT_SPEED_DIR=<empty test folder> cargo test --release unpack_speed_check -- --ignored
/// --nocapture`. It makes three sets of made-up files there (10,000 files of 4 KB in one folder,
/// the same in 100 folders, and 500 files of 1 MB), packs each as a zip and a 7z (a rar too, where
/// WinRAR is), and unpacks each three times. The quickest of the three is the one to compare. Everything it made
/// is deleted again.
#[test]
#[ignore]
fn unpack_speed_check() {
    let Ok(dir) = std::env::var("GLINT_SPEED_DIR") else { return };
    let root = Path::new(&dir).join("unpack-speed-check");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("make the test folder");
    let mut seed: u32 = 0x1234_5678;
    // Words and numbers with some random bytes between them: it packs to about half.
    let mut made_up = |size: usize| {
        let mut v = Vec::with_capacity(size + 64);
        while v.len() < size {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            v.extend_from_slice(format!("item {} of the list\t", seed % 1000).as_bytes());
            v.extend((0..12).map(|i| (seed.rotate_left(i * 5) ^ (i * 77)) as u8));
        }
        v.truncate(size);
        v
    };
    let never = AtomicBool::new(false);
    set_pack_all_cores(true);
    for (what, files, size, folders) in [("10,000 x 4 KB, one folder", 10_000, 4096, 1), ("10,000 x 4 KB, 100 folders", 10_000, 4096, 100), ("500 x 1 MB", 500, 1 << 20, 5)] {
        let data = root.join("data");
        for f in 0..folders {
            std::fs::create_dir_all(data.join(format!("folder {f}"))).expect("make");
        }
        for i in 0..files {
            std::fs::write(data.join(format!("folder {}", i % folders)).join(format!("file {i}.dat")), made_up(size)).expect("write");
        }
        let plan = plan_pack(&[s(&data)], &never).expect("plan").expect("not stopped");
        let mut formats = vec![Format::Zip, Format::SevenZ];
        if winrar().is_some() {
            formats.push(Format::Rar);
        }
        let packed: Vec<(PathBuf, &str)> = formats
            .into_iter()
            .map(|format| {
                let out = root.join(format!("packed{}", format.ext()));
                pack(&plan, &s(&out), format).expect("pack");
                (out, format.ext())
            })
            .collect();
        std::fs::remove_dir_all(&data).expect("clean up");
        for (archive, ext) in &packed {
            let mut times = Vec::new();
            for _ in 0..3 {
                let to = root.join("out");
                std::fs::create_dir(&to).expect("make");
                let began = Instant::now();
                extract_all(&s(archive), &s(&to), &mut Vec::new()).expect("unpack");
                times.push(began.elapsed().as_millis());
                assert_eq!(files_in(&to), files, "every file came out");
                std::fs::remove_dir_all(&to).expect("clean up");
                std::thread::sleep(Duration::from_secs(1));
            }
            eprintln!("unpack {what:<27} {ext:<4} {:>6} ms   (all three: {times:?})", times.iter().min().expect("three"));
            // Ten clicks from folder to folder inside it: the folder shown goes once the next one is there.
            let mut shown = read(&s(archive), "data", &format!("{}\\data", s(archive)));
            let began = Instant::now();
            for i in 0..10 {
                let inner = format!("data\\folder {}", i % folders);
                shown = read(&s(archive), &inner, &format!("{}\\{inner}", s(archive)));
                assert_eq!(shown.entries.len(), files / folders, "{:?}", shown.error);
            }
            eprintln!("browse {what:<27} {ext:<4} {:>6.1} ms a folder", began.elapsed().as_secs_f64() * 100.0);
            drop(shown);
            std::fs::remove_file(archive).expect("clean up");
        }
    }
    set_pack_all_cores(false);
    std::fs::remove_dir_all(&root).expect("clean up");
}

/// How many files there are under `dir`.
fn files_in(dir: &Path) -> usize {
    std::fs::read_dir(dir).expect("list").flatten().map(|e| if e.file_type().is_ok_and(|t| t.is_dir()) { files_in(&e.path()) } else { 1 }).sum()
}

// ------------------------------------------------------------ the "downloaded" mark

const DOWNLOADED: &str = "[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=https://example.com/a.zip\r\n";

/// The text of a file's mark, or None when it has none.
fn mark_on(file: &Path) -> Option<String> {
    std::fs::read_to_string(mark_stream(file)).ok()
}

/// Gives `file` this mark. False on a drive that keeps none (then there's nothing to test).
fn marked(file: &Path, text: &str) -> bool {
    let there = std::fs::write(mark_stream(file), text).is_ok() && mark_on(file).as_deref() == Some(text);
    if !there {
        eprintln!("no streams on this drive: marks aren't tested");
    }
    there
}

/// The marks of every file under `dir`.
fn marks_under(dir: &Path) -> Vec<Option<String>> {
    files_under(dir).keys().map(|name| mark_on(&dir.join(name))).collect()
}

#[test]
fn files_out_of_a_downloaded_archive_are_marked_as_it_is() {
    let t = Scratch::new("marks");
    let zip = t.join("a.zip");
    let seven = t.join("a.7z");
    // (An empty file too: a 7z keeps those apart.)
    for a in [&zip, &seven] {
        archive_with(a, &[("one.txt", b"one"), ("docs/two.txt", b"two"), ("docs/empty.txt", b"")]);
    }
    let rars: Vec<PathBuf> = ["rar5-plain.rar", "rar5-solid.rar"].iter().map(|n| PathBuf::from(fixture(&t.0, n))).collect();
    for (i, a) in [zip, seven].iter().chain(&rars).enumerate() {
        let plain = t.dir(&format!("plain{i}"));
        extract_all(&s(a), &s(&plain), &mut Vec::new()).expect("extract");
        assert!(marks_under(&plain).iter().all(Option::is_none), "{a:?}: no mark, none given");
        if !marked(a, DOWNLOADED) {
            return;
        }
        // Extract here.
        let out = t.dir(&format!("out{i}"));
        extract_all(&s(a), &s(&out), &mut Vec::new()).expect("extract");
        assert_eq!(files_under(&out), files_under(&plain), "{a:?}");
        assert!(marks_under(&out).iter().all(|m| m.as_deref() == Some(DOWNLOADED)), "{a:?}: {:?}", marks_under(&out));
        // The mark doesn't cost them their dates.
        for name in files_under(&plain).keys() {
            let of = |d: &Path| std::fs::metadata(d.join(name)).expect("there").modified().expect("date");
            if of(&plain).elapsed().is_ok_and(|age| age > Duration::from_secs(24 * 3600)) {
                assert_eq!(of(&plain), of(&out), "{a:?} {name}");
            }
        }
        // To Glint's temporary folder, to open or copy them.
        let top = names(&read(&s(a), "", &s(a)))[0].trim_end_matches('\\').to_string();
        let (tmp, tops) = extract_at_most(&s(a), &[top], u64::MAX, "").expect("take out");
        assert!(!tops.is_empty());
        let given = marks_under(Path::new(&tmp));
        assert!(!given.is_empty() && given.iter().all(|m| m.as_deref() == Some(DOWNLOADED)), "{a:?}");
        let _ = std::fs::remove_dir_all(tmp);
    }
}

#[test]
fn an_archive_in_a_downloaded_archive_passes_the_mark_on() {
    let t = Scratch::new("marksin");
    let outer = t.join("outer.zip");
    zip_with(&outer, &[("in.zip", &zip_bytes(&[("deep.txt", b"deep")]))]);
    let take = |n: &str| {
        let out = t.dir(n);
        extract(&s(&outer), &["in.zip\\deep.txt".to_string()], &s(&out)).expect("take out");
        mark_on(&out.join("deep.txt"))
    };
    // Looked into before it's marked: the copy taken out then has no mark yet.
    let date = std::fs::metadata(&outer).expect("there").modified().expect("date");
    assert_eq!(take("before"), None);
    if !marked(&outer, DOWNLOADED) {
        return;
    }
    // (With the date it had, so that same copy is found again.)
    File::options().write(true).open(&outer).expect("open").set_modified(date).expect("date");
    assert_eq!(take("marked").as_deref(), Some(DOWNLOADED));
    std::fs::remove_file(mark_stream(&outer)).expect("unblock");
    File::options().write(true).open(&outer).expect("open").set_modified(date).expect("date");
    assert_eq!(take("after"), None, "cleared in its Properties");
}

#[test]
fn the_strictest_part_of_a_split_archive_counts() {
    let t = Scratch::new("markparts");
    let zip = t.join("parts.zip");
    zip_with(&zip, &[("a.bin", &noise(200_000, 9))]);
    let parts = cut_into_parts(&s(&zip), 3).expect("cut");
    if !marked(Path::new(&parts[1]), "[ZoneTransfer]\r\nZoneId=4\r\n") || !marked(Path::new(&parts[2]), DOWNLOADED) {
        return;
    }
    let out = t.dir("out");
    extract_all(&parts[0], &s(&out), &mut Vec::new()).expect("extract");
    assert_eq!(mark_on(&out.join("a.bin")).as_deref(), Some("[ZoneTransfer]\r\nZoneId=4\r\n"));
    // A split rar is one too.
    let dir = t.dir("rar");
    let first = split_fixture(&dir, "vol5", 4);
    let last = std::fs::read_dir(&dir).expect("list").flatten().map(|e| e.path()).max().expect("parts");
    assert_ne!(s(&last), first, "it has more than one part");
    assert!(marked(&last, DOWNLOADED));
    let out = t.dir("rarout");
    extract_all(&first, &s(&out), &mut Vec::new()).expect("extract");
    assert!(marks_under(&out).iter().all(|m| m.as_deref() == Some(DOWNLOADED)));
}

#[test]
fn a_changed_archive_keeps_its_mark() {
    let t = Scratch::new("markchange");
    for name in ["a.zip", "a.7z"] {
        let a = t.join(name);
        archive_with(&a, &[("one.txt", b"one"), ("two.txt", b"two")]);
        if !marked(&a, DOWNLOADED) {
            return;
        }
        change(&s(&a), &Change::Remove(vec!["one.txt".into()]), &AtomicBool::new(false)).expect("change").expect("changed");
        assert_eq!(mark_on(&a).as_deref(), Some(DOWNLOADED), "{name}");
    }
}

#[test]
fn a_marks_zone_is_read() {
    assert_eq!(zone_of(DOWNLOADED.as_bytes()), Some(3));
    assert_eq!(zone_of(b"[ZoneTransfer]\nzoneid = 4"), Some(4));
    assert_eq!(zone_of(b"[ZoneTransfer]\r\nReferrerUrl=C:\\ZoneId=1\r\nZoneId=2"), Some(2));
    assert_eq!(zone_of(b"[ZoneTransfer]\r\nZoneId=x"), None);
    assert_eq!(zone_of(b""), None);
    assert_eq!(zone_of(FROM_INTERNET.1), Some(FROM_INTERNET.0));
}

/// Files go without the mark where it can't be kept, and come out all the same.
#[test]
fn a_mark_that_cant_be_kept_stops_nothing() {
    let t = Scratch::new("markless");
    let mark = Mark { text: DOWNLOADED.into(), refused: AtomicBool::new(false) };
    mark.put_on(&t.join("not there").join("a.txt"));
    let mark = Mark { text: DOWNLOADED.into(), refused: AtomicBool::new(true) };
    let file = new_file(&t.join("a.txt"), Some(&mark)).expect("made");
    drop(file);
    assert_eq!(mark_on(&t.join("a.txt")), None);
    assert!(new_file(&t.join("a.txt"), Some(&mark)).is_err(), "never written over");
}

// ------------------------------------------------------------ several files at once

/// Runs `f` with this many files unpacked at once.
fn at_a_time<R>(workers: usize, f: impl FnOnce() -> R) -> R {
    WORKERS.with(|w| w.set(Some(workers)));
    let r = f();
    WORKERS.with(|w| w.set(None));
    r
}

/// Every file under `dir` with what it holds and its date, and every folder with its date.
fn all_under(dir: &Path) -> BTreeMap<String, (Option<Vec<u8>>, u64)> {
    tree(dir).into_iter().map(|(path, data)| {
        let date = modified(&dir.join(path.trim_end_matches('\\')));
        (path, (data, date))
    }).collect()
}

/// A folder with 400 files in 23 folders in it, some empty and one big, and an empty folder.
fn many_files(t: &Scratch) -> PathBuf {
    let top = t.dir("Many");
    for i in 0..400u32 {
        let dir = top.join(format!("folder {}", i % 23)).join("in it");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let data = match i {
            200 => noise(3 << 20, 5),
            i if i % 40 == 0 => Vec::new(),
            i => format!("file {i} ").repeat((i as usize * 37) % 3000).into_bytes(),
        };
        let path = dir.join(format!("{i}.txt"));
        std::fs::write(&path, data).expect("write");
        let date = UNIX_EPOCH + Duration::from_secs(1_500_000_000 + u64::from(i) * 100);
        File::options().write(true).open(&path).expect("open").set_modified(date).expect("date");
    }
    std::fs::create_dir_all(top.join("empty")).expect("mkdir");
    top
}

#[test]
fn files_unpacked_at_once_are_the_same_as_one_by_one() {
    let t = Scratch::new("atonce");
    let top = many_files(&t);
    let plan = plan_pack(&[s(&top)], &AtomicBool::new(false)).expect("plan").expect("not stopped");
    for (n, (format, password)) in [(Format::Zip, None), (Format::Zip, Some("pw")), (Format::SevenZ, None), (Format::SevenZ, Some("pw"))].into_iter().enumerate() {
        let archive = t.join(&format!("many {n}{}", format.ext()));
        pack_with(&plan, &s(&archive), format, password).expect("pack");
        if let Some(password) = password {
            set_password(&s(&archive), password);
        }
        let unpacked = |workers: usize| {
            let out = t.dir(&format!("out {n} {workers}"));
            at_a_time(workers, || extract_all(&s(&archive), &s(&out), &mut Vec::new())).expect("unpack");
            assert_eq!(files_under(&out.join("Many")), files_under(&top), "{n}, {workers} at once");
            all_under(&out)
        };
        let one = unpacked(1);
        for workers in [2, 7, 16] {
            assert!(unpacked(workers) == one, "{n}, {workers} at once: dates and folders too");
        }
        // Only some of it, as the menu's Extract selected and a drag do.
        let out = t.dir(&format!("some {n}"));
        let some: Vec<String> = [3, 4, 20].iter().map(|i| format!("Many\\folder {i}")).collect();
        at_a_time(8, || extract(&s(&archive), &some, &s(&out))).expect("take out");
        assert_eq!(names_in(&out), ["folder 20", "folder 3", "folder 4"]);
        for i in [3, 4, 20] {
            assert_eq!(files_under(&out.join(format!("folder {i}"))), files_under(&top.join(format!("folder {i}"))), "{n}");
        }
    }
}

/// The same name many times in a zip: those only reached through their own headers come out too.
#[test]
fn hidden_entries_come_out_right_at_once() {
    let t = Scratch::new("hiddenonce");
    let zip = t.join("dup.zip");
    let data: Vec<Vec<u8>> = (0..60).map(|i| format!("this is number {i} ").repeat(i + 1).into_bytes()).collect();
    let names: Vec<String> = (0..60).map(|i| format!("f{i:02}.txt")).collect();
    zip_with(&zip, &names.iter().zip(&data).map(|(n, d)| (n.as_str(), d.as_slice())).collect::<Vec<_>>());
    for name in &names[..40] {
        patch(&zip, name.as_bytes(), b"f00.txt");
    }
    let out = |n: usize| {
        let out = t.dir(&format!("out{n}"));
        at_a_time(n, || extract_all(&s(&zip), &s(&out), &mut Vec::new())).expect("unpack");
        files_under(&out)
    };
    let one = out(1);
    let mut got: Vec<&Vec<u8>> = one.values().collect();
    let mut want: Vec<&Vec<u8>> = data.iter().collect();
    (got.sort(), want.sort());
    assert!(got == want, "each with its own data");
    assert!(out(8) == one);
}

#[test]
fn a_damaged_file_stops_them_all_and_leaves_no_half() {
    let t = Scratch::new("badonce");
    let data = noise(300_000, 3);
    let names: Vec<String> = (0..80).map(|i| format!("d{}/f{i:02}.bin", i % 5)).collect();
    for ext in ["zip", "7z"] {
        let archive = t.join(&format!("bad.{ext}"));
        archive_with(&archive, &names.iter().map(|n| (n.as_str(), data.as_slice())).collect::<Vec<_>>());
        // (Random bytes are stored as they are: the 41st of the files gets a wrong one.)
        let mut bytes = std::fs::read(&archive).expect("read");
        let at = bytes.windows(16).enumerate().filter(|(_, w)| *w == &data[1000..1016]).map(|(i, _)| i).nth(40).expect("the 41st");
        bytes[at] ^= 0x5A;
        std::fs::write(&archive, bytes).expect("write");
        for workers in [1, 8] {
            let out = t.dir(&format!("out {ext} {workers}"));
            let mut made = Vec::new();
            let err = at_a_time(workers, || extract_all(&s(&archive), &s(&out), &mut made)).expect_err("damaged");
            assert!(err.contains("f40.bin") || ext == "7z", "{err}");
            assert_eq!(take_ask(), None, "nothing about a password");
            let there = files_under(&out);
            assert!(there.len() < 80 && !there.contains_key("d0\\f40.bin"), "{ext} {workers}: {}", there.len());
            assert!(there.values().all(|d| *d == data), "{ext} {workers}: what's there is whole");
            assert_eq!(made.len(), 5, "every top item is known, to be cleaned up");
        }
    }
}

/// The error of a thread that helps is this thread's: the window asks it for the password.
#[test]
fn a_second_password_is_asked_for_from_any_thread() {
    use zip::unstable::write::FileOptionsExt;
    let t = Scratch::new("askonce");
    let zip = t.join("two.zip");
    let mut w = zip::ZipWriter::new(File::create(&zip).expect("create"));
    for i in 0..40 {
        // (The first is the smallest: the password is checked with that one.)
        let password: &[u8] = if i < 30 { b"one" } else { b"two" };
        let opts = zip::write::SimpleFileOptions::default().with_deprecated_encryption(password).expect("lock");
        w.start_file(format!("{i}.txt"), opts).expect("start");
        w.write_all(&noise(1000 + i * 10, i as u64)).expect("write");
    }
    w.finish().expect("finish");
    set_password(&s(&zip), "one");
    let out = t.dir("out");
    let err = at_a_time(6, || extract_all(&s(&zip), &s(&out), &mut Vec::new())).expect_err("another password");
    assert!(err.starts_with("Wrong password"), "{err}");
    assert_eq!(take_ask().map(|a| (a.archive, a.wrong)), Some((s(&zip), true)));
    for (name, data) in files_under(&out) {
        let i: usize = name.trim_end_matches(".txt").parse().expect("number");
        assert!(data == noise(1000 + i * 10, i as u64), "{name}: what's there is whole");
    }
}

#[test]
fn a_file_in_the_way_is_never_written_over_at_once() {
    let t = Scratch::new("wayonce");
    let top = many_files(&t);
    let plan = plan_pack(&[s(&top)], &AtomicBool::new(false)).expect("plan").expect("not stopped");
    for format in [Format::Zip, Format::SevenZ] {
        let archive = t.join(&format!("many{}", format.ext()));
        pack(&plan, &s(&archive), format).expect("pack");
        let out = t.dir(&format!("out{}", format.ext()));
        let there = out.join("Many").join("folder 5").join("in it").join("5.txt");
        std::fs::create_dir_all(there.parent().expect("parent")).expect("mkdir");
        std::fs::write(&there, "mine").expect("write");
        let err = at_a_time(8, || extract(&s(&archive), &["Many".to_string()], &s(&out))).expect_err("in the way");
        assert!(err.contains("5.txt"), "{err}");
        assert_eq!(std::fs::read(&there).expect("there"), b"mine");
        let whole = files_under(&top);
        for (name, data) in files_under(&out.join("Many")).iter().filter(|(n, _)| *n != "folder 5\\in it\\5.txt") {
            assert!(whole[name] == *data, "{name}: what's there is whole");
        }
    }
}

#[test]
fn a_cancel_stops_every_thread_and_leaves_no_half() {
    let t = Scratch::new("cancelonce");
    let data = noise(300_000, 11);
    let names: Vec<String> = (0..120).map(|i| format!("d{}/f{i}.bin", i % 6)).collect();
    for ext in ["zip", "7z"] {
        let archive = t.join(&format!("big.{ext}"));
        archive_with(&archive, &names.iter().map(|n| (n.as_str(), data.as_slice())).collect::<Vec<_>>());
        let label = format!("archive test: cancelled at once {ext} {}", std::process::id());
        let ticket = crate::fileops::copyqueue::Ticket::join(label.clone());
        assert!(ticket.wait_turn());
        let id = crate::fileops::copyqueue::shown().into_iter().find(|t| t.label == label).expect("listed").id;
        let out = t.dir(&format!("out {ext}"));
        let watch = out.clone();
        // CANCEL once some files are there: more than the 8 being written, so at least one is whole.
        let canceller = std::thread::spawn(move || {
            let start = Instant::now();
            while files_in(&watch) < 9 && start.elapsed() < Duration::from_secs(20) {
                std::thread::sleep(Duration::from_millis(1));
            }
            crate::fileops::copyqueue::cancel(id);
        });
        let mut made = Vec::new();
        let result = at_a_time(8, || extract_all(&s(&archive), &s(&out), &mut made));
        canceller.join().expect("canceller");
        drop(ticket);
        assert_eq!(result, Err(CANCELLED.to_string()), "{ext}");
        let there = files_under(&out);
        assert!((1..120).contains(&there.len()), "{ext}: {}", there.len());
        assert!(there.values().all(|d| *d == data), "{ext}: what's there is whole");
        assert_eq!(made.len(), 6);
    }
}

#[test]
fn files_of_different_folders_take_turns_in_stretches() {
    let item = Item { path: "x".into(), is_dir: false, size: 10, modified: 0, locked: false, index: 0, hidden: None };
    let paths: Vec<PathBuf> = (0..5000).map(|i| PathBuf::from(format!("C:\\out\\{}\\{i}", i / 100))).collect();
    let files: Vec<(&Item, &Path)> = paths.iter().map(|p| (&item, p.as_path())).collect();
    let order = in_turns(&files);
    assert_eq!(order.iter().copied().collect::<BTreeSet<_>>().len(), 5000, "each once");
    assert_eq!(&order[..4], [0, 100, 200, 300], "folder after folder");
    assert!(order[..2048].iter().all(|&i| i < 2048), "but not far ahead in the archive");
    // Big files: a stretch is over sooner.
    let big = Item { size: 20 << 20, ..item };
    let files: Vec<(&Item, &Path)> = paths.iter().map(|p| (&big, p.as_path())).collect();
    assert_eq!(&in_turns(&files)[..4], [0, 1, 2, 3]);
    assert!(in_turns(&[]).is_empty());
}

#[test]
fn a_few_small_files_are_unpacked_one_by_one() {
    let item = |size| Item { path: "x".into(), is_dir: false, size, modified: 0, locked: false, index: 0, hidden: None };
    let out = std::env::temp_dir().join("x.txt");
    let many = |n: usize, size: u64| vec![item(size); n];
    let at_once = |archive: &str, items: &[Item]| unpackers(archive, &items.iter().map(|i| (i, out.as_path())).collect::<Vec<_>>());
    let here = s(&std::env::temp_dir().join("a.zip"));
    assert_eq!(at_once(&here, &many(15, 1000)), 1);
    assert_eq!(at_once(&here, &many(1, 1 << 30)), 1);
    assert_eq!(at_once("\\\\server\\share\\a.zip", &many(1000, 1000)), 1, "over the network");
    assert!((1..=MOST_AT_ONCE).contains(&at_once(&here, &many(1000, 1000))));
    assert!(at_once(&here, &many(2, 1 << 30)) <= 2);
}

#[test]
fn a_rars_files_are_unpacked_at_once() {
    let t = Scratch::new("raronce");
    for (name, password) in [("rar5-many.rar", ""), ("rar4-many.rar", ""), ("rar5-plain.rar", ""), ("rar5-solid.rar", ""), ("rar5-locked.rar", "password"), ("rar4-locked.rar", "password"), ("rar4-mixed.rar", "known-pass")] {
        let rar = fixture(&t.0, name);
        if !password.is_empty() {
            set_password(&rar, password);
        }
        let unpacked = |workers: usize| {
            let out = t.dir(&format!("{name} {workers}"));
            at_a_time(workers, || extract_all(&rar, &s(&out), &mut Vec::new())).unwrap_or_else(|e| panic!("{name}, {workers} at once: {e}"));
            // (Folders the rar doesn't list have the time they were made.)
            let mut all = all_under(&out);
            all.retain(|_, (data, _)| data.is_some());
            all
        };
        let one = unpacked(1);
        assert!(!one.is_empty());
        for workers in [2, 8] {
            assert!(unpacked(workers) == one, "{name}, {workers} at once");
        }
        if name.contains("many") {
            assert_eq!(one.values().filter(|(data, _)| data.is_some()).count(), 60, "{name}");
            let want = "this is file 33 ".repeat(33 * 7 + 1).into_bytes();
            assert!(one["d3\\f33.txt"].0.as_ref() == Some(&want), "{name}");
        }
    }
}

#[test]
fn a_damaged_file_in_a_rar_stops_them_all_and_leaves_no_half() {
    let t = Scratch::new("rarbad");
    for name in ["rar5-many.rar", "rar4-many.rar"] {
        let rar = PathBuf::from(fixture(&t.0, name));
        let good = t.dir(&format!("good {name}"));
        extract_all(&s(&rar), &s(&good), &mut Vec::new()).expect("unpack");
        let good = files_under(&good);
        // The packed data of the 41st file comes after its name in its header.
        let mut bytes = std::fs::read(&rar).expect("read");
        let at = bytes.windows(7).position(|w| w == b"f40.txt").expect("its header") + 7 + 24;
        bytes[at] ^= 0xFF;
        std::fs::write(&rar, bytes).expect("write");
        for workers in [1, 6] {
            let out = t.dir(&format!("out {name} {workers}"));
            let mut made = Vec::new();
            let err = at_a_time(workers, || extract_all(&s(&rar), &s(&out), &mut made)).expect_err("damaged");
            assert_eq!(err, DAMAGED_RAR, "{name} {workers}");
            let there = files_under(&out);
            assert!(there.len() < 60 && !there.contains_key("d0\\f40.txt"), "{name} {workers}: {}", there.len());
            assert!(there.iter().all(|(n, d)| good[n] == *d), "{name} {workers}: what's there is whole");
            assert_eq!(made.len(), 5);
        }
    }
}

#[test]
fn a_rars_dictionary_and_room_say_how_many_threads() {
    assert_eq!(rar5_dictionary(0), 128 << 10);
    assert_eq!(rar5_dictionary(8 << 10), 32 << 20);
    assert_eq!(rar5_dictionary(1 | 8 << 10 | 16 << 15), 48 << 20, "RAR 7 has sizes in between");
    let t = Scratch::new("rarroom");
    let rar = |name: &str| match list(&fixture(&t.0, name)).expect("list") {
        (Opened::Rar(set), items) => (set, items),
        _ => panic!("a rar"),
    };
    let out = Path::new("C:\\out");
    for (name, most) in [("rar5-many.rar", 8), ("rar5-solid.rar", 1)] {
        let (set, items) = rar(name);
        let files: Vec<(&Item, &Path)> = items.iter().map(|i| (i, out)).collect();
        assert!((1..=most).contains(&set.unpackers(8, &files)), "{name}");
        assert_eq!(set.unpackers(1, &files), 1);
    }
}

/// Small files of a solid block are written by other threads: all of them are there at the end, and
/// no more than so much of them is ever held.
#[test]
fn small_files_wait_their_turn_and_all_get_written() {
    let meter = Meter::new(0);
    let item = Item { path: "x".into(), is_dir: false, size: 0, modified: 0, locked: false, index: 0, hidden: None };
    let out = Path::new("x");
    let outbox = Outbox::default();
    let most = AtomicU64::new(0);
    let written = std::thread::scope(|s| {
        let writers: Vec<_> = (0..3)
            .map(|_| {
                s.spawn(|| {
                    let mut n = 0;
                    while let Some(one) = outbox.take(&meter) {
                        most.fetch_max(outbox.held.lock().unwrap().bytes as u64, Ordering::SeqCst);
                        outbox.written(one.data.len());
                        n += 1;
                    }
                    n
                })
            })
            .collect();
        for i in 0..200 {
            outbox.put(&meter, Small { item: &item, out, data: vec![0; if i % 10 == 0 { 0 } else { 1 << 20 }] }).expect("room");
        }
        outbox.close();
        writers.into_iter().map(|w| w.join().unwrap()).sum::<usize>()
    });
    assert_eq!(written, 200);
    assert_eq!(outbox.held.lock().unwrap().bytes, 0);
    assert!(most.load(Ordering::SeqCst) <= MOST_WAITING as u64);
    // Everything stops: nobody waits for ever, for a file or for room.
    let outbox = Outbox::default();
    outbox.put(&meter, Small { item: &item, out, data: vec![0; MOST_WAITING] }).expect("room");
    std::thread::scope(|s| {
        let full = s.spawn(|| outbox.put(&meter, Small { item: &item, out, data: vec![0; 10] }));
        std::thread::sleep(Duration::from_millis(50));
        meter.stop();
        assert_eq!(full.join().unwrap(), Err(CANCELLED.to_string()));
    });
    assert!(outbox.take(&meter).is_none());
}

#[test]
fn a_7zs_blocks_are_unpacked_at_once_as_far_as_memory_goes() {
    let t = Scratch::new("sevenblocks");
    let seven = t.join("a.7z");
    seven_with(&seven, &(0..5).map(|i| (["a", "b", "c", "d", "e"][i], &b"some text"[..])).collect::<Vec<_>>());
    let (Opened::SevenZ(a, _), _) = list(&s(&seven)).expect("list") else { panic!("a 7z") };
    assert_eq!(a.blocks.len(), 5);
    let blocks: Vec<(usize, usize)> = (0..5).map(|b| (b, b)).collect();
    let (one, threads) = blocks_at_once(1, &a, &blocks);
    assert_eq!(one, 1);
    assert!((1..=4).contains(&threads), "as many threads for the one block as ever");
    let (n, threads) = blocks_at_once(16, &a, &blocks);
    assert!((1..=5).contains(&n) && (n < 4 || threads == 1), "{n} {threads}");
    // (The packer's usual dictionary, 8 MB, and a little.)
    let needs = block_memory(&a.blocks[0]);
    assert!((8 << 20..16 << 20).contains(&needs), "{needs}");
}

/// Whether the quick look at a zip's end finds nothing hidden in it.
fn whole(path: &Path) -> Option<bool> {
    has_every_entry(&open_zip(&s(path)).expect("open"))
}

#[test]
fn a_zip_with_nothing_hidden_is_told_by_its_end() {
    let t = Scratch::new("everyentry");
    let plain = t.join("plain.zip");
    zip_with(&plain, &[("a.txt", b"one"), ("docs/", b""), ("docs/b.txt", b"two")]);
    assert_eq!(whole(&plain), Some(true));
    // With a comment, and with a program in front (a zip that unpacks itself).
    let mut bytes = std::fs::read(&plain).expect("read");
    let end = bytes.len() - 2;
    bytes[end..].copy_from_slice(&5u16.to_le_bytes());
    bytes.extend(b"hello");
    let noted = t.join("noted.zip");
    std::fs::write(&noted, &bytes).expect("write");
    assert_eq!(whole(&noted), Some(true));
    let front = t.join("front.zip");
    std::fs::write(&front, [b"MZ something in front".as_slice(), &std::fs::read(&plain).expect("read")].concat()).expect("write");
    assert_eq!(whole(&front), Some(true));
    // One name twice: the zip library has one entry fewer than the zip says.
    let dup = t.join("dup.zip");
    zip_with(&dup, &[("a.txt", b"one"), ("b.txt", b"two!")]);
    patch(&dup, b"b.txt", b"a.txt");
    assert_eq!(whole(&dup), Some(false));
    assert_eq!(names(&read(&s(&dup), "", "")), ["a (2).txt", "a.txt"]);
    // A zip whose end says one entry too few, with that one hidden: still found out.
    let mut bytes = std::fs::read(&dup).expect("read");
    let end = bytes.len() - 22;
    bytes[end + 8..end + 12].copy_from_slice(&[1, 0, 1, 0]);
    let short = t.join("short.zip");
    std::fs::write(&short, &bytes).expect("write");
    assert_eq!(whole(&short), Some(false));
}

#[test]
fn a_zip_of_more_than_65535_files_is_told_by_its_end_too() {
    let t = Scratch::new("everyentry64");
    let many = t.join("many.zip");
    let mut w = zip::ZipWriter::new(io::BufWriter::new(File::create(&many).expect("create")));
    for i in 0..65_600 {
        w.start_file(format!("f/{i}"), zip::write::SimpleFileOptions::default()).expect("start");
    }
    w.finish().expect("finish");
    assert_eq!(whole(&many), Some(true));
    assert_eq!(read(&s(&many), "f", "").entries.len(), 65_600);
}

/// Gives a file this date (one from a while ago: a list of an archive changed just now isn't kept).
fn dated(path: &Path, seconds: u64) {
    File::options().write(true).open(path).and_then(|f| f.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds))).expect("set the date");
}

/// Whether a click from the folder `shown` to another in its archive uses the list kept. (Tests
/// run next to each other and only one list is kept at a time: a few tries.)
fn list_is_kept(archive: &str) -> bool {
    (0..20).any(|_| {
        let shown = read(archive, "", "");
        let next = read(archive, "docs", "");
        matches!((&shown.visit, &next.visit), (Some(a), Some(b)) if Arc::ptr_eq(a, b))
    })
}

#[test]
fn an_archives_list_is_kept_while_its_shown_and_never_outlives_a_change() {
    let t = Scratch::new("kept");
    let zip = t.join("kept.zip");
    let a = s(&zip);
    zip_with(&zip, &[("one.txt", b"1"), ("docs/a.txt", b"a"), ("docs/b.txt", b"b")]);
    assert!(read(&a, "", "").visit.is_none(), "changed a moment ago: not kept");
    dated(&zip, 1_600_000_000);
    assert!(list_is_kept(&a));
    // Written over with the same size: the date says so.
    let shown = read(&a, "", "");
    zip_with(&zip, &[("two.txt", b"1"), ("docs/c.txt", b"a"), ("docs/d.txt", b"b")]);
    dated(&zip, 1_600_000_100);
    assert_eq!(names(&read(&a, "docs", "")), ["c.txt", "d.txt"]);
    drop(shown);
    // Another size with the same date.
    let shown = read(&a, "", "");
    zip_with(&zip, &[("docs/longer name.txt", b"a")]);
    dated(&zip, 1_600_000_100);
    assert_eq!(names(&read(&a, "docs", "")), ["longer name.txt"]);
    // A password typed: listed again, with the folder from before still on screen.
    let before = read(&a, "", "");
    set_password(&a, "x");
    let after = read(&a, "", "");
    assert!(!matches!((&before.visit, &after.visit), (Some(a), Some(b)) if Arc::ptr_eq(a, b)));
    drop((shown, before, after));
    // Left: nothing of it stays in memory.
    let key = a.to_lowercase();
    assert!(KEPT.lock().expect("lock").as_ref().is_none_or(|k| k.archive != key));
}

#[test]
fn an_archive_changed_from_inside_is_listed_again() {
    let t = Scratch::new("keptedit");
    let zip = t.join("edit.zip");
    let a = s(&zip);
    zip_with(&zip, &[("docs/a.txt", b"a"), ("docs/b.txt", b"b")]);
    dated(&zip, 1_600_000_000);
    let shown = read(&a, "docs", "");
    assert_eq!(names(&shown), ["a.txt", "b.txt"]);
    let changed = change(&a, &Change::Remove(vec!["docs\\a.txt".into()]), &AtomicBool::new(false)).expect("change");
    assert!(changed.is_some());
    let key = a.to_lowercase();
    assert!(KEPT.lock().expect("lock").as_ref().is_none_or(|k| k.archive != key));
    assert_eq!(names(&read(&a, "docs", "")), ["b.txt"]);
    drop(shown);
}
