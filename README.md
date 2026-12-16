# topa

A split-pane file manager written in Rust. Browse several folders at once,
copy and move between them with one key, and treat SFTP and FTP servers like
local folders.

The name comes from **톺아보기** (*topabogi*), a Korean word meaning "to look
through something thoroughly, leaving nothing unseen". "Topa" is how its first
part, 톺아, is pronounced. That is the idea of the app: see all your folders in
one window.

> **Status: early.** It is developed and used on macOS. The OS-specific
> Windows code compiles, but the app has not been built or run on Windows yet
> (see [`docs/windows.md`](docs/windows.md)). Expect rough edges.

## Features

- **Free split layout** – a split tree rather than a fixed two-pane view, with
  presets (1, 2 or 3 columns, 2 rows, 2×2, main + side panes). Each pane has
  its own tabs; tabs remember their selection and scroll position and are
  restored on the next launch.
- **Copy / move target is the last focused other pane** – press `F5` / `F6`
  and the items go to the pane you were in just before.
- **Local, FTP and SFTP behind one interface** – browse, copy (including
  server to server), move, rename, delete and create folders the same way
  everywhere. SFTP supports password and key-file login and remembers host
  key fingerprints (`known_hosts.txt`); a changed key is refused.
- **Transfer queue** – start another copy while one is running and it waits
  its turn. `Esc` cancels the running transfer and the queue.
- **Safe deletion** – local files go to the system trash by default.
- **Saved connections** – host, port and user are remembered; the password is
  stored only if you opt in, in the OS keychain (macOS Keychain, Windows
  Credential Manager, Linux kernel keyring).
- **Korean (and other IME) input** in rename and connection dialogs.
- Light and dark themes (`TOPA_THEME=dark`).

### Keyboard

| Key | Action |
|---|---|
| `↑` `↓` `PageUp` `PageDown` `Home` `End` | Move the selection (with `Shift` to extend) |
| `Enter` / double click | Open a folder, or open a local file with the default app |
| `Backspace` | Go to the parent folder |
| `Tab` / `Shift+Tab` | Switch pane |
| `F5` / `F6` | Copy / move to the target pane |
| `F2` / `F7` | Rename / new folder |
| `F8` / `Delete` | Delete (`Shift` = permanently) |
| `Ctrl/Cmd+A` | Select all |
| `Ctrl/Cmd+T` / `Ctrl/Cmd+W` | New tab / close tab |
| `Ctrl/Cmd+1…9`, `Ctrl+PageUp/PageDown` | Switch tab |
| `Ctrl/Cmd+Enter`, middle click | Open the selected folder in a new tab |
| `Ctrl/Cmd+B` | Toggle the sidebar |
| Type letters | Jump to the item whose name starts with them |
| `Ctrl/Cmd+F` | Filter the focused pane by name (`Esc` closes) |
| `Ctrl/Cmd+Shift+.` (macOS), `Ctrl+H` | Show / hide hidden items |
| `Ctrl/Cmd+C` / `X` / `V` | Copy / cut / paste into the focused pane (`Alt+V` pastes as a move) |
| `Ctrl/Cmd+Shift+N` | New folder |
| `Cmd+Delete` (macOS) | Move to trash |
| `Cmd+↑` (macOS), `Alt+↑` | Parent folder (the folder you left is selected) |
| `Cmd+[` / `Cmd+]`, `Alt+←` / `Alt+→`, mouse back / forward buttons | Back / forward |
| `Ctrl+Tab` / `Ctrl+Shift+Tab`, `Cmd+Shift+[` / `]` | Next / previous tab |
| `Ctrl/Cmd+Shift+T`, middle-click a tab | Reopen the last closed tab / close a tab |
| `Esc` | Clear the selection (or cancel a running transfer) |
| `Ctrl/Cmd+Alt+Enter` | Open the selected folder in the other pane |
| `Ctrl/Cmd+Alt+O` | Open the current folder in the other pane too |
| `Ctrl/Cmd+U` | Swap the folders of this pane and the other pane |
| `Ctrl/Cmd+Alt+←/→` or `1…9` | Focus the previous / next pane, or pane by number |

Drag items from a list onto another pane, a folder row, a tab or a sidebar
favorite to copy them there; hold `Shift` or `Alt` when dropping to move
instead. Drag a tab onto another pane's tab bar to move it there, or drop a
folder on a tab bar to open it in a new tab.

Drag the gap between panes to resize them (double-click it to even them out),
and drag a column header's left edge to change that column's width (double-click
to reset); column widths are remembered.

`Ctrl/Cmd+Shift+P` opens the command palette (type to search every command,
`Enter` runs it), and `Ctrl/Cmd+/` or `F1` shows all keyboard shortcuts.

`Ctrl/Cmd+Z` undoes the last rename, new folder, copy or move (items that
already existed at the destination and anything deleted are never touched).

`Space` previews the selected local item (images, text files) in a floating card;
`↑`/`↓` switch to the neighbouring item, `Space` or `Esc` closes it.

Clicking a sidebar favorite or a path segment with `Ctrl/Cmd` (or the middle
button) opens it in a new tab; with `Alt` it opens in the other pane. Right-click
a tab for duplicate, send to the other pane, and close-others/close-right.

Right-clicking a row or an empty area shows a context menu with the same
actions.

## Install

Prebuilt packages are attached to the [GitHub releases](../../releases):

- **macOS (Apple silicon):** `topa-<version>-macos-arm64.dmg`. The app is
  ad-hoc signed but not notarized, so macOS will warn on first launch. Open
  it with right click → *Open*, or run:

  ```sh
  xattr -dr com.apple.quarantine /Applications/Topa.app
  ```

- **Windows (x64):** `topa-<version>-windows-x64-setup.exe`. It installs for
  the current user only (no administrator rights needed) and adds a Start
  menu entry. The installer is not code-signed, so SmartScreen may warn on
  first launch: choose *More info* → *Run anyway*.

Each file has a matching `.sha256`. Packages are built by GitHub Actions
from the tagged commit. For other platforms, build from source.

### Updates

On launch topa checks GitHub for a newer release. If there is one, a
*New version … · Update* button appears at the right of the status bar.
Clicking it downloads the package for your platform, verifies its signature
against the public key built into the app, replaces the installed copy and
restarts. A file whose signature does not match is never installed.

The check is a single request to `api.github.com`; it sends no identifiers
beyond a generic user agent. To turn it off, add `check_updates=false` to
`settings.txt` in the settings folder: `~/Library/Application Support/topa/`
on macOS, `%APPDATA%\topa\` on Windows.

On macOS the app has to be a regular `.app` in a folder you can write to
(for example `/Applications` as an administrator). If it cannot replace
itself, the status bar says why and you can update by hand from the releases
page.

## Build from source

You need a recent stable Rust toolchain (`rustup`).

```sh
cargo run --release -p topa-app
cargo test --workspace
```

- **macOS** – GPUI needs Xcode's Metal toolchain:
  `xcodebuild -downloadComponent MetalToolchain`.
- **Windows** – install Visual Studio Build Tools (C++ and the Windows SDK)
  and LLVM (GPUI's build script needs `llvm-rc`).
- **Linux** – not tested.

To try the network features without a server, two tiny fake servers are
included (user `demo`, password `demo`):

```sh
cargo run -p topa-remote --example fake_ftp 2121
cargo run -p topa-remote --example fake_sftp 2222
```

To build the macOS disk image yourself: `scripts/package-macos.sh`. The Windows
installer is built with `scripts/package-windows.ps1` (needs Inno Setup 6).

## Project layout

| Crate | Role |
|---|---|
| `topa-core` | Layout tree, the `Vfs` trait, the copy/move/delete engine. Standard library only |
| `topa-update` | Update check, download, signature verification and in-place replacement |
| `topa-platform` | OS-specific code: local `Vfs`, settings, saved connections, keychain, trash, icons |
| `topa-remote` | FTP and SFTP `Vfs` implementations and the fake servers |
| `topa-app` | The `topa` binary (GPUI user interface) |

Settings live in `%APPDATA%\topa` on Windows, `~/Library/Application Support/topa`
on macOS and `~/.config/topa` on Linux (override with `TOPA_CONFIG_DIR`).

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.
