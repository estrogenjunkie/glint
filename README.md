<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="res/logo/glint-wordmark-dark.svg">
    <img src="res/logo/glint-wordmark-light.svg" width="260" alt="Glint">
  </picture>
</p>

<p align="center">
  <b>A fast, lightweight file explorer for Windows 10 and 11.</b><br>
  Tabs, split view, previews and skins in one small <code>Glint.exe</code>. No installer.
</p>

<p align="center">
  <a href="https://github.com/estrogenjunkie/glint/releases/latest"><img src="https://img.shields.io/github/v/release/estrogenjunkie/glint?label=version" alt="Latest version"></a>
  <a href="https://github.com/estrogenjunkie/glint/releases"><img src="https://img.shields.io/github/downloads/estrogenjunkie/glint/total" alt="Downloads"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Glint%20License-blue" alt="License"></a>
</p>

<p align="center">
  <a href="https://github.com/estrogenjunkie/glint/releases/latest"><b>Download</b></a> ·
  <a href="CHANGELOG.md">Changelog</a> ·
  <a href="https://github.com/estrogenjunkie/glint/issues">Report a bug</a>
</p>

<p align="center">
  <img src="res/screenshots/home.png" width="900" alt="Glint's Home page with pinned folders, recent files and a text preview">
</p>

<table>
  <tr>
    <td width="33%" valign="top"><b>Fast</b><br>Starts instantly and stays light on memory.</td>
    <td width="33%" valign="top"><b>One file</b><br>No installer. Run it from any folder or a USB stick.</td>
    <td width="33%" valign="top"><b>Yours</b><br>Three built-in skins, more to download, or make your own with a wallpaper.</td>
  </tr>
</table>

**Contents:** [Features](#features) · [Screenshots](#screenshots) · [Installation](#installation) ·
[Keyboard shortcuts](#keyboard-shortcuts) · [Default file explorer](#default-file-explorer) ·
[Settings and data](#settings-and-data) · [Building from source](#building-from-source)

## Features

<table>
  <tr>
    <td width="50%" valign="top">
      <h4>Navigation</h4>
      <ul>
        <li><b>Tabs</b>, with pinned tabs and workspaces</li>
        <li><b>Split view</b> for two folders side by side</li>
        <li><b>Sidebar</b> with Quick access, pinned folders and drives</li>
        <li><b>Path bar</b> you can click or type into</li>
        <li><b>Home</b> with your folders, recent files and Favourites</li>
        <li><b>Command box</b> for commands, settings, folders and searches</li>
      </ul>
    </td>
    <td width="50%" valign="top">
      <h4>Viewing files</h4>
      <ul>
        <li><b>Views</b>: icons with thumbnails, list, details and tree</li>
        <li><b>Preview</b> for pictures, GIFs, videos, text, code and PDFs</li>
        <li><b>Details panel</b></li>
        <li><b>Folder sizes</b> and <b>colour tags</b></li>
        <li><b>Disk space</b>: the biggest folders, what changed and space by type</li>
      </ul>
    </td>
  </tr>
  <tr>
    <td valign="top">
      <h4>File management</h4>
      <ul>
        <li><b>Copy, move, rename and delete</b> through Windows, so the Recycle Bin works as usual</li>
        <li><b>Drag and drop</b> between Glint, File Explorer and other apps</li>
        <li><b>Undo and redo</b>, and a <b>copy queue</b> with pause and cancel</li>
        <li><b>Search bar</b> for this folder, subfolders, every drive or text inside files</li>
        <li><b>Zip, 7z and rar</b> open like folders, passwords too. Zip and 7z can be created, edited and split</li>
        <li><b>Rename all</b> and <b>Find duplicates</b></li>
      </ul>
    </td>
    <td valign="top">
      <h4>Customisation</h4>
      <ul>
        <li><b>Skins</b>: Lilac, with a light version, plus Chrome</li>
        <li><b>More skins</b>: AMD Radeon, NVIDIA and Gunmetal (<a href="more-skins">download</a>, then Import in the Skins window)</li>
        <li><b>Skins window</b> to make your own, with a picture or GIF wallpaper</li>
        <li><b>Folder rules</b>: a sort order and view for each folder (<a href="DOCUMENTATION.md">docs</a>)</li>
        <li><b>Keyboard shortcuts</b> you can change</li>
      </ul>
      <h4>Windows</h4>
      <ul>
        <li><b>Default file explorer</b> for folders, drives and Win+E (optional)</li>
        <li><b>Background mode</b>: new windows open instantly</li>
        <li><b>Automatic updates</b> from GitHub, if you turn them on</li>
      </ul>
    </td>
  </tr>
</table>

## Screenshots

<p align="center">
  <img src="res/screenshots/skins.gif" width="900" alt="Switching skins in Settings > Appearance">
  <br><sub>Switching skins</sub>
</p>

<p align="center">
  <img src="res/screenshots/preview.png" width="900" alt="A Pictures folder with the preview open on a picture">
  <br><sub>Preview</sub>
</p>

## Installation

Requires Windows 10 or 11, 64-bit.

1. Download `Glint.exe` from the [latest release](https://github.com/estrogenjunkie/glint/releases/latest).
2. Put it in a folder of its own.
3. Run it.

> [!NOTE]
> Glint isn't code-signed, so Windows may show "Windows protected your PC".
> Click **More info**, then **Run anyway**.

- **Network:** Glint only goes online to check GitHub for updates. Turn off **Check for updates automatically** in **Settings > About** to stop this.
- **Portable mode:** turn on **Settings > About > Portable mode** to keep Glint's files next to `Glint.exe`.

<details>
<summary>Uninstalling</summary>

1. In **Settings > General**, turn off **Open folders and drives in Glint**, **Win+E opens Glint** and **Start with Windows**.
2. Delete `Glint.exe`.
3. Delete the `%APPDATA%\Glint` folder, or the `Glint data` folder in portable mode.

</details>

## Keyboard shortcuts

The most common ones. You can change most of them in **Settings > Keyboard shortcuts**.

| Shortcut | Action | Shortcut | Action |
|---|---|---|---|
| Ctrl+T | New tab | Space | Preview |
| Ctrl+W | Close tab | Ctrl+F | Search bar |
| Ctrl+\\ | Split view | Ctrl+U | Command box |
| Ctrl+Z / Ctrl+Y | Undo / Redo | Ctrl+, | Settings |

<details>
<summary>All shortcuts</summary>

| Shortcut | Action |
|---|---|
| Ctrl+T / Ctrl+W / Ctrl+Shift+T | New tab / Close tab / Reopen closed tab |
| Ctrl+Tab / Ctrl+Shift+Tab | Next tab / Previous tab |
| Ctrl+1 to 9 | Go to tab 1 to 9 |
| Ctrl+N | New window |
| Ctrl+\\ / F6 | Split view / Switch pane |
| Ctrl+L (or F4 or Alt+D) | Type a path |
| Ctrl+F (or F3) / Ctrl+Shift+F | Search bar / Search subfolders |
| Alt+Left / Alt+Right | Back / Forward |
| Alt+Up (or Backspace) | Go up |
| F5 (or Ctrl+R) | Refresh |
| Ctrl+D | Pin to sidebar |
| Ctrl+` | Open in terminal |
| Ctrl+Shift+U | Disk space |
| Ctrl+Enter | Open in new tab |
| F2 | Rename |
| Ctrl+C / Ctrl+X / Ctrl+V | Copy / Cut / Paste |
| Ctrl+Shift+C | Copy path |
| Delete / Shift+Delete | Delete / Delete permanently |
| Ctrl+Shift+N | New folder |
| Ctrl+Z / Ctrl+Y | Undo / Redo |
| Ctrl+A | Select all |
| Alt+Enter | Properties |
| Space | Preview |
| Ctrl+Shift+1 to 6 | Change view |
| Ctrl+B | Show or hide sidebar |
| Alt+P | Show or hide details panel |
| Ctrl+H | Show or hide hidden files |
| Ctrl+Shift+L | Light or dark mode |
| Ctrl+U | Command box |
| Ctrl+, | Settings |
| Ctrl+Q | Exit Glint |
| Shift+right-click | Full right-click menu |

Ctrl+1 to 9, Ctrl+Shift+1 to 6 and Shift+right-click can't be changed.
Backspace goes up a folder, or back if you choose that in **Settings > Keyboard shortcuts**.

</details>

## Default file explorer

Glint can open folders and drives instead of File Explorer, if you like.

- **Turn it on:** in **Settings > General**, turn on **Open folders and drives in Glint**, and **Win+E opens Glint** if you want that too.
- **What changes:** folders and drives open in Glint. Control Panel, phones and similar items still open in File Explorer. Only your own Windows account is changed, and no admin rights are needed.
- **Moving Glint:** if you move `Glint.exe`, run it once from the new location. This can't be turned on when Glint runs from a USB stick, a network drive or a zip file.
- **Turn it off:** turn the same settings off. Your previous setup comes back.

<details>
<summary>If Glint won't start or has been deleted</summary>

If `Glint.exe` is still there, run this in a command prompt to give folders, drives and Win+E back
to File Explorer:

```
Glint.exe --restore-explorer
```

If `Glint.exe` is gone, press Win+R, type `cmd`, press Enter and paste these lines.
They only remove Glint's own entries, for your account.

```
reg delete "HKCU\Software\Classes\Directory\shell\glint" /f
reg delete "HKCU\Software\Classes\Drive\shell\glint" /f
reg query "HKCU\Software\Classes\Directory\shell" /ve | find /i "glint" && reg delete "HKCU\Software\Classes\Directory\shell" /ve /f
reg query "HKCU\Software\Classes\Drive\shell" /ve | find /i "glint" && reg delete "HKCU\Software\Classes\Drive\shell" /ve /f
reg query "HKCU\Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\shell\opennewwindow\command" /v GlintOwned && reg delete "HKCU\Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\shell\opennewwindow" /f
```

Folders then open in File Explorer again.

</details>

## Settings and data

Glint keeps everything in `%APPDATA%\Glint`, or in the `Glint data` folder next to `Glint.exe` in
portable mode.

| Folder | Contents |
|---|---|
| `config` | Settings, your skins, colour tags and Disk space scans |
| `cache` | Search indexes and downloaded updates, safe to clear |
| `logs` | Error log |

**Settings > About** has buttons to open the settings and log folders, and to clear the cache.

## Building from source

<details>
<summary>Build steps</summary>

1. Install Rust from [rustup.rs](https://rustup.rs) with the default (MSVC) toolchain.
2. Install the [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/)
   with **Desktop development with C++**.
3. Build:

   ```
   git clone https://github.com/estrogenjunkie/glint
   cd glint
   cargo build --release
   ```

4. You'll find the program at `target\release\glint.exe`.

To cross-compile from Linux, install mingw-w64, then:

```
rustup target add x86_64-pc-windows-gnu
cargo build --release --target x86_64-pc-windows-gnu
```

</details>

## Feedback and license

Bug reports and ideas are welcome in [Issues](https://github.com/estrogenjunkie/glint/issues).

Glint is free for everyone, at home and at work, and will stay free. It has public source code, under the [Glint License](LICENSE).
Use it, change it and share it. Just don't make money because of Glint.

If you send in code, it stays yours. Tamara may use it in Glint without paying you, and promises that Glint stays free for everyone to use, change and share (section 6 of the license).

Older versions keep the license they came with. Parts from other projects keep [their own licenses](LICENSE-OTHERS).

Glint is not affiliated with AMD, NVIDIA or Google. Some skins are inspired by
their designs.
