// What "Copy diagnostics" puts on the clipboard: versions and the system.
// Never a path, an address, a key, a name or anything from a chat.
const SYSTEMS = { win32: 'Windows', darwin: 'macOS', linux: 'Linux' };

export const systemName = (platform) => SYSTEMS[platform] || platform || 'unknown';

export function diagnostics(info, { status = '', userAgent = '', theme = '', provider = null } = {}) {
  const version = (name) => (new RegExp(`${name}/([\\d.]+)`).exec(userAgent) || [])[1];
  const lines = [
    ['Meccha', info.appVersion || 'unknown'],
    ['CLI', info.binaryFound === false ? 'not found' : info.cliVersion || 'unknown'],
    ['System', `${systemName(info.platform)}${info.arch ? ` ${info.arch}` : ''}`],
    ['Electron', version('Electron')],
    ['Chrome', version('Chrome')],
    ['Terminal', info.pty === false ? 'not available' : 'available'],
    ['Installed', info.isPackaged ? 'from an installer' : 'from source'],
    ['Updates', status],
    ['Theme', theme],
    ['Model server', provider ? (provider.configured ? `connected, ${provider.protocol} style` : 'not connected') : ''],
  ];
  return lines.filter(([, value]) => value).map(([name, value]) => `${name}: ${value}`).join('\n');
}
