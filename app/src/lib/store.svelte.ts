import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import type { HistoryEvent, Snapshot } from './types';

export const app = $state({
  snapshot: null as Snapshot | null,
  history: [] as HistoryEvent[],
  error: '',
  offline: ''
});

export async function refresh() {
  try {
    app.snapshot = await invoke<Snapshot>('get_state');
    app.history = await invoke<HistoryEvent[]>('get_history');
    app.offline = '';
  } catch (e) {
    app.snapshot = null;
    app.offline = String(e);
  }
}

/** Run a daemon command, surface its error, then reload. */
export async function run(command: string, args: Record<string, unknown> = {}) {
  app.error = '';
  try {
    await invoke(command, args);
  } catch (e) {
    app.error = String(e);
  }
  await refresh();
}

export function start() {
  refresh();
  const unlisten = listen('state-changed', refresh);
  // Keeps the countdown moving and notices a restarted daemon.
  let ticks = 0;
  const timer = setInterval(() => {
    // A stopped daemon sends no signal, so poll slowly as well.
    if (++ticks % 5 === 0 || app.offline || app.snapshot?.pending.length) refresh();
  }, 1000);
  return () => {
    clearInterval(timer);
    unlisten.then((f) => f());
  };
}
