export function applyStoredOrder<T extends { id: string }>(naturalEntries: T[], storedOrder: string[]): T[] {
  if (storedOrder.length === 0) return naturalEntries;
  const byKey = new Map(naturalEntries.map((entry) => [entry.id, entry]));
  const ordered: T[] = [];
  const placed = new Set<string>();
  for (const key of storedOrder) {
    const entry = byKey.get(key);
    if (entry && !placed.has(key)) {
      ordered.push(entry);
      placed.add(key);
    }
  }
  for (const entry of naturalEntries) {
    if (!placed.has(entry.id)) ordered.push(entry);
  }
  return ordered;
}
