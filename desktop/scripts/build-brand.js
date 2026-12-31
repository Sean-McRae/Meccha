// Makes everything that carries the fox outside the window, from the drawings
// in renderer/js/brand.js:
//
//   npx electron scripts/build-brand.js
//
//   brand/*.svg      each drawing as a file of its own
//   build/icon.png   build/icon.ico   build/icon-mac.png   build/icons/   app icon
//   build/*.bmp      art of the assisted Windows installer
'use strict';

const { app, BrowserWindow } = require('electron');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { pathToFileURL } = require('node:url');
const { ico, bmp24 } = require('./brand-files.js');

const root = path.join(__dirname, '..');
const BRAND = path.join(root, 'brand');
const BUILD = path.join(root, 'build');

const NIGHT = ['#24434f', '#10212c'];
const svg = (w, h, inner, view = `0 0 ${w} ${h}`) => `<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}" viewBox="${view}">${inner}</svg>\n`;

// Files have no stylesheet: leave out what only shows in motion.
const still = (markup, { asleep = false } = {}) => {
  const quiet = markup.replace(/<polygon class="fox-light[^>]*\/>/g, '');
  return (asleep ? quiet : quiet.replace(/<g class="fox-blink">.*?<\/g>/g, '')).replace(/ class="[^"]*"/g, '');
};

function night(w, h, shape, facets) {
  return (
    `<defs><linearGradient id="night" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="${NIGHT[0]}"/><stop offset="1" stop-color="${NIGHT[1]}"/></linearGradient><clipPath id="tile">${shape}</clipPath></defs>` +
    `<g clip-path="url(#tile)"><rect width="${w}" height="${h}" fill="url(#night)"/>${facets}</g>`
  );
}

// The head on a tile. `box` is [left, top, side, corner] on a 256 grid.
function tile(head, [x, y, side, corner], { scale, shadow = '' }) {
  const rect = `<rect x="${x}" y="${y}" width="${side}" height="${side}" rx="${corner}"/>`;
  const facets = `<path d="M${x} ${y}H${x + side * 0.6}L${x} ${y + side * 0.68}Z" fill="#fff" opacity=".045"/><path d="M${x + side} ${y + side}V${y + side * 0.46}L${x + side * 0.36} ${y + side}Z" fill="#000" opacity=".09"/>`;
  // The head's own middle is at 15.9; a touch lower looks centred, ears are light.
  const at = `translate(${128 - 16 * scale} ${y + side / 2 - 15.5 * scale}) scale(${scale})`;
  return `${shadow}${night(256, 256, rect, facets)}<g transform="${at}">${head}</g>`;
}

async function drawings() {
  const { DRAWINGS } = await import(pathToFileURL(path.join(root, 'renderer', 'js', 'brand.js')).href);
  const mark = still(DRAWINGS.mark);
  const small = still(DRAWINGS.small);
  const FULL = [8, 8, 240, 54];
  const macBox = [25, 25, 206, 46.4];
  const macShadow = `<filter id="soft" x="-20%" y="-20%" width="140%" height="140%"><feGaussianBlur stdDeviation="3.4"/></filter><rect x="25" y="28.5" width="206" height="206" rx="46.4" fill="#000" opacity=".32" filter="url(#soft)"/>`;
  const side = (sitting) =>
    svg(
      164,
      314,
      night(164, 314, '<rect width="164" height="314"/>', '<path d="M0 0H118L0 176Z" fill="#fff" opacity=".045"/><path d="M164 314V96L38 314Z" fill="#000" opacity=".1"/>') +
        `<ellipse cx="83" cy="283" rx="58" ry="5" fill="#000" opacity=".28"/><g transform="translate(9 129) scale(1.62)">${sitting}</g>`
    );
  return {
    fox: svg(512, 512, mark, '0 0 32 32'),
    'fox-small': svg(24, 24, small, '0 0 32 32'),
    'fox-mono': svg(512, 512, DRAWINGS.mono, '0 0 32 32'),
    'fox-sitting': svg(768, 768, still(DRAWINGS.hero), '-3 0 96 96'),
    icon: svg(1024, 1024, tile(mark, FULL, { scale: 6.2 }), '0 0 256 256'),
    'icon-small': svg(48, 48, tile(small, [0, 0, 256, 56], { scale: 7 }), '0 0 256 256'),
    'icon-mac': svg(1024, 1024, tile(mark, macBox, { scale: 5.35, shadow: macShadow }), '0 0 256 256'),
    'installer-sidebar': side(still(DRAWINGS.hero)),
    'uninstaller-sidebar': side(still(DRAWINGS.hero, { asleep: true })),
    'installer-header': svg(150, 57, `<rect width="150" height="57" fill="#fff"/><g transform="translate(98 7.5) scale(1.3125)">${mark}</g>`),
  };
}

app.setPath('userData', fs.mkdtempSync(path.join(os.tmpdir(), 'meccha-brand-')));
app.disableHardwareAcceleration();

app.whenReady().then(async () => {
  const win = new BrowserWindow({ show: false, webPreferences: { offscreen: true } });
  await win.loadURL('about:blank');
  // Drawn at its final size, never scaled down from a larger picture.
  const paint = async (source, w, h = w) => {
    const [png, rgba] = await win.webContents.executeJavaScript(`(async () => {
      const img = new Image();
      img.src = 'data:image/svg+xml,' + encodeURIComponent(${JSON.stringify(source.replace(/width="[\d.]+" height="[\d.]+"/, `width="${w}" height="${h}"`))});
      await img.decode();
      const canvas = Object.assign(document.createElement('canvas'), { width: ${w}, height: ${h} });
      const ctx = canvas.getContext('2d', { willReadFrequently: true });
      ctx.drawImage(img, 0, 0, ${w}, ${h});
      return [canvas.toDataURL('image/png').split(',')[1], ctx.getImageData(0, 0, ${w}, ${h}).data];
    })()`);
    return { width: w, height: h, png: Buffer.from(png, 'base64'), rgba: Buffer.from(rgba) };
  };
  const write = (file, bytes) => {
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, bytes);
    console.log(path.relative(root, file), bytes.length);
  };

  const art = await drawings();
  for (const [name, source] of Object.entries(art)) write(path.join(BRAND, `${name}.svg`), Buffer.from(source));

  // At 24px and below a tile would leave the head too few pixels.
  const iconAt = (size) => paint(size <= 24 ? art['fox-small'] : size <= 48 ? art['icon-small'] : art.icon, size);
  const at = (sizes) => sizes.reduce(async (all, size) => [...(await all), await iconAt(size)], []);
  write(path.join(BUILD, 'icon.png'), (await iconAt(1024)).png);
  write(path.join(BUILD, 'icon-mac.png'), (await paint(art['icon-mac'], 1024)).png);
  write(path.join(BUILD, 'icon.ico'), ico(await at([16, 20, 24, 32, 40, 48, 64, 128, 256])));
  for (const image of await at([16, 24, 32, 48, 64, 128, 256, 512])) write(path.join(BUILD, 'icons', `${image.width}x${image.width}.png`), image.png);
  write(path.join(BUILD, 'installerSidebar.bmp'), bmp24(await paint(art['installer-sidebar'], 164, 314)));
  write(path.join(BUILD, 'uninstallerSidebar.bmp'), bmp24(await paint(art['uninstaller-sidebar'], 164, 314)));
  write(path.join(BUILD, 'installerHeader.bmp'), bmp24(await paint(art['installer-header'], 150, 57)));
  app.exit(0);
}).catch((err) => {
  console.error(err);
  app.exit(1);
});
