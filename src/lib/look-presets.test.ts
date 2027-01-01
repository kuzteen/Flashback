import { describe, expect, it } from 'vitest';
import { NEUTRAL_LOOK, type Look } from './look';
import {
  DEFAULT_PRESET_ICON,
  LOOK_PRESETS_KEY,
  PRESET_ICONS,
  fittingPresetCount,
  nextPresetName,
  normalizePresetName,
  parseLookPresets,
  readLookPresets,
  readPresetIcon,
  removeLookPreset,
  renameLookPreset,
  sameLook,
  saveLookPreset,
  writeLookPresets,
} from './look-presets';

const warm: Look = { ...NEUTRAL_LOOK, temperature: 0.4, contrast: 0.1 };
const night: Look = { ...NEUTRAL_LOOK, brightness: -0.2, saturation: -0.3 };

function memory(init: Record<string, string> = {}) {
  const data = { ...init };
  return {
    getItem: (k: string) => (k in data ? data[k] : null),
    setItem: (k: string, v: string) => {
      data[k] = v;
    },
    data,
  };
}

describe('look presets', () => {
  it('trims names and rejects empty ones', () => {
    expect(normalizePresetName('  Night  look ')).toBe('Night look');
    expect(normalizePresetName('   ')).toBeNull();
    expect(normalizePresetName(12)).toBeNull();
  });

  it('saves more than one preset and applies the stored look', () => {
    const one = saveLookPreset([], 'Warm', warm, 'sun', 'a')!;
    const two = saveLookPreset(one, 'Night', night, 'moon', 'b')!;
    expect(two).toHaveLength(2);
    expect(two[0]).toEqual({ id: 'a', name: 'Warm', look: warm, icon: 'sun' });
    expect(two[1].look).toEqual(night);
    expect(two[1].icon).toBe('moon');
  });

  it('overwrites a preset saved again under the same name', () => {
    const one = saveLookPreset([], 'Warm', warm, 'sun', 'a')!;
    const again = saveLookPreset(one, 'warm', night, 'flame', 'b')!;
    expect(again).toHaveLength(1);
    expect(again[0]).toEqual({ id: 'a', name: 'warm', look: night, icon: 'flame' });
  });

  it('renames and deletes without touching the others', () => {
    const list = saveLookPreset(saveLookPreset([], 'Warm', warm, 'sun', 'a')!, 'Night', night, 'moon', 'b')!;
    const renamed = renameLookPreset(list, 'a', 'Golden')!;
    expect(renamed.map((p) => p.name)).toEqual(['Golden', 'Night']);
    expect(renamed[0].icon).toBe('sun');
    expect(renameLookPreset(renamed, 'b', 'Golden')).toBeNull();
    expect(removeLookPreset(renamed, 'a').map((p) => p.id)).toEqual(['b']);
  });

  it('round-trips through storage and survives a restart', () => {
    const store = memory();
    const list = saveLookPreset([], 'Warm', warm, 'sun', 'a')!;
    writeLookPresets(store, list);
    expect(store.data[LOOK_PRESETS_KEY]).toContain('Warm');
    expect(readLookPresets(store)).toEqual(list);
  });

  it('drops corrupt storage and out-of-range look values', () => {
    expect(parseLookPresets(null)).toEqual([]);
    expect(parseLookPresets([{ id: 'a', name: 'Warm', look: { brightness: 4, sharpness: -2 } }])).toEqual([
      { id: 'a', name: 'Warm', look: { ...NEUTRAL_LOOK, brightness: 1 }, icon: DEFAULT_PRESET_ICON },
    ]);
    const store = memory({ [LOOK_PRESETS_KEY]: '{nope' });
    expect(readLookPresets(store)).toEqual([]);
  });

  it('gives presets saved without an icon the default star', () => {
    expect(readPresetIcon(undefined)).toBe('star');
    expect(readPresetIcon('not-an-icon')).toBe('star');
    expect(readPresetIcon('camera')).toBe('camera');
    expect(PRESET_ICONS).toHaveLength(30);
    const migrated = parseLookPresets([{ id: 'a', name: 'Warm', look: warm }]);
    expect(migrated[0].icon).toBe('star');
    expect(migrated[0].look).toEqual(warm);
  });

  it('picks the next unused default name', () => {
    const list = saveLookPreset([], 'Preset 1', warm, 'star', 'a')!;
    expect(nextPresetName(list, (n) => `Preset ${n}`)).toBe('Preset 2');
    const skipped = saveLookPreset(list, 'Preset 2', night, 'star', 'b')!;
    expect(nextPresetName(skipped, (n) => `Preset ${n}`)).toBe('Preset 3');
  });

  it('compares looks at slider precision', () => {
    expect(sameLook(warm, { ...warm, temperature: 0.401 })).toBe(true);
    expect(sameLook(warm, night)).toBe(false);
  });

  it('shows as many preset icons as fit beside the list button', () => {
    expect(fittingPresetCount(0)).toBe(0);
    expect(fittingPresetCount(34)).toBe(0);
    expect(fittingPresetCount(74)).toBe(1);
    expect(fittingPresetCount(234)).toBe(5);
  });
});
