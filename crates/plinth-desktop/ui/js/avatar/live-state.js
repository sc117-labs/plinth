// Pure mapping from Live page state to the avatar module's state-in input. No DOM: the Live screen
// measures its own state (orb mode, setup phase, running tool, downloads, transients) and hands it
// here; tests cover the mapping. `avatarPose` then turns the result into pixels.

export const TRANSIENT_MS = Object.freeze({
  jump: 440,
  success: 1500,
  error: 1600,
  callEnd: 900,
  land: 450,
});

/** The frame family for a running tool name (web search, Pi work, downloads, else thinking). */
export function toolAvatarMode(name) {
  const tool = String(name || '');
  if (tool === 'web_search') return 'search';
  if (tool === 'work_task' || tool === 'agent_task') return 'work';
  if (/download|component|voice/.test(tool)) return 'downloading';
  return 'thinking';
}

/**
 * Base mode before short one-shot overlays. Priority: setup failure/error, connecting, downloads
 * and setup running/paused, muted sleep, speaking, thinking/tool work, listening, idle.
 * input: { orbMode, setupMode, setupState, paused, downloading, toolName }
 */
export function liveAvatarBaseMode(input = {}) {
  const {
    orbMode = 'idle', setupMode = '', setupState = '', paused = false, downloading = false, toolName = '', agentActive = false,
  } = input;
  if (orbMode === 'error' || setupMode === 'failed' || setupMode === 'unsupported' || setupState === 'failed') return 'error';
  if (orbMode === 'connecting') return 'callStart';
  if (downloading || setupMode === 'running' || setupState === 'running') return 'downloading';
  if (paused || setupMode === 'cancelled') return 'downloading';
  if (orbMode === 'muted') return 'sleep';
  if (orbMode === 'speaking') return 'speaking';
  // A coding-agent run keeps working after agent_task returns; show write while it is not terminal.
  if (agentActive) return 'work';
  if (orbMode === 'thinking') return 'thinking';
  if (orbMode === 'tool') return toolAvatarMode(toolName);
  if (orbMode === 'listening' || orbMode === 'hearing') return 'listening';
  return 'idle';
}

/**
 * Build the exact object avatarPose expects.
 * input: {
 *   now, baseMode, baseSince, idleSince, level, transient, paused, variant, reducedMotion, seed
 * }
 * transient: { mode: 'jump'|'success'|'error'|'callEnd'|'land', since }
 */
export function liveAvatarInput(input = {}) {
  const now = Number(input.now) || 0;
  const baseSince = Number(input.baseSince) || 0;
  const lastMode = input.baseMode === 'idle' ? Number(input.idleSince ?? baseSince) : baseSince;
  let mode = input.baseMode || 'idle';
  let since = lastMode;
  const transient = input.transient;
  if (transient && Object.hasOwn(TRANSIENT_MS, transient.mode)) {
    const age = Math.max(0, now - (Number(transient.since) || 0));
    if (age < TRANSIENT_MS[transient.mode]) {
      mode = transient.mode;
      since = Number(transient.since) || 0;
    }
  }
  let t = Math.max(0, now - since);
  // A paused download keeps the chip frame still, matching the paused progress ring.
  if (mode === 'downloading' && input.paused) t = 0;
  return {
    mode,
    t,
    level: Math.min(1, Math.max(0, Number(input.level) || 0)),
    variant: Number(input.variant) || 0,
    reducedMotion: !!input.reducedMotion,
    seed: Number(input.seed) || 117,
  };
}
