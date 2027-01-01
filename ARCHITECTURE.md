# How Glint is built

Glint is one Windows program written in Rust. It uses plain Win32 for its windows, Direct2D for
shapes and pictures, and DirectWrite for text, and it draws everything itself: the title bar, tabs,
toolbar, sidebar, file list, status bar, and the Settings window with its switches and drop-downs.
It uses no UI framework.

A few things are Windows' own on purpose: the text boxes (real EDIT controls, so typing, the caret
and input methods behave like the rest of Windows), popup menus (with Windows' own right-click items
merged in), file icons and thumbnails, the copy engine with its progress and conflict windows, drag
and drop, and the folder, colour and file pickers.

## How the pieces talk

- `main.rs` starts up and runs the message loop. `window.rs` owns the window, the renderer, the
  state (`AppState`) and the parts: title bar, toolbar, sidebar, file list, status bar and the
  pane on the right (details panel or Space preview).
- Each part implements `ui::Component`: it lays itself out, paints, and gets mouse, key and text-box
  events. It answers with an `Effect` (redraw, animate, a `Command`, a menu, a drag), and the window
  carries it out. Parts never touch the window directly.
- Commands about folders, tabs and files go to `AppState::run` (`app.rs`).
- The disk is never touched on the UI thread. Folder reads, drives, icons, thumbnails, searches,
  file jobs, the folder watch, Windows' menu items and settings saves all run on background
  threads, and send their results back through a channel plus a `PostMessage` that wakes the
  window. A result for something already left behind is dropped.
- Nothing animates unless something moves: an idle Glint uses no CPU.

## Files

All code is in `src/`.

| File | What it does |
|---|---|
| `main.rs` | Start-up (DPI, COM, the panic hook, command-line switches, becoming the main Glint, reading the settings, the first tabs) and the message loop. |
| `window.rs` | The main window: creates it, owns the parts and the state, routes Windows' messages to the parts, carries out their effects, opens menus, saves settings, hides in the background. |
| `window/drag.rs` | The window's side of drag and drop: where a drop would go, the highlight, scrolling near the edges, the drop's plan, dragging out. |
| `window/sorting.rs` | The window's side of Folder rules (the sort editor): opening it, keeping it docked beside the window, handing it its messages. |
| `ui.rs` | The contract between the window and its parts: `Component`, `Effect`, `Command`, `Menu`, `Rect`/`Point`, easing. |
| `frame.rs` | The custom window frame: no Windows caption, but edge resizing, snapping, the shadow, rounded corners and dark menus. |
| `winutil.rs` | Small window helpers the windows share, such as keeping a window on screen. |
| `render.rs` | The renderer: Direct2D target, brushes, shapes, icons, pictures, and DirectWrite text with a layout cache. |
| `theme.rs` | `Theme`: the skin in use as plain values (colours by role, shapes, sizes, font) plus fixed sizes in DIPs. |
| `parts.rs` | The skin's settings for the main window's parts (sizes, the selected row...), one list for reading skins and for the Skins window. |
| `waves.rs` | A skin's waves: two ribbons of thin wavy lines across the window. |
| `wallgif.rs` | A skin's wallpaper that is an animated GIF. |
| `eraicons.rs` | Icons in the style of older Windows, for a skin with `icons: classic`, `xp` or `aero`. |
| `retro.rs` | What older Windows drew its own way, for a skin with an `era`: 3D edges, window titles and caption buttons. |
| `retroctl.rs` | The controls of Glint's own windows and the scroll bars, as an older Windows drew them. |
| `retrolist.rs` | The column titles, Home and the status bar, as an older Windows drew them. |
| `retrotool.rs` | The toolbar as an older Windows drew it: its buttons, and the Address band or breadcrumbs. |
| `skinmenu.rs` | Popup menus drawn as an older Windows did, for a skin with menu colours. |
| `skin.rs` | Skins as text files: the format, the built-in skins (`skins/*.glint`), the person's own skins (list, save, rename, delete, export) and the skins folder's watch. |
| `skinwin.rs` | The Skins window (Settings > Appearance > EDIT SKINS…): picking, changing and making skins. |
| `logo.rs` | The title bar logo: the GLINT box, the chrome wordmark glint or GLiNT (embedded PNGs), or nothing. |
| `titlebar.rs` | The logo, tabs and their menu, "+", and the minimise / maximise / close buttons. |
| `toolbar.rs` | Sidebar switch, back / forward / up / refresh, the path, the search bar, and the SORT, VIEW and SETTINGS buttons. |
| `commandbox.rs` | The command box (Ctrl+U): actions with their shortcuts, Go to a path, search here, and select by pattern. |
| `pathbar.rs` | The clickable path, plus the shared box shapes (slanted, straight, rounded). |
| `sidebar.rs` | Quick access, Pinned, This PC (drives with usage bars, Network), Cloud and Linux, Tags, and the Recycle Bin and Settings at the bottom; folding, menus and drop targets. |
| `eject.rs` | The sidebar's eject button: which drives can be taken out, and asking Windows to let go of one. |
| `workspaces.rs` | The menus about workspaces, for the sidebar's row and a tab's right-click menu. |
| `sideicons.rs` | The sidebar's simple one-colour icons, drawn with lines. |
| `home.rs` | Home's page, laid out like File Explorer's: Quick access tiles, then Recent and Favorites. |
| `recent.rs` | Home's items: your folders, pinned folders, files opened lately, and favorites. |
| `extraplaces.rs` | Network, a computer's shared folders, a colour tag's page, and finding the OneDrive, other cloud and Linux folders. |
| `list.rs` | The virtualised file list in every view: header, rows, tiles, tree arrows, selection, keys, scrolling, columns, renaming, dragging. |
| `media.rs` | The Image dimensions and Duration columns: read in the background, kept per folder, and sorted by. |
| `tags.rs` | Colour tags: kept in their own file, the dot by a name, the `tag:` filter, and following moves and renames. |
| `foldersize.rs` | Folder sizes in the Size column, worked out in the background (on several threads on a solid-state drive). |
| `views.rs` | Where items go in each view (rows, columns, tiles) and how the arrow keys move. |
| `groups.rs` | Group by: the list's items under Date modified or Type headings, and folded groups. |
| `status.rs` | The status bar, the notes box when it's off, the memory figure and the red "Update needed" bar. |
| `rightpane.rs` | The pane right of the list: details panel or Space preview, and its splitter. |
| `details.rs` | The details panel (Alt+P): preview, name, chips, dates, and its buttons. |
| `preview.rs` | The Space preview: pictures with zoom and pan, text with line numbers, other files' details. |
| `highlight.rs` | Colours for code and settings files in the Space preview. |
| `anim.rs` | Animated GIFs for the Space preview, decoded with WIC off the UI thread. |
| `video.rs` | Playing videos in the Space preview, with Media Foundation. |
| `peek.rs` | Looking inside files off the UI thread: picture size, media length, folder counts, text, full-size pictures. |
| `thumbs.rs` | Thumbnails for the panel, the preview and the icon views, made on a few background threads and kept in an LRU cache. |
| `icons.rs` | File, drive and Recycle Bin icons, type names, and which extensions Windows knows. |
| `app.rs` | The state: tabs, history, listings, selection, sorting, the filter and subfolder search, navigation, background reads and the folder watch. |
| `app/files.rs` | File commands: copy, cut, paste, delete, rename, new folder and text file. |
| `app/places.rs` | Pinned folders, the Quick access places shown in the sidebar, and its folded headings. |
| `app/bin.rs` | The Recycle Bin's commands and its watch. |
| `app/dropping.rs` | Files dropped onto Glint: copy, move, shortcuts, delete, pin. |
| `app/life.rs` | Hiding in the background, coming back, and folders sent from outside. |
| `app/tree.rs` | The tree view: open folders in a tab, their items, their watches, switching views. |
| `app/skins.rs` | Using a skin: picking one, light and dark versions, applying changes. |
| `app/split.rs` | Split view: two folders side by side, and Open, Copy and Move to the other side. |
| `app/forms.rs` | What the form box asks for: naming a workspace, and renaming many files at once. |
| `app/workspaces.rs` | Workspaces: opening, leaving, saving, renaming and removing them, and undoing that. |
| `folder.rs` | The disk: reading folders, drives, sorting, the filter's rules, formatting sizes and dates, path helpers. |
| `lastseen.rs` | What a network folder held the last time it was read, for when the server is off or slow. |
| `search.rs` | Searching subfolders for the filter text on a few threads of its own. |
| `searchindex.rs` | The search index: what a search of a whole drive saw, kept in a file so the next one is quicker. |
| `sortrecipe.rs` | The custom sort order language: groups, `_first` / `_last`, `in <folder> (` … `)` (or the older `in <folder>:`), views per folder (`-large_icons`), typo hints. |
| `complete.rs` | Suggestions while typing a sort order. |
| `sortwin.rs` | Folder rules: the editor for the sort and view rules, with its live preview and presets. |
| `codebox.rs` | The box for typing code, with line numbers, colours and suggestions (the sort editor and the skin text view). |
| `watch.rs` | Watching the folder on screen (ReadDirectoryChangesW), folding bursts of changes into one. |
| `recycle.rs` | The Recycle Bin: listing, restoring, deleting for good, emptying, and its watch. |
| `fastbin.rs` | A fast way into the Recycle Bin for folders and many items on this PC's own drives, and to delete many files for good. |
| `fastcopy.rs` | A fast way to copy many files, or move them to another drive, between this PC's own solid-state drives: several at once. |
| `fileops.rs` | File jobs through Windows' copy engine, the clipboard, name checks. |
| `inuse.rs` | Which programs have a file open, to name them when a delete, move or rename fails. |
| `undo.rs` | Undo and redo for file jobs (Ctrl+Z and Ctrl+Y). |
| `copyqueue.rs` | The copy queue: big copies and moves run one at a time, with Pause and Cancel. |
| `queuebox.rs` | The copy queue's list at the bottom right of the window. |
| `archive.rs` | Zip, 7z and rar files: looking inside them like folders (the list of the one on screen is kept), extracting them (several files at once on solid-state drives), and making new zip and 7z files. |
| `archive/edit.rs` | Changing what's inside a zip or 7z: removing, renaming, moving and adding items, with Ctrl+Z. |
| `dupes.rs` | Finding duplicate files by their content. |
| `diskspace.rs` | Disk space (Ctrl+Shift+U): what fills a drive, worked out in the background. |
| `diskpage.rs` | Disk space's page, drawn in the file list's place: its buttons, Changes, clicks and the right-click menu. |
| `diskpage/ring.rs`, `diskpage/tree.rs`, `diskpage/drives.rs` | Its views: Big ring, Tree and map, All drives. |
| `diskpage/things.rs` | A folder or file on those views: its path, its menu, its colour. |
| `app/disk.rs` | Disk space in the app state: a look per drive, started when a tab opens it. |
| `dragdrop.rs` | OLE drag and drop: the drop target, the drop menu, dragging items out. |
| `ask.rs` | The question box ("Delete 3 items permanently?"). |
| `form.rs` | The form box: a small panel for typing a few things in, with a preview of what will happen. |
| `textbox.rs` | The EDIT control wrapper for the path box, the search bar, and the name and folder boxes. |
| `menu.rs` | The file list's right-click menus and which of Windows' items they keep. |
| `keymap.rs` | The keyboard shortcuts: which keys run what, and the ones changed in Settings. |
| `menuicons.rs` | The line icons beside the words in those menus. |
| `popup.rs` | Showing those menus, with Windows' items merged in. |
| `shellmenu.rs` | Windows' own right-click menu (IContextMenu) on a thread of its own. |
| `shell.rs` | Doors into Windows: open, Open with, the terminal, the clipboard, known folders, `shell:` places, light or dark. |
| `settings.rs` | settings.json and Glint's folder with config / cache / logs (and portable mode, which moves it). |
| `settingswin.rs` | Settings: a tab of the main window (a child window over the list), or a window of its own. |
| `settingswin/pages.rs` | The Settings window's pages, row by row, each bound to a setting. |
| `settingswin/icons.rs` | The one-colour pictures of its pages, and the gear on its tab. |
| `settingswin/flat.rs` | The Settings window drawn flat and small, as its approved mockup. |
| `kit.rs` | Controls drawn by Glint for its own windows: switch, drop-down, button, card, scroller. |
| `droplist.rs` | The open part of a drop-down box, drawn by Glint. |
| `life.rs` | How Glint runs: one main Glint, extra windows, background mode, command-line switches. |
| `registry.rs` | Default file explorer, Win+E, Start with Windows and the zip and 7z icon in the registry, per user. |
| `tray.rs` | The tray icon while Glint is hidden. |
| `winekey.rs` | Catching Win+E while Glint runs. |
| `catcher.rs` | "Temp Win+E fix": a tiny glint.exe that keeps Win+E opening Glint. |
| `directlaunch.rs` | Win+E on newer Windows 11 (25H2 and later), where Explorer no longer reads the old registry key. |
| `update.rs` | Looking for new versions and putting them in place. |
| `updatewin.rs` | The update prompt window (a required fix can only be installed, not skipped). |
| `log.rs` | The timing log (only when a switch asks for it) and the error log, with the crash report. |
| `bugreport.rs` | "System info" (Settings > About > COPY): a few lines about this Glint and Windows for a bug report. |
| `testhide.rs` | `GLINT_TEST_HIDDEN`: test copies run hidden and never take the front window. |

Outside `src/`:

- `build.rs` bakes `res/glint.rc` (icons, manifest, version info) into the exe, with rc.exe (MSVC)
  or windres (MinGW). The version is written only in `Cargo.toml`: `res/glint.rc` and
  `res/glint.manifest` are templates that `build.rs` fills in.
- `res/` holds the icon, the manifest, the licenses of parts from other projects, the logo (`res/logo/README.md` says how to rebuild it) and the
  README's screenshots.
- `skins/` holds the built-in skins, baked into the exe.
- To build on Linux for Windows, install mingw-w64, then run `rustup target add x86_64-pc-windows-gnu`
  and `cargo build --release --target x86_64-pc-windows-gnu`.

## Testing

`cargo test` runs the unit tests (on Windows, or under Wine when cross-compiling). Most files keep their tests at the end;
the four biggest have them in a file of their own: `skinwin/tests.rs`, `skin/tests.rs`, `archive/tests.rs` and
`list/tests.rs`. Useful
environment variables (most are listed at the top of `main.rs`): `GLINT_SETTINGS_DIR` keeps settings
elsewhere, `GLINT_TEST_REGISTRY` puts registry changes under a test key, `GLINT_TEST_BIN` uses a
pretend Recycle Bin, and `GLINT_FRAME_LOG`, `GLINT_WATCH_LOG` and `GLINT_THUMB_LOG` log timings.
