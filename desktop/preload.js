'use strict';

// The only bridge between the window and the main process. The window has no
// Node access; every call goes through these named channels.

const { contextBridge, ipcRenderer } = require('electron');

const on = (channel) => (callback) => {
  const listener = (_event, payload) => callback(payload);
  ipcRenderer.on(channel, listener);
  return () => ipcRenderer.removeListener(channel, listener);
};

contextBridge.exposeInMainWorld('meccha', {
  info: () => ipcRenderer.invoke('app:info'),
  pickFolder: () => ipcRenderer.invoke('dialog:pickFolder'),
  confirm: (opts) => ipcRenderer.invoke('dialog:confirm', opts),
  openExternal: (url) => ipcRenderer.invoke('app:openExternal', url),
  clipboardWrite: (text) => ipcRenderer.invoke('app:clipboardWrite', text),
  clipboardRead: () => ipcRenderer.invoke('app:clipboardRead'),
  setTitle: (title) => ipcRenderer.invoke('app:setTitle', title),
  showItem: (target) => ipcRenderer.invoke('app:showItem', target),

  storeLoad: () => ipcRenderer.invoke('store:load'),
  storeSave: (state) => ipcRenderer.invoke('store:save', state),

  sessionsList: (cwd) => ipcRenderer.invoke('sessions:list', { cwd }),
  sessionsShow: (id, cwd) => ipcRenderer.invoke('sessions:show', { id, cwd }),
  folderTrust: (cwd) => ipcRenderer.invoke('folder:trust', { cwd }),

  termCreate: (opts) => ipcRenderer.invoke('term:create', opts),
  termWrite: (id, data) => ipcRenderer.invoke('term:write', { id, data }),
  termResize: (id, cols, rows) => ipcRenderer.invoke('term:resize', { id, cols, rows }),
  termKill: (id) => ipcRenderer.invoke('term:kill', { id }),
  onTermData: on('term:data'),
  onTermExit: on('term:exit'),

  chatSend: (opts) => ipcRenderer.invoke('chat:send', opts),
  chatAbort: (id) => ipcRenderer.invoke('chat:abort', id),
  onChatEvent: on('chat:event'),
  onChatStderr: on('chat:stderr'),
  onChatDone: on('chat:done'),

  updateCheck: () => ipcRenderer.invoke('update:check'),
  updateDownload: (assetName) => ipcRenderer.invoke('update:download', { assetName }),
  updateInstall: () => ipcRenderer.invoke('update:install'),
  onUpdateProgress: on('update:progress'),
  onCliUpdated: on('cli:updated'),

  voiceStatus: () => ipcRenderer.invoke('voice:status'),
  voiceDownload: () => ipcRenderer.invoke('voice:download'),
  voiceStart: (opts) => ipcRenderer.invoke('voice:start', opts),
  voiceStop: (id) => ipcRenderer.invoke('voice:stop', { id }),
  voiceCancel: (id) => ipcRenderer.invoke('voice:cancel', { id }),
  voiceSetMicrophone: (id) => ipcRenderer.invoke('voice:setMicrophone', { id }),
  onVoiceEvent: on('voice:event'),
  onVoiceDone: on('voice:done'),
  onVoiceProgress: on('voice:progress'),
});
