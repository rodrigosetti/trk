export interface SavedFilters {
  name: string;
  repo: string;
  epic: string;
  view: string;
  search: string;
}

function key(actor: string) { return 'trk.dashboard.filters:' + actor; }

export function readFilters(actor: string): SavedFilters[] {
  if (!actor) return [];
  try {
    const data: unknown = JSON.parse(localStorage.getItem(key(actor)) ?? '[]');
    return Array.isArray(data) ? data.filter((item): item is SavedFilters =>
      item && ['name', 'repo', 'epic', 'view', 'search'].every(field => typeof item[field] === 'string')) : [];
  } catch { return []; }
}

export function writeFilters(actor: string, filters: SavedFilters[]) {
  localStorage.setItem(key(actor), JSON.stringify(filters));
}
