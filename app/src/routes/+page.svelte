<script lang="ts">
  import { onMount } from 'svelte';
  import '../app.css';
  import { visible } from '#lib/format.ts';
  import PortCard from '#lib/PortCard.svelte';
  import { app, run, start } from '#lib/store.svelte.ts';

  let tab = $state<'ports' | 'rules' | 'history'>('ports');
  let showAll = $state(false);
  const snapshot = $derived(app.snapshot);
  const button =
    'rounded-md border border-slate-300 px-3 py-1 text-sm hover:bg-slate-100 dark:border-slate-700 dark:hover:bg-slate-800';

  onMount(start);
</script>

<main class="mx-auto max-w-4xl space-y-3 p-4">
  <header class="flex flex-wrap items-center gap-2">
    <h1 class="mr-auto text-xl font-semibold">PortDeck</h1>
    {#each ['ports', 'rules', 'history'] as const as t (t)}
      <button class="{button} capitalize {tab === t ? 'bg-teal-700 text-white hover:bg-teal-700 dark:hover:bg-teal-700' : ''}" onclick={() => (tab = t)}>{t}</button>
    {/each}
    <button class={button} onclick={() => run('recover')}>Re-enable everything</button>
  </header>

  {#each snapshot?.pending ?? [] as p (p.id)}
    <div class="sticky top-2 z-10 flex flex-wrap items-center gap-2 rounded-lg bg-amber-200 p-3 text-amber-950 shadow" role="alertdialog" aria-label="Confirm change">
      <span class="mr-auto">Keep “{p.description}”? Reverting in <strong>{p.seconds_left} s</strong>.</span>
      <button class="rounded-md bg-amber-950 px-3 py-1 text-amber-50" onclick={() => run('confirm', { id: p.id })}>Keep</button>
      <button class="rounded-md border border-amber-950 px-3 py-1" onclick={() => run('revert', { id: p.id })}>Revert now</button>
    </div>
  {/each}

  {#if app.error}
    <p class="rounded-lg bg-red-100 p-3 text-red-900 dark:bg-red-950 dark:text-red-100" role="alert">
      {app.error}
      <button class="ml-2 underline" onclick={() => (app.error = '')}>Dismiss</button>
    </p>
  {/if}

  {#if !snapshot}
    <p class="p-6 text-center text-slate-500">{app.offline || 'Connecting…'}</p>
  {:else if tab === 'ports'}
    <label class="flex items-center gap-2 text-sm"><input type="checkbox" bind:checked={showAll} /> Show unused and empty internal ports</label>
    <ul class="space-y-2">
      {#each snapshot.hardware.ports.filter((p) => visible(p, showAll)) as port (port.id)}
        <PortCard {port} {showAll} />
      {/each}
    </ul>
    <section class="text-sm text-slate-500">
      <h2 class="font-medium">Always locked</h2>
      <ul><li>USB root hubs</li>{#each snapshot.hardware.inputs.filter((i) => i.builtin) as i, n (n)}<li>{i.name}</li>{/each}</ul>
    </section>
  {:else if tab === 'rules'}
    <label class="flex items-center gap-2">
      <input type="checkbox" checked={snapshot.block_unknown} onchange={(e) => run('set_block_unknown', { on: e.currentTarget.checked })} />
      Block unknown devices (everything attached now is allowed first)
    </label>
    {#if snapshot.paused}
      <p class="rounded-lg bg-amber-100 p-3 text-amber-900 dark:bg-amber-950 dark:text-amber-200">
        Rules are paused after recovery. <button class="underline" onclick={() => run('resume_rules')}>Resume rules</button>
      </p>
    {/if}
    {#if !snapshot.rules.length}<p class="text-slate-500">No rules yet. Add them from a port.</p>{/if}
    <ul class="space-y-2">
      {#each snapshot.rules as r (r.id)}
        <li class="flex items-center gap-3 rounded-lg border border-slate-200 bg-white p-3 dark:border-slate-800 dark:bg-slate-900">
          <strong class={r.allow ? 'text-teal-600' : 'text-red-600'}>{r.allow ? 'Allow' : 'Block'}</strong>
          <span class="mr-auto break-all">{r.matcher.type} · {r.label}</span>
          <button class={button} onclick={() => run('remove_rule', { id: r.id })}>Remove</button>
        </li>
      {/each}
    </ul>
  {:else}
    {#if !app.history.length}<p class="text-slate-500">No events yet.</p>{/if}
    <ul class="divide-y divide-slate-200 text-sm dark:divide-slate-800">
      {#each [...app.history].reverse() as e, n (n)}
        <li class="flex gap-3 py-1.5">
          <time class="shrink-0 text-slate-500">{new Date(e.time * 1000).toLocaleString()}</time>
          <span>{e.message}</span>
        </li>
      {/each}
    </ul>
  {/if}
</main>
