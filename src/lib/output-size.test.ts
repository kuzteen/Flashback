import { describe, expect, it } from 'vitest';
import { evenSize, sameSize, stretchOf } from './output-size';

describe('evenSize', () => {
  it('deja un tamaño par dentro del límite de H.264', () => {
    expect(evenSize(1920, 1080)).toEqual({ width: 1920, height: 1080 });
    expect(evenSize(1921, 1081)).toEqual({ width: 1920, height: 1080 });
  });

  it('descarta un tamaño imposible', () => {
    expect(evenSize(1, 1080)).toBeNull();
    expect(evenSize(8000, 1080)).toBeNull();
  });
});

describe('stretchOf', () => {
  it('lee el tamaño del formato horizontal y ignora el vertical y el original', () => {
    expect(stretchOf({ kind: 'horizontal', width: 1920, height: 1080 })).toEqual({ width: 1920, height: 1080 });
    expect(stretchOf({ kind: 'horizontal' })).toBeNull();
    expect(stretchOf({ kind: 'vertical', fill: 'crop' })).toBeNull();
  });
});

describe('sameSize', () => {
  it('compara los dos lados', () => {
    expect(sameSize({ width: 1920, height: 1080 }, { width: 1920, height: 1080 })).toBe(true);
    expect(sameSize({ width: 1920, height: 1080 }, { width: 1280, height: 720 })).toBe(false);
    expect(sameSize(null, { width: 1920, height: 1080 })).toBe(false);
  });
});
