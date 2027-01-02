'use strict';

// The only bridge between the window and the main process. The window has no
// Node access; every call goes through these named channels. What each call
// takes and returns is written down in ARCHITECTURE.md; scripts/mock-preload.js
// answers the same calls without a CLI, for screenshots and interface work.

const { contextBridge, ipcRenderer, webUtils } = require('electron');

const call = (channel) => (payload) => ipcRenderer.invoke(channel, payload);
const on = (channel) => (callback) => {
  const listener = (_event, payload) => callback(payload);
  ipcRenderer.on(channel, listener);
  return () => ipcRenderer.removeListener(channel, listener);
};

contextBridge.exposeInMainWorld('meccha', {
  // Known before the first paint: { platform, prefs }
  initial: ipcRenderer.sendSync('app:initial'),

  // App and window
  info: call('app:info'),
  drawn: call('app:drawn'),
  setTitle: call('app:setTitle'),
  windowTheme: call('window:theme'),
  onWindowState: on('window:state'),
  onMenu: on('menu:action'),
  openExternal: call('app:openExternal'),
  clipboardWrite: call('app:clipboardWrite'),
  clipboardRead: call('app:clipboardRead'),
  notify: call('app:notify'),
  onNotifyClick: on('app:notifyClick'),
  setBusy: call('app:setBusy'),
  onWake: on('app:wake'),
  onStoreState: on('store:state'),
  onAccessibility: on('app:accessibility'),

  // Files and folders
  pickFolder: call('dialog:pickFolder'),
  pickFiles: call('dialog:pickFiles'),
  pathForFile: (file) => webUtils.getPathForFile(file),
  saveImage: call('files:saveImage'),
  saveText: call('files:saveText'),
  searchFiles: call('files:search'),
  thumbnail: call('files:thumbnail'),
  picture: call('files:picture'),
  copyPicture: call('files:copyPicture'),
  webPage: call('files:webPage'),
  openFile: call('files:open'),
  filesMade: call('files:made'),
  filesFind: call('files:find'),
  fileRead: call('files:read'),
  showItem: call('app:showItem'),
  gitInfo: call('git:info'),
  draftEdit: call('draft:edit'),
  draftDone: call('draft:done'),
  onDraftSaved: on('draft:saved'),
  terminalOpen: call('terminal:open'),

  // Saved state
  storeLoad: call('store:load'),
  storeAside: call('store:aside'),
  storeSave: call('store:save'),
  storeSaveNow: (state) => ipcRenderer.sendSync('store:saveNow', state),

  // Meccha's own configuration
  providerGet: call('provider:get'),
  autonomyGet: call('autonomy:get'),
  providerSet: call('provider:set'),
  providerTest: call('provider:test'),
  modelsList: call('models:list'),
  skillsList: (cwd) => ipcRenderer.invoke('skills:list', { cwd }),
  agentsList: (cwd) => ipcRenderer.invoke('agents:list', { cwd }),
  connectorsList: (cwd) => ipcRenderer.invoke('connectors:list', { cwd }),
  openConfig: call('config:open'),

  // Sessions and trust
  sessionsList: call('sessions:list'),
  sessionsShow: (id, cwd) => ipcRenderer.invoke('sessions:show', { id, cwd }),
  onSessionsChanged: on('sessions:changed'),
  keptPictures: call('kept:pictures'),
  keptClear: call('kept:clear'),
  keptDeleteChat: call('kept:deleteChat'),
  keptRoom: call('kept:room'),
  folderTrusted: call('security:trusted'),
  folderRevoke: (dir) => ipcRenderer.invoke('security:revoke', { dir }),
  auditLog: call('security:audit'),
  checkUp: call('checkup:run'),
  folderTrust: (cwd) => ipcRenderer.invoke('folder:trust', { cwd }),

  // Chats: one live session each
  liveOpen: call('live:open'),
  liveAhead: call('live:ahead'),
  liveForget: call('live:forget'),
  liveSend: call('live:send'),
  liveUnqueue: call('live:unqueue'),
  liveTakeBack: call('live:takeBack'),
  liveInterrupt: call('live:interrupt'),
  liveAnswer: call('live:answer'),
  liveCommand: call('live:command'),
  liveSet: call('live:set'),
  liveGet: call('live:get'),
  liveTalk: call('live:talk'),
  liveCamera: call('live:camera'),
  talkSign: call('talk:sign'),
  onTalkAct: on('talk:act'),
  liveWatch: call('live:watch'),
  liveTell: call('live:tell'),
  liveStopTask: call('live:stopTask'),
  liveUnwatch: call('live:unwatch'),
  liveShowWindow: call('live:showWindow'),
  liveClose: call('live:close'),
  liveRefresh: call('live:refresh'),
  onLiveEvent: on('live:event'),
  onLiveStderr: on('live:stderr'),
  onLiveClosed: on('live:closed'),

  // Updates
  updateCheck: call('update:check'),
  updateDownload: (assetName) => ipcRenderer.invoke('update:download', { assetName }),
  updateInstall: call('update:install'),
  onUpdateProgress: on('update:progress'),
  onCliUpdated: on('cli:updated'),

  // Voice
  voiceStatus: call('voice:status'),
  voiceDownload: call('voice:download'),
  voiceDownloadCancel: call('voice:downloadCancel'),
  voiceStart: call('voice:start'),
  voiceStop: (id) => ipcRenderer.invoke('voice:stop', { id }),
  voiceCancel: (id) => ipcRenderer.invoke('voice:cancel', { id }),
  voiceSetMicrophone: (id) => ipcRenderer.invoke('voice:setMicrophone', { id }),
  voiceSet: call('voice:set'),
  voiceSentences: call('voice:sentences'),
  voiceSay: call('voice:say'),
  voiceHush: call('voice:hush'),
  onVoiceSound: on('voice:sound'),
  onVoiceEvent: on('voice:event'),
  onVoiceDone: on('voice:done'),
  onVoiceProgress: on('voice:progress'),
});
