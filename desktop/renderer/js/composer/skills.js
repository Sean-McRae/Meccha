// "/" at the start of a message: the folder's skills. The window runs the CLI
// in print mode (meccha -p), which hands "/name" to the model as it stands;
// only the terminal turns it into the skill. So a skill is asked for in words:
// the model opens it by that name with its Skill tool. Prompt commands from
// .meccha/commands cannot be opened that way and are not offered.
import { skillCall, slashCall } from './words.js';

const FRESH = 30e3;
const known = new Map(); // folder -> { items, at, loading }

/** The skills of a folder: { ok, items, error }. Read once, then again when old. */
export function skillsOf(cwd) {
  const had = known.get(cwd) || {};
  if (had.loading) return had.items ? Promise.resolve({ ok: true, items: had.items }) : had.loading;
  if (had.items && Date.now() - had.at < FRESH) return Promise.resolve({ ok: true, items: had.items });
  const loading = (async () => {
    let res;
    try {
      res = await window.meccha.skillsList(cwd);
    } catch (err) {
      res = { ok: false, error: String((err && err.message) || err) };
    }
    const items = res && res.ok ? (res.items || []).filter((s) => s && s.name) : had.items;
    if (items) known.set(cwd, { items, at: Date.now() });
    else known.delete(cwd);
    return items ? { ok: true, items } : { ok: false, items: [], error: (res && res.error) || '' };
  })();
  known.set(cwd, { ...had, loading });
  return had.items ? Promise.resolve({ ok: true, items: had.items }) : loading;
}

/** What is sent for a message: "/name words" becomes a request for that skill. */
export async function withSkill(text, cwd) {
  if (!slashCall(text)) return text;
  const late = new Promise((resolve) => setTimeout(() => resolve({ items: [] }), 3000));
  const { items } = await Promise.race([skillsOf(cwd), late]);
  return skillCall(text, items);
}
