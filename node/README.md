# deskwing for Node.js

Native desktop events, screen capture and system information for Node.js and Electron. This is
the Node.js addon of [deskwing](https://github.com/Joseluk/deskwing), with the same five modules:
`capture`, `events`, `input`, `system` and `windows`.

It is one native addon. It starts no helper process, and it does not need to be rebuilt for each
version of Node.js or Electron, because it uses Node-API.

## Install

```sh
npm install @joseluk/deskwing
```

The addon comes compiled for x64 and arm64 on Windows, on macOS 11 or later, and on Linux with
glibc 2.17 or later. npm downloads only the one for your machine. Nothing is compiled, and no
install script runs. It needs Node.js 18 or later.

## Build from source

With Rust 1.95 or later:

```sh
npm install
npm run build
npm test
```

`npm run build` writes the addon (`deskwing.<platform>.node`), its loader (`index.js`) and its
types (`index.d.ts`) into this folder.

## Use

```js
const { capture, events, input, system, windows } = require('@joseluk/deskwing')

// Shortcuts. Only these reach JavaScript; the other keys stay in the listener thread.
const keys = input.onShortcut(['CmdOrCtrl+V', 'Meta+Shift+S'], (shortcut, index) => {
  console.log('pressed', shortcut)
})

// The clipboard and the active window, reported when they change.
const desktop = events.listen({ clipboard: true, activeWindow: true }, (event) => {
  if (event.type === 'clipboard') console.log('copied', event.clipboard)
  else console.log('in front', event.window.processName, event.window.title)
})

// Screenshots are taken and encoded on another thread, and arrive as Buffers.
const whole = await capture.desktop({ monitorMaxWidth: 1280, monitorMaxHeight: 720, quality: 85 })
const each = await capture.all({ format: 'png' })

// The same image twice is of no use. This gives `null` when less than 0.5 % of the desktop changed.
const recorder = new capture.Recorder({ leastChange: 0.005, encode: { monitorMaxWidth: 1280 } })
const image = await recorder.nextChange()

// Windows, processes and the machine.
console.log(windows.active(), windows.open().length)
console.log(windows.hiddenFromCapture()) // on the screen, but not in a screenshot
console.log(system.memory(), system.machine().isVirtual)
console.log((await system.processesAsync()).length) // on another thread
console.log(system.physicalDisks().map((disk) => disk.model))
console.log(await system.cameraAndMicrophoneUse()) // who uses them now
console.log(system.isRemoteSession(), system.remoteTools().map((tool) => tool.name))
console.log(capture.monitors().some((monitor) => monitor.screens > 1) ? 'duplicated' : 'not duplicated')

// macOS, and some Wayland desktops, ask the user before a program can see the screen.
if (!capture.hasPermission()) await capture.requestPermission()

// Stop the listeners when you are done. Keep a reference to them until then.
keys.stop()
desktop.stop()
```

[`index.d.ts`](index.d.ts) documents every function once the addon is built.

## In Electron

- Keep the `.node` file outside the asar archive, for example with `asarUnpack`.
- On macOS, sign it with the rest of the application, and declare why the application needs
  Input Monitoring and Screen Recording.
- Call it from the main process. The listeners call back on the main thread without blocking it.
- On macOS, an application that is running does not find out that the user has granted a permission:
  `hasPermission()` stays `false`, and screenshots only have the wallpaper. A process that starts
  after that does have it. So ask the user to open the application again, or call deskwing from a
  [`utilityProcess`](https://www.electronjs.org/docs/latest/api/utility-process), and start another
  one while `hasPermission()` is `false`.
- Everything answers in less than a millisecond, or on another thread, except for what lists the
  processes and `system.physicalDisks()`. With 600 processes, `system.processes()` stops JavaScript
  for some 20 ms, and `system.processesAsync()` for 1 ms. `remoteTools()` and
  `ProcessScanner.scan()` have an `Async` version too.

## In a Wayland session

What works depends on the desktop: [this table](https://github.com/Joseluk/deskwing#wayland) says
what. On GNOME, which Ubuntu uses, look at two things when your application starts:

- `capture.hasPermission()`. If it is `false`, `capture.requestPermission()` makes GNOME ask, and
  resolves to `true` if the user accepted and to `false` if they refused. GNOME does not ask again
  after a refusal: `requestPermission()` resolves to `false` at once, and screenshots reject with a
  message that starts with `permission denied`.
- `windows.hasPermission()`. While it is `false`, browsers, Electron and Qt applications are missing
  from `windows` and from the events. `windows.requestPermission()` switches on the accessibility of
  the desktop. GNOME does not ask, so tell the user what it means. Browsers based on Chromium notice
  when they start again. A user who installs the
  [extension](https://github.com/Joseluk/deskwing/tree/main/gnome-extension) does not need this.

Electron takes Wayland or X11 on its own. deskwing works with both.

## Test live copy events on macOS

From this directory, after building the addon, run:

```sh
DESKWING_LIVE_COPY=1 node --test test/live-copy.test.js
```

With Input Monitoring enabled, select plain text in an editor and press Command+C.
Wait at least one second, then copy a different selection with Command+C. This replaces
your clipboard. The test only observes the copy shortcut and clipboard types. It never
reads the copied text. It pairs each shortcut with a text change within two seconds,
in either order, and stops after two pairs or three minutes. The normal suite runs
without this manual step.
