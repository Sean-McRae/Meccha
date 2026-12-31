'use strict';

// Network shares on Windows: a server is asked for a sign-in, with the
// person's name and a proof of the password, as soon as a path on it is touched.

const hostOf = (file) => (/^[\\/]{2}(?:[?.][\\/]UNC[\\/])?([^\\/]+)[\\/]/i.exec(String(file)) || [])[1]?.toLowerCase() || '';
const LOCAL = new Set(['wsl$', 'wsl.localhost']);

/** The path leads to a server that `folder` is not on. */
function otherShare(file, folder = '', platform = process.platform) {
  if (platform !== 'win32') return false;
  const host = hostOf(file);
  // \\\\?\\ and \\\\.\\ lead to devices and, by detours, to servers too.
  if (host === '?' || host === '.') return true;
  return !!host && !LOCAL.has(host) && host !== hostOf(folder);
}

module.exports = { otherShare };
