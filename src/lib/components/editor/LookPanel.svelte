<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import ValueInput from './ValueInput.svelte';
  import LookPresets from './LookPresets.svelte';
  import LookGlyph from './LookGlyph.svelte';
  import { beginGesture, commit, editorState, endGesture, preview } from '$lib/editor-state.svelte';
  import { NEUTRAL_LOOK, isNeutral, type Look } from '$lib/look';
  import { t } from '$lib/i18n.svelte';
  import { lookPresets } from '$lib/look-presets.svelte';
  import { ui } from './ui.svelte';

  const look = $derived(editorState.edit.look);
  const neutral = $derived(isNeutral(look));

  const ROWS: { key: keyof Look; label: string; min: number; glyph: string }[] = [
    { key: 'brightness', label: 'ed.brightness', min: -100, glyph: 'brightness' },
    { key: 'contrast', label: 'ed.contrast', min: -100, glyph: 'contrast' },
    { key: 'saturation', label: 'ed.saturation', min: -100, glyph: 'saturation' },
    { key: 'temperature', label: 'ed.temperature', min: -100, glyph: 'temperature' },
    { key: 'sharpness', label: 'ed.sharpness', min: 0, glyph: 'sharpness' },
  ];

  const withLook = (patch: Partial<Look>) => ({ ...editorState.edit, look: { ...look, ...patch } });

  let sliding = false;
  let presetsUi = $state<{ openSave: () => void } | null>(null);

  function set(key: keyof Look, v: number) {
    const next = withLook({ [key]: v / 100 });
    if (sliding) preview(next);
    else commit(next);
  }

  function startSlide(e: PointerEvent) {
    if (e.button !== 0) return;
    (e.currentTarget as HTMLInputElement).setPointerCapture(e.pointerId);
    sliding = true;
    beginGesture();
  }

  function endSlide() {
    if (!sliding) return;
    sliding = false;
    endGesture();
  }

  onDestroy(endSlide);

  let editing = $state<keyof Look | null>(null);

  function editValue(e: MouseEvent, key: keyof Look) {
    e.preventDefault();
    editing = key;
  }

  function typed(key: keyof Look, v: number | null) {
    editing = null;
    if (v !== null && v !== Math.round(look[key] * 100)) commit(withLook({ [key]: v / 100 }));
  }

  function reset(key: keyof Look) {
    if (look[key] !== 0) commit(withLook({ [key]: 0 }));
  }

  $effect(() => {
    if (neutral || !ui.lookOpen) ui.compare = false;
  });

  function resetAll() {
    if (!neutral) commit({ ...editorState.edit, look: { ...NEUTRAL_LOOK } });
  }
  // The body stays mounted briefly after closing so its blocks can leave in cascade.
  const LEAVE_MS = 380;
  let shown = $state(ui.lookOpen);
  let leaving = $state(false);
  let scrollY = $state(0);
  let leaveTimer: ReturnType<typeof setTimeout> | undefined;
  $effect(() => {
    if (ui.lookOpen) {
      clearTimeout(leaveTimer);
      leaving = false;
      shown = true;
    } else if (untrack(() => shown)) {
      leaving = true;
      leaveTimer = setTimeout(() => {
        shown = false;
        leaving = false;
        scrollY = 0;
      }, LEAVE_MS);
    }
  });
</script>

<aside class="panel" class:open={ui.lookOpen} aria-label={t('ed.look')}>
  <div class="sheet" class:solid={ui.lookOpen || leaving}>
    <!-- One toggle for both states: it glides and grows into the header slot and follows the panel's scroll. -->
    <button class="wand" style:translate={scrollY ? `0 ${-scrollY}px` : null} aria-label={t('ed.lookToggle')} aria-expanded={ui.lookOpen} onclick={() => ui.toggleLook()}>
      <LookGlyph name="wand" size={18} />
    </button>
    {#if shown}
      <div class="body" class:leaving onscroll={(e) => (scrollY = e.currentTarget.scrollTop)}>
        <div class="head">
          <span class="wand-slot" aria-hidden="true"></span>
          <span class="title">{t('ed.look')}</span>
          <button class="reset" disabled={neutral} onclick={resetAll}>{t('ed.lookReset')}</button>
        </div>
        <div class="rule"></div>
        <LookPresets bind:this={presetsUi} {look} onapply={(next) => commit({ ...editorState.edit, look: next })} />
        {#if lookPresets.list.length > 0}<div class="rule"></div>{/if}
        <div class="sliders">
          {#each ROWS as r (r.key)}
            {@const v = Math.round(look[r.key] * 100)}
            {@const signed = r.min < 0}
            {@const pos = (v - r.min) / (100 - r.min)}
            {@const trailLeft = signed ? Math.min(0.5, pos) : 0}
            {@const trailW = signed ? Math.abs(pos - 0.5) : pos}
            <div class="row">
              <div class="meta">
                <span class="name"><LookGlyph name={r.glyph} size={16} />{t(r.label)}</span>
                <span class="val">
                  <!-- svelte-ignore a11y_no_static_element_interactions -->
                  <span class="rv" class:hidden={editing === r.key} oncontextmenu={(e) => editValue(e, r.key)}>{v}</span>
                  {#if editing === r.key}
                    <ValueInput value={v} min={r.min} max={100} label={t(r.label)} ondone={(n) => typed(r.key, n)} />
                  {/if}
                </span>
              </div>
              <div class="trackbox">
                <span class="track" class:soft={!signed}></span>
                {#if trailW > 0}
                  <span class="trail" style:left="{trailLeft * 100}%" style:width="{trailW * 100}%"></span>
                {/if}
                <span class="thumb" class:sharp={!signed} style:left="{pos * 100}%"><span class="bar"></span></span>
                <input
                  class="fader"
                  type="range"
                  min={r.min}
                  max="100"
                  step="1"
                  value={v}
                  aria-label={t(r.label)}
                  onpointerdown={startSlide}
                  onpointerup={endSlide}
                  onpointercancel={endSlide}
                  onlostpointercapture={endSlide}
                  oninput={(e) => set(r.key, Number(e.currentTarget.value))}
                  ondblclick={() => reset(r.key)}
                  oncontextmenu={(e) => editValue(e, r.key)}
                />
              </div>
            </div>
          {/each}
        </div>
        <div class="rule"></div>
        <div class="foot">
          <button class="act" onclick={() => presetsUi?.openSave()}>{t('ed.lookPresetSave')}</button>
          <button class="act" aria-pressed={ui.compare} disabled={neutral} onclick={() => (ui.compare = !ui.compare)}>
            {t(ui.compare ? 'ed.showActual' : 'ed.compareOriginal')}
          </button>
        </div>
      </div>
    {/if}
  </div>
</aside>

<style>
  .panel {
    position: relative;
    flex: none;
    width: 0;
    min-width: 0;
    z-index: 5;
    transition: width 320ms cubic-bezier(0.23, 1, 0.32, 1);
  }
  .sheet {
    position: absolute;
    /* El botón sube con el scroll del cuerpo: se recorta en el borde del panel en vez de salirse. */
    overflow: hidden;
    inset: 0 auto 0 0;
    width: var(--look-w);
    pointer-events: none;
    background: transparent;
    transition: background-color 220ms ease 140ms;
  }
  .sheet.solid {
    background: var(--base);
    pointer-events: auto;
    transition: background-color 180ms ease;
  }
  .wand {
    position: absolute;
    top: 12px;
    left: 12px;
    width: 36px;
    height: 36px;
    display: grid;
    place-items: center;
    padding: 0;
    pointer-events: auto;
    color: var(--text-1);
    background: var(--glass);
    backdrop-filter: blur(12px);
    border: 1px solid transparent;
    border-radius: var(--r-md);
    z-index: 2;
    /* Closing: waits for the blocks to start leaving, then glides back to the corner. */
    transition: top 320ms var(--panel-ease) 160ms, left 320ms var(--panel-ease) 160ms, width 320ms var(--panel-ease) 160ms,
      height 320ms var(--panel-ease) 160ms, color 140ms ease, background-color 180ms ease;
  }
  .wand:hover {
    color: var(--text-0);
    background: var(--bg-hover);
  }
  .open .wand {
    top: 24px;
    left: 24px;
    width: 44px;
    height: 44px;
    color: var(--text-0);
    background: var(--bg-hover);
    transition: top 320ms var(--panel-ease), left 320ms var(--panel-ease), width 320ms var(--panel-ease),
      height 320ms var(--panel-ease), color 140ms ease, background-color 180ms ease;
  }
  .wand-slot {
    width: 44px;
    height: 44px;
    flex: none;
  }
  /* Blocks enter in cascade along the toggle's diagonal (a short slide plus fade) and leave the same way in reverse. */
  .body > :global(*:not(.sliders)),
  .sliders > .row {
    animation: enter 340ms var(--panel-ease) both;
    animation-delay: calc(var(--d, 0) * 40ms + 80ms);
  }
  .leaving > :global(*:not(.sliders)),
  .leaving .sliders > .row {
    animation: leave 200ms ease both;
    animation-delay: calc((10 - var(--d, 0)) * 16ms);
  }
  .body > :global(:nth-child(1)) {
    --d: 0;
  }
  .body > :global(:nth-child(2)) {
    --d: 1;
  }
  .body > :global(:nth-child(3)) {
    --d: 2;
  }
  .body > :global(:nth-child(4)) {
    --d: 3;
  }
  .body > :global(:nth-child(5)) {
    --d: 4;
  }
  .body > :global(:nth-child(6)) {
    --d: 5;
  }
  .body > :global(:nth-child(7)) {
    --d: 6;
  }
  .body > :global(:nth-child(8)) {
    --d: 7;
  }
  .body > :global(:nth-child(9)) {
    --d: 8;
  }
  .body > :global(:nth-child(10)) {
    --d: 9;
  }
  .sliders > .row:nth-child(1) {
    --d: 5;
  }
  .sliders > .row:nth-child(2) {
    --d: 6;
  }
  .sliders > .row:nth-child(3) {
    --d: 7;
  }
  .sliders > .row:nth-child(4) {
    --d: 8;
  }
  .sliders > .row:nth-child(5) {
    --d: 9;
  }
  .sliders > .row:nth-child(6) {
    --d: 10;
  }
  @keyframes enter {
    from {
      opacity: 0;
      translate: -10px -10px;
    }
    to {
      opacity: 1;
      translate: 0 0;
    }
  }
  @keyframes leave {
    from {
      opacity: 1;
      translate: 0 0;
    }
    to {
      opacity: 0;
      translate: -10px -10px;
    }
  }
  .body {
    box-sizing: border-box;
    width: 360px;
    height: 100%;
    padding: 24px;
    display: flex;
    flex-direction: column;
    gap: 18px;
    overflow: hidden auto;
    overscroll-behavior: contain;
    scrollbar-width: none;
    background: var(--base);
    color: var(--text-1);
    font-family: var(--font-ui);
    font-size: var(--fs-14);
    line-height: normal;
  }
  .body::-webkit-scrollbar {
    display: none;
  }
  .head {
    display: flex;
    align-items: center;
    gap: 16px;
  }
  .title {
    flex: 1;
    font-size: var(--fs-14);
    color: var(--text-2);
    font-weight: 600;
    letter-spacing: 1px;
    text-transform: uppercase;
  }
  .reset {
    color: var(--text-1);
    font: inherit;
    font-size: var(--fs-14);
    transition: color 160ms ease;
  }
  .reset:disabled {
    color: var(--text-3);
    opacity: 0.4;
    cursor: default;
  }
  .rule {
    height: 1px;
    background: var(--bg-2);
    flex: none;
  }
  .sliders {
    display: flex;
    flex-direction: column;
    gap: 18px;
  }
  .row {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .meta {
    display: flex;
    justify-content: space-between;
  }
  .name {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .val {
    position: relative;
    color: var(--text-1);
  }
  .rv.hidden {
    visibility: hidden;
  }
  .trackbox {
    position: relative;
    height: 24px;
  }
  .track {
    position: absolute;
    left: 0;
    right: 0;
    top: 8px;
    height: 8px;
    border-radius: 2px;
    background: var(--bg-2);
  }
  .track.soft {
    border-radius: 4px;
  }
  .trail {
    position: absolute;
    top: 8px;
    height: 8px;
    background: color-mix(in srgb, var(--text-2) 50%, transparent);
  }
  .thumb {
    position: absolute;
    top: 3px;
    width: 22px;
    height: 18px;
    margin-left: -11px;
    border-radius: 5px;
    background: var(--accent);
    display: flex;
    align-items: center;
    justify-content: center;
    pointer-events: none;
  }
  .thumb.sharp {
    margin-left: -7px;
  }
  .bar {
    width: 9px;
    height: 2px;
    background: var(--bg-2);
  }
  .fader {
    position: absolute;
    inset: 0;
    width: 100%;
    margin: 0;
    opacity: 0;
    cursor: pointer;
  }
  .foot {
    display: flex;
    gap: 10px;
  }
  .act {
    flex: 1;
    height: 40px;
    border-radius: var(--r-md);
    background: transparent;
    border: 1px solid var(--bg-3);
    font: inherit;
    font-size: var(--fs-13);
    color: var(--text-1);
  }
  .act:hover:not(:disabled) {
    border-color: var(--line-strong);
  }
  .act[aria-pressed='true'] {
    background: var(--bg-2);
    border-color: var(--accent);
    color: var(--accent-soft);
  }
  .act:disabled {
    opacity: 0.4;
    cursor: default;
  }
  @media (prefers-reduced-motion: reduce) {
    .panel,
    .sheet,
    .wand {
      transition: none;
    }
    .body > :global(*),
    .sliders > .row {
      animation: none !important;
    }
  }
</style>
