// Shared watch child lifecycle, stream line handler, delivery completion, and ACK loop
// for push-channel JS integrations (Claude mod and opencode plugin).
// Synchronized into each standalone bundle by `scripts/sync-js-integrations.mjs`.

import { ACK_BATCH_MAX, BACKOFF_S, CONNECTED_RESET_MS, canonicalEpoch } from './framing.js'

export function createWatchChannel(opts) {
  const {
    S,
    io,
    cmd,
    stopReasons,
    isActive,
    currentSid,
    namedEnv,
    canStart,
    spawnWatch,
    onSpawnError,
    ackRunOpts,
    ledger,
    onConnected,
    onStatusStop,
    onDropQueued,
    onAttentionCleared,
    onIncomingItem,
    onQueueUpdated,
    onComplete,
    deferContextAck = false,
    ackLiveCheck,
    onAckSettled,
  } = opts

  /** The watch run is gone: forget every queued item that is not in flight. */
  function dropQueued(why) {
    S.live = false
    const dropped = S.queue.filter((q) => !q.inflight).map((q) => q.id)
    S.queue = S.queue.filter((q) => q.inflight)
    onDropQueued?.()
    if (dropped.length) ledger('refused', { ids: dropped, reason: `channel_lost:${why}` })
  }

  /** Removes items whose run ended while their call was in flight. */
  function discardStale(items, why) {
    const stale = items.filter((it) => it.run !== S.run || !S.live)
    if (!stale.length) return items
    // Invitation IDs outlive their context: retire only the obsolete queued object.
    const obsolete = new Set(stale)
    const gone = new Set(stale.filter((it) => it.kind !== 'invitation').map((it) => it.id))
    const retain = (it) => !obsolete.has(it) && !gone.has(it.id)
    S.queue = S.queue.filter(retain)
    ledger('refused', { ids: stale.map((it) => it.id), reason: `channel_lost:${why}` })
    return items.filter(retain)
  }

  function stopChild() {
    S.run++
    const c = S.child
    S.child = null
    S.connectedAt = null
    S.live = false
    if (c) {
      try {
        c.stop()
      } catch {}
    }
  }

  function startChild() {
    if (canStart && !canStart()) return
    const sid = currentSid()
    if (!isActive() || !sid) return
    S.run++
    const run = S.run
    S.runAttention = new Set()
    S.connectedAt = null
    S.live = false
    S.restartAt = null
    S.stopReason = null
    try {
      S.child = spawnWatch(sid, {
        line: (o) => onLine(o, run),
        exit: (c) => onChildExit(c, run),
      })
    } catch (err) {
      if (onSpawnError?.(err)) return
      S.child = { stop() {} }
      onChildExit(1, run)
    }
  }

  function onChildExit(code, run) {
    if (run !== undefined && run !== S.run) return
    S.run++
    S.child = null
    if (S.disposed) return
    dropQueued(`exit:${code}`)
    ledger('restart', { reason: `exit:${code}` })
    const wasConnected = S.connectedAt
    S.connectedAt = null
    // Older binaries also used 3 for generic CLI availability errors before
    // watch started. Only this run's explicit terminal status can stop us.
    if (code === 3 && S.stopReason) {
      S.stopped = true
      return
    }
    if (wasConnected != null && io.now() - wasConnected >= CONNECTED_RESET_MS) S.backoffIdx = 0
    const delay = BACKOFF_S[Math.min(S.backoffIdx, BACKOFF_S.length - 1)]
    S.backoffIdx++
    S.restartAt = io.now() + delay * 1000
  }

  function onLine(o, run) {
    if (run !== undefined && run !== S.run) return
    if (!isActive() || !o || typeof o !== 'object' || typeof o.id !== 'string') return
    if (o.kind === 'status') {
      if (o.state === 'connected') {
        S.stopReason = null
        S.connectedAt = io.now()
        S.lastAckRetry = io.now()
        S.live = true
        retryAcks()
        onConnected?.()
      } else if (o.state === 'closing' || o.state === 'refused') {
        // A named seat or a herdr-core terminal has no pane: `no_pane` is never a reason to stop for it.
        const env = namedEnv()
        const named = !!(env?.HERDR_THREADS_SEAT_NAME || env?.HC_TERMINAL_ID)
        S.stopReason = o.exit === 3 && stopReasons.includes(o.reason) && !(named && o.reason === 'no_pane')
          ? o.reason : null
        onStatusStop?.(o)
        dropQueued(`${o.state}:${o.reason ?? ''}`)
      }
      return
    }
    const hasEpoch = Object.prototype.hasOwnProperty.call(o, 'presentation_epoch')
    if ((o.kind === 'attention' || o.kind === 'attention_cleared') && hasEpoch
        && !canonicalEpoch(o.presentation_epoch)) return
    if (o.kind === 'attention_cleared') {
      // The watch found nothing pending that an earlier attention line pointed at (ht-j16.33): an unsent
      // attention item is stale. One already in a submit or attached as context is not recalled.
      const retract = (q) => q.kind === 'attention' && !q.inflight
        && (!hasEpoch || q.presentationEpoch === o.presentation_epoch)
      const gone = S.queue.filter(retract).map((q) => q.id)
      S.queue = S.queue.filter((q) => !retract(q))
      if (hasEpoch) S.runAttention.delete(`attention:${o.presentation_epoch}`)
      else S.runAttention = new Set()
      if (gone.length) {
        onAttentionCleared?.(gone)
        ledger('refused', { ids: gone, reason: 'attention_cleared' })
      }
      return
    }
    if (o.kind !== 'message' && o.kind !== 'lazy' && o.kind !== 'invitation' && o.kind !== 'attention' && o.kind !== 'notice') return
    ledger('received', { ids: [o.id] })
    onIncomingItem?.(o)
    if (o.kind === 'attention') {
      const dup = S.queue.find((q) => q.id === o.id)
      if (dup) dup.run = S.run
      if (S.runAttention.has(o.id) || dup) {
        retryAcks()
        return
      }
      S.queue.push({
        id: o.id,
        kind: 'attention',
        body: String(o.text ?? ''),
        version: o.attention_version,
        presentationEpoch: hasEpoch ? o.presentation_epoch : null,
        run: S.run,
        ackable: false,
      })
    } else {
      const revision = o.topic_revision == null ? null : String(o.topic_revision)
      // Retain historical scalar keys; modern contexts include exact decimal epochs.
      const contextVersion = o.command_context_epoch == null
        ? revision : JSON.stringify([revision, String(o.command_context_epoch)])
      if (o.kind === 'invitation') {
        if (Object.prototype.hasOwnProperty.call(S.rec.invitationVersions, o.id)
            && S.rec.invitationVersions[o.id] === contextVersion) return
      } else if (S.rec.delivered[o.id] !== undefined) {
        if (S.rec.unacked[o.id] !== undefined) retryAcks()
        return
      }
      const dup = S.queue.find((q) => q.id === o.id && (o.kind !== 'invitation'
        || ((q.run === S.run || !q.inflight) && q.contextVersion === contextVersion
          && (!q.truncated || o.truncated === true))))
      if (dup) {
        dup.run = S.run
        return
      }
      // An append owns its exact object. Only the newest pending context is useful;
      // the duplicate check above also prevents a same-version whole-to-partial downgrade.
      if (o.kind === 'invitation') {
        S.queue = S.queue.filter((q) => q.id !== o.id || q.inflight)
      }
      const truncated = o.kind !== 'notice' && o.truncated === true
      S.queue.push({
        id: o.id,
        kind: o.kind,
        thread: o.thread || 'unknown',
        threadName: o.thread_name ?? null,
        sender: o.sender ?? null,
        senderName: o.sender_name ?? null,
        senderLabel: o.sender_label ?? null,
        author_role: o.author_role ?? null,
        relays_user: o.relays_user === true,
        user_intent: o.user_intent ?? null,
        body: String(o.body ?? ''),
        truncated,
        wakes: o.kind !== 'notice' && o.wakes === true,
        ackRequired: o.ack_required === true,
        priority: Number.isInteger(o.priority) ? o.priority : undefined,
        deadline: Number.isFinite(o.deadline_at) ? o.deadline_at : undefined,
        contextVersion,
        run: S.run,
        ackable: !truncated && (o.kind === 'lazy' || o.kind === 'message'),
      })
    }
    retryAcks()
    onQueueUpdated?.()
  }

  /** A refused append is pending again; discard it if a newer context replaced it. */
  function releaseBatch(batch) {
    for (const it of batch) it.inflight = false
    const newest = new Map()
    for (const q of S.queue) {
      if (q.kind === 'invitation' && !q.inflight) newest.set(q.id, q)
    }
    S.queue = S.queue.filter((q) => q.kind !== 'invitation' || q.inflight || newest.get(q.id) === q)
  }

  /** Marks `items` delivered through `via` (an append's stored `row`, if any), then acks the ackable ones. */
  function complete(items, via, row = null) {
    const ids = items.map((i) => i.id)
    for (const it of items) {
      // A successful whole append also settles an identical pending replay from a
      // successor run. A partial output, newer context or other inflight object does not.
      S.queue = S.queue.filter((q) => it.kind === 'invitation'
        ? q !== it && (it.truncated || q.inflight || q.kind !== 'invitation'
          || q.id !== it.id || q.contextVersion !== it.contextVersion)
        : q.id !== it.id)
      if (it.kind === 'attention') {
        S.runAttention.add(it.id)
        if (it.version !== undefined && !S.rec.attentionVersions.includes(it.version)) {
          S.rec.attentionVersions.push(it.version)
          if (S.rec.attentionVersions.length > 64) S.rec.attentionVersions.shift()
        }
      } else if (it.kind === 'invitation') {
        if (!it.truncated) {
          S.rec.invitationVersions[it.id] = it.contextVersion
          const keys = Object.keys(S.rec.invitationVersions)
          if (keys.length > 1024) delete S.rec.invitationVersions[keys[0]]
        }
      } else {
        S.rec.delivered[it.id] = via
        if (it.ackable) {
          S.rec.unacked[it.id] = via
          // Only an ordinary message's receipt records the row; a lazy completion keeps none.
          if (row && it.kind === 'message') S.rec.rows[it.id] = row
          else delete S.rec.rows[it.id]
        }
      }
    }
    onComplete?.(items, via, row, ids)
    const ackable = items.filter((i) => i.ackable).map((i) => i.id)
    // The context path is delivered once the hook has returned its result.
    if (deferContextAck && via === 'context') return Promise.resolve().then(() => ackIds(ackable))
    return ackIds(ackable)
  }

  function ackIds(ids) {
    const groups = {}
    for (const id of ids) {
      const via = S.rec.unacked[id]
      if (via === undefined || S.acking.has(id)) continue
      S.acking.add(id)
      const row = S.rec.rows[id] ?? null
      const group = (groups[`${via}\n${row ?? ''}`] ||= { via, row, ids: [] })
      group.ids.push(id)
    }
    const sid = currentSid()
    const rec = S.rec
    const acking = S.acking
    const jobs = []
    for (const { via, row, ids: all } of Object.values(groups)) {
      for (let at = 0; at < all.length; at += ACK_BATCH_MAX) {
        const chunk = all.slice(at, at + ACK_BATCH_MAX)
        const job = S.ackChain.then(() => doAck(via, row, chunk, sid, rec, acking))
        S.ackChain = job.catch(() => {})
        jobs.push(job)
      }
    }
    return Promise.all(jobs).then(() => {})
  }

  async function doAck(via, row, ids, sid, rec, acking) {
    let code = 1
    let stdout = ''
    try {
      const argv = cmd('watch', 'ack', '--session', sid, ...(row ? ['--row', row] : []), '--via', via, ...ids)
      const runOpts = ackRunOpts?.(sid)
      const r = await (runOpts ? io.run(argv, runOpts) : io.run(argv))
      code = r.code
      stdout = r.stdout || ''
    } catch {}
    const byId = {}
    for (const line of stdout.split('\n')) {
      if (!line.trim()) continue
      try {
        const o = JSON.parse(line)
        if (o && typeof o.id === 'string' && typeof o.result === 'string') byId[o.id] = o.result
      } catch {}
    }
    const live = ackLiveCheck ? ackLiveCheck(rec) : !S.disposed
    // Exit 2 is the CLI refusing its arguments (an older binary without `--row`): the ids
    // go again without the row, as before this evidence existed.
    const rowRefused = row !== null && code === 2
    for (const id of ids) {
      acking.delete(id)
      if (!live) continue
      if (rowRefused) delete rec.rows[id]
      const result = code === 0 ? (byId[id] ?? 'retryable') : 'retryable'
      if (result === 'settled' || result === 'already_settled') {
        delete rec.unacked[id]
        delete rec.rows[id]
        ledger('acked', { ids: [id], via, row, reason: result })
      } else if (result === 'refused_terminal' || result === 'stale_generation') {
        delete rec.unacked[id]
        delete rec.rows[id]
        if (result === 'stale_generation') delete rec.delivered[id]
        ledger('refused', { ids: [id], via, reason: `ack:${result}` })
      }
    }
    if (live) onAckSettled?.()
    if (live && rowRefused && rec === S.rec) {
      ledger('refused', { ids, via, row, reason: 'ack:row_refused' })
      void ackIds(ids)
    }
  }

  function retryAcks() {
    if (!isActive() || !currentSid()) return
    void ackIds(Object.keys(S.rec.unacked))
  }

  return {
    dropQueued,
    discardStale,
    stopChild,
    startChild,
    onChildExit,
    onLine,
    releaseBatch,
    complete,
    ackIds,
    retryAcks,
  }
}
