// The optional Pi Agent component as the page knows it: status, the running install task (with progress and cancel
// through the generic task controls) and uninstall. Nothing is downloaded unless `install()` is called.
import { api } from './api.js';
import { S, piEvents, notify } from './store.js';

export const piComponent = {
  status: null,
  loaded: false,
  loading: null,
  error: null,
  task: null,
  starting: false,
  cancelling: false,
  cancelled: false,
  uninstalling: false,
  uninstallError: null,
};
/** Task ids whose terminal event already arrived; the command's later answer must not resurrect them as running. */
const finishedTasks = new Set();
/** The library root the cached status belongs to; a changed root refetches instead of trusting the old install state. */
let statusRoot = null;
/** Bumped per install request so a late answer of an old request cannot clear a newer request's starting flag. */
let installSeq = 0;

/** Back to the initial state (tests use this between cases). */
export function reset() {
  Object.assign(piComponent, {
    status: null, loaded: false, loading: null, error: null, task: null, starting: false,
    cancelling: false, cancelled: false, uninstalling: false, uninstallError: null,
  });
  finishedTasks.clear();
  statusRoot = null;
  installSeq = 0;
}

function validStatus(s) {
  return !!s && typeof s === 'object' && typeof s.supported === 'boolean' && typeof s.pinned_version === 'string';
}

/** Reads the component state once; `force` asks the backend again after an install or removal. */
export function ensure(force = false) {
  const root = String(S.settings?.library_root || '');
  if (piComponent.loading) return piComponent.loading;
  if (piComponent.loaded && !force && statusRoot === root) return Promise.resolve(piComponent.status);
  const askedRoot = root;
  piComponent.loading = (async () => {
    try {
      const s = await api.piComponentStatus();
      if (validStatus(s)) {
        piComponent.status = s;
        piComponent.error = null;
      } else {
        piComponent.error = { code: 'pi_failed', params: {} };
      }
      piComponent.loaded = true;
      statusRoot = askedRoot;
    } catch (e) {
      piComponent.error = e;
      piComponent.loaded = true;
      statusRoot = askedRoot;
    } finally {
      piComponent.loading = null;
      notify('pi');
    }
  })();
  return piComponent.loading;
}

/** Starts the install on an explicit click. Progress arrives through `onProgress`. */
export async function install() {
  if (piComponent.starting || piComponent.task?.state === 'running') return { ok: false, busy: true };
  const token = ++installSeq;
  piComponent.starting = true;
  piComponent.error = null;
  piComponent.cancelled = false;
  notify('pi');
  try {
    const answer = await api.piComponentInstall();
    const id = answer?.task_id;
    if (!id) throw Object.assign(new Error('the backend did not name a task'), { code: 'pi_failed', params: {} });
    if (!finishedTasks.has(id) && (!piComponent.task || piComponent.task.task_id !== id)) {
      piComponent.task = { task_id: id, state: 'running', pct: 0 };
    }
    return { ok: true, task_id: id };
  } catch (e) {
    piComponent.error = e;
    return { ok: false, error: e };
  } finally {
    if (token === installSeq) piComponent.starting = false;
    notify('pi');
  }
}

/** Cancels the running install task through the existing download_cancel command. */
export async function cancel() {
  const id = piComponent.task?.task_id;
  if (!id || piComponent.cancelling) return;
  piComponent.cancelling = true;
  notify('pi');
  try {
    await api.downloadCancel(id);
  } catch (e) {
    piComponent.error = e;
    piComponent.cancelling = false;
    notify('pi');
  }
}

/** One `task://progress` event of `kind: "pi"`. */
export function onProgress(p) {
  if (!p || p.kind !== 'pi') return;
  if (finishedTasks.has(p.task_id)) return;
  if (piComponent.task && piComponent.task.task_id !== p.task_id) return;
  if (p.state === 'running') {
    piComponent.task = {
      ...(piComponent.task || {}),
      task_id: p.task_id,
      state: 'running',
      pct: Number.isFinite(Number(p.pct)) ? Number(p.pct) : piComponent.task?.pct ?? 0,
      bytes_done: p.bytes_done ?? piComponent.task?.bytes_done ?? null,
      bytes_total: p.bytes_total ?? piComponent.task?.bytes_total ?? null,
      step: p.step || 'download',
    };
    piComponent.cancelling = false;
    piComponent.error = null;
    piComponent.cancelled = false;
  } else if (p.state === 'done') {
    finishedTasks.add(p.task_id);
    piComponent.task = null;
    piComponent.starting = false;
    piComponent.cancelling = false;
    piComponent.cancelled = false;
    piComponent.error = null;
    if (validStatus(p.status)) {
      piComponent.status = p.status;
      statusRoot = String(S.settings?.library_root || '');
      piComponent.loaded = true;
    } else {
      void ensure(true);
    }
  } else if (p.state === 'cancelled') {
    finishedTasks.add(p.task_id);
    piComponent.task = null;
    piComponent.starting = false;
    piComponent.cancelling = false;
    piComponent.cancelled = true;
  } else if (p.state === 'error') {
    finishedTasks.add(p.task_id);
    piComponent.task = null;
    piComponent.starting = false;
    piComponent.cancelling = false;
    piComponent.error = p.error || { code: 'pi_failed', params: {} };
  } else {
    return;
  }
  notify('pi');
}

/** Removes the installed component; the host clears its executable path in the same command. */
export async function uninstall() {
  if (piComponent.uninstalling) return false;
  piComponent.uninstalling = true;
  piComponent.uninstallError = null;
  notify('pi');
  try {
    const answer = await api.piComponentUninstall();
    if (validStatus(answer?.status)) {
      piComponent.status = answer.status;
      statusRoot = String(S.settings?.library_root || '');
      piComponent.loaded = true;
    } else {
      await ensure(true);
    }
    piComponent.task = null;
    piComponent.cancelling = false;
    piComponent.cancelled = false;
    return true;
  } catch (e) {
    piComponent.uninstallError = e;
    return false;
  } finally {
    piComponent.uninstalling = false;
    notify('pi');
  }
}

// The store owns the event listener; route kind:"pi" progress here.
piEvents.progress = onProgress;
