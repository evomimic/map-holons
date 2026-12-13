import type { HolonReference } from '../deps';

/**
 * Human-readable label for a holon that may legitimately have no key, such as the
 * stable HolonSpace. A versioned key is an identity, not a label, and keyless saved
 * holons have none, so the label falls back to the governing type's display name.
 */
export async function holonLabel(reference: HolonReference): Promise<string> {
  return (await reference.key()) ?? await (await reference.holonDescriptor()).displayName();
}
