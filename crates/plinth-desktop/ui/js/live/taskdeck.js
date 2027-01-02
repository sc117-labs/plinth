// One-card task deck: every pending approval and task is an entry in a stable priority order, one entry is shown
// at a time, and every entry gets a chip when the shown card is not the only one. No DOM here: the Live screen feeds
// the current call state and turns the ordered selection into hidden attributes, chip markup, guards and reports.

const CLASS_WAITING = 1;
const CLASS_ACTION = 2;
const CLASS_UNSEEN = 3;
const CLASS_RUNNING = 4;
const CLASS_REST = 5;

function hasSeen(set, key) {
  if (!set) return false;
  if (typeof set.has === 'function') return set.has(key);
  return Array.isArray(set) && set.includes(key);
}

function approvalSeenMs(approvalSeen, id, now) {
  const value = approvalSeen && typeof approvalSeen.get === 'function' ? approvalSeen.get(id) : null;
  const n = Number(value);
  return Number.isFinite(n) && n > 0 ? n : now;
}

/** Ordered deck entries: approvals first in raw order, then the agent run and web searches in arrival order.
 * Keys are prefixed so ids from different sources cannot collide. Approval entries carry waiting/deadline times. */
export function taskDeckEntries({ confirms = [], agentCards = [], run = null, webTasks = [], approvalSeen = null, now = Date.now() } = {}) {
  const entries = [];
  const stamp = Number.isFinite(Number(now)) ? Number(now) : Date.now();
  const pushApproval = (type, card) => {
    if (card?.id == null) return;
    const id = String(card.id);
    const seen_ms = approvalSeenMs(approvalSeen, id, stamp);
    const timeout_s = Number(card.timeout_s);
    const explicit = Number(card.expires_ms ?? card.deadline_ms);
    let deadline_ms = null;
    if (Number.isFinite(explicit) && explicit > 0) deadline_ms = explicit;
    else if (Number.isFinite(timeout_s) && timeout_s > 0) deadline_ms = seen_ms + timeout_s * 1000;
    entries.push({ key: `confirm:${id}`, type, pendingApproval: true, card, seen_ms, deadline_ms });
  };
  for (const card of Array.isArray(confirms) ? confirms : []) pushApproval('confirm', card);
  for (const card of Array.isArray(agentCards) ? agentCards : []) pushApproval('agent-card', card);
  if (run?.run_id != null) entries.push({ key: `run:${run.run_id}`, type: 'run', pendingApproval: false, task: run });
  for (const task of Array.isArray(webTasks) ? webTasks : []) {
    if (task?.id == null) continue;
    entries.push({ key: `web:${task.id}`, type: 'web', pendingApproval: false, task });
  }
  return entries;
}

/** Priority class: 1 waiting for approval/input, 2 failed/stuck needing action, 3 finished unseen result,
 * 4 running (stable), 5 the rest. */
export function taskDeckClass(entry, { resultSeen = null } = {}) {
  if (!entry) return CLASS_REST;
  if (entry.pendingApproval) return CLASS_WAITING;
  const state = entry.task?.state;
  if (entry.type === 'run') {
    if (state === 'failed') return CLASS_ACTION;
    if (state === 'done') return hasSeen(resultSeen, entry.key) ? CLASS_REST : CLASS_UNSEEN;
    if (!['done', 'failed', 'stopped'].includes(state)) return CLASS_RUNNING;
    return CLASS_REST;
  }
  if (entry.type === 'web') {
    if (state === 'failed') return CLASS_ACTION;
    if (state === 'done') return hasSeen(resultSeen, entry.key) ? CLASS_REST : CLASS_UNSEEN;
    if (state === 'running') return CLASS_RUNNING;
    return CLASS_REST;
  }
  return CLASS_REST;
}

/** Priority order with stable order inside classes 2..5; class 1 sorts by soonest expiry first, then longest waiting. */
export function orderTaskDeck(entries, { resultSeen = null } = {}) {
  const prepared = (Array.isArray(entries) ? entries : []).map((entry, index) => {
    const cls = taskDeckClass(entry, { resultSeen });
    const deadline = entry.pendingApproval
      ? (Number.isFinite(entry.deadline_ms) ? Number(entry.deadline_ms) : Infinity)
      : Infinity;
    const seen = entry.pendingApproval
      ? (Number.isFinite(entry.seen_ms) ? Number(entry.seen_ms) : Infinity)
      : Infinity;
    return { ...entry, cls, _order: index, _deadline: deadline, _seen: seen };
  });
  prepared.sort((a, b) => {
    if (a.cls !== b.cls) return a.cls - b.cls;
    if (a.cls === CLASS_WAITING) {
      if (a._deadline !== b._deadline) return a._deadline - b._deadline;
      if (a._seen !== b._seen) return a._seen - b._seen;
    }
    return a._order - b._order;
  });
  return prepared;
}

/** While the user is interacting, keep the previous chip/card order for entries that already existed and append
 * new entries at the end. Sorting is applied as soon as the interaction ends. */
export function retainDeckOrder(ordered, frozenKeys) {
  if (!Array.isArray(frozenKeys) || !frozenKeys.length) return [...ordered];
  const byKey = new Map(ordered.map((entry) => [entry.key, entry]));
  const out = [];
  const used = new Set();
  for (const key of frozenKeys) {
    const entry = byKey.get(key);
    if (entry && !used.has(key)) { out.push(entry); used.add(key); }
  }
  for (const entry of ordered) if (!used.has(entry.key)) out.push(entry);
  return out;
}

/** Approval card id for a shown entry (only approval/input cards may be answered by voice), else null. */
export function deckApprovalId(entry) {
  if (!entry?.pendingApproval) return null;
  if (entry.type !== 'confirm' && entry.type !== 'agent-card') return null;
  const id = String(entry.card?.id ?? '');
  return id || null;
}

/**
 * Resolve which card is shown. entries must be in priority order.
 * - Keep the current card while it exists; a new class 1/2 arrival (attentionKeys) shows that item when the shown
 *   card needs nothing and the user is not interacting (blocked).
 * - If the shown card itself needs the user (class 1/2), keep it and flag the other chip; after it is answered or
 *   resolved (selected disappears), advance to the first remaining card in priority order.
 * - During a blocked interaction, never swap or expose a new card: remember pending advance/attention and apply it
 *   as soon as the interaction ends.
 */
export function resolveTaskDeck({ entries = [], selected = null, attentionKeys = [], pendingAdvance = false, blocked = false } = {}) {
  const keys = new Set(entries.map((entry) => entry.key));
  const attention = new Set((Array.isArray(attentionKeys) ? attentionKeys : []).filter((key) => keys.has(key)));
  const byKey = new Map(entries.map((entry) => [entry.key, entry]));
  let next = selected && keys.has(selected) ? selected : null;
  let pending = !!pendingAdvance;
  let consumeAttention = false;
  let changed = false;

  if (!entries.length) {
    return { selected: null, changed: selected !== null, pendingAdvance: false, consumeAttention: attention.size > 0, attentionKeys: [] };
  }
  if (!next) {
    if (blocked) {
      pending = true;
    } else {
      next = entries[0].key;
      changed = next !== selected;
      pending = false;
      consumeAttention = attention.size > 0;
    }
  } else {
    const shown = byKey.get(next);
    if (attention.size) {
      if (shown.cls === CLASS_WAITING || shown.cls === CLASS_ACTION) {
        consumeAttention = true;
        pending = false;
      } else if (!blocked) {
        const target = entries.find((entry) => attention.has(entry.key));
        if (target) {
          next = target.key;
          changed = true;
          pending = false;
          consumeAttention = true;
        }
      } else {
        pending = true;
      }
    } else {
      pending = false;
    }
  }
  return {
    selected: next,
    changed: next !== selected,
    pendingAdvance: pending,
    consumeAttention,
    attentionKeys: consumeAttention ? [] : [...attention],
  };
}
