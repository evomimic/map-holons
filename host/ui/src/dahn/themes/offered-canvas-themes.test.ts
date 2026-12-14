import { expect, it, vi } from 'vitest';
import type { HolonReference } from '../deps/map-sdk';
import { offeredCanvasThemes } from './offered-canvas-themes';

const members = (...references: unknown[]) => ({ members: references });

it('deduplicates a keyless offering Space by reference identity', async () => {
  const designSystem = { versionedKey: async () => 'DesignSystem@1' };
  const offered = {
    key: async () => 'Demo1.ForestSanctuaryTheme',
    propertyValue: async () => ({ StringValue: 'Forest Sanctuary' }),
    relatedHolons: async () => members(designSystem),
  };
  const offersTheme = vi.fn(async () => members(offered));
  // The stable HolonSpace is keyless: a versioned key is unavailable.
  const space = (identity: string) => ({
    identity,
    equals: (other: { identity: string }) => other.identity === identity,
    key: async () => null,
    versionedKey: vi.fn(async () => { throw new Error('SavedHolon must have a key'); }),
    relatedHolons: offersTheme,
  });
  const active = space('home');
  // The selected Theme is offered by the same Space through a separate handle.
  const selected = { relatedHolons: async () => members(space('home')) };

  const choices = await offeredCanvasThemes(
    active as unknown as HolonReference, selected as unknown as HolonReference, 'DesignSystem@1');

  expect(choices.map(choice => [choice.key, choice.name])).toEqual([['Demo1.ForestSanctuaryTheme', 'Forest Sanctuary']]);
  expect(offersTheme).toHaveBeenCalledTimes(1);
  expect(active.versionedKey).not.toHaveBeenCalled();
});
