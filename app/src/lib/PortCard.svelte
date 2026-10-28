<script lang="ts">
  import { labels, speed, unsupported, visible } from './format';
  import PortCard from './PortCard.svelte';
  import { app, run } from './store.svelte';
  import type { ActionState, Port } from './types';

  let { port, showAll }: { port: Port; showAll: boolean } = $props();
  let open = $state(false);
  let name = $state('');
  let asking = $state<ActionState | null>(null);

  const status = $derived(app.snapshot?.status[port.id]);
  const device = $derived(port.device);
  const controls = $derived(status?.actions.filter((a) => !a.reason?.startsWith('unsupported:')) ?? []);
  const missing = $derived(unsupported(status?.actions ?? []));
  const title = $derived(
    status?.name ?? (port.disabled ? 'Disabled port' : device?.product || (device ? 'USB device' : 'Empty port'))
  );

  function toggle() {
    open = !open;
    name = status?.name ?? '';
  }

  function act(a: ActionState) {
    if (a.warning && asking?.action !== a.action) {
      asking = a;
      return;
    }
    asking = null;
    run('perform', { port: port.id, action: a.action, interface: null });
  }

  function rule(allow: boolean, byPort: boolean) {
    run('add_rule', {
      allow,
      vendorId: byPort ? '' : (device?.vendor_id ?? ''),
      productId: byPort ? '' : (device?.product_id ?? ''),
      serial: byPort ? '' : (device?.serial ?? ''),
      port: byPort ? port.id : ''
    });
  }

  const button =
    'rounded-md border border-slate-300 px-2.5 py-1 text-sm enabled:hover:bg-slate-100 disabled:opacity-40 dark:border-slate-700 dark:enabled:hover:bg-slate-800';
</script>

<li class="rounded-lg border border-slate-200 bg-white dark:border-slate-800 dark:bg-slate-900">
  <button class="flex w-full flex-wrap items-center gap-x-3 gap-y-1 p-3 text-left" aria-expanded={open} onclick={toggle}>
    <span class="size-2.5 shrink-0 rounded-full {port.disabled || device?.authorized === false ? 'bg-red-500' : device ? 'bg-teal-500' : 'bg-slate-300 dark:bg-slate-700'}"></span>
    <span class="font-medium">{title}</span>
    {#if device}
      <span class="text-sm text-slate-500">
        {device.class} · {speed(device.speed_mbps)} · up to {device.max_power_ma} mA · {device.vendor_id}:{device.product_id}
      </span>
    {/if}
    <span class="ml-auto flex gap-1.5 text-xs">
      {#if device?.authorized === false}<span class="rounded bg-red-100 px-1.5 py-0.5 text-red-800 dark:bg-red-950 dark:text-red-200">deauthorized</span>{/if}
      {#if status?.lock}<span class="rounded bg-amber-100 px-1.5 py-0.5 text-amber-900 dark:bg-amber-950 dark:text-amber-200">locked: {status.lock}</span>{/if}
      {#if port.connect_type === 'hardwired'}<span class="rounded bg-slate-100 px-1.5 py-0.5 dark:bg-slate-800">internal</span>{/if}
    </span>
  </button>

  {#if open}
    <div class="space-y-3 border-t border-slate-200 p-3 text-sm dark:border-slate-800">
      <dl class="grid grid-cols-[max-content_1fr] gap-x-4 gap-y-0.5 break-all">
        <dt class="text-slate-500">Port</dt><dd>{port.id}</dd>
        {#if device}
          <dt class="text-slate-500">Vendor</dt><dd>{device.manufacturer || 'unknown'}</dd>
          <dt class="text-slate-500">Serial</dt><dd>{device.serial || 'none'}</dd>
          <dt class="text-slate-500">Declared power</dt><dd>{device.max_power_ma} mA maximum (not measured)</dd>
          <dt class="text-slate-500">Autosuspend</dt><dd>{device.autosuspend === 'auto' ? 'allowed' : 'off'} ({device.runtime_status || 'unknown'})</dd>
          <dt class="text-slate-500">Drivers</dt><dd>{device.interfaces.map((i) => i.driver ?? 'none').join(', ') || 'none'}</dd>
          {#if device.net_interfaces.length}<dt class="text-slate-500">Network</dt><dd>{device.net_interfaces.join(', ')}</dd>{/if}
          {#if device.block_devices.length}<dt class="text-slate-500">Storage</dt><dd>{device.block_devices.map((b) => `${b.name} ${b.mounts.join(' ')}`).join(', ')}</dd>{/if}
        {/if}
      </dl>

      <div class="flex flex-wrap gap-1.5">
        {#each controls as a (a.action)}
          <button class={button} disabled={!a.available} title={a.reason ?? ''} onclick={() => act(a)}>{labels[a.action]}</button>
        {/each}
      </div>
      {#if asking}
        <p class="rounded-md bg-amber-100 p-2 text-amber-900 dark:bg-amber-950 dark:text-amber-200" role="alert">
          {asking.warning}
          <button class="ml-2 font-semibold underline" onclick={() => asking && act(asking)}>{labels[asking.action]} anyway</button>
          <button class="ml-2 underline" onclick={() => (asking = null)}>Cancel</button>
        </p>
      {/if}
      {#each [...new Set(controls.filter((a) => !a.available).map((a) => a.reason))].filter((r) => r?.startsWith('locked') || r?.startsWith('firmware') || r === 'empty internal port') as reason (reason)}
        <p class="text-amber-700 dark:text-amber-300">Some controls are off, {reason}.</p>
      {/each}
      {#each missing as [why, names] (why)}
        <p class="text-slate-500"><strong>Unsupported on this hardware:</strong> {names.join(', ')} ({why}).</p>
      {/each}

      <form class="flex flex-wrap gap-1.5" onsubmit={(e) => { e.preventDefault(); run('set_name', { port: port.id, name }); }}>
        <input class="rounded-md border border-slate-300 bg-transparent px-2 py-1 dark:border-slate-700" bind:value={name} maxlength="64" placeholder="Port name" aria-label="Port name" />
        <button class={button}>Save name</button>
        {#if device}
          <button type="button" class={button} onclick={() => rule(true, false)}>Always allow device</button>
          <button type="button" class={button} onclick={() => rule(false, false)}>Always block device</button>
        {/if}
        <button type="button" class={button} onclick={() => rule(false, true)}>Block this port</button>
      </form>
    </div>
  {/if}

  {#if device?.ports.length}
    <ul class="space-y-2 pr-2 pb-2 pl-6">
      {#each device.ports.filter((p) => visible(p, showAll)) as child (child.id)}
        <PortCard port={child} {showAll} />
      {/each}
    </ul>
  {/if}
</li>
