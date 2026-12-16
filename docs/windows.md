# Windows build and check list

topa is developed on macOS and has never been built or run on Windows. Use
this list the first time you try it.

## Verified so far (cross-check from macOS)

`cargo check -p topa-core -p topa-platform --all-targets --target x86_64-pc-windows-msvc`
passes. The `cfg(windows)` code in `topa-platform` (the `%APPDATA%` settings
folder, opening files through `explorer`, trash through PowerShell, and the
`keyring` Credential Manager backend) compiles.

`topa-remote` (the C code in `ring`) and `topa-app` (GPUI's resource compiler
`llvm-rc`) cannot be checked for Windows from macOS, so it is unknown whether
they compile.

## Setup

1. Rust stable (`rustup`) and Visual Studio Build Tools (C++ tools and the
   Windows SDK).
2. `llvm-rc` on `PATH` (install LLVM); GPUI's build script needs it.
3. `cargo test --workspace` and `cargo clippy --workspace --all-targets`.

## What to look at

- `cargo run -p topa-app` opens a window and text (including Korean) renders.
- Title bar: on Windows the minimize, maximize and close buttons are drawn by
  the app. Check that all three work and the window can be dragged.
- Shortcuts: sidebar `Ctrl+B`, select all `Ctrl+A`, paste `Ctrl+V`, tabs
  `Ctrl+T` / `Ctrl+W`.
- Paths: sidebar favourites (Home, Documents, Downloads, Desktop), drive
  roots, and the `\` separator.
- Icons: Windows does not fetch OS icons yet, so letter icons are used
  (expected).
- Open: double-click opens the default app through `explorer` (try paths with
  spaces and non-ASCII characters).
- Delete: goes to the Recycle Bin through PowerShell. Check that it works, is
  not too slow on first use, and that `Shift+Enter` deletes permanently.
- Korean input: IME composition and cursor movement in the rename, new
  folder and connection dialogs, and Backspace during composition.
- Saved connections: the password is stored in Credential Manager and filled
  in when the saved connection is opened.
- SFTP key login with a path such as `C:\Users\you\.ssh\id_ed25519`.

## Known risks

- Deleting to the trash starts a PowerShell process; an execution policy or
  antivirus may block it, in which case an error is shown.
- Long paths (over 260 characters) and reserved names (`CON`, ...) are not
  handled specially.
- Icons, trash and IME are code that has never run on Windows.
