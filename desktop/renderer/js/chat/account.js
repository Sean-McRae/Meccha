// What was done without asking, and what was left: the program's own account.
const DID = { sent: ['Sent', 'send'], bought: ['Bought', 'package'], deleted: ['Deleted', 'trash-2'], shared: ['Shared', 'share-2'] };

/** [{ title, rows: [{ icon, did, what, more }] }], without the groups that have none. */
export function accountOf(account) {
  const words = (v) => (typeof v === 'string' ? v.trim() : '');
  const rows = (name, make) => (Array.isArray(account && account[name]) ? account[name] : []).filter((r) => r && typeof r === 'object').map(make).filter((r) => r.what || r.did);
  return [
    { title: 'Done without asking', rows: rows('did', (r) => {
      const kind = words(r.kind);
      const [did, name] = DID[kind] || [kind && kind[0].toUpperCase() + kind.slice(1), 'check'];
      return { icon: name, did, what: words(r.what), more: [words(r.to) && `to ${words(r.to)}`, words(r.where) && `in ${words(r.where)}`].filter(Boolean).join(', ') };
    }) },
    { title: 'Decided for you', rows: rows('decided', (r) => ({ icon: 'circle-check', did: '', what: words(r.question), more: words(r.answer) })) },
    { title: 'Left for you', rows: rows('left', (r) => ({ icon: 'user', did: '', what: words(r.what), more: words(r.why) })) },
  ].filter((group) => group.rows.length);
}
