// window.__meccha: what the playtest (npm run playtest) and the screenshot
// scenes (npm run shots) use to act like a person and to look at the result.
import * as store from './state.js';
import * as engine from './chat/engine.js';
import * as sessions from './sessions.js';
import * as updates from './updates.js';
import * as notify from './notify.js';
import { voice } from './voice.js';
import { emit } from './bus.js';
import { runAction, allActions } from './actions.js';
import { openMemory } from './memory.js';
import { showMenu, closeMenu } from './ui/menu.js';
import { toast } from './ui/toast.js';

export function installTestHooks() {
  const messages = () => (store.currentChat() || { messages: [] }).messages;
  const blocks = (type) => messages().flatMap((m) => (m.role === 'assistant' ? m.blocks.filter((b) => b.type === type) : []));
  window.__meccha = {
    ...store,
    engine,
    sessions,
    updates,
    notify,
    voice,
    emit,
    runAction,
    actionIds: () => allActions().map((a) => a.id),
    showMenu,
    closeMenu,
    toast,
    openMemory,
    idle: () => engine.runningChats().length === 0,
    replyText: () => blocks('text').map((b) => b.text).join('\n'),
    toolResultText: () => blocks('tool').map((b) => b.result).join('\n'),
  };
}
