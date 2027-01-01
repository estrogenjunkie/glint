//! Windows' own Share window for the selected files (File buttons, filebuttons.rs): Nearby sharing,
//! mail and the apps that can take files, as File Explorer's Share.
//!
//! Windows asks for the files only once its window is open; they're looked up on a thread of their
//! own then (a file on a sleeping network drive could take long), so Glint never waits.

use std::cell::Cell;

use windows::core::{factory, Result, HSTRING};
use windows::ApplicationModel::DataTransfer::{DataRequestedEventArgs, DataTransferManager};
use windows::Foundation::TypedEventHandler;
use windows_collections::IIterable;
use windows::Storage::{IStorageItem, StorageFile};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Shell::IDataTransferManagerInterop;

thread_local! {
    /// The answer to Windows' question for the last share: the next one takes its place.
    static LAST: Cell<Option<i64>> = const { Cell::new(None) };
}

/// Opens Windows' Share window over `owner` for these files. False if Windows won't.
pub fn show(owner: HWND, paths: Vec<String>) -> bool {
    !paths.is_empty() && open(owner, paths).is_ok()
}

fn open(owner: HWND, paths: Vec<String>) -> Result<()> {
    let windows = factory::<DataTransferManager, IDataTransferManagerInterop>()?;
    // SAFETY: `owner` is our own live window, and this is its thread.
    let manager: DataTransferManager = unsafe { windows.GetForWindow(owner) }?;
    if let Some(token) = LAST.take() {
        let _ = manager.RemoveDataRequested(token);
    }
    let token = manager.DataRequested(&TypedEventHandler::<DataTransferManager, DataRequestedEventArgs>::new(move |_, args| {
        let request = args.ok()?.Request()?;
        let later = request.GetDeferral()?;
        request.Data()?.Properties()?.SetTitle(&HSTRING::from(title(&paths)))?;
        let paths = paths.clone();
        crate::shell::background("share", move || {
            let found = files(&paths).and_then(|f| request.Data()?.SetStorageItemsReadOnly(&IIterable::from(f)));
            if found.is_err() {
                let _ = request.FailWithDisplayText(&HSTRING::from("Failed to read the files."));
            }
            let _ = later.Complete();
        });
        Ok(())
    }))?;
    LAST.set(Some(token));
    // SAFETY: as above.
    unsafe { windows.ShowShareUIForWindow(owner) }
}

/// What the Share window calls them: the file's name, or how many there are.
fn title(paths: &[String]) -> String {
    match paths {
        [one] => one.rsplit('\\').next().unwrap_or(one).to_string(),
        many => format!("{} files", many.len()),
    }
}

fn files(paths: &[String]) -> Result<Vec<Option<IStorageItem>>> {
    use windows::core::Interface;
    paths.iter().map(|p| StorageFile::GetFileFromPathAsync(&HSTRING::from(p.as_str()))?.join()?.cast().map(Some)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_share_window_names_what_is_shared() {
        assert_eq!(title(&["C:\\a b\\Fotos \u{1F600}.jpg".into()]), "Fotos \u{1F600}.jpg");
        assert_eq!(title(&["C:\\a".into(), "C:\\b".into()]), "2 files");
    }

    /// The files are found as Windows wants them (no window opened).
    #[test]
    fn files_are_found_by_their_paths() {
        let dir = std::env::temp_dir().join(format!("glint-share-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let one = dir.join("sm\u{f8}r #1.txt");
        std::fs::write(&one, "x").unwrap();
        let path = one.to_str().unwrap().to_string();
        let found = std::thread::spawn({
            let path = path.clone();
            move || files(&[path]).map(|f| f.len())
        });
        assert_eq!(found.join().unwrap(), Ok(1));
        assert!(files(&[path + ".gone"]).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
