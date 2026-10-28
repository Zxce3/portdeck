import type { ActionState, Port } from './types';

export const labels: Record<string, string> = {
  disable: 'Disable', enable: 'Enable', power_off: 'Power off', power_on: 'Power on',
  power_cycle: 'Power cycle', deauthorize: 'Deauthorize', authorize: 'Authorize', reset: 'Reset',
  unbind: 'Unbind driver', bind: 'Bind driver', autosuspend_allow: 'Allow autosuspend',
  autosuspend_block: 'Block autosuspend', eject: 'Safe eject'
};

/** Empty sockets that cannot be used are hidden unless asked for. */
export function visible(port: Port, showAll: boolean): boolean {
  return showAll || port.device !== null || port.disabled || port.connect_type === 'hotplug';
}

export function speed(mbps: string): string {
  const n = Number(mbps);
  if (!n) return '';
  return n >= 1000 ? `${n / 1000} Gb/s` : `${n} Mb/s`;
}

/** Controls this hardware can never offer, grouped by reason. */
export function unsupported(actions: ActionState[]): [string, string[]][] {
  const groups = new Map<string, string[]>();
  for (const a of actions) {
    if (!a.reason?.startsWith('unsupported:')) continue;
    const why = a.reason.slice('unsupported:'.length).trim();
    groups.set(why, [...(groups.get(why) ?? []), labels[a.action] ?? a.action]);
  }
  return [...groups];
}
