// Times what a polling clipboard watcher does on every poll, inside Electron.
//
//   npm install && npm run bench:clipboard
//
// electron-clipboard-watcher reads the text and the image of the clipboard on each poll.
// While the clipboard holds an image, it also encodes that image and the previous one as PNG
// data URLs to compare them. This script times those steps without touching the clipboard:
// the comparison runs on a screenshot of the main monitor.

const { performance } = require('node:perf_hooks')
const { app, clipboard, nativeImage } = require('electron')

const deskwing = require('../node')

/** Runs `task` once to warm up, then `runs` times, and returns the best time in ms. */
function time(task, runs) {
  task()
  const samples = []
  for (let run = 0; run < runs; run++) {
    const start = performance.now()
    task()
    samples.push(performance.now() - start)
  }
  return Math.min(...samples)
}

app.whenReady().then(async () => {
  const holdsImage = !clipboard.readImage().isEmpty()
  const read = time(() => {
    clipboard.readText()
    clipboard.readImage()
  }, 100)

  const monitors = deskwing.capture.monitors()
  const main = monitors.find((monitor) => monitor.isPrimary) ?? monitors[0]
  const png = await deskwing.capture.monitor(main.id, { format: 'png' })
  const previous = nativeImage.createFromBuffer(png)
  const current = nativeImage.createFromBuffer(png)
  const compare = time(() => !current.isEmpty() && previous.toDataURL() !== current.toDataURL(), 15)

  const pollsPerSecond = 10
  console.log(`Electron ${process.versions.electron}, a ${main.width}x${main.height} image`)
  console.log(`read text and image, once per poll: ${read.toFixed(2)} ms (clipboard holds an image: ${holdsImage})`)
  console.log(`compare two images, once per poll:  ${compare.toFixed(1)} ms`)
  console.log(
    `at ${pollsPerSecond} polls per second, with an image on the clipboard: ` +
      `${((read + compare) * pollsPerSecond).toFixed(0)} ms of main-process time per second`,
  )
  app.quit()
})
