// The optional Pi Agent component as the page knows it: status, the running install task (with progress and cancel
// through the generic task controls) and uninstall. Nothing is downloaded unless `install()` is called.
//
// Every state belongs to the active library root. A pending status read, install event or uninstall receipt from a
// previous root is discarded once the active library changes, instead of being written under the new root's name.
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
/** The active library root each running install task belongs to. */
const taskRoots = new Map();
/** The library root the cached status belongs to. */
let statusRoot = null;
/** The in-flight status query (one per generation): `{ root, epoch, promise }`. */
let statusLoading = null;
let statusGeneration = 0;
let installSeq = 0;
/** An install command whose answer has not arrived yet: `{ token, root }`. */
let installPending = null;
let uninstallPending = null;
let uninstallSeq = 0;

const currentRoot = () => String(S.settings?.library_root || '');

function validStatus(s) {
  return !!s && typeof s === 'object' && typeof s.supported === 'boolean' && typeof s.pinned_version === 'string';
}

function taskRootOf(id) {
  if (taskRoots.has(id)) return taskRoots.get(id);
  if (installPending) return installPending.root;
  if (piComponent.task?.task_id === id) return currentRoot();
  return undefined;
}

/** Drops state that belonged to a previous active library after the root changed. */
function dropOldRootState(root) {
  if (statusRoot !== null && statusRoot !== root) {
    piComponent.status = null;
    piComponent.loaded = false;
    piComponent.error = null;
    statusRoot = null;
  }
  if (piComponent.task) {
    const id = piComponent.task.task_id;
    if (taskRootOf(id) !== root) {
      finishedTasks.add(id);
      taskRoots.delete(id);
      piComponent.task = null;
      piComponent.starting = false;
      piComponent.cancelling = false;
      piComponent.cancelled = false;
      piComponent.error = null;
    }
  }
  if (installPending && installPending.root !== root) {
    piComponent.starting = false;
    piComponent.cancelling = false;
  }
  if (uninstallPending && uninstallPending.root !== root) {
    piComponent.uninstalling = false;
  }
}

/** Back to the initial state (tests use this between cases). */
export function reset() {
  Object.assign(piComponent, {
    status: null, loaded: false, loading: null, error: null, task: null, starting: false,
    cancelling: false, cancelled: false, uninstalling: false, uninstallError: null,
  });
  finishedTasks.clear();
  taskRoots.clear();
  statusRoot = null;
  statusLoading = null;
  statusGeneration += 1;
  installSeq = 0;
  installPending = null;
  uninstallPending = null;
  uninstallSeq = 0;
}

/** Reads the component state once per active library; `force` asks the backend again after an install or removal. */
export function ensure(force = false) {
  const root = currentRoot();
  if (!force && piComponent.loaded && statusRoot === root) return Promise.resolve(piComponent.status);
  if (!force && statusLoading && statusLoading.root === root) return statusLoading.promise;
  dropOldRootState(root);
  const epoch = ++statusGeneration;
  const promise = (async () => {
    try {
      const s = await api.piComponentStatus();
      if (epoch !== statusGeneration || currentRoot() !== root) return;
      if (validStatus(s)) {
        piComponent.status = s;
        piComponent.error = null;
      } else {
        piComponent.error = { code: 'pi_failed', params: {} };
      }
      piComponent.loaded = true;
      statusRoot = root;
    } catch (e) {
      if (epoch !== statusGeneration || currentRoot() !== root) return;
      piComponent.error = e;
      piComponent.loaded = true;
      statusRoot = root;
    } finally {
      if (statusLoading && statusLoading.epoch === epoch) {
        statusLoading = null;
        piComponent.loading = null;
        notify('pi');
      }
    }
  })();
  statusLoading = { root, epoch, promise };
  piComponent.loading = promise;
  return promise;
}

/** Starts the install on an explicit click. Progress arrives through `onProgress`. */
export async function install() {
  if (piComponent.starting || installPending || piComponent.task?.state === 'running') return { ok: false, busy: true };
  const root = currentRoot();
  const token = ++installSeq;
  installPending = { token, root };
  piComponent.starting = true;
  piComponent.error = null;
  piComponent.cancelled = false;
  notify('pi');
  try {
    const answer = await api.piComponentInstall();
    const id = answer?.task_id;
    if (!id) throw Object.assign(new Error('the backend did not name a task'), { code: 'pi_failed', params: {} });
    if (finishedTasks.has(id)) {
      // The terminal event already arrived before this answer; keep it finished.
    } else if (currentRoot() !== root) {
      // The active library changed while the command was starting: discard the old library's task.
      finishedTasks.add(id);
    } else {
      taskRoots.set(id, root);
      if (!piComponent.task || piComponent.task.task_id !== id) piComponent.task = { task_id: id, state: 'running', pct: 0 };
    }
    return { ok: true, task_id: id };
  } catch (e) {
    if (currentRoot() === root) piComponent.error = e;
    return { ok: false, error: e };
  } finally {
    if (token === installSeq) piComponent.starting = false;
    if (installPending?.token === token) installPending = null;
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
    if (taskRootOf(id) === currentRoot()) piComponent.error = e;
    piComponent.cancelling = false;
    notify('pi');
  }
}

/** One `task://progress` event of `kind: "pi"`. */
export function onProgress(p) {
  if (!p || p.kind !== 'pi') return;
  if (finishedTasks.has(p.task_id)) return;
  const root = currentRoot();
  const taskRoot = taskRootOf(p.task_id);
  if (taskRoot === undefined) return;
  if (taskRoot !== root) {
    if (p.state !== 'running') {
      finishedTasks.add(p.task_id);
      taskRoots.delete(p.task_id);
    }
    return;
  }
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
    taskRoots.set(p.task_id, root);
    piComponent.cancelling = false;
    piComponent.error = null;
    piComponent.cancelled = false;
  } else if (p.state === 'done') {
    finishedTasks.add(p.task_id);
    taskRoots.delete(p.task_id);
    piComponent.task = null;
    piComponent.starting = false;
    piComponent.cancelling = false;
    piComponent.cancelled = false;
    piComponent.error = null;
    if (validStatus(p.status)) {
      piComponent.status = p.status;
      statusRoot = root;
      piComponent.loaded = true;
    } else {
      void ensure(true);
    }
  } else if (p.state === 'cancelled') {
    finishedTasks.add(p.task_id);
    taskRoots.delete(p.task_id);
    piComponent.task = null;
    piComponent.starting = false;
    piComponent.cancelling = false;
    piComponent.cancelled = true;
  } else if (p.state === 'error') {
    finishedTasks.add(p.task_id);
    taskRoots.delete(p.task_id);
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
  const root = currentRoot();
  const token = ++uninstallSeq;
  uninstallPending = { token, root };
  piComponent.uninstalling = true;
  piComponent.uninstallError = null;
  notify('pi');
  try {
    const answer = await api.piComponentUninstall();
    if (currentRoot() !== root) {
      // An old library's removal receipt must not overwrite the new library's status.
      void ensure(true);
      return true;
    }
    if (validStatus(answer?.status)) {
      piComponent.status = answer.status;
      statusRoot = root;
      piComponent.loaded = true;
    } else {
      await ensure(true);
    }
    piComponent.task = null;
    piComponent.cancelling = false;
    piComponent.cancelled = false;
    return true;
  } catch (e) {
    if (currentRoot() === root) piComponent.uninstallError = e;
    return false;
  } finally {
    if (uninstallSeq === token) piComponent.uninstalling = false;
    if (uninstallPending?.token === token) uninstallPending = null;
    notify('pi');
  }
}

// The store owns the event listener; route kind:"pi" progress here.
piEvents.progress = onProgress;
