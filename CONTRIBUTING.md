# Contributing to deskwing

Issues and pull requests are welcome. For a large change, please open an issue first.

## Build and test

You need Rust 1.95 or later.

```sh
cargo test                                               # while you work
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings   # before you commit
```

The tests need a desktop session. On Linux without one, run them under a virtual X11 display. Without `-noreset` it restarts between clients, and some tests fail:

```sh
env -u WAYLAND_DISPLAY XDG_SESSION_TYPE=x11 xvfb-run -a -s "-screen 0 1280x1024x24 -noreset" cargo test
```

`tests/desktop_linux.rs` starts an Xvfb of its own in any session. `tests/desktop_wayland.rs` does
the same with Sway, KWin and GNOME Shell, without a screen. Each test is skipped if its desktop is
not installed. On Ubuntu, this installs all of them:

```sh
sudo apt install --no-install-recommends xvfb sway kwin-wayland gnome-shell xwayland \
  xdg-desktop-portal-gnome at-spi2-core wl-clipboard python3-gi gir1.2-gtk-3.0
```

The Node.js addon is in [`node/`](node/). It needs Node.js 18 or later:

```sh
cd node && npm install && npm run build && npm test
```

## Check the other platforms

Each module has one file per platform: `win.rs`, `macos.rs` and `linux.rs`. A change to the
shared code can break a platform that you are not on. The compiler can check all three from one
machine, without linking:

```sh
rustup target add x86_64-pc-windows-msvc aarch64-apple-darwin x86_64-unknown-linux-gnu
cargo clippy --target x86_64-pc-windows-msvc --all-targets -- -D warnings
cargo clippy --target aarch64-apple-darwin --all-targets -- -D warnings
cargo clippy --target x86_64-unknown-linux-gnu --all-targets -- -D warnings
```

CI builds and tests on all three.

## Benchmarks

[`bench/`](bench/) compares the addon with the npm packages it replaces. If your change is
about speed, run it before and after, and say in the pull request what machine you ran it on.

## Guidelines

- Write code, comments, commits and documentation in English.
- Add a test for each behavior you add or fix. A test must not change the clipboard, press keys
  or move windows on the machine that runs it. `tests/clipboard_windows.rs` shows how to test
  the clipboard in a window station of its own, and `tests/desktop_linux.rs` how to test keys,
  windows and the clipboard on an X server of its own.
- Every `unsafe` block has a `SAFETY` comment that says why it is sound.
- A listener only observes. Do not add anything that blocks, changes or injects input.
- When you port code, say where it comes from, and add its license to
  [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).

By contributing, you agree to license your work under the [MIT License](LICENSE).
