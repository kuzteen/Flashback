<script lang="ts">
  import { untrack } from 'svelte';
  import ValueInput from './ValueInput.svelte';
  import Icon from '../Icon.svelte';
  import MorphTip from '../MorphTip.svelte';
  import { TipGroup } from '$lib/morph-tip.svelte';
  import { beginGesture, commit, editorState, endGesture, preview } from '$lib/editor-state.svelte';
  import type { OutputFormat } from '$lib/edit-model';
  import { ZOOM_MAX } from '$lib/frame-math';
  import { OUTPUT_SIZES, isUpscale, sameSize, stretchOf } from '$lib/output-size';
  import { t } from '$lib/i18n.svelte';
  import { ui } from './ui.svelte';

  const format = $derived(editorState.edit.format);
  const soonTips = new TipGroup('left');
  const stretch = $derived(stretchOf(format));

  // Cada cambio de formato es un paso de deshacer; elegir el que ya está no ensucia el historial.
  function set(next: OutputFormat) {
    if (JSON.stringify(next) === JSON.stringify(format)) return;
    commit({ ...editorState.edit, format: next });
  }

  const customZoom = $derived(format.kind === 'vertical' && format.fill === 'custom' ? (format.zoom ?? 0.5) : 0.5);
  const zoomPct = $derived(Math.round(customZoom * 100));
  const zoomPos = $derived(zoomPct / (ZOOM_MAX * 100));

  // Arrastrar el deslizador es un gesto (un paso al soltar); con el teclado cada paso es uno.
  let sliding = false;

  function setZoom(z: number) {
    const next: OutputFormat = { kind: 'vertical', fill: 'custom', zoom: z };
    if (sliding) preview({ ...editorState.edit, format: next });
    else commit({ ...editorState.edit, format: next });
  }

  // Zoom escrito a mano (clic derecho en el porcentaje o en el deslizador).
  let editingZoom = $state(false);

  function editZoom(e: MouseEvent) {
    e.preventDefault();
    editingZoom = true;
  }

  function typedZoom(v: number | null) {
    editingZoom = false;
    if (v !== null && v !== zoomPct) setZoom(v / 100);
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
  // The body stays mounted briefly after closing so its blocks can leave in cascade.
  const LEAVE_MS = 380;
  let shown = $state(ui.formatOpen);
  let leaving = $state(false);
  let scrollY = $state(0);
  let leaveTimer: ReturnType<typeof setTimeout> | undefined;
  $effect(() => {
    if (ui.formatOpen) {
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

<!-- Espejo del panel Adjust: mismo lienzo, colores y animación, anclado a la derecha. -->
<aside class="panel" class:open={ui.formatOpen} aria-label={t('ed.format')}>
  <div class="sheet" class:solid={ui.formatOpen || leaving}>
    <!-- One toggle for both states: it glides and grows into the header slot and follows the panel's scroll. -->
    <button class="toggle" style:translate={scrollY ? `0 ${-scrollY}px` : null} aria-label={t('ed.format')} aria-expanded={ui.formatOpen} onclick={() => ui.toggleFormat()}>
      <Icon name="crop" size={18} />
    </button>
    <!-- Subtítulos: aún en desarrollo. Con aria-disabled y no disabled, para que el globo siga saliendo al pasar el ratón. -->
    <button class="soon" aria-disabled="true" aria-label={t('ed.captionsSoon')} use:soonTips.trigger={t('ed.captionsSoon')}>
      <Icon name="captions" size={18} />
    </button>
    {#if shown}
      <div class="body" class:leaving onscroll={(e) => (scrollY = e.currentTarget.scrollTop)}>
        <div class="head">
          <button class="reset" disabled={format.kind === 'horizontal' && !stretch} onclick={() => set({ kind: 'horizontal' })}>{t('ed.lookReset')}</button>
          <span class="title">{t('ed.format')}</span>
          <span class="toggle-slot" aria-hidden="true"></span>
        </div>
        <div class="rule"></div>

        <div class="group">
          <div class="tiles" role="radiogroup" aria-label={t('ed.format')}>
            <button
              class="tile"
              role="radio"
              aria-checked={format.kind === 'horizontal'}
              class:on={format.kind === 'horizontal'}
              onclick={() => set(format.kind === 'horizontal' ? format : { kind: 'horizontal' })}
            >
              <span class="shape h"></span>
              <span class="name">{t('ed.fmtOriginal')}</span>
            </button>
            <button
              class="tile"
              role="radio"
              aria-checked={format.kind === 'vertical'}
              class:on={format.kind === 'vertical'}
              onclick={() => set({ kind: 'vertical', fill: format.kind === 'vertical' ? format.fill : 'crop' })}
            >
              <span class="shape v"></span>
              <span class="name">9:16</span>
            </button>
          </div>
        </div>
        <div class="rule"></div>

        {#if format.kind === 'horizontal'}
          <div class="group">
            <div class="label"><span>{t('ed.outRes')}</span></div>
            <div class="sizes" role="radiogroup" aria-label={t('ed.outRes')}>
              <button role="radio" aria-checked={!stretch} class:on={!stretch} onclick={() => set({ kind: 'horizontal' })}>
                {t('ed.fmtOriginal')}
              </button>
              {#each OUTPUT_SIZES as s (s.label)}
                {@const up = isUpscale(s, editorState.srcW, editorState.srcH)}
                <button
                  role="radio"
                  aria-checked={sameSize(stretch, s)}
                  class:on={sameSize(stretch, s)}
                  data-tip={up ? t('ed.upscaleHint') : undefined}
                  data-tip-align="end"
                  onclick={() => set({ kind: 'horizontal', width: s.width, height: s.height })}
                >
                  <span>{s.label}</span>
                  {#if up}<span class="badge">{t('ed.upscale')}</span>{/if}
                </button>
              {/each}
            </div>
          </div>
          {#if stretch}<p class="note">{t('ed.outResHint')}</p>{/if}
        {/if}

        {#if format.kind === 'vertical'}
          <div class="group">
            <div class="label"><span>{t('ed.fill')}</span></div>
            <div class="seg" role="radiogroup" aria-label={t('ed.fill')}>
              <button role="radio" aria-checked={format.fill === 'crop'} class:on={format.fill === 'crop'} onclick={() => set({ kind: 'vertical', fill: 'crop' })}>
                {t('ed.fillCrop')}
              </button>
              <button role="radio" aria-checked={format.fill === 'fit'} class:on={format.fill === 'fit'} onclick={() => set({ kind: 'vertical', fill: 'fit' })}>
                {t('ed.fillFit')}
              </button>
              <button
                role="radio"
                aria-checked={format.fill === 'custom'}
                class:on={format.fill === 'custom'}
                onclick={() => set({ kind: 'vertical', fill: 'custom', zoom: customZoom })}
              >
                {t('ed.fillCustom')}
              </button>
            </div>
          </div>
          {#if format.fill === 'custom'}
            <div class="row">
              <div class="meta">
                <span>{t('ed.zoom')}</span>
                <span class="val">
                  <!-- svelte-ignore a11y_no_static_element_interactions -->
                  <span class="zv" class:hidden={editingZoom} oncontextmenu={editZoom}>{zoomPct}%</span>
                  {#if editingZoom}
                    <ValueInput value={zoomPct} min={0} max={ZOOM_MAX * 100} label={t('ed.zoom')} ondone={typedZoom} />
                  {/if}
                </span>
              </div>
              <div class="trackbox">
                <span class="track"></span>
                {#if zoomPos > 0}<span class="trail" style:width="{zoomPos * 100}%"></span>{/if}
                <span class="thumb" style:left="{zoomPos * 100}%"><span class="bar"></span></span>
                <input
                  class="fader"
                  type="range"
                  min="0"
                  max={ZOOM_MAX * 100}
                  step="1"
                  value={zoomPct}
                  aria-label={t('ed.zoom')}
                  onpointerdown={startSlide}
                  onpointerup={endSlide}
                  onpointercancel={endSlide}
                  onlostpointercapture={endSlide}
                  oninput={(e) => setZoom(Number(e.currentTarget.value) / 100)}
                  oncontextmenu={editZoom}
                />
              </div>
            </div>
          {/if}
          <p class="note">{t('ed.frameHint')}</p>
        {/if}
      </div>
    {/if}
  </div>
</aside>
<MorphTip group={soonTips} />

<style>
  .panel {
    position: relative;
    flex: none;
    width: 0;
    min-width: 0;
    z-index: 5;
    transition: width var(--panel-duration) var(--panel-ease);
  }
  .sheet {
    position: absolute;
    /* El botón sube con el scroll del cuerpo: se recorta en el borde del panel en vez de salirse. */
    overflow: hidden;
    inset: 0 0 0 auto;
    width: var(--format-w);
    pointer-events: none;
    background: transparent;
    transition: background-color 220ms ease 140ms;
  }
  .sheet.solid {
    background: var(--base);
    pointer-events: auto;
    transition: background-color 180ms ease;
  }
  .toggle {
    position: absolute;
    top: 12px;
    right: 12px;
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
    transition: top 320ms var(--panel-ease) 160ms, right 320ms var(--panel-ease) 160ms, width 320ms var(--panel-ease) 160ms,
      height 320ms var(--panel-ease) 160ms, color 140ms ease, background-color 180ms ease;
  }
  .toggle:hover {
    color: var(--text-0);
    background: var(--bg-hover);
  }
  .open .toggle {
    top: 24px;
    right: 24px;
    width: 44px;
    height: 44px;
    color: var(--text-0);
    background: var(--bg-hover);
    transition: top 320ms var(--panel-ease), right 320ms var(--panel-ease), width 320ms var(--panel-ease),
      height 320ms var(--panel-ease), color 140ms ease, background-color 180ms ease;
  }
  .soon {
    position: absolute;
    top: 56px;
    right: 12px;
    width: 36px;
    height: 36px;
    display: grid;
    place-items: center;
    padding: 0;
    pointer-events: auto;
    cursor: default;
    color: var(--text-3);
    background: var(--glass);
    backdrop-filter: blur(12px);
    border: 1px solid transparent;
    border-radius: var(--r-md);
    transition: opacity 160ms ease;
  }
  .soon > :global(svg) {
    opacity: 0.5;
  }
  .open .soon {
    opacity: 0;
    pointer-events: none;
  }
  .toggle-slot {
    width: 44px;
    height: 44px;
    flex: none;
  }
  /* Blocks enter in cascade along the toggle's diagonal (a short slide plus fade) and leave the same way in reverse. */
  .body > :global(*) {
    animation: enter 340ms var(--panel-ease) both;
    animation-delay: calc(var(--d, 0) * 40ms + 80ms);
  }
  .leaving > :global(*) {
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

  @keyframes enter {
    from {
      opacity: 0;
      translate: 10px -10px;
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
      translate: 10px -10px;
    }
  }
  .body {
    box-sizing: border-box;
    width: var(--format-w);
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
  .title {
    flex: 1;
    text-align: right;
    font-size: var(--fs-14);
    color: var(--text-2);
    font-weight: 600;
    letter-spacing: 1px;
    text-transform: uppercase;
  }
  .rule {
    height: 1px;
    background: var(--bg-2);
    flex: none;
  }
  .group {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .label {
    display: flex;
    justify-content: space-between;
    font-size: var(--fs-12);
    color: var(--text-2);
    font-weight: 600;
    letter-spacing: 1px;
    text-transform: uppercase;
  }
  .tiles {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 10px;
  }
  .tile {
    height: 96px;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 10px;
    padding: 0;
    color: var(--text-2);
    background: var(--surface);
    border: 1px solid transparent;
    border-radius: var(--r-md);
    transition: background-color 140ms ease, border-color 140ms ease, color 140ms ease;
  }
  .tile:hover {
    color: var(--text-1);
  }
  .tile.on {
    color: var(--text-1);
    background: var(--bg-2);
    border-color: var(--accent);
  }
  .shape {
    border: 2px solid currentColor;
    border-radius: 3px;
    opacity: 0.7;
  }
  .tile.on .shape {
    opacity: 1;
  }
  .shape.h {
    width: 32px;
    height: 20px;
  }
  .shape.v {
    width: 20px;
    height: 32px;
  }
  .name {
    font-size: var(--fs-13);
  }
  .sizes {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .sizes button {
    height: 36px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 0 12px;
    font: inherit;
    font-size: var(--fs-13);
    color: var(--text-2);
    background: transparent;
    border: 1px solid transparent;
    border-radius: var(--r-md);
    transition: background-color 140ms ease, border-color 140ms ease, color 140ms ease;
  }
  .sizes button:hover {
    color: var(--text-1);
    background: var(--surface);
  }
  .sizes button.on {
    color: var(--text-1);
    background: var(--bg-2);
    border-color: var(--accent);
  }
  .badge {
    padding: 2px 6px;
    font-size: var(--fs-11);
    color: var(--text-2);
    background: var(--bg-1);
    border-radius: 4px;
  }
  /* El aviso de ampliación es más largo que el resto de tips del editor. */
  .sizes button[data-tip]::after {
    white-space: normal;
    width: 220px;
    text-align: left;
  }
  .seg {
    display: grid;
    grid-template-columns: repeat(3, 1fr);
    gap: 8px;
  }
  .seg button {
    height: 40px;
    font: inherit;
    font-size: var(--fs-13);
    color: var(--text-2);
    background: var(--surface);
    border: 1px solid transparent;
    border-radius: var(--r-md);
    transition: background-color 140ms ease, border-color 140ms ease, color 140ms ease;
  }
  .seg button:hover {
    color: var(--text-1);
  }
  .seg button.on {
    color: var(--text-1);
    background: var(--bg-2);
    border-color: var(--accent);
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
  .val {
    position: relative;
    color: var(--text-1);
  }
  .zv.hidden {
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
  .trail {
    position: absolute;
    left: 0;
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
  .note {
    margin: 0;
    font-size: var(--fs-12);
    line-height: 1.45;
    color: var(--text-3);
  }
  @media (prefers-reduced-motion: reduce) {
    .panel,
    .sheet,
    .toggle {
      transition: none;
    }
    .body > :global(*) {
      animation: none !important;
    }
  }
</style>
