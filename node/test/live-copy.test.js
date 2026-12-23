'use strict'

const assert = require('node:assert/strict')
const { test } = require('node:test')
const { events, input } = require('..')

const enabled = process.platform === 'darwin' && process.env.DESKWING_LIVE_COPY === '1'

test('two real Command+C shortcuts and text clipboard changes', { skip: !enabled }, async () => {
  const shortcut = 'CmdOrCtrl+C'
  let keys, desktop, timer
  let copies = 0
  let lastKey, lastText
  try {
    await new Promise((resolve, reject) => {
      // The event tap and pasteboard poll run on different threads. Either can arrive first.
      function match() {
        if (lastKey === undefined || lastText === undefined) return
        if (Math.abs(lastKey - lastText) > 2000) return
        lastKey = lastText = undefined
        console.log('Matched copy %d/2', ++copies)
        if (copies === 2) resolve()
      }

      desktop = events.listen({ clipboard: true, activeWindow: false }, (event) => {
        if (event.type !== 'clipboard') return reject(new Error('Unexpected non-clipboard event'))
        if (!event.clipboard?.text) return
        lastText = performance.now()
        match()
      })
      keys = input.onShortcut([shortcut], (name, index) => {
        if (name !== shortcut || index !== 0) return reject(new Error('Wrong shortcut or index'))
        lastKey = performance.now()
        match()
      })
      console.log('Copy two different pieces of plain text with Command+C, at least one second apart.')
      timer = setTimeout(() => reject(new Error('Timed out waiting for two copies')), 180000)
    })
    assert.equal(copies, 2)
  } finally {
    clearTimeout(timer)
    keys?.stop()
    desktop?.stop()
  }
})
