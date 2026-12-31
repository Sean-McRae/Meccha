'use strict';

// Pictures of the interface, without a CLI or a model:
//
//   npm run shots -- --only=home,chat --theme=dark --size=1320x860 --zoom=1.5 --out=DIR
//
// All of them take a while: `--part=1/4` to `--part=4/4` are four processes
// that can run side by side.
//
// Every file in scripts/scenes/ exports a list of scenes:
//   { name, state, prefs, answers, sessions, script, speed, size, run }
// `state` is a saved desktop state (fixtures.js has some), `answers` replaces
// what mock-preload.js answers, and `run({ js, wait, waitFor, shot, key, type,
// click, hover, win })` drives the window; without it the first picture is all. Files are named
// SCENE[-STEP]-THEME.png. Console errors are printed and fail the run.

const { app, BrowserWindow, ipcMain, nativeTheme } = require('electron');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const arg = (name, fallback) => {
  const hit = process.argv.find((a) => a.startsWith(`--${name}=`));
  return hit ? hit.slice(name.length + 3) : fallback;
};
const out = path.resolve(arg('out', path.join(__dirname, '..', 'shots-out')));
const only = arg('only', '').split(',').filter(Boolean);
const themes = arg('theme', 'light,dark').split(',');
const forcedSize = arg('size', '');
const zoom = +arg('zoom', '1'); // 1.5: everything half as large again in the same window
const platform = arg('platform', process.platform);

app.setPath('userData', fs.mkdtempSync(path.join(os.tmpdir(), 'meccha-shots-')));
app.disableHardwareAcceleration();

const dir = path.join(__dirname, 'scenes');
const scenes = fs
  .readdirSync(dir)
  .filter((f) => f.endsWith('.js') && f !== 'fixtures.js')
  .flatMap((f) => require(path.join(dir, f)))
  .filter((s) => !only.length || only.some((o) => s.name === o || (o.endsWith('*') && s.name.startsWith(o.slice(0, -1)))));

const wait = (ms) => new Promise((r) => setTimeout(r, ms));
let problems = 0;
let windows = 0;

async function shoot(scene, theme) {
  const [width, height] = (forcedSize || scene.size || '1320x860').split('x').map(Number);
  const prefs = { onboarded: true, ...((scene.state && scene.state.prefs) || {}), ...(scene.prefs || {}), theme };
  const payload = { ...scene, run: undefined, prefs, state: scene.state === undefined ? undefined : scene.state && { ...scene.state, prefs } };
  // A command line has no room for a long chat.
  const file = path.join(app.getPath('userData'), `scene-${(windows += 1)}.json`);
  fs.writeFileSync(file, JSON.stringify(payload));
  const win = new BrowserWindow({
    width,
    height,
    useContentSize: true,
    show: false,
    frame: false,
    webPreferences: {
      preload: path.join(__dirname, 'mock-preload.js'),
      partition: `shot-${windows}`, // windows of one session share their zoom
      contextIsolation: true,
      sandbox: false,
      offscreen: true,
      backgroundThrottling: false,
      additionalArguments: [`--scene=${file}`, `--mock-platform=${platform}`],
    },
  });
  const say = (text) => {
    problems += 1;
    console.error(`  ${scene.name} (${theme}): ${text}`);
  };
  win.webContents.on('console-message', (ev) => {
    if (ev.level === 'error' || ev.level === 'warning') say(ev.message);
  });
  const js = (code) => win.webContents.executeJavaScript(typeof code === 'function' ? `(${code})()` : code, true);
  const shot = async (step = '') => {
    await js('document.fonts.ready.then(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))))');
    await wait(80);
    const file = path.join(out, `${scene.name}${step ? `-${step}` : ''}-${theme}.png`);
    fs.writeFileSync(file, (await win.webContents.capturePage()).toPNG());
    console.log(file);
  };
  const waitFor = async (code, ms = 15000) => {
    const end = Date.now() + ms;
    while (Date.now() < end) {
      if (await js(code).catch(() => false)) return true;
      await wait(60);
    }
    say(`waited ${ms} ms in vain for: ${code}`);
    return false;
  };
  const point = async (selector) => {
    const at = await js(`(() => { const el = document.querySelector(${JSON.stringify(selector)}); if (!el) return null; el.scrollIntoView({ block: 'nearest' }); const r = el.getBoundingClientRect(); return { x: Math.round((r.x + r.width / 2) * ${zoom}), y: Math.round((r.y + r.height / 2) * ${zoom}) }; })()`); // the page counts in its own pixels, the mouse in those of the window
    if (!at) say(`nothing matches ${selector}`);
    return at;
  };
  const click = async (selector, { button = 'left', count = 1 } = {}) => {
    const at = await point(selector);
    if (!at) return;
    win.webContents.sendInputEvent({ type: 'mouseMove', ...at });
    win.webContents.sendInputEvent({ type: 'mouseDown', ...at, button, clickCount: count });
    win.webContents.sendInputEvent({ type: 'mouseUp', ...at, button, clickCount: count });
    await wait(120);
  };
  const hover = async (selector) => {
    const at = await point(selector);
    if (at) win.webContents.sendInputEvent({ type: 'mouseMove', ...at });
    await wait(120);
  };
  const key = async (keyCode, modifiers = []) => {
    win.webContents.sendInputEvent({ type: 'keyDown', keyCode, modifiers });
    if (keyCode.length === 1 && !modifiers.some((m) => m !== 'shift')) win.webContents.sendInputEvent({ type: 'char', keyCode, modifiers });
    win.webContents.sendInputEvent({ type: 'keyUp', keyCode, modifiers });
    await wait(60);
  };
  const type = async (text) => {
    await win.webContents.insertText(text);
    await wait(60);
  };
  try {
    await win.loadFile(path.join(__dirname, '..', 'renderer', 'index.html'), { query: { mock: '1' } });
    if (zoom !== 1) win.webContents.setZoomFactor(zoom);
    win.webContents.focus();
    // An offscreen window never counts as focused, and focus rings need that.
    win.webContents.debugger.attach('1.3');
    await win.webContents.debugger.sendCommand('Emulation.setFocusEmulationEnabled', { enabled: true });
    await waitFor(`'ready' in document.documentElement.dataset`);
    await wait(250);
    if (scene.run) await scene.run({ js, wait, waitFor, shot, click, hover, key, type, win, theme, zoom });
    else await shot();
  } catch (err) {
    say(String((err && err.stack) || err));
  }
  win.destroy();
}

app.whenReady().then(async () => {
  ipcMain.handle('mock:theme', (_ev, { dark }) => {
    nativeTheme.themeSource = dark ? 'dark' : 'light';
    return true;
  });
  fs.mkdirSync(out, { recursive: true });
  const [part, parts] = arg('part', '1/1').split('/').map(Number);
  const jobs = scenes.flatMap((s) => themes.map((t) => [s, t])).filter((_, i) => i % parts === part - 1);
  const count = jobs.length;
  // A few windows at a time: quick, without filling the machine.
  await Promise.all(
    Array.from({ length: 3 }, async () => {
      while (jobs.length) await shoot(...jobs.shift());
    })
  );
  console.log(`${count} runs of ${scenes.length} scenes, ${problems} problems`);
  app.exit(problems ? 1 : 0);
});
app.on('window-all-closed', () => {});
