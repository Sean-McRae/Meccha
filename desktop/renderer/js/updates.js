// Checking for, downloading and installing a new version. The state is one
// object; whoever shows it listens to 'update'.
import { appInfo } from './state.js';
import { emit } from './bus.js';

export const update = {
  status: 'idle', // idle | checking | current | available | downloading | ready | installing | error
  latest: null,
  assetName: '',
  path: '',
  percent: null,
  message: '',
  url: '',
  checkedAt: null,
};

function set(fields) {
  Object.assign(update, fields);
  emit('update', update);
}

const errorText = (err) => String((err && err.message) || err);

export async function checkForUpdates() {
  if (['checking', 'downloading', 'installing', 'ready'].includes(update.status)) return update;
  set({ status: 'checking', message: '' });
  let res;
  try {
    res = await window.meccha.updateCheck();
  } catch (err) {
    res = { error: errorText(err) };
  }
  const checkedAt = Date.now();
  if (!res || res.error) set({ status: 'error', message: (res && res.error) || 'The check failed.', checkedAt });
  else if (res.updateAvailable) set({ status: 'available', latest: res.latest, url: res.htmlUrl || '', assetName: res.asset.name, checkedAt });
  else if (res.versionIsNewer) set({ status: 'error', latest: res.latest, message: `Version ${res.latest} is out, but has no build for this system yet.`, checkedAt });
  else set({ status: 'current', latest: res.latest, url: res.htmlUrl || '', checkedAt });
  return update;
}

export async function downloadUpdate() {
  if (update.status !== 'available') return;
  set({ status: 'downloading', percent: 0 });
  let res;
  try {
    res = await window.meccha.updateDownload(update.assetName);
  } catch (err) {
    res = { ok: false, error: errorText(err) };
  }
  if (!res || !res.ok) set({ status: 'error', message: (res && res.error) || 'The download failed.' });
  else set({ status: 'ready', path: res.path, assetName: res.name, percent: 100 });
}

export async function installUpdate() {
  if (update.status !== 'ready') return;
  set({ status: 'installing' });
  let res;
  try {
    res = await window.meccha.updateInstall();
  } catch (err) {
    res = { ok: false, error: errorText(err) };
  }
  if (res && res.cancelled) set({ status: 'ready' });
  else if (!res || !res.ok) set({ status: 'error', message: (res && res.error) || 'The install failed.' });
}

/** The one next step, whatever the state is. */
export function advanceUpdate() {
  if (update.status === 'available') return downloadUpdate();
  if (update.status === 'ready') return installUpdate();
  return checkForUpdates();
}

const RECHECK = 6 * 60 * 60 * 1000;

/** A window that stays open for days, or a computer that slept, still hears of a new version. */
function checkIfDue() {
  const since = Date.now() - (update.checkedAt || 0);
  if (update.checkedAt && since > (update.status === 'error' ? 10 * 60 * 1000 : RECHECK)) checkForUpdates();
}

export function installUpdates() {
  setInterval(checkIfDue, 30 * 60 * 1000);
  // The network needs a moment after sleep.
  window.meccha.onWake?.(() => setTimeout(checkIfDue, 20000));
  window.meccha.onUpdateProgress((p) => {
    if (update.status === 'downloading' && p && p.percent != null) set({ percent: p.percent });
  });
  window.meccha.onCliUpdated((info) => {
    if (!info || !info.cliVersion) return;
    appInfo.cliVersion = info.cliVersion;
    emit('update', update);
  });
}
