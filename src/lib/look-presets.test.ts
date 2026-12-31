import { describe, expect, it } from 'vitest';
import { NEUTRAL_LOOK, type Look } from './look';
import {
  LOOK_PRESETS_KEY,
  nextPresetName,
  normalizePresetName,
  parseLookPresets,
  readLookPresets,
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
    const one = saveLookPreset([], 'Warm', warm, 'a')!;
    const two = saveLookPreset(one, 'Night', night, 'b')!;
    expect(two).toHaveLength(2);
    expect(two[0]).toEqual({ id: 'a', name: 'Warm', look: warm });
    expect(two[1].look).toEqual(night);
  });

  it('overwrites a preset saved again under the same name', () => {
    const one = saveLookPreset([], 'Warm', warm, 'a')!;
    const again = saveLookPreset(one, 'warm', night, 'b')!;
    expect(again).toHaveLength(1);
    expect(again[0]).toEqual({ id: 'a', name: 'warm', look: night });
  });

  it('renames and deletes without touching the others', () => {
    const list = saveLookPreset(saveLookPreset([], 'Warm', warm, 'a')!, 'Night', night, 'b')!;
    const renamed = renameLookPreset(list, 'a', 'Golden')!;
    expect(renamed.map((p) => p.name)).toEqual(['Golden', 'Night']);
    expect(renameLookPreset(renamed, 'b', 'Golden')).toBeNull();
    expect(removeLookPreset(renamed, 'a').map((p) => p.id)).toEqual(['b']);
  });

  it('round-trips through storage and survives a restart', () => {
    const store = memory();
    const list = saveLookPreset([], 'Warm', warm, 'a')!;
    writeLookPresets(store, list);
    expect(store.data[LOOK_PRESETS_KEY]).toContain('Warm');
    expect(readLookPresets(store)).toEqual(list);
  });

  it('drops corrupt storage and out-of-range look values', () => {
    expect(parseLookPresets(null)).toEqual([]);
    expect(parseLookPresets([{ id: 'a', name: 'Warm', look: { brightness: 4, sharpness: -2 } }])).toEqual([
      { id: 'a', name: 'Warm', look: { ...NEUTRAL_LOOK, brightness: 1 } },
    ]);
    const store = memory({ [LOOK_PRESETS_KEY]: '{nope' });
    expect(readLookPresets(store)).toEqual([]);
  });

  it('picks the next unused default name', () => {
    const list = saveLookPreset([], 'Preset 1', warm, 'a')!;
    expect(nextPresetName(list, (n) => `Preset ${n}`)).toBe('Preset 2');
    const skipped = saveLookPreset(list, 'Preset 2', night, 'b')!;
    expect(nextPresetName(skipped, (n) => `Preset ${n}`)).toBe('Preset 3');
  });

  it('compares looks at slider precision', () => {
    expect(sameLook(warm, { ...warm, temperature: 0.401 })).toBe(true);
    expect(sameLook(warm, night)).toBe(false);
  });
});
