<script lang="ts">
  import { flip } from '$lib/flip';
  import { untrack } from 'svelte';
  import Icon from '$lib/components/Icon.svelte';
  import SortableGrid from '$lib/components/SortableGrid.svelte';
  import ClipCard from '$lib/components/ClipCard.svelte';
  import ClipToolbar from '$lib/components/ClipToolbar.svelte';
  import PlaylistPicker from '$lib/components/PlaylistPicker.svelte';
  import { sortClips, clipMatchesFilters, displaySource, type LibraryFilter as Filter } from '$lib/clips';
  import { library, refreshLibrary, loadMoreLibrary, loadEntireLibrary, clipView } from '$lib/library.svelte';
  import { CLIP_PAGE_SIZE } from '$lib/library-paging';
  import { refreshPlaylists } from '$lib/playlists.svelte';
  import { clipOrder, editorState } from '$lib/editor-state.svelte';
  import { selected, clearSelection, selectAll, pruneSelection } from '$lib/selection.svelte';
  import { confirmState } from '$lib/confirm.svelte';
  import { hold, type HoldApi } from '$lib/hold';
  import { shareState } from '$lib/share.svelte';
  import { clipEdit, openClipEdit } from '$lib/clip-edit.svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { t } from '$lib/i18n.svelte';
  import { TOAST_IN, TOAST_OUT, toastSlide } from '$lib/toast-motion';
  import { hoverPill } from '$lib/pill';


  let query = $state('');
  let filters = $state<Filter[]>([]);
  let sort = $state<'newest' | 'oldest'>('newest');
  let visibleLimit = $state(CLIP_PAGE_SIZE);
  let browsingStarted = false;
  const needsFullLibrary = $derived(!!query.trim() || filters.length > 0);
  let toolbar = $state<ClipToolbar<'newest' | 'oldest'> | null>(null);
  const sorts = [
    { value: 'newest' as const, label: 'clips.newest' },
    { value: 'oldest' as const, label: 'clips.oldest' }
  ];

  function onKey(e: KeyboardEvent) {
    // Con un modal delante las teclas son suyas: Supr abriría una segunda confirmación encima de
    // la primera, y Escape cerraría los dos a la vez.
    if (editorState.clip || shareState.clip || confirmState.req || clipEdit.paths.length) return;
    const el = e.target as HTMLElement | null;
    const typing =
      !!el && (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.isContentEditable);
    const ctrl = e.ctrlKey && !e.shiftKey && !e.altKey && !e.metaKey;

    if (ctrl && e.key.toLowerCase() === 's') {
      e.preventDefault();
      toolbar?.focusSearch();
      return;
    }
    if (typing) return;
    if (ctrl && e.key.toLowerCase() === 'a') {
      e.preventDefault();
      selectAll();
      return;
    }
    if (selected.size === 0) return;
    if (e.key === 'Escape') {
      e.preventDefault();
      clearSelection();
    } else if (e.key === 'Delete') {
      e.preventDefault();
      if (!e.repeat) deleteHold?.press(e.shiftKey);
    }
  }

  function onKeyUp(e: KeyboardEvent) {
    if (e.key === 'Delete') deleteHold?.release();
  }

  $effect(() => {
    // La pertenencia a playlists se marca en el menú de cada tarjeta, así que el índice tiene
    // que estar cargado antes de abrirlo.
    refreshPlaylists();
  });

  $effect(() => {
    const all = needsFullLibrary;
    const oldest = sort === 'oldest';
    untrack(() => {
      if (all) loadEntireLibrary();
      else if (!browsingStarted || library.hasMore || library.loading || library.error) {
        refreshLibrary({ limit: CLIP_PAGE_SIZE, oldest });
      }
      browsingStarted = true;
    });
  });

  $effect(() => {
    query;
    filters;
    sort;
    visibleLimit = CLIP_PAGE_SIZE;
  });

  const filtered = $derived.by(() => {
    const q = query.trim().toLowerCase();
    return library.clips.filter((c) => {
      const matchesQuery =
        !q ||
        c.title.toLowerCase().includes(q) ||
        c.source.toLowerCase().includes(q) ||
        displaySource(c.source).toLowerCase().includes(q);
      return matchesQuery && clipMatchesFilters(c, filters);
    });
  });
  const sorted = $derived(sortClips(filtered, sort === 'oldest'));
  const displayed = $derived(sorted.slice(0, visibleLimit));
  const hasMore = $derived(displayed.length < sorted.length || library.hasMore);

  async function showMore() {
    if (library.loading) return;
    if (visibleLimit < sorted.length || await loadMoreLibrary()) visibleLimit += CLIP_PAGE_SIZE;
  }

  // Por pertenencia, no por tamaño: con un filtro activo la selección puede ser mayor que lo
  // visible sin contener un solo clip de la lista.
  const allSelected = $derived(displayed.length > 0 && displayed.every((c) => selected.has(c.id)));

  function toggleAll() {
    if (allSelected) clearSelection();
    else selectAll();
  }

  let deleting = $state(false);
  let plOpen = $state(false);
  let plEl = $state<HTMLElement | null>(null);
  const selectedPaths = $derived(library.clips.filter((c) => selected.has(c.id)).map((c) => c.path));

  $effect(() => {
    if (selected.size === 0) plOpen = false;
  });

  $effect(() => {
    if (!plOpen) return;
    const onDown = (e: MouseEvent) => {
      if (plEl && !plEl.contains(e.target as Node)) plOpen = false;
    };
    window.addEventListener('mousedown', onDown, true);
    return () => window.removeEventListener('mousedown', onDown, true);
  });

  // Supr mantiene el mismo botón que el ratón, así el teclado también pide mantener.
  let deleteHold: HoldApi | undefined;
  let deleteHint = $state(false);

  async function deleteSelected() {
    if (deleting || selected.size === 0) return;
    deleting = true;
    // Sobre la biblioteca completa, no sobre lo filtrado: si el usuario marca clips y luego
    // escribe en el buscador, el contador seguiría diciendo 5 pero solo se borrarían los
    // visibles.
    const paths = library.clips.filter((c) => selected.has(c.id)).map((c) => c.path);
    try {
      await invoke('delete_clips', { paths });
      clearSelection();
      await refreshLibrary();
    } catch (err) {
      console.error('delete_clips', err);
    } finally {
      deleting = false;
    }
  }

  // El editor navega anterior/siguiente por este mismo orden.
  $effect(() => {
    clipOrder.list = displayed;
  });

  // Contra la biblioteca entera, no contra lo filtrado: buscar no debe deshacer una selección.
  $effect(() => {
    const clips = library.clips;
    untrack(() => pruneSelection(clips));
  });
</script>

<svelte:window onkeydown={onKey} onkeyup={onKeyUp} />

<div class="clips">
  <header class="head">
    <div class="left">
      <h1>{t('clips.title')}</h1>
    </div>

    <ClipToolbar clips={library.clips} bind:query bind:filters bind:sort {sorts} onfilteropen={loadEntireLibrary} bind:this={toolbar} />
  </header>

  {#if library.loading && (!library.loaded || filtered.length === 0)}
    <div class="empty" role="status"><p>{t('clips.loading')}</p></div>
  {:else if library.clips.length === 0 && !library.error}
    <div class="empty">
      <Icon name="clips" size={50} sw={1.3} />
      <p>{t('clips.emptyNone')}</p>
      <span class="hint mono">{t('clips.emptyNoneHint')}</span>
    </div>
  {:else if filtered.length === 0 && !library.error}
    <div class="empty">
      <span class="logo-mark"></span>
      <p>{query ? t('clips.noResultsQuery', { query }) : t('clips.noResultsFilter')}</p>
    </div>
  {:else if displayed.length > 0}
    <!-- Remontar al cambiar de vista: la virtualización mide el alto de fila al montar, y con
         la rejilla viva se quedaría con el de la vista anterior. -->
    {#key clipView.mode}
      <SortableGrid items={displayed} key={(c) => c.id}>
        {#snippet children(clip)}<ClipCard {clip} playlistTag compact={clipView.mode === 'list'} />{/snippet}
      </SortableGrid>
    {/key}
  {/if}

  {#if library.error || hasMore}
    <div class="load-more" aria-live="polite">
      {#if library.error}<p>{t('clips.loadError')}</p>{/if}
      <button class="load-more-btn" disabled={library.loading} onclick={library.error ? () => refreshLibrary() : showMore}>
        {library.loading ? t('clips.loading') : library.error ? t('clips.retry') : t('clips.loadMore', { n: CLIP_PAGE_SIZE })}
        {#if !library.loading && !library.error}<Icon name="chevron-down" size={16} />{/if}
      </button>
    </div>
  {/if}
</div>

{#if selected.size > 0}
  <div
    class="selbar"
    use:hoverPill={{ selector: '.selbtn' }}
    role="toolbar"
    aria-label={t('sel.bar')}
    in:toastSlide={{ from: 1, duration: TOAST_IN }}
    out:toastSlide={{ from: 1, duration: TOAST_OUT }}
  >
    <button
      class="selall"
      class:all={allSelected}
      role="checkbox"
      aria-checked={allSelected ? 'true' : 'mixed'}
      aria-label={t('sel.all')}
      onclick={toggleAll}
    >
      <Icon name={allSelected ? 'check' : 'minus'} size={14} sw={2.8} />
    </button>
    <span class="selcount mono">{t('sel.count', { n: String(selected.size) })}</span>
    <button class="selbtn" onclick={() => openClipEdit(selectedPaths)}>
      <Icon name="rename" size={16} sw={2} />
      {t('sel.edit')}
    </button>
    <div class="pl-dd" bind:this={plEl}>
      <button class="selbtn" class:on={plOpen} onclick={() => (plOpen = !plOpen)}>
        <Icon name="folder-plus" size={16} />
        {t('pl.addTo')}
      </button>
      {#if plOpen}
        <div class="pl-menu" use:flip>
          <PlaylistPicker paths={selectedPaths} onclose={() => (plOpen = false)} />
        </div>
      {/if}
    </div>
    <button class="selbtn" onclick={clearSelection}>{t('sel.cancel')}</button>
    <button
      class="selbtn danger"
      data-tone="danger"
      disabled={deleting}
      use:hold={{ onconfirm: deleteSelected, onhint: (on) => (deleteHint = on), ref: (api) => (deleteHold = api) }}
    >
      <span class="hold-fill"></span>
      <Icon name="trash" size={16} sw={2} />
      {deleteHint ? t('hold.toDelete') : t('sel.delete')}
    </button>
  </div>
{/if}

<style>
  .clips {
    padding: 22px 26px 40px;
  }

  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 18px;
    margin-bottom: 26px;
    flex-wrap: wrap;
  }
  .load-more {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 12px;
    padding: 28px 0 16px;
    color: var(--text-2);
    font-size: var(--fs-13);
  }
  .load-more-btn {
    display: inline-flex;
    align-items: center;
    gap: 9px;
    padding: 10px 18px;
    border: 1px solid var(--line-strong);
    border-radius: var(--r-sm);
    background: var(--surface);
    color: var(--text-1);
  }
  .load-more-btn:hover:not(:disabled) {
    background: var(--bg-3);
    color: var(--text-0);
  }
  .load-more-btn:disabled { opacity: 0.55; cursor: wait; }
  .left {
    display: flex;
    align-items: center;
    gap: 14px;
  }
  h1 {
    font-size: var(--fs-22);
    font-weight: 600;
    letter-spacing: -0.01em;
  }
  .empty {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 14px;
    padding: 90px 0;
    color: var(--text-3);
  }
  /* El logo como máscara, para que tome el color apagado del aviso. */
  .logo-mark {
    width: 46px;
    height: 46px;
    background-color: currentColor;
    -webkit-mask: url('/flashback-mono.svg') center / contain no-repeat;
    mask: url('/flashback-mono.svg') center / contain no-repeat;
  }
  .empty p {
    font-size: var(--fs-14);
    color: var(--text-2);
  }
  .empty .hint {
    font-size: var(--fs-12);
    color: var(--text-3);
  }

  .selbar {
    position: fixed;
    bottom: 22px;
    left: 50%;
    translate: -50% 0;
    z-index: 40;
    display: flex;
    align-items: center;
    gap: 10px;
    height: 64px;
    padding: 0 12px 0 16px;
    border-radius: var(--r-lg);
    background: var(--bg-0);
    border: 1px solid var(--line-strong);
    box-shadow: var(--shadow-pop);
  }
  .selall {
    width: 22px;
    height: 22px;
    display: grid;
    place-items: center;
    border-radius: var(--r-sm);
    color: var(--text-2);
    border: 1px solid var(--line-strong);
    transition: background 0.14s ease, border-color 0.14s ease, color 0.14s ease;
  }
  .selall:hover {
    color: var(--text-0);
    border-color: var(--text-3);
  }
  .selall.all {
    color: var(--base);
    background: var(--bright);
    border-color: var(--bright);
  }

  .selcount {
    font-size: var(--fs-13);
    color: var(--text-1);
    margin-right: 4px;
  }
  .selbtn {
    display: flex;
    align-items: center;
    gap: 7px;
    padding: 7px 12px;
    font-size: var(--fs-13);
    color: var(--text-1);
    border-radius: var(--r-sm);
    transition: background 0.12s ease, color 0.12s ease;
  }
  .selbtn:hover {
    color: var(--text-0);
  }
  .selbar > :global(.slide-pill) {
    background: var(--bg-3);
    border-radius: var(--r-sm);
  }
  .selbar > :global(.slide-pill[data-tone='danger']) {
    background: color-mix(in srgb, var(--rec) 12%, transparent);
  }
  .pl-dd {
    position: relative;
  }
  .selbtn.on {
    background: var(--bg-3);
    color: var(--text-0);
  }
  .pl-menu {
    position: absolute;
    bottom: calc(100% + 10px);
    left: 50%;
    transform: translateX(-50%);
    width: 216px;
    padding: 5px;
    background: var(--surface);
    border: 1px solid var(--line-strong);
    border-radius: var(--r-md);
    box-shadow: var(--shadow-pop);
  }
  .selbtn.danger {
    color: var(--rec);
  }

  .selbtn:disabled {
    opacity: 0.5;
  }
</style>
