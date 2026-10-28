import { describe, expect, test } from 'bun:test';
import { speed, unsupported, visible } from './format';
import type { Port } from './types';

const port = (connect_type: Port['connect_type']): Port => ({
  id: 'x', connect_type, disabled: false, power_switching: false, device: null
});

describe('format', () => {
  test('hides empty internal and unused ports', () => {
    expect(visible(port('hotplug'), false)).toBe(true);
    expect(visible(port('not_used'), false)).toBe(false);
    expect(visible(port('hardwired'), true)).toBe(true);
  });
  test('formats speeds', () => {
    expect(speed('12')).toBe('12 Mb/s');
    expect(speed('10000')).toBe('10 Gb/s');
    expect(speed('')).toBe('');
  });
  test('groups unsupported controls by reason', () => {
    const a = (action: string, reason: string) => ({ action, reason, available: false, warning: null });
    expect(unsupported([a('power_off', 'unsupported: no switching'), a('power_on', 'unsupported: no switching'), a('eject', 'not a storage device')]))
      .toEqual([['no switching', ['Power off', 'Power on']]]);
  });
});
