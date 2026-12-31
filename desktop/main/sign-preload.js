'use strict';

// The bridge of the sign of voice mode (sign.js): what stands on it, and
// which of its buttons was pressed. Nothing else.

const { contextBridge, ipcRenderer } = require('electron');

contextBridge.exposeInMainWorld('sign', {
  onShows: (callback) => ipcRenderer.on('sign:shows', (_event, shows) => callback(shows)),
  act: (word) => ipcRenderer.send('sign:act', word),
});
