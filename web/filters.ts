import { issueMatches } from './graph';
import { repository, type GraphIssue, type Row, type Snapshot } from './model';

export const facets = [
  ['repo', 'Repository', 'repositories'], ['epic', 'Epic', 'epics'], ['type', 'Type', 'types'],
  ['priority', 'Priority', 'priorities'], ['status', 'Status', 'statuses'], ['tag', 'Tag', 'tags'],
] as const;
export type Facet = typeof facets[number][0];
export type Filters = Record<Facet, string[]>;
type Issue = Row | GraphIssue;

export function selections(route: URLSearchParams): Filters {
  const filters = {} as Filters;
  for (const [key] of facets) filters[key] = [...new Set(route.getAll(key).filter(Boolean))];
  return filters;
}

export function replaceValues(params: URLSearchParams, key: Facet, values: string[]) {
  params.delete(key);
  for (const value of values) params.append(key, value);
}

export function epicNames(snapshot: Snapshot, repos: string[]) {
  return repos.length ? [...new Set(repos.flatMap(id => snapshot.epics_by_repository[id] ?? []))].sort()
    : Object.keys(snapshot.epic_totals).sort();
}

export function changeFacet(snapshot: Snapshot, route: URLSearchParams, key: Facet, values: string[]) {
  const params = new URLSearchParams(route);
  replaceValues(params, key, values);
  if (key === 'repo' && values.length && params.has('epic')) {
    const available = new Set(epicNames(snapshot, values));
    replaceValues(params, 'epic', params.getAll('epic').filter(value => value === 'none' || available.has(value.slice(1))));
  }
  return params;
}

// Without an explicit status the work board shows active issues, while an
// epic or configured view includes its history. An explicit All survives both.
export function activeOnly(filters: Filters, view: string) {
  return filters.status.includes('active') || (!filters.status.length && !view && !filters.epic.length);
}

export function includesClosed(filters: Filters, view: string) {
  return !activeOnly(filters, view) && (!filters.status.length || filters.status.includes('all') || filters.status.includes('closed'));
}

function repoId(issue: Issue) {
  return ('repository_id' in issue ? issue.repository_id : issue.repository?.id) ?? 'none';
}

function named(name: string | null) { return name ? ':' + name : 'none'; }
function accepts(values: string[], value: string) { return !values.length || values.includes(value); }

export function inScope(issue: Issue, filters: Filters, except?: Facet) {
  return (except === 'repo' || accepts(filters.repo, repoId(issue))) &&
    (except === 'epic' || accepts(filters.epic, named(issue.epic)));
}

export function matches(issue: Issue, filters: Filters, search: string, view: string, except?: Facet) {
  if (!inScope(issue, filters, except) ||
    (except !== 'type' && !accepts(filters.type, issue.type)) ||
    (except !== 'priority' && !accepts(filters.priority, issue.priority))) return false;
  if (except !== 'status') {
    if (issue.state === 'closed') {
      const browsingEpics = except === 'epic' && !filters.status.length;
      if (!browsingEpics && !includesClosed(filters, view)) return false;
    } else if (!accepts(filters.status, issue.state) && !filters.status.includes('all') && !filters.status.includes('active')) return false;
  }
  if (except !== 'tag' && filters.tag.length && !(issue.tags.length ?
    issue.tags.some(tag => filters.tag.includes(named(tag))) : filters.tag.includes('none'))) return false;
  return !search || issueMatches(issue, search);
}

export function label(key: Facet, value: string, snapshot: Snapshot) {
  if (key === 'repo') {
    if (value === 'none') return 'No repository';
    const repo = snapshot.repositories.find(item => item.id === value);
    return repo ? repository(repo) : 'Unregistered checkout';
  }
  if (key === 'epic' || key === 'tag') return value === 'none' ? (key === 'epic' ? 'No epic' : 'Untagged') : value.slice(1);
  if (key === 'status') return value[0].toUpperCase() + value.slice(1);
  return value;
}

// Only the expanded facet needs a histogram. Its alternatives respect every
// other constraint; multi-tag issues contribute just once to the All total.
export function options(key: Facet, snapshot: Snapshot, rows: Row[], history: GraphIssue[], filters: Filters, search: string, view: string) {
  const counts = new Map<string, number>();
  const names = new Set<string>();
  let all = 0, active = 0;
  function add(value: string) { counts.set(value, (counts.get(value) ?? 0) + 1); }
  function count(issue: Issue) {
    if (key === 'type') names.add(issue.type);
    if (key === 'tag') for (const tag of issue.tags) names.add(named(tag));
    if (!matches(issue, filters, search, view, key)) return;
    if (issue.state !== 'closed') active++;
    // Clearing the last epic returns to the active board by default.
    if (key !== 'epic' || view || filters.status.length || issue.state !== 'closed') all++;
    switch (key) {
      case 'repo': add(repoId(issue)); break;
      case 'epic': add(named(issue.epic)); break;
      case 'type': add(issue.type); break;
      case 'priority': add(issue.priority); break;
      case 'status': add(issue.state); break;
      case 'tag':
        if (!issue.tags.length) add('none');
        for (const tag of issue.tags) add(named(tag));
    }
  }
  rows.forEach(count);
  history.forEach(count);
  const repos = new Map<string, Snapshot['repositories'][number]>();
  const values = new Set<string>();
  switch (key) {
    case 'repo':
      values.add('none');
      for (const repo of snapshot.repositories) {
        values.add(repo.id);
        repos.set(repo.id, repo);
      }
      break;
    case 'epic':
      values.add('none');
      for (const name of epicNames(snapshot, filters.repo)) values.add(named(name));
      break;
    case 'priority': for (const p of ['P0', 'P1', 'P2', 'P3']) values.add(p); break;
    case 'status': for (const state of ['open', 'claimed', 'waiting', 'closed']) values.add(state); break;
    case 'tag': case 'type':
      if (key === 'tag') values.add('none');
      for (const name of [...names].sort()) values.add(name);
  }
  if (key !== 'status') for (const value of filters[key]) values.add(value);
  const items = [...values].map(value => {
    const repo = repos.get(value);
    return { value, label: repo ? repository(repo) : label(key, value, snapshot),
      path: repo?.primary_root, count: counts.get(value) ?? 0 };
  });
  return { all, active, items };
}
