# Folder rules

Folder rules let Glint sort folders your way and open them in the view you want.
You write them as short lines of text, one rule a line.

```
folder_first
newest_first
```

That's a whole set of rules: folders at the top, then everything newest first.

**On this page**

1. [Start here](#start-here): your first rules in two minutes
2. [Recipes](#recipes): rules you can copy
3. [How Glint reads your rules](#how-glint-reads-your-rules)
4. [Every word](#every-word): the full list
5. [Problems and fixes](#problems-and-fixes)
6. [Where to find it](#where-to-find-it)

---

## Start here

**1. Open the editor.** Click **SORT > Edit folder rules…**

**2. Turn the rules on.** Click the **Sort rules** switch at the top. They're off until you do.

**3. Write one line.**

```
newest_first
```

The folder beside the editor now shows the newest things at the top.

**4. Add a second line.**

```
newest_first
folder_first
```

Folders jump to the top. Folders and files are each still newest first.

**5. Give one folder its own rules.**

```
newest_first
folder_first

in Downloads (
newest_first
program_last
)
```

Downloads: newest first, installers at the bottom.
Every other folder: the first two lines.

That's all of it. Glint saves as you type. The line above the rules box says which rules sort the
folder you're in, and what they do.

---

## Recipes

Copy one into the editor and change what you like.

### Folders first, then A to Z

```
folder_first
a_to_z
```

### Downloads newest first, everything else A to Z

```
folder_first
a_to_z

in Downloads (
newest_first
)
```

### Just-changed files at the top

```
newest_first
updated_first
folder
```

`updated` is anything changed in the last 24 hours.

### Pictures biggest first, the rest newest first

```
newest_first
folder_first
image biggest_first
```

A sort written after a kind, on the same line, is just for that kind.

### PNGs before other pictures

```
a_to_z
folder_first
png
image
```

Order matters: put `png` above `image`. Below it, `image` would already have taken every PNG.

### Screenshots together

```
newest_first
folder_first
name_has_screenshot
```

### Big or old files at the bottom

```
a_to_z
folder_first
bigger_than_100mb_last
older_than_1_year_last
```

### By day, A to Z within each day

```
newest_by_day
a_to_z
folder_first
```

### One set of rules for several folders

```
in = (
C:\Users\me\Pictures\Phone
C:\Users\me\Pictures\Screenshots
D:\Photos
large_icons
newest_first
)
```

### A folder and everything inside it

```
in D:\Projects (
and_subfolders
folder_first
by_type
)
```

### A view only, no sorting

```
in Pictures (
large_icons
)
```

Pictures always opens with large icons and keeps the sort every other folder uses.

### Downloads grouped by date

```
in Downloads (
newest_first
group_by_date
)
```

Downloads opens under headings like Today, Yesterday and Last week, newest first under each.

### Downloads newest first, installers last

```
a_to_z
folder_first

in Downloads (
newest_first
program_last
)
```

### Photos: pictures and videos newest first

```
a_to_z
folder_first
image newest_first
video newest_first
```

### Code project: folders, then by type

```
folder_first
by_type
a_to_z
```

### The starter, with notes

This is what the editor starts with.

```
# My sort order. Lines starting with # are notes.
# Write the kinds of things in the order you want them.
# Each thing goes on the first line that fits it.
# _first / _last put one at the very top / bottom, with the lines under it up to a blank line.

newest_first            # newest first in every group
folder_first            # folders at the very top
updated                 # files of every kind changed in the last 24 hours
document
image biggest_first     # pictures, the biggest first
video
program_last            # the other programs at the very bottom

# Just for Downloads, in place of the lines above: newest first, all mixed.
in Downloads (
newest_first
)
```

---

## How Glint reads your rules

### Two kinds of lines

- **Kinds** say *what goes together*: `folder`, `image`, `png`, `updated`, `name_has_invoice`…
- **Sorts** say *in what order*: `newest`, `a_to_z`, `biggest`…

Views (`large_icons`, `group_by_date`…) are a third kind of line. They don't sort, they say how a folder opens.

### Each thing goes in the first kind that fits

Glint reads the kinds from top to bottom. Each file or folder goes in the first one that fits it.

```
png
image
```

PNGs go in `png`. Every other picture goes in `image`.
Swap the two lines and `png` gets nothing: `image` took them all. The editor warns you when that
happens.

Things that fit no kind go where `other` is. Without an `other` line, they go after all the kinds.

### _first and _last

`_first` puts a kind at the very top, `_last` at the very bottom.

```
folder_first
program_last
hidden
```

The lines right under a `_first` or `_last` line stack with it, in their order, up to a blank line
or the next `_first` / `_last`. Above, `hidden` stacks under `program_last`, so hidden things come
after programs at the bottom. Put a blank line between them to stop that.

### Sorts

- A sort on its own line is for everything.
- A sort after a kind, on the same line, is only for that kind. It decides first; the sorts for
  everything come after.
- Several sorts: the first decides, the next one only where the first ties.
- No sort at all: A to Z.

```
newest_by_day
a_to_z
```

Newest day first. Inside each day, A to Z.

### Which rules a folder gets

1. Its own rules: an `in <folder> (` block, or a folder line in an `in = (` block.
2. Else, the rules of the nearest folder above it with `and_subfolders`.
3. Else, the lines outside every `in` block.
4. Else, nothing: it sorts by the column you click, as usual.

A folder's own rules *replace* the lines for every folder. They don't add to them.

Views work the same way. A folder with only a view keeps the sort the other folders use.

### Writing a folder

- These names work on their own: `Downloads`, `Desktop`, `Documents`, `Pictures`, `Music`,
  `Videos`, `Home`.
- Any other folder needs its full path: `D:\Photos`, `\\server\share\Inbox`.
- Paths can start with `~` (your user folder) or `%VARIABLE%`: `~\Pictures\Phone`.
- Capital letters don't matter.
- If you rename or move a folder in Glint, its rules follow it.
- The older way, `in Downloads:` with no brackets, still works. It runs to the next `in` or the end.

### Relaxed writing

- The `-` in front is up to you: `-newest` and `newest` are the same.
- Spaces work instead of `_`: `newest first`.
- Many plain words work too: `pictures`, `photos`, `docs`, `apps`, `by name`, `largest`. See
  [Other ways to write a rule](#other-ways-to-write-a-rule).
- A line starting with `#` is a note. A `#` after a rule starts a note too.

---

## Every word

### Sorts

| Rule | Order |
|---|---|
| `newest` | newest changed first |
| `oldest` | oldest changed first |
| `newest_added` | newest added first |
| `oldest_added` | oldest added first |
| `biggest` | biggest first |
| `smallest` | smallest first |
| `a_to_z` | by name, A to Z |
| `z_to_a` | by name, Z to A |
| `by_type` | by type, A to Z |
| `by_extension` | by extension |

Add `_by_day`, `_by_week`, `_by_month` or `_by_year` to a date sort to count everything on the same
day (week…) as equal: `newest_by_day`. The next sort then orders inside each day.

`_first` and `_last` on a sort say which end: `newest_first` and `newest` are the same,
`newest_last` is oldest first.

### Kinds

| Rule | What goes in it |
|---|---|
| `folder` | folders |
| `file` | files |
| `image` | jpg, png, gif, webp, heic, raw, psd… |
| `video` | mp4, mkv, mov, avi, webm… |
| `music` | mp3, wav, flac, m4a, ogg… |
| `document` | pdf, word, excel, powerpoint, txt, md, csv, epub… |
| `archive` | zip, rar, 7z, tar, gz, iso… |
| `program` | exe, msi, bat, ps1, appx… |
| `code` | js, py, rs, c, cpp, html, css, json… |
| `font` | ttf, otf, woff… |
| `shortcut` | shortcuts and web links |
| `hidden` | hidden things |
| `other` | everything else |

**One file type:** write it without the dot: `png`, `mp4`, `exe`, `torrent`.
For a type Glint doesn't know, use the dot: `.blend`

### Date, size and name

| Rule | What goes in it |
|---|---|
| `updated` | changed in the last 24 hours |
| `updated_3_days` | changed in the last 3 days |
| `added` | added in the last 24 hours |
| `added_2_hours` | added in the last 2 hours |
| `today` | changed today |
| `yesterday` | changed yesterday |
| `older_than_1_year` | not changed for a year |
| `bigger_than_100mb` | files over 100 MB |
| `smaller_than_1mb` | files under 1 MB |
| `empty` | empty files |
| `name_has_invoice` | names with "invoice" in them |
| `name_starts_with_img` | names starting with "img" |
| `name_ends_with_final` | names ending with "final" |

Times: `hours`, `days`, `weeks`, `months`, `years` (`2_weeks`, `6_months`).
Sizes: `b`, `kb`, `mb`, `gb`, `tb` (`500kb`, `1.5gb`). A number alone is MB.
Date and size kinds take files only, never folders.

Every kind takes `_first` and `_last`: `bigger_than_1gb_last`.

### Views

| Rule | The folder opens as |
|---|---|
| `details` | rows with columns |
| `list` | names in columns |
| `tree` | details, folders open in place |
| `medium_icons` | medium icons |
| `large_icons` | large icons |
| `extra_large_icons` | extra large icons |

### Group by

| Rule | The folder opens |
|---|---|
| `group_by_date` | under Date modified headings: Today, Yesterday, Last week… |
| `group_by_type` | under Type headings: File folder, PNG File… |
| `no_groups` | without headings |

Your sort still decides the order under each heading. Click a heading to fold it.
Headings show in Details and the icon views, not in List or Tree.

Without a rule, **SORT > Group by** (or right-click the empty space > Group by) groups the folder you're in. Each folder remembers its own, like in File Explorer. In a folder a rule groups, your pick lasts until you open the folder again.

### Folders

| Rule | What it does |
|---|---|
| `in Downloads (` … `)` | rules for that folder only |
| `in = (` … `)` | the same rules for several folders |
| `and_subfolders` | the folders inside it get the rules too |

### Other ways to write a rule

| You can write | It means |
|---|---|
| `folders`, `dir`, `directories` | `folder` |
| `pictures`, `photos`, `images`, `pics` | `image` |
| `videos`, `movies` | `video` |
| `audio`, `songs`, `sounds` | `music` |
| `docs`, `documents` | `document` |
| `archives`, `compressed` | `archive` |
| `apps`, `installers`, `programs` | `program` |
| `links`, `shortcuts` | `shortcut` |
| `rest`, `everything_else` | `other` |
| `recent`, `changed`, `edited` | `updated` |
| `this_week`, `last_7_days` | `updated_7_days` |
| `this_month`, `last_30_days` | `updated_30_days` |
| `downloaded`, `recently_added` | `added` |
| `latest`, `by_date`, `modified` | `newest` |
| `largest`, `by_size` | `biggest` |
| `by_name`, `alphabetical`, `name` | `a_to_z` |
| `type`, `types` | `by_type` |
| `ext`, `extension` | `by_extension` |
| `created` | `newest_added` |

---

## Problems and fixes

The editor checks every line as you type.

- **A red dot** by a line: Glint can't read it, so that rule is skipped.
- **A triangle** by a line: a tip. The rule works, but something about it is off.
- **The problems list** under the rules box says what's wrong in plain words. Click the words to go
  to the line. Click **Did you mean …?** to fix it.

| What you see | Why | Fix |
|---|---|---|
| Nothing changes | The **Sort rules** switch is off | Turn it on |
| One folder ignores the rules | You clicked a column, which sorts that tab for now | Use the link above the rules box to go back to your rules |
| "Did you mean -newest?" | A typo | Click it |
| A kind gets nothing | A line above it already took those things | Move it higher |
| "this one never decides anything" | Two sorts on the same thing, the first always wins | Remove one |
| A folder's rules do nothing | Its name or path is wrong, or the folder is gone | Use a full path. The tip shows the closest folder |
| A folder uses the wrong rules | It has its own rules, which replace the general ones | Add the lines you miss to its block |
| A `)` is missing | Glint adds it when you press Enter after `in … (` | Or type it yourself |

---

## Where to find it

- **SORT > Edit folder rules** opens the editor. So does the button beside **Settings > File list > Sort rules**
- **SORT > Sort rules** turns your sort rules on or off. Same switch: **Settings > File list**.
- **VIEW > View rules** turns your views and groups on or off. They're on unless you switch them off.
- **GUIDE** in the editor shows a short example under the rules.
- **DOCS** in the editor opens this page.
- **DETACH** lets the editor float anywhere instead of sitting beside Glint.

### Keys in the editor

| Key | What it does |
|---|---|
| Ctrl+Space | show the words that fit here |
| Tab | take the suggestion |
| Up / Down | pick a suggestion |
| Esc | close the suggestions |
| Ctrl+/ | turn a line into a note and back |
| Alt+Up / Alt+Down | move a line |
| Ctrl+Z / Ctrl+Y | undo / redo |

## All shortcuts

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

## If Glint won't start or has been deleted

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
