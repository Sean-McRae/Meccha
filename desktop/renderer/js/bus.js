// Events between the parts of the window. A part never reaches into another
// part's DOM: it changes the state (state.js) and says so here. The events
// and who sends them are listed in ../../ARCHITECTURE.md.
const handlers = new Map();

export function on(name, fn) {
  if (!handlers.has(name)) handlers.set(name, new Set());
  handlers.get(name).add(fn);
  return () => handlers.get(name).delete(fn);
}

export function emit(name, payload) {
  for (const fn of handlers.get(name) || []) {
    try {
      fn(payload);
    } catch (err) {
      console.error(`${name} handler failed`, err);
    }
  }
}
