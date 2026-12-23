# Benchmarks

These scripts do the same tasks with deskwing's Node.js addon and with the npm packages that are
usually used for them, and print how long each takes.

```sh
(cd ../node && npm install && npm run build)   # build the addon first
npm install
npm run bench             # processes, system, windows, screenshots
npm run bench:clipboard   # what a polling clipboard watcher costs, inside Electron
```

- `run.mjs` prints a table: the best of several runs of each task, with each package. The best
  run is the one least disturbed by whatever else the machine is doing.
- `clipboard-poll.cjs` times what electron-clipboard-watcher does on each poll. It does not
  change the clipboard: it compares two copies of a screenshot of the main monitor, which is
  what that package does while the clipboard holds an image.

What the numbers do and do not say:

- systeminformation runs PowerShell on Windows and `ps` elsewhere. How long PowerShell takes to
  start differs a lot between machines, and it is most of the time of those rows on Windows.
- systeminformation answers `processes()` from a cache when it is asked again within half a
  second, so the script waits between runs.
- On macOS, get-windows starts a helper program for each call. On Windows it is a native addon
  already, and the difference is smaller.
- The jimp row joins screenshots that already exist. deskwing's time for that row includes
  taking them.
- If a package fails on your machine, its row says so and has no time.

The scripts read the names of your monitors and count your processes and windows to describe
the machine. They print no window titles and no process names.
