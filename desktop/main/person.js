'use strict';

// Names of accounts that nobody is called by.
const ROLES = new Set('admin administrator root user users guest system owner default test tester runner build ubuntu debian vagrant docker node nobody pc desktop laptop home office work service local localadmin'.split(' '));

/** What to call the person, from their account's name: its first word, or '' when it looks like a machine's. */
function displayName(account) {
  const first = String(account || '').trim().split(/[\s._@\\/-]+/)[0];
  if (!/^\p{L}[\p{L}\p{M}'’]{1,19}$/u.test(first) || ROLES.has(first.toLowerCase())) return '';
  // Written all small, or all large, only because it is an account.
  return first === first.toLowerCase() || first === first.toUpperCase() ? first[0].toLocaleUpperCase() + first.slice(1).toLocaleLowerCase() : first;
}

module.exports = { displayName };
