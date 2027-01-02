// One-card task deck: every pending approval and task is an entry in a stable order, one entry is shown
// at a time, and every entry gets a chip when more than one exists. No DOM here: the Live screen feeds
// the current call state and turns the resolved selection into hidden attributes and chip markup.

/** Ordered deck entries: pending approvals first so their chips never scroll out of reach, then the
 * agent run and web searches in arrival order. Keys are prefixed so ids from different sources cannot collide. */
export function taskDeckEntries({ confirms = [], agentCards = [], run = null, webTasks = [] } = {}) {
  const entries = [];
  for (const card of Array.isArray(confirms) ? confirms : []) {
    if (card?.id == null) continue;
    entries.push({ key: `confirm:${card.id}`, type: 'confirm', pendingApproval: true, card });
  }
  for (const card of Array.isArray(agentCards) ? agentCards : []) {
    if (card?.id == null) continue;
    entries.push({ key: `confirm:${card.id}`, type: 'agent-card', pendingApproval: true, card });
  }
  if (run?.run_id != null) entries.push({ key: `run:${run.run_id}`, type: 'run', pendingApproval: false, task: run });
  for (const task of Array.isArray(webTasks) ? webTasks : []) {
    if (task?.id == null) continue;
    entries.push({ key: `web:${task.id}`, type: 'web', pendingApproval: false, task });
  }
  return entries;
}

/**
 * Resolve which card is shown:
 * - keep the current card while it exists;
 * - pick a pending approval first (else the first entry) when nothing is shown or the shown card vanished;
 * - switch automatically to a newly arrived pending approval only when the shown card has no pending
 *   approval of its own and the caller says the user is not typing/focused/hovering in it (`blocked`).
 * A blocked arrival stays flagged on its chip and is not yanked into view later on its own.
 */
export function resolveTaskDeck({ entries = [], selected = null, knownApprovals = [], blocked = false } = {}) {
  const keys = new Set(entries.map((entry) => entry.key));
  const known = new Set(knownApprovals);
  const fresh = entries.filter((entry) => entry.pendingApproval && !known.has(entry.key));
  for (const entry of entries) if (entry.pendingApproval) known.add(entry.key);
  let next = selected && keys.has(selected) ? selected : null;
  if (!next) {
    // No automatic card change or first-approval reveal while the user is typing, focused in a card or hovering the overlay.
    const fallback = blocked ? null : (entries.find((entry) => entry.pendingApproval) || entries[0] || null);
    next = fallback ? fallback.key : null;
  } else if (fresh.length) {
    const shown = entries.find((entry) => entry.key === next);
    if (shown && !shown.pendingApproval && !blocked) next = fresh[0].key;
  }
  return {
    selected: next,
    knownApprovals: [...known],
    freshApprovals: fresh.map((entry) => entry.key),
    changed: next !== selected,
  };
}
