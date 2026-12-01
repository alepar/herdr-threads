// Shared framing, ordering, and batching core for herdr-threads JS integrations
// (Claude mod, opencode plugin, pi extension). Synchronized into each standalone
// bundle by `scripts/sync-js-integrations.mjs`.

export const HEADER = '[herdr-threads] new messages:'
export const BACKOFF_S = [1, 2, 5, 10, 30]
export const DROP_BACKOFF_MS = 30000
export const ACK_RETRY_MS = 30000
export const ACK_BATCH_MAX = 100 // MAX_BATCH_ITEMS in src/protocol/commands.rs
export const CONNECTED_RESET_MS = 60000
// Match the delivery envelope, counting the actual framed UTF-8 text.
export const APPEND_MAX_ITEMS = 32
export const APPEND_MAX_BYTES = 64 * 1024
export const ROW_ID = /^[A-Za-z0-9_-]{1,128}$/
export const INTENTS = new Set(['query', 'request', 'rule'])
export const LINE_BREAK = /\r\n|[\n\r\u000b\u000c\u0085\u2028\u2029]/

export const canonicalEpoch = (v) => typeof v === 'string' && /^(0|[1-9][0-9]{0,19})$/.test(v)
  && (v.length < 20 || v <= '18446744073709551615')

export const oneLine = (s) => String(s).replace(/[\u0000-\u001f\u007f-\u009f\u2028\u2029]/g, ' ')

/** Every non-empty body line indented two spaces (src/protocol/output_compact.rs), so a body never starts a line at column 0. */
export const indent = (body) => String(body).split(LINE_BREAK).map((l) => (l === '' ? '' : `  ${l}`)).join('\n')

/** The fixed markers every other read path shows (src/protocol/results.rs author_markers). */
export function markers(it) {
  let out = ''
  if (Number.isInteger(it.priority) && it.priority !== 1 && it.priority >= 0 && it.priority <= 9) out += ` [p${it.priority}]`
  if (it.author_role === 'human') out += ' [human]'
  if (it.relays_user === true) out += ' [relays user]'
  if (INTENTS.has(it.user_intent)) out += ` [${it.user_intent}]`
  return out
}

/** `<id> "<name>"`: the name quoted on the id's line so it cannot pass for the id or a marker; a name equal to the id is not repeated. */
export const label = (id, name) => {
  const i = id ? oneLine(id) : ''
  const n = name ? oneLine(name) : ''
  if (!n || n === i) return i || 'unknown'
  return i ? `${i} ${JSON.stringify(n)}` : JSON.stringify(n)
}

/**
 * Frames a single peer item so a body can never pass for a header line (spec D4).
 * Accepts both normalized camelCase fields (`threadName`, `senderName`, `senderLabel`, `body`)
 * and raw wire snake_case fields (`thread_name`, `sender_name`, `sender_label`, `text` for attention).
 */
export function frameBlock(it) {
  if (it.kind === 'attention') return `[herdr-threads] attention ${oneLine(it.id)}:\n${indent(it.body ?? it.text ?? '')}`
  const threadName = it.threadName ?? it.thread_name
  const senderName = it.senderName ?? it.sender_name
  const senderLabel = it.senderLabel ?? it.sender_label
  return `[herdr-threads] ${it.kind === 'lazy' ? 'message' : oneLine(it.kind)} ${oneLine(it.id)} in ${label(it.thread, threadName)} from ${senderLabel ? oneLine(senderLabel) : label(it.sender, senderName)}${markers(it)}:\n${indent(it.body)}`
}

/**
 * Frames peer text so a body can never pass for a header line (spec D4), with the thread and sender
 * names (quoted, after their ids) and the source and intent markers after the
 * service-generated fields; never starts with '/'. Body lines are indented
 * two spaces; only header lines start at column 0.
 */
export function frameBatch(items) {
  const blocks = items.map(frameBlock)
  return `${HEADER}\n\n${blocks.join('\n\n')}`
}

export { frameBatch as frame }

/**
 * The batch order key, mirroring Rust `src/delivery/assemble.rs` `batch_key`: priority asc (absent: 1 for a
 * `lazy` row, else 0, so a priority-less message, an ACK, an invitation or a notice is p0), then deadline asc
 * with none last. Arrival breaks every remaining tie when `order` is absent (`Array.prototype.sort` is stable),
 * or uses explicit numeric `order` when present.
 */
export const orderKey = (it) => [it.priority ?? (it.kind === 'lazy' ? 1 : 0), it.deadline ?? Infinity]

export const compareItems = (a, b) => {
  const [pa, da] = orderKey(a)
  const [pb, db] = orderKey(b)
  if (pa !== pb) return pa - pb
  if (da !== db) return da < db ? -1 : 1
  return (a.order ?? 0) - (b.order ?? 0)
}

export const batchOrder = (items) => [...items].sort(compareItems)

export const shellArg = (arg) => /^[a-zA-Z0-9_@%+=:,./-]+$/.test(arg)
  ? arg : "'" + arg.replace(/'/g, "'\\''") + "'"

/**
 * A bounded complete prefix of `items`, with recovery included in the rendered byte budget.
 * `recovery` may be a pre-formatted `next: ...` line or an argv prefix array.
 */
export function appendBatch(items, recovery) {
  const batch = []
  batch.deferred = []
  const encoder = new TextEncoder()
  const recoveryLine = typeof recovery === 'string'
    ? recovery
    : 'next: ' + [...recovery, 'inbox'].map(shellArg).join(' ')
  const render = (selected, more) => {
    const truncated = selected.some((it) => it.truncated)
    const framed = selected.length ? frameBatch(selected.map((it) => {
      if (!it.truncated || (it.kind !== 'message' && it.kind !== 'lazy')) return it
      // The watch marker is service-authored and last; replace its per-body
      // recipe with the single batch continuation below.
      const cut = it.body.lastIndexOf('…truncated;')
      return cut < 0 ? it : { ...it, body: it.body.slice(0, cut) + '…truncated' }
    })) : ''
    return framed + (more || truncated ? (framed ? '\n\n' : '') + recoveryLine : '')
  }
  for (const item of items) {
    if (batch.length === APPEND_MAX_ITEMS
        || encoder.encode(render([...batch, item], batch.length + 1 < items.length)).length > APPEND_MAX_BYTES) {
      if (!batch.length) batch.deferred.push(item)
      break
    }
    batch.push(item)
  }
  batch.text = render(batch, batch.length < items.length)
  return batch
}

// Passive or waking follows the daemon's `wakes` (priority <= the seat's threshold) and ACK need only.
export const passive = (item) => item.kind === 'notice' || (item.kind === 'invitation' && !item.wakes)
  || ((item.kind === 'message' || item.kind === 'lazy') && !item.wakes && item.ackRequired !== true)

export const emptyRec = () => ({ delivered: {}, unacked: {}, rows: {}, attentionVersions: [], invitationVersions: {} })

// The id of the row the engine stored for an append (`{ message, uuid }`): the admission evidence the
// ACK carries (`watch ack --row`). Mirrors `mod_ack_row_valid` (src/protocol/commands.rs).
export const rowOf = (r) => typeof r.uuid === 'string' && ROW_ID.test(r.uuid) ? r.uuid : null
