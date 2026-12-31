'use strict';

// The macOS menu bar. Its entries run the window's own actions (the ids are
// in ARCHITECTURE.md). On Windows and Linux there is no menu, so Ctrl+C
// reaches the terminal as an interrupt; the window handles its own keys.

const { Menu } = require('electron');
const { send } = require('./ipc.js');
const { zoomBy, focusWindow } = require('./window.js');

function template() {
  const act = (label, id, accelerator) => ({
    label,
    accelerator,
    click: () => {
      focusWindow();
      send('menu:action', { id });
    },
  });
  const line = { type: 'separator' };
  return [
    {
      label: 'Meccha',
      submenu: [
        { role: 'about' },
        act('Check for updates', 'update.next'),
        line,
        act('Settings…', 'settings.open', 'Cmd+,'),
        line,
        { role: 'services' },
        line,
        { role: 'hide' },
        { role: 'hideOthers' },
        { role: 'unhide' },
        line,
        { role: 'quit' },
      ],
    },
    {
      label: 'File',
      submenu: [act('New chat', 'chat.new', 'Cmd+N'), act('Open folder…', 'folder.open', 'Cmd+O'), line, act('Attach files…', 'composer.attach'), act('Export chat…', 'chat.export'), line, { role: 'close' }],
    },
    {
      label: 'Edit',
      submenu: [{ role: 'undo' }, { role: 'redo' }, line, { role: 'cut' }, { role: 'copy' }, { role: 'paste' }, { role: 'selectAll' }, line, act('Search…', 'palette.open', 'Cmd+K')],
    },
    {
      label: 'View',
      submenu: [
        act('Chat', 'view.chat', 'Cmd+1'),
        act('Terminal', 'view.terminal', 'Cmd+2'),
        line,
        act('Show or hide sidebar', 'sidebar.toggle', 'Cmd+B'),
        act('Show or hide activity', 'panel.toggle', 'Cmd+J'),
        line,
        { label: 'Actual size', accelerator: 'Cmd+0', click: () => zoomBy(0) },
        { label: 'Zoom in', accelerator: 'Cmd+Plus', click: () => zoomBy(1) },
        { label: 'Zoom in', accelerator: 'Cmd+=', visible: false, acceleratorWorksWhenHidden: true, click: () => zoomBy(1) },
        { label: 'Zoom out', accelerator: 'Cmd+-', click: () => zoomBy(-1) },
        line,
        { role: 'togglefullscreen' },
        { role: 'toggleDevTools' },
      ],
    },
    {
      label: 'Chat',
      submenu: [
        act('Stop the reply', 'chat.stop'),
        line,
        act('Next chat', 'chat.next'),
        act('Previous chat', 'chat.previous'),
        line,
        act('Rename…', 'chat.rename'),
        act('Pin or unpin', 'chat.pin'),
        act('Delete', 'chat.delete'),
      ],
    },
    { role: 'windowMenu' },
    { label: 'Help', role: 'help', submenu: [act('Keyboard shortcuts', 'shortcuts.show', 'Cmd+/')] },
  ];
}

function installMenu() {
  Menu.setApplicationMenu(process.platform === 'darwin' ? Menu.buildFromTemplate(template()) : null);
}

module.exports = { installMenu, template };
