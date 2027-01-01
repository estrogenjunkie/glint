<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="res/logo/glint-wordmark-dark.svg">
    <img src="res/logo/glint-wordmark-light.svg" width="260" alt="Glint">
  </picture>
</p>

<p align="center">
  <b>A fast, lightweight file explorer for Windows 10 and 11.</b><br>
  Tabs, split view, previews and skins in one <code>Glint.exe</code>. No installer.
</p>

<p align="center">
  <a href="https://github.com/estrogenjunkie/glint/releases/latest"><img src="https://img.shields.io/badge/Download-Glint.exe-7c5ce0?style=for-the-badge&labelColor=3b3648" alt="Download Glint.exe"></a><br>
  Free for everyone, at home and at work · 13&nbsp;MB
</p>

<p align="center">
  <a href="https://github.com/estrogenjunkie/glint/releases/latest"><img src="https://img.shields.io/github/v/release/estrogenjunkie/glint?label=version" alt="Latest version"></a>
  <img src="https://img.shields.io/badge/Windows-10%20and%2011-blue" alt="Windows 10 and 11">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Glint%20License-blue" alt="Glint License"></a><br>
  <a href="CHANGELOG.md">Changelog</a> · <a href="https://github.com/estrogenjunkie/glint/issues">Report a bug</a>
</p>

<p align="center">
  <img src="res/screenshots/glint-tour.gif" width="944" alt="Glint opening a folder of 10,000 pictures, searching it, previewing a picture, moving one between two folders side by side, opening a zip and switching from dark to light">
  <br><sub>Start time: from opening Glint while it was closed to its window on screen. The first start after a restart can take longer.</sub>
</p>

<table>
  <tr>
    <td width="33%" valign="top"><b>Tabs and split view</b><br>Pin tabs, and see two folders side by side.</td>
    <td width="33%" valign="top"><b>Preview</b><br>Pictures, videos, text and code. Press Space.</td>
    <td width="33%" valign="top"><b>Workspaces</b><br>Save your open tabs under a name, and switch in the sidebar.</td>
  </tr>
  <tr>
    <td width="33%" valign="top"><b>Search</b><br>This folder, its subfolders, every drive or inside files.</td>
    <td width="33%" valign="top"><b>Skins</b><br>Dark or light, or make your own with a wallpaper.</td>
    <td width="33%" valign="top"><b>Folder sizes</b><br>See how big each folder is, right in the list.</td>
  </tr>
  <tr>
    <td width="33%" valign="top"><b>Zip files</b><br>Zip, 7z and rar open like folders.</td>
    <td width="33%" valign="top"><b>Disk space</b><br>See what fills your drives, as a big ring, a tree and map, or all drives at once.</td>
    <td width="33%" valign="top"><b>Folder rules</b><br>Your own sort order and view for each folder.</td>
  </tr>
</table>

## Screenshots

<table>
  <tr>
    <td width="50%" align="center"><img src="res/screenshots/split-light.png" alt="Two folders side by side in light mode"><br><sub>Split view, in light mode</sub></td>
    <td width="50%" align="center"><img src="res/screenshots/own-skin.png" alt="Glint in warm colours with a sunset wallpaper"><br><sub>A skin of your own, with a wallpaper</sub></td>
  </tr>
  <tr>
    <td width="50%" align="center"><img src="res/screenshots/details-view.png" alt="A list of documents with their dates and sizes"><br><sub>Details view, with folder sizes</sub></td>
    <td width="50%" align="center"><img src="res/screenshots/code.png" alt="A code file open in the preview"><br><sub>Code preview</sub></td>
  </tr>
</table>

## Installation

Requires Windows 10 or 11, 64-bit.

1. Download `Glint.exe` from the [latest release](https://github.com/estrogenjunkie/glint/releases/latest).
2. Put it where you want to keep it, such as a folder called Glint.
3. Run it.

> [!NOTE]
> Windows may show "Windows protected your PC", because Glint isn't code-signed. Click **More info**, then **Run anyway**.

**Is it safe?**

- **Open to check:** all the source code is here, and you can [build it yourself](#build).
- **The right file:** each release lists the SHA-256 (a fingerprint) of `Glint.exe`, so you can check that your download matches.
- **Online:** Glint only goes online to check for updates on GitHub and download them. You can turn the automatic checks off in **Settings > About**.
- **File Explorer stays:** Glint only replaces it if you turn that on, and you can switch back any time.
- **Deleting:** deleted files go to the Recycle Bin, as usual.

## Details

<details>
<summary><b>All features</b></summary>

- **Navigation:** tabs, workspaces, split view, sidebar, path bar, Home and a command box
- **Viewing files:** icons, list, details and tree, grouping by date or type, preview (also the first page of a PDF), details panel, folder sizes, colour tags, and Git status (which files changed)
- **File management:** copy, move, rename and delete through Windows, drag and drop, undo and redo, a copy queue, Rename all, Find duplicates, Convert for pictures (right-click, or middle-click one), and an eject button for USB drives and discs
- **Disk space:** four views, Big ring, Tree and map, All drives and Changes. Pick one in **Settings > Tools > Disk space view**
- **Checking a download:** the details panel shows the MD5, SHA-1 and SHA-256 of a file
- **Archives:** zip, 7z and rar open like folders, also with a password. Zip and 7z can be created, edited and split. Packing options, such as Zstandard, are in **Settings > Tools > Compress**
- **Customisation:** skins (Lilac, dark and light, and Chrome are built in, and AMD Radeon, NVIDIA and Gunmetal are there to [download](more-skins)), [folder rules](DOCUMENTATION.md), and keyboard shortcuts you can change in **Settings > Keyboard shortcuts**. Make or import a skin in **Settings > Appearance > Edit skins**
- **Windows:** default file explorer, if you turn it on. Glint keeps running in the background when you close it, so it opens again instantly. You can turn that off in **Settings > Startup**
- **Drawing:** with the graphics card, or the processor while the card is busy, like in a game. Pick one in **Settings > Tools > Draw with**

</details>

<details>
<summary><b>Keyboard shortcuts</b></summary>

| Shortcut | Action |
|---|---|
| Ctrl+T | New tab |
| Ctrl+W | Close tab |
| Ctrl+\\ | Split view |
| Ctrl+Z / Ctrl+Y | Undo / Redo |
| Space | Preview |
| Ctrl+F | Search bar |
| Ctrl+U | Command box |
| Ctrl+Shift+U | Disk space |
| Ctrl+Shift+L | Light or dark mode |
| Ctrl+, | Settings |
| Ctrl+Q | Close Glint completely |

You can change these in **Settings > Keyboard shortcuts**. [All shortcuts](DOCUMENTATION.md#all-shortcuts)

</details>

<details>
<summary><b>Default file explorer</b></summary>

Glint can open folders and drives instead of File Explorer, if you like.

- **Turn it on:** in **Settings > Startup**, turn on **Open folders and drives in Glint**, and **Win+E opens Glint** if you want that too.
- **If Windows takes Win+E back:** turn on **Alternative Win+E handling**, right under it.
- **Turn it off:** turn the same settings off. Your previous setup comes back.
- **If Glint won't start or has been deleted:** [these steps](DOCUMENTATION.md#if-glint-wont-start-or-has-been-deleted) give everything back to File Explorer.

</details>

<details>
<summary><b>Updates</b></summary>

Glint checks GitHub for new versions and tells you when there is one. To install them without asking, turn on **Settings > About > Install updates automatically**.

</details>

<details>
<summary><b>Settings and data</b></summary>

Glint keeps its settings in `%APPDATA%\Glint`.

**Portable mode** keeps them in a `Glint data` folder next to `Glint.exe` instead, so you can carry everything on a USB stick. Turn it on in **Settings > About > Portable mode**.

**Settings > About** also has buttons to open the settings and log folders, clear the cache, copy system info for a bug report, and see the license on GitHub.

</details>

<details id="build">
<summary><b>Building from source</b></summary>

Install Rust and the Visual Studio Build Tools, then:

```
git clone https://github.com/estrogenjunkie/glint
cd glint
cargo build --release
```

</details>

<details>
<summary><b>Uninstalling</b></summary>

1. In **Settings > Startup**, turn off **Open folders and drives in Glint**, **Win+E opens Glint** and **Start with Windows**.
2. Press Ctrl+Q to close Glint completely.
3. Delete `Glint.exe`.
4. Delete the `%APPDATA%\Glint` folder, or the `Glint data` folder if you use portable mode.

</details>

## Feedback and license

Bug reports and ideas are welcome in [Issues](https://github.com/estrogenjunkie/glint/issues).

Glint is free for everyone, at home and at work, and will stay free, under the [Glint License](LICENSE). Use it, change it and share it. Doing paid work with Glint is fine. Just don't make money because of Glint.

If you send in code, it stays yours. Tamara may use it in Glint without paying you, and promises that Glint stays free for everyone to use, change and share.

Older versions keep the license they came with. Parts from other projects keep [their own licenses](res/licenses).

Glint is not affiliated with AMD or NVIDIA. The AMD Radeon and NVIDIA skins are inspired by their designs.
