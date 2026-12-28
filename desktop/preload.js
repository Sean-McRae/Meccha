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
  openExternal: (url) => ipcRenderer.invoke('app:openExternal', url),
  clipboardWrite: (text) => ipcRenderer.invoke('app:clipboardWrite', text),
  clipboardRead: () => ipcRenderer.invoke('app:clipboardRead'),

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
});
