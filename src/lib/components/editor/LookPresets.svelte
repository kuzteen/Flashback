<script lang="ts">
  import Icon from '../Icon.svelte';
  import LookPresetIcon from './LookPresetIcon.svelte';
  import { confirmDeleteLookPreset } from '$lib/confirm.svelte';
  import { t } from '$lib/i18n.svelte';
  import type { Look } from '$lib/look';
  import {
    DEFAULT_PRESET_ICON,
    PRESET_ICONS,
    PRESET_NAME_MAX,
    fittingPresetCount,
    nextPresetName,
    sameLook,
    type LookPreset,
    type PresetIcon,
  } from '$lib/look-presets';
  import {
    deleteSavedLookPreset,
    lookPresets,
    renameSavedLookPreset,
    saveCurrentLookPreset,
  } from '$lib/look-presets.svelte';
  import { flip } from '$lib/flip';

  let { look, onapply }: { look: Look; onapply: (look: Look) => void } = $props();

  let listOpen = $state(false);
  let saving = $state(false);
  let renaming = $state<string | null>(null);
  let draft = $state('');
  let icon = $state<PresetIcon>(DEFAULT_PRESET_ICON);
  let nameError = $state(false);
  let rowEl = $state<HTMLDivElement | null>(null);
  let rowW = $state(0);
  let root = $state<HTMLDivElement | null>(null);

  const presets = $derived(lookPresets.list);
  const active = $derived(presets.find((p) => sameLook(look, p.look)) ?? null);
  const fit = $derived(fittingPresetCount(rowW));
  const shown = $derived(presets.slice(0, fit));

  $effect(() => {
    const el = rowEl;
    if (!el) return;
    const ro = new ResizeObserver(() => {
      rowW = el.clientWidth;
    });
    ro.observe(el);
    rowW = el.clientWidth;
    return () => ro.disconnect();
  });

  $effect(() => {
    if (!listOpen) return;
    const onDown = (e: MouseEvent) => {
      if (root && !root.contains(e.target as Node)) listOpen = false;
    };
    window.addEventListener('mousedown', onDown, true);
    return () => window.removeEventListener('mousedown', onDown, true);
  });

  function focusSelect(node: HTMLInputElement) {
    node.focus();
    node.select();
  }

  // El panel lateral recorta con clip-path, así que un fixed dentro de él no cubre la ventana.
  function portal(node: HTMLElement) {
    document.body.appendChild(node);
    return {
      destroy() {
        node.remove();
      },
    };
  }

  export function openSave() {
    listOpen = false;
    renaming = null;
    saving = true;
    nameError = false;
    icon = DEFAULT_PRESET_ICON;
    draft = nextPresetName(presets, (n) => t('ed.lookPresetDefault', { n }));
  }

  function startRename(p: LookPreset) {
    renaming = p.id;
    nameError = false;
    draft = p.name;
  }

  function cancelName() {
    saving = false;
    renaming = null;
    nameError = false;
    draft = '';
  }

  function commitSave() {
    if (!saveCurrentLookPreset(draft, look, icon)) {
      nameError = true;
      return;
    }
    cancelName();
  }

  function commitRename() {
    if (!renaming || !renameSavedLookPreset(renaming, draft)) {
      nameError = true;
      return;
    }
    renaming = null;
    nameError = false;
    draft = '';
  }

  function onNameKey(e: KeyboardEvent, mode: 'save' | 'rename') {
    if (e.key === 'Enter') {
      e.preventDefault();
      if (mode === 'save') commitSave();
      else commitRename();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      cancelName();
    }
  }

  function apply(p: LookPreset) {
    listOpen = false;
    if (!sameLook(look, p.look)) onapply({ ...p.look });
  }

  async function remove(id: string, name: string) {
    if (await confirmDeleteLookPreset(name)) deleteSavedLookPreset(id);
  }

  function onWinKey(e: KeyboardEvent) {
    if (e.key !== 'Escape') return;
    if (saving) {
      e.preventDefault();
      e.stopImmediatePropagation();
      cancelName();
    } else if (listOpen) {
      e.preventDefault();
      e.stopImmediatePropagation();
      listOpen = false;
    }
  }
</script>

<svelte:window onkeydown={onWinKey} />

{#if presets.length > 0}
  <div class="presets" bind:this={root}>
    <h4 class="label">
      {t('ed.lookPresets')}{#if active}<span class="dot"> · </span><span class="who">{active.name}</span>{/if}
    </h4>

    <div class="row" bind:this={rowEl}>
      <div class="icons">
        {#each shown as p (p.id)}
          <button
            class="tile"
            class:on={active?.id === p.id}
            aria-label={p.name}
            aria-pressed={active?.id === p.id}
            onclick={() => apply(p)}
          >
            <LookPresetIcon name={p.icon} size={16} />
          </button>
        {/each}
      </div>
      <button
        class="tile more"
        class:open={listOpen}
        aria-haspopup="listbox"
        aria-expanded={listOpen}
        aria-label={t('ed.lookPresetList')}
        onclick={() => (listOpen = !listOpen)}
      >
        <LookPresetIcon name="chevron-down" size={16} />
      </button>
    </div>

    {#if listOpen}
      <div class="menu" role="listbox" aria-label={t('ed.lookPresets')} use:flip>
        {#each presets as p (p.id)}
          <div class="item" class:on={active?.id === p.id}>
            {#if renaming === p.id}
              <input
                use:focusSelect
                bind:value={draft}
                maxlength={PRESET_NAME_MAX}
                aria-label={t('ed.lookPresetName')}
                aria-invalid={nameError}
                onkeydown={(e) => onNameKey(e, 'rename')}
              />
              <button class="ok" onclick={commitRename}>{t('ed.lookPresetKeep')}</button>
            {:else}
              <button class="pick" role="option" aria-selected={active?.id === p.id} onclick={() => apply(p)}>
                <LookPresetIcon name={p.icon} size={16} />
                <span class="nm">{p.name}</span>
                {#if active?.id === p.id}<LookPresetIcon name="check" size={15} />{/if}
              </button>
              <span class="acts">
                <button class="icon" aria-label={t('ed.lookPresetRename')} onclick={() => startRename(p)}>
                  <Icon name="rename" size={14} />
                </button>
                <button class="icon danger" aria-label={t('ed.lookPresetDelete')} onclick={() => remove(p.id, p.name)}>
                  <Icon name="trash" size={14} sw={2} />
                </button>
              </span>
            {/if}
          </div>
        {/each}
      </div>
    {/if}
  </div>
{/if}

{#if saving}
  <div
    class="scrim"
    use:portal
    role="presentation"
    onclick={(e) => {
      if (e.target === e.currentTarget) cancelName();
    }}
  >
    <div class="card" role="dialog" aria-modal="true" aria-label={t('ed.lookPresetSave')}>
      <h3 class="dlg">{t('ed.lookPresetSave')}</h3>
      <label class="field">
        <span>{t('ed.lookPresetNameShort')}</span>
        <input
          use:focusSelect
          bind:value={draft}
          maxlength={PRESET_NAME_MAX}
          aria-invalid={nameError}
          onkeydown={(e) => onNameKey(e, 'save')}
        />
      </label>
      <div class="field">
        <span>{t('ed.lookPresetIcon')}</span>
        <div class="grid" role="listbox" aria-label={t('ed.lookPresetIcon')}>
          {#each PRESET_ICONS as ic (ic)}
            <button
              class="tile"
              class:on={icon === ic}
              role="option"
              aria-selected={icon === ic}
              aria-label={t(`ed.lookIcon.${ic}`)}
              onclick={() => (icon = ic)}
            >
              <LookPresetIcon name={ic} size={16} />
            </button>
          {/each}
        </div>
      </div>
      <div class="dlg-acts">
        <button class="ghost" onclick={cancelName}>{t('confirm.cancel')}</button>
        <button class="primary" onclick={commitSave}>{t('ed.lookPresetKeep')}</button>
      </div>
    </div>
  </div>
{/if}

<style>
  .presets {
    position: relative;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .label {
    font-size: 11px;
    font-weight: 600;
    letter-spacing: 0.08em;
    text-transform: uppercase;
    color: var(--text-2);
  }
  .who {
    color: var(--text-1);
    letter-spacing: 0.04em;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .icons {
    display: flex;
    flex: 1;
    min-width: 0;
    gap: 6px;
  }
  .tile {
    display: grid;
    place-items: center;
    width: 34px;
    height: 34px;
    flex: none;
    color: var(--text-1);
    background: var(--surface);
    border: 1px solid var(--line);
    border-radius: var(--r-sm);
    transition: color 0.14s ease, background 0.14s ease, border-color 0.14s ease;
  }
  .tile:hover:not(:disabled) {
    color: var(--text-0);
    background: var(--bg-hover);
  }
  .tile.on {
    color: var(--text-0);
    border-color: var(--accent);
  }
  .tile:disabled {
    opacity: 0.35;
    cursor: default;
  }
  .more {
    margin-left: auto;
  }
  .more.open {
    color: var(--text-0);
    border-color: var(--line-strong);
  }
  .menu {
    position: absolute;
    top: calc(100% + 6px);
    left: 0;
    right: 0;
    z-index: 6;
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 5px;
    background: var(--surface);
    border: 1px solid var(--line-strong);
    border-radius: var(--r-md);
    box-shadow: var(--shadow-pop);
  }
  .item {
    display: flex;
    align-items: center;
    gap: 4px;
    min-height: 32px;
    border-radius: 6px;
  }
  .item.on {
    background: var(--bg-3);
  }
  .pick {
    display: flex;
    flex: 1;
    align-items: center;
    gap: 8px;
    min-width: 0;
    height: 32px;
    padding: 0 8px;
    color: var(--text-1);
    text-align: left;
  }
  .item:hover .pick,
  .item.on .pick {
    color: var(--text-0);
  }
  .nm {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    font-size: 12.5px;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .acts {
    display: flex;
    flex: none;
    opacity: 0;
  }
  .item:hover .acts,
  .item:focus-within .acts {
    opacity: 1;
  }
  .icon {
    display: grid;
    place-items: center;
    width: 26px;
    height: 26px;
    color: var(--text-2);
    border-radius: 4px;
  }
  .icon:hover {
    color: var(--text-0);
    background: var(--bg-hover);
  }
  .icon.danger:hover {
    color: var(--rec);
    background: color-mix(in srgb, var(--rec) 12%, transparent);
  }
  .item input {
    flex: 1;
    min-width: 0;
    height: 28px;
    margin-left: 6px;
    padding: 0 8px;
    font-size: 12.5px;
    color: var(--text-0);
    background: var(--bg-0);
    border: 1px solid var(--line);
    border-radius: var(--r-sm);
    outline: none;
  }
  .ok {
    flex: none;
    padding: 0 8px;
    font-size: 12px;
    color: var(--text-2);
  }
  .ok:hover {
    color: var(--text-0);
  }
  .scrim {
    position: fixed;
    inset: 0;
    z-index: 240;
    display: grid;
    place-items: center;
    padding: 20px;
    background: var(--scrim);
  }
  .card {
    width: min(320px, calc(100vw - 40px));
    padding: 14px 14px 12px;
    background: var(--bg-1);
    border: 1px solid var(--line-strong);
    border-radius: var(--r-md);
    box-shadow: var(--shadow-dialog);
  }
  .dlg {
    margin-bottom: 12px;
    font-size: 14px;
    font-weight: 600;
    color: var(--text-0);
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin-bottom: 12px;
  }
  .field span {
    font-size: 12px;
    color: var(--text-2);
  }
  .field input {
    height: 34px;
    padding: 0 10px;
    font-size: 13px;
    color: var(--text-0);
    background: var(--bg-0);
    border: 1px solid var(--line);
    border-radius: var(--r-sm);
    outline: none;
  }
  .field input:focus {
    border-color: var(--text-3);
  }
  .field input[aria-invalid='true'] {
    border-color: var(--rec);
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(6, 1fr);
    gap: 6px;
  }
  .grid .tile {
    width: 100%;
    height: 32px;
  }
  .dlg-acts {
    display: flex;
    gap: 8px;
  }
  .ghost,
  .primary {
    flex: 1;
    height: 34px;
    font-size: 13px;
    border-radius: var(--r-sm);
  }
  .ghost {
    color: var(--text-1);
    border: 1px solid var(--line-strong);
  }
  .ghost:hover {
    color: var(--text-0);
    background: var(--bg-hover);
  }
  .primary {
    color: var(--on-bright);
    background: var(--bright);
  }
  .primary:hover {
    background: var(--accent-soft);
  }
</style>
