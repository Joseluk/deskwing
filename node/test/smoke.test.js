'use strict'

const assert = require('node:assert/strict')
const { test } = require('node:test')

const { capture, events, input, system, windows } = require('..')

// A build machine may have no desktop session to ask.
const headless = process.platform === 'linux' && !process.env.DISPLAY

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

test('system describes the machine', () => {
  const memory = system.memory()
  assert.ok(memory.total > 0)
  assert.equal(memory.used + memory.available, memory.total)
  assert.ok(system.cpu().logicalCores >= 1)
  assert.ok(system.os().name.length > 0)
  assert.equal(typeof system.machine().isVirtual, 'boolean')
  for (const disk of system.disks()) {
    assert.ok(disk.available <= disk.total)
  }
})

test('windows answers', { skip: headless }, () => {
  const active = windows.active()
  assert.ok(active === null || typeof active.title === 'string')
  assert.ok(Array.isArray(windows.open()))
})

test('capture encodes the desktop', { skip: headless }, async (t) => {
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
  assert.equal(pngs[0].subarray(1, 4).toString('latin1'), 'PNG')
})

test('capture refuses a format it does not know', () => {
  assert.throws(() => capture.desktop({ format: 'gif' }), /jpeg/)
})

test('input refuses what is not a shortcut', () => {
  assert.throws(() => input.onShortcut(['Ctrl+Nope'], () => {}), /not a shortcut/)
})

test('listeners start and stop', { skip: headless }, (t) => {
  let keys
  try {
    keys = input.onShortcut(['CmdOrCtrl+V'], () => {})
  } catch (error) {
    // macOS asks for a permission that a build machine does not have.
    if (process.env.CI) return t.skip(String(error))
    throw error
  }
  const desktop = events.listen({ clipboard: true, activeWindow: true }, () => {})
  keys.stop()
  desktop.stop()
})
