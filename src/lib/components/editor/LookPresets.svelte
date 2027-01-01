<script lang="ts">
  import Icon from '../Icon.svelte';
  import { confirmDeleteLookPreset } from '$lib/confirm.svelte';
  import { t } from '$lib/i18n.svelte';
  import type { Look } from '$lib/look';
  import {
    nextPresetName,
    PRESET_NAME_MAX,
    sameLook,
  } from '$lib/look-presets';
  import {
    deleteSavedLookPreset,
    lookPresets,
    renameSavedLookPreset,
    saveCurrentLookPreset,
  } from '$lib/look-presets.svelte';

  let { look, onapply }: { look: Look; onapply: (look: Look) => void } = $props();

  let naming = $state(false);
  let renaming = $state<string | null>(null);
  let draft = $state('');
  let nameError = $state(false);

  const presets = $derived(lookPresets.list);

  function focusSelect(node: HTMLInputElement) {
    node.focus();
    node.select();
  }

  function startSave() {
    renaming = null;
    naming = true;
    nameError = false;
    draft = nextPresetName(presets, (n) => t('ed.lookPresetDefault', { n }));
  }

  function startRename(id: string, name: string) {
    naming = false;
    renaming = id;
    nameError = false;
    draft = name;
  }

  function cancelName() {
    naming = false;
    renaming = null;
    nameError = false;
    draft = '';
  }

  function commitName() {
    if (naming) {
      if (!saveCurrentLookPreset(draft, look)) {
        nameError = true;
        return;
      }
    } else if (renaming) {
      if (!renameSavedLookPreset(renaming, draft)) {
        nameError = true;
        return;
      }
    }
    cancelName();
  }

  function onNameKey(e: KeyboardEvent) {
    if (e.key === 'Enter') {
      e.preventDefault();
      commitName();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      cancelName();
    }
  }

  function apply(presetLook: Look) {
    if (!sameLook(look, presetLook)) onapply({ ...presetLook });
  }

  async function remove(id: string, name: string) {
    if (await confirmDeleteLookPreset(name)) deleteSavedLookPreset(id);
  }
</script>

<div class="presets">
  <div class="head">
    <h4 class="label">{t('ed.lookPresets')}</h4>
    {#if !naming}
      <button class="save" onclick={startSave}>{t('ed.lookPresetSave')}</button>
    {/if}
  </div>

  {#if naming}
    <div class="namer">
      <input
        use:focusSelect
        bind:value={draft}
        maxlength={PRESET_NAME_MAX}
        aria-label={t('ed.lookPresetName')}
        aria-invalid={nameError}
        onkeydown={onNameKey}
      />
      <button class="ok" onclick={commitName}>{t('ed.lookPresetKeep')}</button>
      <button class="cancel" onclick={cancelName}>{t('confirm.cancel')}</button>
    </div>
  {/if}

  {#if presets.length === 0 && !naming}
    <p class="empty">{t('ed.lookPresetEmpty')}</p>
  {:else if presets.length > 0}
    <ul class="list">
      {#each presets as p (p.id)}
        <li class="item" class:on={sameLook(look, p.look)}>
          {#if renaming === p.id}
            <input
              use:focusSelect
              bind:value={draft}
              maxlength={PRESET_NAME_MAX}
              aria-label={t('ed.lookPresetName')}
              aria-invalid={nameError}
              onkeydown={onNameKey}
            />
            <button class="ok" onclick={commitName}>{t('ed.lookPresetKeep')}</button>
            <button class="cancel" onclick={cancelName}>{t('confirm.cancel')}</button>
          {:else}
            <button class="apply" aria-pressed={sameLook(look, p.look)} onclick={() => apply(p.look)}>
              {p.name}
            </button>
            <span class="acts">
              <button
                class="icon"
                aria-label={t('ed.lookPresetRename')}
                onclick={() => startRename(p.id, p.name)}
              >
                <Icon name="rename" size={14} />
              </button>
              <button
                class="icon danger"
                aria-label={t('ed.lookPresetDelete')}
                onclick={() => remove(p.id, p.name)}
              >
                <Icon name="trash" size={14} sw={2} />
              </button>
            </span>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
</div>

<style>
  .presets {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .label {
    font-size: 11px;
    font-weight: 600;
    letter-spacing: 0.08em;
    text-transform: uppercase;
    color: var(--text-2);
  }
  .save {
    font-size: 12px;
    color: var(--text-2);
    transition: color 0.14s ease;
  }
  .save:hover {
    color: var(--text-0);
  }
  .empty {
    font-size: 12px;
    line-height: 1.45;
    color: var(--text-3);
  }
  .list {
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .item {
    display: flex;
    align-items: center;
    gap: 4px;
    min-height: 32px;
    padding: 0 4px 0 0;
    border: 1px solid var(--line);
    border-radius: var(--r-sm);
    background: var(--surface);
  }
  .item.on {
    border-color: var(--accent);
  }
  .apply {
    flex: 1;
    min-width: 0;
    height: 30px;
    padding: 0 10px;
    overflow: hidden;
    font-size: 12.5px;
    color: var(--text-1);
    text-align: left;
    text-overflow: ellipsis;
    white-space: nowrap;
    transition: color 0.14s ease;
  }
  .item:hover .apply,
  .item.on .apply {
    color: var(--text-0);
  }
  .acts {
    display: flex;
    flex: none;
    opacity: 0;
    transition: opacity 0.14s ease;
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
    transition: color 0.14s ease, background 0.14s ease;
  }
  .icon:hover {
    color: var(--text-0);
    background: var(--bg-hover);
  }
  .icon.danger:hover {
    color: var(--rec);
    background: color-mix(in srgb, var(--rec) 12%, transparent);
  }
  .namer,
  .item:has(input) {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .namer input,
  .item input {
    flex: 1;
    min-width: 0;
    height: 30px;
    padding: 0 8px;
    font-family: inherit;
    font-size: 12.5px;
    color: var(--text-0);
    background: var(--bg-0);
    border: 1px solid var(--line);
    border-radius: var(--r-sm);
    outline: none;
  }
  .namer input:focus,
  .item input:focus {
    border-color: var(--text-3);
  }
  .namer input[aria-invalid='true'],
  .item input[aria-invalid='true'] {
    border-color: var(--rec);
  }
  .ok,
  .cancel {
    flex: none;
    font-size: 12px;
    color: var(--text-2);
    transition: color 0.14s ease;
  }
  .ok:hover,
  .cancel:hover {
    color: var(--text-0);
  }
</style>
