<script lang="ts" generics="S extends string">
  import { flip } from '$lib/flip';
  import Icon from './Icon.svelte';
  import LibraryFilter from './LibraryFilter.svelte';
  import MorphTip from './MorphTip.svelte';
  import { TipGroup } from '$lib/morph-tip.svelte';
  import { hoverPill, pill } from '$lib/pill';
  import type { Clip, LibraryFilter as Filter } from '$lib/clips';
  import { clipView, setClipView } from '$lib/library.svelte';
  import { t } from '$lib/i18n.svelte';

  let {
    clips,
    query = $bindable(''),
    filters = $bindable([]),
    sort = $bindable(),
    sorts,
    onfilteropen
  }: {
    clips: Clip[];
    query?: string;
    filters?: Filter[];
    sort: S;
    sorts: { value: S; label: string }[];
    onfilteropen?: () => Promise<unknown>;
  } = $props();

  const viewTips = new TipGroup('bottom');

  let sortOpen = $state(false);
  let sortEl = $state<HTMLElement | null>(null);
  let searchEl = $state<HTMLInputElement | null>(null);
  let searchFocused = $state(false);

  const current = $derived(sorts.find((o) => o.value === sort) ?? sorts[0]);

  export function focusSearch() {
    searchEl?.focus();
    searchEl?.select();
  }

  $effect(() => {
    if (!sortOpen) return;
    const onDown = (e: MouseEvent) => {
      if (sortEl && !sortEl.contains(e.target as Node)) sortOpen = false;
    };
    window.addEventListener('mousedown', onDown, true);
    return () => window.removeEventListener('mousedown', onDown, true);
  });
</script>

<div class="bar">
  <label class="search" class:open={searchFocused || query}>
    <Icon name="search" size={16} />
    <input
      aria-label={t('clips.search')}
      placeholder={t('clips.search')}
      bind:this={searchEl}
      bind:value={query}
      onfocus={() => (searchFocused = true)}
      onblur={() => (searchFocused = false)}
      onkeydown={(e) => e.key === 'Escape' && searchEl?.blur()}
    />
  </label>
  <LibraryFilter {clips} bind:selected={filters} onopen={onfilteropen} />
  <div class="sort-dd" class:open={sortOpen} bind:this={sortEl}>
    <button class="ctrl" onclick={() => (sortOpen = !sortOpen)}>
      <Icon name="sort" size={14} />
      {t(current.label)}
      <Icon name="chevron-down" size={13} sw={2} />
    </button>
    {#if sortOpen}
      <div class="sort-menu" use:flip use:hoverPill={{ selector: '.sort-item', axis: 'y' }}>
        {#each sorts as o (o.value)}
          <button
            class="sort-item"
            class:on={sort === o.value}
            onclick={() => {
              sort = o.value;
              sortOpen = false;
            }}
          >
            {t(o.label)}
          </button>
        {/each}
      </div>
    {/if}
  </div>
  <div class="view" role="radiogroup" aria-label={t('clips.view')} use:pill={{ key: clipView.mode }}>
    <button
      role="radio"
      aria-checked={clipView.mode === 'cards'}
      aria-label={t('clips.viewCards')}
      use:viewTips.trigger={t('clips.viewCards')}
      class:on={clipView.mode === 'cards'}
      onclick={() => setClipView('cards')}
    >
      <Icon name="view-cards" size={16} />
    </button>
    <button
      role="radio"
      aria-checked={clipView.mode === 'list'}
      aria-label={t('clips.viewList')}
      use:viewTips.trigger={t('clips.viewList')}
      class:on={clipView.mode === 'list'}
      onclick={() => setClipView('list')}
    >
      <Icon name="view-list" size={16} />
    </button>
  </div>
</div>
<MorphTip group={viewTips} />

<style>
  .bar {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .search {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 0 9px;
    height: 36px;
    width: 36px;
    overflow: hidden;
    cursor: pointer;
    color: var(--text-1);
    background: var(--surface);
    border: 1px solid var(--line);
    border-radius: var(--r-md);
    transition: width 0.22s cubic-bezier(0.2, 0.8, 0.2, 1), border-color 0.15s ease, color 0.15s ease;
  }
  .search :global(svg) {
    flex-shrink: 0;
  }
  .search:hover {
    color: var(--text-0);
    border-color: var(--line-strong);
  }
  .search.open {
    width: 220px;
    cursor: text;
  }
  .search:focus-within {
    border-color: var(--line-strong);
  }
  .search input {
    flex: 1;
    min-width: 0;
    background: none;
    border: none;
    outline: none;
    font-size: var(--fs-13);
    color: var(--text-0);
  }
  .search input::placeholder {
    color: var(--text-3);
  }
  .ctrl {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    height: 36px;
    padding: 0 12px;
    font-size: var(--fs-13);
    color: var(--text-1);
    background: var(--surface);
    border: 1px solid var(--line);
    border-radius: var(--r-md);
    transition: color 0.15s ease, border-color 0.15s ease;
  }
  .ctrl:hover {
    color: var(--text-0);
    border-color: var(--line-strong);
  }
  .sort-dd {
    position: relative;
  }
  .sort-dd.open .ctrl {
    border-color: var(--line-strong);
    color: var(--text-0);
  }
  .sort-dd .ctrl > :global(svg:last-child) {
    transition: transform 0.2s ease;
  }
  .sort-dd.open .ctrl > :global(svg:last-child) {
    transform: rotate(180deg);
  }
  .sort-menu {
    position: absolute;
    top: calc(100% + 6px);
    right: 0;
    min-width: 150px;
    display: flex;
    flex-direction: column;
    gap: 1px;
    padding: 5px;
    background: var(--surface);
    border: 1px solid var(--line-strong);
    border-radius: var(--r-xl);
    box-shadow: var(--shadow-pop);
    z-index: 70;
  }
  .sort-item {
    padding: 7px 10px;
    font-size: var(--fs-13);
    text-align: left;
    white-space: nowrap;
    color: var(--text-1);
    border-radius: var(--r-md);
    transition: background 0.13s ease, color 0.13s ease;
  }
  .sort-item:hover {
    color: var(--text-0);
  }
  .sort-menu > :global(.slide-pill) {
    background: var(--bg-3);
    border-radius: var(--r-md);
  }
  .sort-item.on {
    color: var(--text-0);
    font-weight: 500;
  }
  .view {
    display: flex;
    height: 36px;
    padding: 3px;
    gap: 2px;
    background: var(--surface);
    border: 1px solid var(--line);
    border-radius: var(--r-md);
  }
  .view button {
    position: relative;
    width: 30px;
    display: grid;
    place-items: center;
    color: var(--text-3);
    border-radius: var(--r-sm);
    transition: color 0.14s ease, background 0.14s ease;
  }
  .view button:hover {
    color: var(--text-0);
  }
  .view button.on {
    color: var(--text-0);
  }
  .view > :global(.slide-pill) {
    background: var(--bg-3);
    border-radius: var(--r-sm);
  }
</style>
