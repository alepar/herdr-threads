// Direct unit tests for the shared JS core (`integrations/shared/framing.js` and
// `integrations/shared/watch-channel.js`) and zero-drift check against all bundles.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { readFileSync, readdirSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import {
  HEADER,
  appendBatch,
  batchOrder,
  canonicalEpoch,
  frame,
  frameBlock,
  markers,
  passive,
  rowOf,
} from './framing.js'
import { createWatchChannel } from './watch-channel.js'

const here = dirname(fileURLToPath(import.meta.url))
const root = resolve(here, '../..')

test('sync-js-integrations --check reports zero drift across all targets', () => {
  const out = execFileSync(process.execPath, [join(root, 'scripts/sync-js-integrations.mjs'), '--check'], {
    encoding: 'utf8',
  })
  assert.match(out, /ok: all JS integrations match integrations\/shared\//)
})

test('shared frame() and frameBlock() match delivery goldens for both camelCase and snake_case', () => {
  const fixtures = join(root, 'tests/fixtures/delivery')
  for (const name of readdirSync(fixtures).filter((f) => f.endsWith('.json'))) {
    const items = JSON.parse(readFileSync(join(fixtures, name), 'utf8'))
    const expected = readFileSync(join(fixtures, name.replace('.json', '.txt')), 'utf8')
    assert.equal(frame(items), expected, name)
    const snake = items.map((x) => ({
      ...x,
      thread_name: x.threadName,
      sender_name: x.senderName,
      sender_label: x.senderLabel,
    }))
    for (const s of snake) {
      delete s.threadName
      delete s.senderName
      delete s.senderLabel
    }
    assert.equal(`${HEADER}\n\n${snake.map(frameBlock).join('\n\n')}`, expected, `snake:${name}`)
  }
})

test('shared batchOrder, appendBatch, passive, rowOf, markers, and canonicalEpoch follow protocol rules', () => {
  const ordered = batchOrder([
    { id: 'lazy', kind: 'lazy' },
    { id: 'p2', kind: 'message', priority: 2 },
    { id: 'inv', kind: 'invitation', deadline: 50 },
    { id: 'p0', kind: 'message', priority: 0, deadline: 10 },
  ])
  assert.deepEqual(ordered.map((i) => i.id), ['p0', 'inv', 'lazy', 'p2'])
  const batch = appendBatch([{ id: 'm1', kind: 'message', thread: 'T1', sender: 'S1', body: 'hi', truncated: false }], ['herdr-threads'])
  assert.equal(batch.length, 1)
  assert.match(batch.text, /\[herdr-threads\] message m1 in T1 from S1:\n  hi/)
  assert.equal(passive({ kind: 'notice' }), true)
  assert.equal(passive({ kind: 'message', wakes: false, ackRequired: false }), true)
  assert.equal(passive({ kind: 'message', wakes: false, ackRequired: true }), false)
  assert.equal(rowOf({ uuid: 'row_123' }), 'row_123')
  assert.equal(rowOf({ uuid: 'bad row' }), null)
  assert.equal(canonicalEpoch('18446744073709551615'), true)
  assert.equal(canonicalEpoch('18446744073709551616'), false)
  assert.equal(markers({ priority: 0, author_role: 'human', relays_user: true, user_intent: 'rule' }), ' [p0] [human] [relays user] [rule]')
})

test('shared createWatchChannel handles status, queue, completion, and ack retry', async () => {
  const ledger = []
  const runs = []
  let childHandlers = null
  const S = {
    disposed: false,
    run: 0,
    live: false,
    child: null,
    runAttention: new Set(),
    connectedAt: null,
    stopped: false,
    stopReason: null,
    restartAt: null,
    backoffIdx: 0,
    queue: [],
    rec: { delivered: {}, unacked: {}, rows: {}, attentionVersions: [], invitationVersions: {} },
    lastAckRetry: 0,
    acking: new Set(),
    ackChain: Promise.resolve(),
  }
  const ch = createWatchChannel({
    S,
    io: {
      now: () => 1000,
      run: async (argv) => {
        runs.push(argv)
        return { code: 0, stdout: JSON.stringify({ id: 'm1', result: 'settled' }) + '\n' }
      },
    },
    cmd: (...rest) => ['herdr-threads', ...rest],
    stopReasons: ['disabled'],
    isActive: () => !S.disposed,
    currentSid: () => 's1',
    namedEnv: () => ({}),
    spawnWatch: (_sid, handlers) => {
      childHandlers = handlers
      return { stop() {} }
    },
    ledger: (kind, fields) => ledger.push({ kind, ...fields }),
  })
  ch.startChild()
  childHandlers.line({ kind: 'status', id: 'status:0', state: 'connected' })
  assert.equal(S.live, true)
  childHandlers.line({ kind: 'message', id: 'm1', thread: 'T1', sender: 'S1', body: 'hi', ack_required: true })
  assert.equal(S.queue.length, 1)
  await ch.complete(S.queue.slice(), 'append', 'row_1')
  assert.equal(S.queue.length, 0)
  assert.equal(runs.length, 1)
  assert.deepEqual(runs[0], ['herdr-threads', 'watch', 'ack', '--session', 's1', '--row', 'row_1', '--via', 'append', 'm1'])
  assert.equal(S.rec.unacked.m1, undefined)
  assert.ok(ledger.some((e) => e.kind === 'acked' && e.ids[0] === 'm1'))
})
