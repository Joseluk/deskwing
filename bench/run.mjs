// Times deskwing against the JavaScript packages it replaces, doing the same task.
//
//   npm install && npm run bench
//
// Build the addon first: `npm run build` in ../node.

import { readFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import os from 'node:os'
import { performance } from 'node:perf_hooks'

import { activeWindow, openWindows } from 'get-windows'

const require = createRequire(import.meta.url)
const deskwing = require('../node')
const si = require('systeminformation')
const screenshot = require('screenshot-desktop')
const { Jimp, JimpMime } = require('jimp')

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms))

/**
 * Runs `task` once to warm up, then `runs` times, and returns the best time in ms. The best
 * run is the one least disturbed by whatever else the machine is doing.
 * `pause` is a wait before each run, which is not timed.
 */
async function time(task, runs, pause = 0) {
  await task()
  const samples = []
  for (let run = 0; run < runs; run++) {
    if (pause) await sleep(pause)
    const start = performance.now()
    await task()
    samples.push(performance.now() - start)
  }
  return Math.min(...samples)
}

const format = (ms) => (ms >= 100 ? ms.toFixed(0) : ms >= 10 ? ms.toFixed(1) : ms.toFixed(2))

const rows = []
async function compare(name, packageName, theirs, ours, { theirRuns, ourRuns, pause = 0 }) {
  process.stderr.write(`${name}...\n`)
  let theirMs = null
  try {
    theirMs = await time(theirs, theirRuns, pause)
  } catch (error) {
    process.stderr.write(`  ${packageName} failed: ${error.message}\n`)
  }
  const ourMs = await time(ours, ourRuns)
  rows.push({ name, packageName, theirMs, ourMs })
}

const scanner = new deskwing.system.ProcessScanner()
await compare(
  'List the processes',
  'systeminformation',
  () => si.processes(),
  () => scanner.scan(),
  // systeminformation answers from a cache when asked again within half a second.
  { theirRuns: 7, ourRuns: 40, pause: 600 },
)

await compare(
  'Read OS, memory and processor',
  'systeminformation',
  async () => {
    await si.osInfo()
    await si.mem()
    await si.cpu()
  },
  () => {
    deskwing.system.os()
    deskwing.system.memory()
    deskwing.system.cpu()
  },
  { theirRuns: 5, ourRuns: 30 },
)

await compare(
  'Tell whether this is a virtual machine',
  'systeminformation',
  () => si.system(),
  () => deskwing.system.machine(),
  { theirRuns: 5, ourRuns: 200 },
)

await compare(
  'Get the active window',
  'get-windows',
  () => activeWindow(),
  () => deskwing.windows.active(),
  { theirRuns: 200, ourRuns: 200 },
)

await compare(
  'List the open windows',
  'get-windows',
  () => openWindows(),
  () => deskwing.windows.open(),
  { theirRuns: 50, ourRuns: 50 },
)

// screenshot-desktop takes one screenshot per display, as a PNG, the way its users call it.
await compare(
  'Screenshot of every monitor, as PNG',
  'screenshot-desktop',
  async () => {
    for (const display of await screenshot.listDisplays()) {
      await screenshot({ format: 'png', screen: display.id })
    }
  },
  () => deskwing.capture.all({ format: 'png' }),
  { theirRuns: 5, ourRuns: 15 },
)

// Joining the monitors into one JPEG. jimp starts from screenshots that already exist, each
// at most 1280 wide. deskwing is timed taking the screenshots as well.
let screens = await deskwing.capture.all({ maxWidth: 1280, format: 'png' })
const simulated = screens.length < 2
if (simulated) screens = [screens[0], screens[0]]
await compare(
  `Join ${screens.length} monitors into one JPEG`,
  'jimp',
  async () => {
    const images = await Promise.all(screens.map((buffer) => Jimp.read(buffer)))
    const width = images.reduce((total, image) => total + image.bitmap.width, 0)
    const height = Math.max(...images.map((image) => image.bitmap.height))
    const merged = new Jimp({ width, height, background: 0x00000000 })
    let offset = 0
    for (const image of images) {
      merged.composite(image, offset, 0)
      offset += image.bitmap.width
    }
    await merged.getBuffer(JimpMime.jpeg, { quality: 95 })
  },
  () => deskwing.capture.desktop({ monitorMaxWidth: 1280, quality: 95 }),
  { theirRuns: 5, ourRuns: 15 },
)

const monitors = deskwing.capture.monitors()
const cpu = deskwing.system.cpu()
const system = deskwing.system.os()
const versions = Object.fromEntries(
  ['systeminformation', 'get-windows', 'screenshot-desktop', 'jimp'].map((name) => {
    const manifest = new URL(`./node_modules/${name}/package.json`, import.meta.url)
    return [name, JSON.parse(readFileSync(manifest, 'utf8')).version]
  }),
)

console.log(`\n${system.longVersion} (${os.arch()}), ${cpu.brand}, Node ${process.versions.node}`)
console.log(
  `${monitors.length} monitor(s): ${monitors.map((m) => `${m.width}x${m.height}`).join(', ')}; ` +
    `${scanner.scan().length} processes; ${deskwing.windows.open().length} open windows`,
)
if (simulated) console.log('Only one monitor: the join uses the same screenshot twice.')
console.log(
  `Compared with ${Object.entries(versions)
    .map(([name, version]) => `${name} ${version}`)
    .join(', ')}\n`,
)
console.log('Best of several runs of each.\n')
console.log('| Task | JavaScript package | Time | deskwing | Faster |')
console.log('| --- | --- | ---: | ---: | ---: |')
for (const { name, packageName, theirMs, ourMs } of rows) {
  const theirs = theirMs === null ? 'failed' : `${format(theirMs)} ms`
  const faster = theirMs === null ? '' : `${(theirMs / ourMs).toFixed(theirMs / ourMs >= 10 ? 0 : 1)}x`
  console.log(`| ${name} | ${packageName} | ${theirs} | ${format(ourMs)} ms | ${faster} |`)
}
