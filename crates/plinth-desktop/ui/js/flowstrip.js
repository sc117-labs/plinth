// Issue #770: the workbench's four-step strip — choose model, choose engine, adjust parameters, start.
// A persistent, non-modal guide on the Studio page. It reads the same store state as the slab and never the
// onboarding flags, so it reads the same for a brand new profile, a skipped tutorial, a networked PC whose models
// nobody has started, a running instance and a return from chat. It only points: every step navigates to the page
// that already owns that decision (the routes in js/tutorial.js's steps table), and nothing here starts, stops,
// downloads or changes a setting — a running instance is never interrupted by this strip.
import { t } from './i18n.js';
import { ico } from './util.js';
import { steps, transferStep } from './tutorial.js';
import { selectionRow } from './libselection.js';

export const FLOW_STEPS = ['model', 'engine', 'params', 'start'];
const ICON = { model: 'discover', engine: 'cpu', params: 'tuning', start: 'start' };
const NAME = { model: 'flow.model', engine: 'flow.engine', params: 'flow.params', start: 'flow.start' };

/** Whether the selected model's file is on this PC. Asks the store's own selection predicate (js/libselection.js,
 *  the body of `librarySelection`) so the strip agrees with the launch panel down to repo, revision, library id and
 *  the native-pack `.strata` companion — a same-named file in another repository never counts as ready. */
const hasLocalFile = (S) => !!(S.current?.repo && S.current?.file && selectionRow(S, S.current));

/**
 * Which step the person is on, from the state alone:
 *   * no model chosen yet -> the model step;
 *   * a model but no engine resolved for it -> the engine step;
 *   * a transfer going, a start under way, a failure, or files that are not on this PC yet -> the start step;
 *   * a model, an engine and its files, stopped -> the parameters step (the last thing to look at before Start);
 *   * running -> every step is done and no step is current (the service is past the strip).
 * The run side comes from js/tutorial.js `transferStep`, the same test the guide dock and the downloads entry use.
 */
export function flowState(S) {
  const cur = S.current || {};
  const i = S.instance || {};
  const transfer = transferStep(S.run);
  const running = i.state === 'running';
  const starting = i.state === 'starting';
  const stopping = i.state === 'stopping';
  const failed = i.state === 'error' || transfer === 'failed' || transfer === 'recovery';
  const hasModel = !!(cur.repo && cur.file);
  const hasEngine = !!(cur.engine);
  const ready = hasLocalFile(S);
  const inUse = running || starting || stopping || !!transfer;
  let current = null;
  if (!running) {
    if (!hasModel) current = 'model';
    else if (!hasEngine) current = 'engine';
    else if (transfer || starting || stopping || failed || !ready) current = 'start';
    else current = 'params';
  }
  return {
    current,
    running,
    failed,
    hasModel,
    hasEngine,
    ready,
    transfer,
    done: { model: hasModel, engine: hasModel && hasEngine, params: inUse, start: running },
    line: {
      model: hasModel ? 'flow.chosen' : 'flow.not_chosen',
      engine: hasModel && hasEngine ? 'flow.chosen' : 'flow.not_chosen',
      params: inUse ? 'flow.applied' : 'flow.tune',
      start: running ? 'flow.running'
        : starting || transfer === 'waiting' ? 'flow.starting'
        : stopping ? 'flow.stopping'
        : transfer === 'progress' ? 'flow.downloading'
        : failed ? 'flow.failed'
        : !hasModel ? 'flow.not_started'
        : !ready ? 'flow.prepare'
        : 'flow.ready',
    },
  };
}

/**
 * Where a step click goes. The model, engine and parameters steps use the tutorial's own routes; the start step
 * follows the state and keeps the tutorial's destinations for a failure: chat while running, the downloads page
 * while a transfer or a start is going, Prepare for a failed launch (its recovery controls), the downloads page
 * for a failed or cancelled download, the logs for an instance error, Prepare while the files are not here yet,
 * and this page (its Start button) when everything is ready.
 */
export function flowTarget(step, S) {
  switch (step) {
    case 'model': return (S.library || []).length ? steps.library[0] : steps.find[0];
    case 'engine': return steps.engines[0];
    case 'params': return steps.tuning[0];
    case 'start': {
      const st = flowState(S);
      if (st.running) return 'chat';
      if (st.transfer === 'progress' || st.transfer === 'waiting') return steps.progress[0];
      if (st.transfer === 'recovery') return steps.recovery[0];
      if (st.transfer === 'failed') return steps.failed[0];
      if (S.instance?.state === 'error') return steps.logs[0];
      return st.ready ? 'workspace' : 'prepare';
    }
    default: return null;
  }
}

/** The strip's markup: one chip per step (icon, short name, one short status line). The current step carries
 *  `aria-current="step"`; a done step is inked like the guide rail's dots. Every chip is a framed button. */
export function flowStripHtml(S) {
  const st = flowState(S);
  const cells = FLOW_STEPS.map((step) => {
    const isCurrent = st.current === step;
    const isDone = !isCurrent && st.done[step];
    const cls = isCurrent ? ' is-current' : isDone ? ' is-done' : '';
    // The stable id lets `redrawKeepFocus` put the keyboard focus back on the same step after a store event redraws.
    return `<li><button type="button" class="flow-step${cls}" id="flow-step-${step}" data-action="flow-step" data-step="${step}"${isCurrent ? ' aria-current="step"' : ''}>`
      + `<span class="flow-badge">${ico(ICON[step], true)}</span>`
      + `<span class="flow-text"><span class="flow-name">${t(NAME[step])}</span>`
      + `<span class="flow-line">${t(st.line[step])}</span></span></button></li>`;
  });
  return `<section class="card flow-card" aria-labelledby="flow-title"><h2 class="t-card" id="flow-title">${t('flow.title')}</h2>`
    + `<ol class="flow-steps">${cells.join('')}</ol></section>`;
}
