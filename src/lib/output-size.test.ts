import { describe, expect, it } from 'vitest';
import { evenSize, isStretchedSource, isUpscale, sameSize, stretchOf } from './output-size';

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

describe('isUpscale', () => {
  it('marca como ampliación un tamaño más alto que un clip 1080p', () => {
    expect(isUpscale({ width: 2560, height: 1440 }, 1920, 1080)).toBe(true);
    expect(isUpscale({ width: 3840, height: 2160 }, 1920, 1080)).toBe(true);
    expect(isUpscale({ width: 1920, height: 1080 }, 1920, 1080)).toBe(false);
    expect(isUpscale({ width: 1280, height: 720 }, 1920, 1080)).toBe(false);
  });

  it('en un origen estirado también mira el ancho', () => {
    expect(isStretchedSource(1440, 1080)).toBe(true);
    expect(isStretchedSource(1920, 1080)).toBe(false);
    expect(isUpscale({ width: 1920, height: 1080 }, 1440, 1080)).toBe(true);
    expect(isUpscale({ width: 1280, height: 720 }, 1440, 1080)).toBe(false);
  });

  it('sin tamaño de origen no marca nada', () => {
    expect(isUpscale({ width: 3840, height: 2160 }, 0, 0)).toBe(false);
  });
});
