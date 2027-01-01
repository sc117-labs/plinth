// Issue #770: the workbench's persistent four-step strip (choose model, choose engine, adjust parameters, start).
// The strip is a pure mapping of the store state (js/flowstrip.js): it must read the same for a brand new profile,
// a skipped tutorial, a networked PC whose models nobody has started, a running instance and a return from chat,
// it must only navigate (never start, stop or download), and it is the workbench's one guide: the numbered
// next-step card it replaces must not come back as a competing guide.
// Run only this file: node --test tools/test-flow-strip.mjs
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { setCatalogs } from '../ui/js/i18n.js';
import { FLOW_STEPS, flowState, flowTarget, flowStripHtml } from '../ui/js/flowstrip.js';
import { redrawKeepFocus } from '../ui/js/motion.js';
import { parse, TITLES } from '../ui/js/routes.js';
import { installDom } from './mini-dom.mjs';

const ui = new URL('../ui/', import.meta.url);
const en = JSON.parse(readFileSync(new URL('i18n/en.json', ui), 'utf8'));
const zh = JSON.parse(readFileSync(new URL('i18n/zh-CN.json', ui), 'utf8'));
setCatalogs({ 'zh-CN': zh, en });

const stopped = { instance: { state: 'stopped' }, library: [] };
const row = { repo: 'a/m', files: [{ name: 'm.gguf' }] };
const chosen = { repo: 'a/m', file: 'm.gguf', engine: 'llama_cpp' };
const withModel = { ...stopped, library: [row], current: chosen };

test('the strip is four steps in the order the issue asks for', () => {
  assert.deepEqual(FLOW_STEPS, ['model', 'engine', 'params', 'start']);
});

test('a brand new profile is on the model step', () => {
  const st = flowState({});
  assert.equal(st.current, 'model');
  assert.deepEqual(st.done, { model: false, engine: false, params: false, start: false });
  assert.equal(st.line.model, 'flow.not_chosen');
  assert.equal(st.line.start, 'flow.not_started');
});

test('the strip reads the state, never the onboarding flags: a skipped tutorial looks like a fresh profile', () => {
  const settings = { onboarding: { skipped: true, done: false }, network_first_run: { checked_at: 1 } };
  assert.deepEqual(flowState({ ...stopped, settings }), flowState({ ...stopped, settings: {} }));
  // a networked PC with models in the library but nothing chosen is still on the model step
  assert.equal(flowState({ ...stopped, library: [row], settings }).current, 'model');
});

test('models on disk with nothing chosen still point at choosing one', () => {
  const st = flowState({ ...stopped, library: [row] });
  assert.equal(st.current, 'model');
  assert.equal(flowTarget('model', { ...stopped, library: [row] }), 'models/downloaded');
  assert.equal(flowTarget('model', stopped), 'models/find');
});

test('a chosen model with its files on this PC is on the parameters step, ready to start', () => {
  const st = flowState(withModel);
  assert.equal(st.current, 'params');
  assert.equal(st.done.model, true);
  assert.equal(st.done.engine, true);
  assert.equal(st.done.start, false);
  assert.equal(st.line.start, 'flow.ready');
  assert.equal(flowTarget('start', withModel), 'workspace');
});

test('a chosen model whose files are not here yet is on the start step, headed for Prepare', () => {
  const st = flowState({ ...stopped, current: chosen });
  assert.equal(st.current, 'start');
  assert.equal(st.done.model, true);
  assert.equal(st.line.start, 'flow.prepare');
  assert.equal(flowTarget('start', { ...stopped, current: chosen }), 'prepare');
});

test('a model with no engine resolved waits on the engine step', () => {
  const st = flowState({ ...stopped, library: [row], current: { repo: 'a/m', file: 'm.gguf' } });
  assert.equal(st.current, 'engine');
  assert.equal(st.done.engine, false);
  assert.equal(flowTarget('engine', stopped), 'engines');
});

test('a running instance is past the strip: every step done, nothing current, Start goes to chat', () => {
  const st = flowState({ ...withModel, instance: { state: 'running' } });
  assert.equal(st.current, null);
  assert.deepEqual(st.done, { model: true, engine: true, params: true, start: true });
  assert.equal(st.line.start, 'flow.running');
  // returning from chat is the same state, and the strip never offers a second Start over a running instance
  assert.equal(flowTarget('start', { ...withModel, instance: { state: 'running' } }), 'chat');
});

test('a transfer, a start under way and a failure all sit on the start step with their own line', () => {
  const downloading = flowState({ ...withModel, run: { task_id: 't' } });
  assert.equal(downloading.current, 'start');
  assert.equal(downloading.line.start, 'flow.downloading');
  assert.equal(flowTarget('start', { ...withModel, run: { task_id: 't' } }), 'downloads');
  const starting = flowState({ ...withModel, instance: { state: 'starting' } });
  assert.equal(starting.current, 'start');
  assert.equal(starting.line.start, 'flow.starting');
  const stopping = flowState({ ...withModel, instance: { state: 'stopping' } });
  assert.equal(stopping.line.start, 'flow.stopping');
  const failed = flowState({ ...withModel, instance: { state: 'error' } });
  assert.equal(failed.current, 'start');
  assert.equal(failed.line.start, 'flow.failed');
  assert.equal(failed.done.start, false);
  assert.equal(flowTarget('start', { ...withModel, instance: { state: 'error' } }), 'monitor/logs');
  // a failed launch keeps the guide on recovery, like the tutorial dock: Start lands on Prepare's recovery controls
  const recovery = { ...withModel, run: { task_id: 't', error: { step: 'launch' } } };
  assert.equal(flowState(recovery).line.start, 'flow.failed');
  assert.equal(flowTarget('start', recovery), 'prepare');
  // a failed or cancelled download lands on the downloads page, not the logs
  const failedDl = { ...withModel, run: { task_id: 't', error: { step: 'prepare' } } };
  assert.equal(flowState(failedDl).line.start, 'flow.failed');
  assert.equal(flowTarget('start', failedDl), 'downloads');
  const cancelled = { ...withModel, run: { task_id: 't', cancelled: true } };
  assert.equal(flowTarget('start', cancelled), 'downloads');
});

test('a step button keeps its id so a workspace refresh returns keyboard focus to it', () => {
  const html = flowStripHtml(withModel);
  for (const step of FLOW_STEPS) assert.match(html, new RegExp(`id="flow-step-${step}"`), step);
  assert.equal([...html.matchAll(/id="flow-step-/g)].length, FLOW_STEPS.length);
  // The workbench redraws through redrawKeepFocus, which restores focus only by id.
  const { root } = installDom('<div data-view="workspace"></div>');
  const view = root.querySelector('[data-view=workspace]');
  view.innerHTML = html;
  const before = view.querySelector('#flow-step-params');
  before.focus();
  assert.equal(document.activeElement, before);
  const redrawn = redrawKeepFocus(view, () => {
    view.innerHTML = flowStripHtml({ ...withModel, instance: { state: 'running' } });
  });
  assert.ok(redrawn && redrawn !== before, 'the redraw replaced the step button');
  assert.equal(document.activeElement.id, 'flow-step-params', 'the same step has focus after the refresh');
  assert.equal(redrawn.isConnected, true);
});

test('readiness follows the store\u0027s own row identity: repo, revision, library id and the .strata companion', () => {
  // a same-named file in another repository is not this model: the strip must not say Ready
  const otherRepo = { ...stopped, library: [{ repo: 'b/m', files: [{ name: 'm.gguf' }] }], current: chosen };
  assert.equal(flowState(otherRepo).ready, false);
  assert.equal(flowState(otherRepo).current, 'start');
  assert.equal(flowState(otherRepo).line.start, 'flow.prepare');
  assert.equal(flowTarget('start', otherRepo), 'prepare');
  // a selection saved against a vanished library id is not the row either
  const goneId = { ...stopped, library: [{ repo: 'a/m', files: [{ id: 'other', name: 'm.gguf' }] }],
    current: { ...chosen, library_id: 'mine' } };
  assert.equal(flowState(goneId).ready, false);
  // a revision mismatch is not the row
  const wrongRev = { ...stopped, library: [{ repo: 'a/m', revision: 'r2', files: [{ name: 'm.gguf' }] }],
    current: { ...chosen, revision: 'r1' } };
  assert.equal(flowState(wrongRev).ready, false);
  // the row that does hold the id is ready, and its revision matches when the selection pins one
  const rightId = { ...stopped, library: [{ repo: 'a/m', revision: 'r1', files: [{ id: 'mine', name: 'm.gguf' }] }],
    current: { ...chosen, revision: 'r1', library_id: 'mine' } };
  assert.equal(flowState(rightId).ready, true);
  // a native pack's companion (.strata) counts for its model even when its file name differs from the listed pack
  const pack = { ...stopped, library: [{ repo: 'a/m', engine: 'strata', files: [{ id: 'p1', name: 'model.strata' }] }],
    current: { repo: 'a/m', file: 'MTP/draft.strata', engine: 'strata', library_id: 'p1' } };
  assert.equal(flowState(pack).ready, true);
  // the old repo/file identity gets the same companion match for a pinned revision
  const legacyPack = { ...stopped, library: [{ repo: 'a/m', revision: 'r1', engine: 'strata', files: [{ name: 'model.strata' }] }],
    current: { repo: 'a/m', file: 'MTP/draft.strata', engine: 'strata', revision: 'r1' } };
  assert.equal(flowState(legacyPack).ready, true);
  // the strip and the launch panel share one predicate: js/libselection.js is store.js's own librarySelection body
  const store = readFileSync(new URL('js/store.js', ui), 'utf8');
  assert.match(store, /librarySelection = \(cur\) => selectionRow\(S, cur\)/);
});

test('the markup frames every step, marks exactly the current one and words it in both languages', () => {
  for (const [S, current] of [[{}, 'model'], [withModel, 'params'], [{ ...withModel, instance: { state: 'running' } }, null],
    [{ ...stopped, library: [row], current: { repo: 'a/m', file: 'm.gguf' } }, 'engine']]) {
    const html = flowStripHtml(S);
    for (const step of FLOW_STEPS) assert.match(html, new RegExp(`data-step="${step}"`), step);
    const marked = [...html.matchAll(/aria-current="step"/g)].length;
    assert.equal(marked, current ? 1 : 0, String(current));
    if (current) assert.match(html, new RegExp(`data-step="${current}"[^>]*aria-current="step"`));
    assert.match(html, /class="card flow-card"/);
  }
  const done = flowStripHtml({ ...withModel, instance: { state: 'running' } });
  assert.equal([...done.matchAll(/flow-step is-done/g)].length, 4);
  for (const [lang, cat] of [['en', en], ['zh-CN', zh]]) {
    for (const key of ['flow.title', 'flow.model', 'flow.engine', 'flow.params', 'flow.start', 'flow.not_chosen',
      'flow.chosen', 'flow.tune', 'flow.applied', 'flow.not_started', 'flow.prepare', 'flow.ready',
      'flow.downloading', 'flow.starting', 'flow.running', 'flow.stopping', 'flow.failed']) {
      assert.ok(typeof cat[key] === 'string' && cat[key].length, `${lang} ${key}`);
    }
    for (const st of [flowState({}), flowState(withModel), flowState({ ...withModel, instance: { state: 'running' } })]) {
      for (const step of FLOW_STEPS) assert.ok(cat[st.line[step]], `${lang} ${st.line[step]}`);
    }
  }
});

test('every step target is a real route of the existing pages', () => {
  const targets = [flowTarget('model', stopped), flowTarget('model', withModel), flowTarget('engine', stopped),
    flowTarget('params', stopped), flowTarget('start', stopped), flowTarget('start', withModel),
    flowTarget('start', { ...withModel, instance: { state: 'running' } }),
    flowTarget('start', { ...withModel, run: { task_id: 't' } }),
    flowTarget('start', { ...withModel, instance: { state: 'error' } })];
  for (const target of targets) {
    const r = parse('#/' + target);
    assert.ok(TITLES[r.view], target);
  }
  assert.equal(flowTarget('nope', stopped), null);
});

test('the workbench shows the strip and no second numbered guide next to it', () => {
  const screen = readFileSync(new URL('js/screens/workspace.js', ui), 'utf8');
  assert.match(screen, /flowStripHtml\(S\)/);
  assert.doesNotMatch(screen, /next-card|nextSteps/);
  const motion = readFileSync(new URL('js/motion.js', ui), 'utf8');
  assert.doesNotMatch(motion, /\.next-step/);
  assert.match(motion, /\.flow-step/);
  // the recent-model rows keep the layout the shared rule used to give them
  const css = readFileSync(new URL('css/desktop.css', ui), 'utf8');
  assert.match(css, /\.studio-recent \{[^}]*display: flex/);
  assert.match(css, /\.studio-recent > div, #library-query \{ flex: 1; min-width: 0; \}/);
});
