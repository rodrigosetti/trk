import { facets, type Filters } from './filters';

export interface SavedFilters extends Filters {
  name: string;
  view: string;
  search: string;
}

function key(actor: string) { return 'trk.dashboard.filters:' + actor; }

export function readFilters(actor: string): SavedFilters[] {
  if (!actor) return [];
  try {
    const data: unknown = JSON.parse(localStorage.getItem(key(actor)) ?? '[]');
    if (!Array.isArray(data)) return [];
    const saved: SavedFilters[] = [];
    for (const item of data) {
      if (!item || !['name', 'view', 'search'].every(field => typeof item[field] === 'string')) continue;
      // Older browser views stored a single repository, epic and optional tag.
      for (const [key] of facets) {
        const value = item[key];
        if (typeof value === 'string') item[key] = value ? [value] : [];
        else if (value === undefined) item[key] = [];
      }
      if (facets.every(([key]) => Array.isArray(item[key]) &&
        item[key].every((value: unknown) => typeof value === 'string' && value))) saved.push(item);
    }
    return saved;
  } catch { return []; }
}

export function writeFilters(actor: string, filters: SavedFilters[]) {
  localStorage.setItem(key(actor), JSON.stringify(filters));
}
