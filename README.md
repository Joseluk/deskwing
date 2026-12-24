<p align="center">
  <img src="assets/logo.svg" width="220" alt="deskwing">
</p>

<p align="center">
  <b>A cross-platform Rust toolkit for native desktop events, screen capture, and system information.</b>
</p>

<p align="center">
  <a href="https://github.com/Joseluk/deskwing/actions/workflows/ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/Joseluk/deskwing/ci.yml?branch=main&style=flat-square&label=ci"></a>
  <a href="https://crates.io/crates/deskwing"><img alt="crates.io" src="https://img.shields.io/crates/v/deskwing?style=flat-square&color=f25a1d"></a>
  <a href="https://www.npmjs.com/package/@joseluk/deskwing"><img alt="npm" src="https://img.shields.io/npm/v/@joseluk/deskwing?style=flat-square&color=f25a1d"></a>
  <a href="https://docs.rs/deskwing"><img alt="docs.rs" src="https://img.shields.io/docsrs/deskwing?style=flat-square"></a>
  <a href="LICENSE"><img alt="MIT license" src="https://img.shields.io/badge/license-MIT-f25a1d?style=flat-square"></a>
</p>

deskwing gives a program what it usually needs from the desktop it runs on: the keys and
shortcuts the user presses, changes of the clipboard and of the active window, the open windows,
screenshots, the running processes and a description of the machine.

It does this with calls to the operating system, inside the calling process. It starts no
helper program, runs no shell, parses no command output, and does not poll where the system can
notify instead.

It began as a replacement for the npm packages that desktop applications built on Electron
combine for this: keyspy, electron-clipboard-watcher, get-windows, systeminformation,
screenshot-desktop and jimp. It is a Rust crate, and it comes with a [Node.js addon](node/) for
those applications.

> [!WARNING]
> deskwing is at an early stage. Windows and macOS have been tested on real machines.
> Linux has been tested on virtual displays, with X11 and with Wayland, but little on physical ones.

On macOS 27.0 (Apple M5), the Rust and Node.js tests ran with one 2940 × 1912 Retina
display at 2× scale. They checked native and resized captures, window and process queries,
and starting and stopping listeners. The [live copy test](node/README.md#test-live-copy-events-on-macos)
also matched two Command+C presses with two text clipboard changes. Multiple displays
were not tested on this Mac.

On Ubuntu 24.04, the Rust and Node.js tests ran on virtual X11 displays (Xvfb), with keys,
clipboard changes, window changes and two monitors [made by the tests](tests/desktop_linux.rs).
The addon also followed windows, copies and Ctrl+C in a GNOME Shell 46 X11 session on such a
display. A physical X11 screen and keyboard were not tested.

For Wayland, [the tests](tests/desktop_wayland.rs) start Sway, KDE Plasma's KWin and GNOME Shell with
screens that do not exist, on Ubuntu 24.04 and 26.04, and open windows and copy things in them.

## Modules

```rust
use deskwing::{capture, events, input, system, windows};
```

| Module | What it does |
| --- | --- |
| [`input`](src/input/) | Listens for keys and shortcuts anywhere on the desktop. It only observes: it cannot block, change or delay a key. |
| [`events`](src/events/) | Reports when the clipboard or the active window changes, when it happens. |
| [`windows`](src/windows/) | Lists the open windows and the one in front, with the process that owns each. Finds the windows that [hide from screenshots](#windows-that-hide-from-screenshots). |
| [`capture`](src/capture/) | Lists the monitors and tells which are duplicated. Takes a screenshot of each, and scales, joins and encodes them as JPEG or PNG. [Skips](#screenshots-only-when-something-changed) the ones that show nothing new. |
| [`system`](src/system/) | Lists the processes and describes the memory, processor, system, physical disks, volumes and machine. Finds signs of [remote access](#remote-access), and who uses the [camera and the microphone](#camera-and-microphone). |

Each module is a Cargo feature of the same name. All are on by default.

## Getting started

You need Rust 1.95 or later.

```sh
cargo add deskwing
```

```rust
use deskwing::{capture, events, input, system, windows};

fn main() -> deskwing::Result<()> {
    // Which window is the user looking at?
    if let Some(window) = windows::active()? {
        println!("{} ({})", window.title, window.process_name);
    }

    // One JPEG of every screen, side by side.
    let frames = capture::capture_all()?;
    let jpeg = capture::stitch(&frames)?.fit_width(1920)?.encode_jpeg(85)?;
    std::fs::write("desktop.jpg", jpeg).unwrap();

    // Hear about a paste shortcut and about clipboard changes. Nothing polls.
    let paste: input::Shortcut = "CmdOrCtrl+V".parse()?;
    let _keys = input::on_shortcut([paste], |shortcut, _| println!("{shortcut}"))?;
    let _desktop = events::listen(events::Options::default(), |event| println!("{event:?}"))?;

    println!("{} processes", system::processes()?.len());
    std::thread::sleep(std::time::Duration::from_secs(30));
    Ok(())
}
```

The [examples](examples/) run as they are:

```sh
cargo run --example overview                         # the machine, its monitors and its windows
cargo run --release --example screenshot -- out.jpg  # the whole desktop in one JPEG
cargo run --example watch -- 30                      # shortcuts, clipboard and windows for 30 s
```

### From Node.js and Electron

The addon in [`node/`](node/) has the same five modules. It comes compiled for each platform:

```sh
npm install @joseluk/deskwing
```

```js
const { capture, events, input, system, windows } = require('@joseluk/deskwing')

const keys = input.onShortcut(['CmdOrCtrl+V', 'Meta+Shift+S'], (shortcut) => console.log(shortcut))
const desktop = events.listen({}, (event) => console.log(event.type, event.window?.title))

const jpeg = await capture.desktop({ maxWidth: 1920, quality: 85 }) // a Buffer, off the main thread
console.log(windows.active()?.processName, system.processes().length)
```

Only the shortcuts that you ask for reach JavaScript. The other keys stay in the listener
thread.

## Platforms

| | Windows | macOS | Linux with X11 |
| --- | --- | --- | --- |
| `input` | Low-level keyboard hook | Listen-only event tap | XInput 2 raw events |
| `events`, clipboard | Clipboard format listener | Change counter, read 4 times a second | XFIXES |
| `events`, active window | WinEvent hooks | Checked 4 times a second | Properties of the root window |
| `windows` | Win32 | Core Graphics window list | EWMH properties |
| `capture` | GDI, and desktop duplication in `Recorder` | Core Graphics | Image of the root window |
| `system` | [sysinfo](https://github.com/GuillaumeGomez/sysinfo), registry, storage requests | sysinfo, `sysctl`, IOKit | sysinfo, DMI, sysfs |

- **macOS** asks the user for permissions: Input Monitoring or Accessibility for `input`, and Screen
  Recording for `capture` and for the titles of other applications' windows. Both modules have a
  `has_permission` and a `request_permission`. Check the first before you capture: without the
  permission, macOS gives an image with only the wallpaper and your own windows, not an error.
  A program that is running does not find out that the user has granted a permission: it is told
  `false`, and sees only the wallpaper, until it starts again. A child process that starts after that
  does have the permission.
- **Linux with Wayland** is different on each desktop. See [below](#wayland).

### Screenshots only when something changed

`capture::Recorder` takes screenshots of the desktop and gives only those that show something new, so
that a program does not encode, send and keep the same image again and again. You say how much of the
desktop has to change to count.

It compares squares of 32 by 32 pixels, which takes 2.5 ms for the three monitors of the
[benchmarks](#benchmarks). It remembers 8 bytes for each square, not the image. A screenshot is
compared with the last one that it gave, so that small changes add up.

On Windows it reads the screens through the graphics card, from the second screenshot on:

| Each look at three monitors | A screenshot each time | `Recorder` |
| --- | ---: | ---: |
| Something changed | 46 ms | 8.2 ms |
| Not enough changed | 40 ms | 3.1 ms |
| Processor time | 32 to 38 ms | 3.9 to 11 ms |

To start takes about 200 ms, once. Windows ends it in some moments, as when the resolution changes,
and does not have it in Remote Desktop. Then the recorder takes screenshots the usual way, and tries
again. A process can have it only once for each monitor: use one recorder.

`Frame::fit` and `capture::capture_all_within` keep every screenshot inside a box, so that a monitor
that stands upright does not weigh more than the others.

### Windows that hide from screenshots

A program can ask the system to leave its window out of screenshots and recordings. The user sees it
and a screenshot does not. `windows::hidden_from_capture` lists the ones on the screen, also those
that are not in the task switcher.

| Windows | macOS | KDE Plasma 6.6 | X11, GNOME and Sway | Hyprland and others |
| --- | --- | --- | --- | --- |
| ✅ | ✅ | ✅ The user hides them | No window can hide | Not known: `Error::Unsupported` |

Password managers and private messengers hide their windows for good reasons, so finding one proves
nothing by itself.

### Remote access

- `system::is_remote_session` tells whether the session is shown on another computer. It answers on
  Windows, for Remote Desktop and what works like it, and on Linux, for sessions that began through
  xrdp or SSH. On macOS it only knows about SSH, and otherwise answers that it does not know.
- `system::remote_tools` lists the programs that are running and that let someone see or control this
  computer: TeamViewer, AnyDesk, RustDesk, Chrome Remote Desktop, VNC servers and
  [about 30 more](src/system/remote.rs).

The second one says that a program runs, not that someone is connected: many always run once they are
installed. It goes by the names of the processes, most of them from
[LOLRMM](https://github.com/magicsword-io/LOLRMM), so it misses a program that was renamed.

### Camera and microphone

`system::camera_and_microphone_use` tells which programs use them now. It only looks: it does not
open the devices.

| | Windows | macOS | Linux |
| --- | --- | --- | --- |
| Camera | The program | That someone does | The program, if it is of the same user |
| Microphone | The program | The program, from 14.2 on | Mostly PipeWire, in the name of another |

### Supported systems

✅ works · ❌ does not work · ➖ not stated by its authors, and not checked

| | deskwing | keyspy | get-windows | screenshot-desktop | systeminformation |
| --- | :---: | :---: | :---: | :---: | :---: |
| Windows 11 | ✅ | ✅ | ✅ | ✅ | ✅ |
| Windows 10 | ✅ | ✅ | ✅ | ✅ | ✅ |
| Windows 7 | ❌ ⁴ | ❌ | ✅ ⁴ | ➖ | ✅ |
| Windows on arm64 | ✅ | ❌ | ➖ | ➖ | ➖ |
| macOS 11 and later | ✅ | ✅ | ✅ | ✅ | ✅ |
| macOS 10.14 and 10.15 | ✅ ⁵ | ✅ | ✅ | ➖ | ✅ |
| macOS 10.13 | ✅ ⁵ | ❌ | ❌ | ➖ | ✅ |
| Ubuntu 24.04 (X11) | ✅ | ✅ | ✅ ¹ | ✅ ¹ | ✅ |
| Ubuntu 22.04, Debian 12 (X11) | ✅ | ❌ ² | ✅ ¹ | ✅ ¹ | ✅ |
| Red Hat Enterprise Linux 8 (X11) | ✅ | ❌ ² | ✅ ¹ | ✅ ¹ | ✅ |
| Linux on arm64 (X11) | ✅ | ❌ | ✅ ¹ | ✅ ¹ | ✅ |
| Linux with Wayland | ✅ ³ | ❌ | ❌ | ❌ | ✅ |

¹ Needs other programs installed: `xprop` and `xwininfo` for get-windows, ImageMagick or scrot
for screenshot-desktop.<br>
² Its program needs glibc 2.38. deskwing needs 2.17.<br>
³ How much works depends on the desktop. See [below](#wayland).<br>
⁴ Programs built with current Rust need Windows 10. get-windows names Windows 7 in its
documentation, but this version also asks for Node.js 18.18, which does not support Windows 7.<br>
⁵ deskwing supports macOS 11 and later. The build for Intel may run on older versions, but nobody
has tried it.

The table comes from the documentation of each package and from the binaries it ships, not from a
test on every system. It covers keyspy 1.1.1, get-windows 9.3.0, screenshot-desktop 1.15.4 and
systeminformation 5.33.0. Node.js and Electron have minimums of their own, which are often higher:
Electron 37 needs Windows 10 or macOS 11.

### Wayland

Wayland does not let an application see what happens outside its own windows. Each desktop decides
what else to offer, and deskwing uses what there is:

| | GNOME | KDE Plasma | Sway | Others |
| --- | :---: | :---: | :---: | :---: |
| Clipboard changes | ✅ | ✅ | ✅ | ✅ ¹ |
| Windows, and which is in front | ✅ ² | ✅ | ✅ | ✅ ³ |
| Monitors | ✅ | ✅ | ✅ | ✅ |
| Screenshots | 🔑 | 🔑 | ✅ | ✅ ¹ |
| Keys and shortcuts | 🔑 ⁴ | 🔑 ⁴ | 🔑 ⁴ | 🔑 ⁴ |

✅ works · 🔑 works after someone allows it.

The desktop asks the user about screenshots once, and remembers the answer. deskwing receives it:

- `capture::request_permission` makes the desktop ask, waits, and returns `true` if the user accepted
  and `false` if they refused.
- `capture::has_permission` tells whether the user has accepted, and never asks.
- A screenshot that the user refuses, now or earlier, fails with `Error::PermissionDenied`.

After a refusal the desktop does not ask again, so explain why you need screenshots before you call
`request_permission`.

¹ On compositors with the protocols of [wlroots](https://gitlab.freedesktop.org/wlroots/wlroots) or
the ones that followed them, such as Hyprland, COSMIC and labwc. Of these, only labwc was tested.<br>
² GNOME tells nothing about windows. Those of X11 applications come from XWayland, and those of GTK
applications from the accessibility service. For browsers, Electron and Qt applications, one of these
is needed:

- The accessibility of the desktop. `windows::has_permission` tells whether it is on, and
  `windows::request_permission` switches it on. The place and the size of Wayland windows are not
  known.
- The [extension](gnome-extension/) that comes with deskwing, if the user installs it. It tells about
  every window, with its place and size.

³ Without the process of each window, except on Hyprland.<br>
⁴ Only for members of the group `input`, who can read the keyboards directly:
`sudo usermod -aG input $USER`, and log in again. The programs of that user can then read every key,
so think twice. deskwing does not use the shortcuts portal, because it takes the keys away from the
application in front.

## Benchmarks

Each task below was done with the npm package that is usually used for it, and with deskwing's
Node.js addon. The times are the best of several runs.

| Task | npm package | Time | deskwing | |
| --- | --- | ---: | ---: | ---: |
| List the processes | systeminformation | 482 ms | 8.59 ms | 56x |
| Read the system, memory and processor | systeminformation | 2380 ms | 0.11 ms | over 1000x |
| Tell whether this is a virtual machine | systeminformation | 1013 ms | 0.01 ms | over 1000x |
| Get the active window | get-windows | 0.92 ms | 0.02 ms | 53x |
| List the open windows | get-windows | 4.71 ms | 0.19 ms | 25x |
| Join 3 monitors into one JPEG | jimp | 1191 ms | 52.8 ms | 23x |

Windows 11, AMD Ryzen 7 9800X3D, Node 22, three monitors, about 510 processes. Read the table
with these in mind:

- On Windows, systeminformation runs PowerShell for each of its rows. Starting it is most of their
  time, and changes a lot between runs: on another day, the first row took 1207 ms here.
- The machine was busy with other work during the runs, which slows both sides.
- In the last row, jimp starts from screenshots that already exist. deskwing's time includes
  taking the three screenshots. jimp runs on the main thread. deskwing uses others: one for each
  monitor, and up to eight to encode the JPEG. With fewer cores it takes longer.

A clipboard watcher that polls costs something even when nothing changes.
electron-clipboard-watcher reads the clipboard on every poll, and while it holds an image, it
encodes that image twice to compare it. With a 2560 by 1440 image on the clipboard, one poll
took 183 ms of Electron's main process. At ten polls a second, the main process cannot keep up.
deskwing waits for the system to say that the clipboard changed, and does no work until then.

[`bench/`](bench/) has the scripts. Run them on your own machine before you rely on these
numbers.

## Responsible use

deskwing can see what the user types, copies and has on screen. Tell the people who use your
application what it observes and why, and ask the operating system for no more than you need.

## Contributing

Bug reports and pull requests are welcome. [CONTRIBUTING.md](CONTRIBUTING.md) explains how to
build, test and check all three platforms from one machine. Please report security problems
[privately](SECURITY.md).

## License

[MIT](LICENSE). deskwing builds on the work of keyspy, get-windows and others; see the
[third-party notices](THIRD-PARTY-NOTICES.md).
