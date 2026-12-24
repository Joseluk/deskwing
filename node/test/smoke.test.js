'use strict'

const assert = require('node:assert/strict')
const { test } = require('node:test')

const { capture, events, input, system, windows } = require('..')

// A build machine may have no desktop session to ask.
const linux = process.platform === 'linux'
const wayland = linux &&
  (process.env.XDG_SESSION_TYPE === 'wayland' || process.env.WAYLAND_DISPLAY !== undefined)
const headless = linux && !wayland && !process.env.DISPLAY
// Some Wayland desktops would ask whoever runs the tests before they give a screenshot.
const unseen = headless || (wayland && !capture.hasPermission())

test('system lists this process', () => {
  const me = system.processes().find((entry) => entry.pid === process.pid)
  assert.ok(me, 'own process is listed')
  assert.ok(me.name.length > 0)
  assert.ok(me.path)
})

test('system keeps paths across scans', () => {
  const scanner = new system.ProcessScanner()
  const first = scanner.scan().find((entry) => entry.pid === process.pid)
  const second = scanner.scan().find((entry) => entry.pid === process.pid)
  assert.equal(first.path, second.path)
})

test('system lists processes on another thread', async () => {
  const scanner = new system.ProcessScanner()
  for (const processes of [await system.processesAsync(), await scanner.scanAsync()]) {
    const me = processes.find((entry) => entry.pid === process.pid)
    assert.ok(me?.path)
  }
  assert.deepEqual(await system.remoteToolsAsync(), system.remoteTools())
})

test('system tells who uses the camera and the microphone', async () => {
  for (const used of await system.cameraAndMicrophoneUse()) {
    assert.ok(['camera', 'microphone'].includes(used.device))
    assert.equal(used.processName === undefined, used.pids.length === 0)
  }
})

test('system describes the machine', () => {
  const memory = system.memory()
  assert.ok(memory.total > 0)
  assert.equal(memory.used + memory.available, memory.total)
  assert.ok(system.cpu().logicalCores >= 1)
  assert.ok(system.os().name.length > 0)
  assert.equal(typeof system.machine().isVirtual, 'boolean')
  assert.ok([true, false, null].includes(system.isRemoteSession()))
  for (const tool of system.remoteTools()) assert.ok(tool.name.length > 0 && tool.pids.length > 0)
  const codename = system.os().codename
  assert.ok(codename === undefined || codename.length > 0)
  for (const disk of system.physicalDisks()) {
    assert.ok(disk.size > 0 || disk.removable)
    assert.ok(['hdd', 'ssd', 'unknown'].includes(disk.kind))
  }
  for (const disk of system.disks()) {
    assert.ok(disk.available <= disk.total)
  }
})

test('windows answers', { skip: headless }, () => {
  const active = windows.active()
  assert.ok(active === null || typeof active.title === 'string')
  const open = windows.open()
  assert.ok(Array.isArray(open))
  for (const window of open) assert.ok(Number.isSafeInteger(window.id))
  assert.ok(windows.hiddenFromCapture().every((window) => window.hidesFromCapture))
})

test('capture encodes the desktop', { skip: unseen }, async (t) => {
  let jpeg
  try {
    jpeg = await capture.desktop({ maxWidth: 640, quality: 70 })
  } catch (error) {
    // No screen, or no permission to look at it.
    if (process.env.CI) return t.skip(String(error))
    throw error
  }
  assert.ok(Buffer.isBuffer(jpeg))
  assert.deepEqual([...jpeg.subarray(0, 3)], [0xff, 0xd8, 0xff])

  const monitors = capture.monitors()
  const pngs = await capture.all({ maxWidth: 320, format: 'png' })
  assert.equal(pngs.length, monitors.length)
  assert.ok(monitors.length > 0)
  for (const [index, monitor] of monitors.entries()) {
    assert.equal(monitor.id, index)
    assert.ok(monitor.screens >= 1)
    assert.ok(monitor.width > 0 && monitor.height > 0 && monitor.scaleFactor > 0)
    const width = Math.min(320, monitor.width)
    const height = Math.ceil(monitor.height * width / monitor.width)
    assertPngSize(pngs[index], width, height)

    // Native dimensions are pixels even on a Retina display.
    const native = await capture.monitor(monitor.id, { format: 'png', compression: 'small' })
    assertPngSize(native, monitor.width, monitor.height)
  }
})

test('a recorder starts with an image', { skip: unseen }, async (t) => {
  assert.throws(() => new capture.Recorder({ leastChange: 2 }), /from 0 to 1/)
  assert.throws(() => new capture.Recorder({ encode: { format: 'gif' } }), /jpeg/)
  // Everything has to change, so the second one has nothing new.
  const recorder = new capture.Recorder({ leastChange: 1, encode: { maxWidth: 320 } })
  let first
  try {
    first = await recorder.nextChange()
  } catch (error) {
    // No screen, or no permission to look at it.
    if (process.env.CI) return t.skip(String(error))
    throw error
  }
  assert.deepEqual([...first.subarray(0, 3)], [0xff, 0xd8, 0xff])
  assert.equal(await recorder.nextChange(), null)
})

function assertPngSize(image, width, height) {
  assert.ok(Buffer.isBuffer(image))
  assert.deepEqual([...image.subarray(0, 8)], [137, 80, 78, 71, 13, 10, 26, 10])
  assert.equal(image.toString('ascii', 12, 16), 'IHDR')
  assert.equal(image.readUInt32BE(16), width)
  assert.equal(image.readUInt32BE(20), height)
}

test('capture fits an image in a box', { skip: unseen }, async (t) => {
  let png
  try {
    png = await capture.desktop({ maxWidth: 300, maxHeight: 50, format: 'png' })
  } catch (error) {
    if (process.env.CI) return t.skip(String(error))
    throw error
  }
  assert.ok(png.readUInt32BE(16) <= 300 && png.readUInt32BE(20) <= 50)
  const joined = await capture.desktop({ monitorMaxWidth: 200, monitorMaxHeight: 100, format: 'png' })
  assert.ok(joined.readUInt32BE(20) <= 100)
  assert.ok(joined.readUInt32BE(16) <= 200 * capture.monitors().length)
})

test('capture rejects a missing monitor', { skip: headless }, async () => {
  await assert.rejects(capture.monitor(0xffffffff), /no monitor 4294967295/)
})

test('capture refuses a format it does not know', () => {
  assert.throws(() => capture.desktop({ format: 'gif' }), /jpeg/)
  assert.throws(() => capture.desktop({ compression: 'none' }), /small/)
})

test('permissions can be asked about', () => {
  const allowed = process.platform === 'darwin' || wayland ? [true, false] : [true]
  for (const module of [capture, input, windows]) assert.ok(allowed.includes(module.hasPermission()))
})

test('input refuses what is not a shortcut', () => {
  assert.throws(() => input.onShortcut(['Ctrl+Nope'], () => {}), /not a shortcut/)
})

test('shortcut listener starts and stops', { skip: headless }, (t) => {
  let keys
  try {
    keys = input.onShortcut(['CmdOrCtrl+V'], () => {})
  } catch (error) {
    // macOS asks for a permission that a build machine does not have, and Wayland for a group.
    if (process.env.CI || (wayland && !input.hasPermission())) return t.skip(String(error))
    throw error
  }
  keys.stop()
})

test('desktop listeners can restart independently of keyboard permissions', { skip: headless }, () => {
  for (const options of [
    { clipboard: true, activeWindow: false },
    { clipboard: false, activeWindow: true },
    { clipboard: true, activeWindow: true },
  ]) {
    const desktop = events.listen(options, () => {})
    desktop.stop()
    desktop.stop()
  }
})
