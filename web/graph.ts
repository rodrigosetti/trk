import { issueLink, type GraphIssue, type Navigation } from './model';

export type Direction = 'incoming' | 'outgoing';

export function graphLink(route: URLSearchParams, id: string | null, direction?: Direction) {
  const params = new URLSearchParams(issueLink(route, id).slice(1));
  if (direction) params.set('graph', direction);
  else params.delete('graph');
  return '#' + params;
}

interface GraphIndex {
  issues: Map<string, GraphIssue>;
  incoming: Map<string, string[]>;
  outgoing: Map<string, string[]>;
}

export function indexGraph(navigation: Navigation): GraphIndex {
  const issues = new Map(navigation.issues.map(issue => [issue.id, issue]));
  const incoming = new Map<string, string[]>();
  const outgoing = new Map<string, string[]>();
  function append(index: Map<string, string[]>, from: string, to: string) {
    const list = index.get(from);
    if (list) list.push(to);
    else index.set(from, [to]);
  }
  for (const [from, to] of navigation.edges) {
    append(incoming, to, from);
    append(outgoing, from, to);
  }
  return { issues, incoming, outgoing };
}

type Visit = { id: string; hop: number; parent: string | null };

export function traverse(graph: GraphIndex, root: string, direction: Direction, blockers: boolean) {
  const visits: Visit[] = [{ id: root, hop: 0, parent: null }];
  const visited = new Map([[root, visits[0]]]);
  const via = new Map<string, string[]>();
  function done(id: string) {
    const issue = graph.issues.get(id);
    return issue?.state === 'closed' && issue.close_reason === 'done';
  }
  // BFS visits each node once, but records every encountered edge (including
  // shared blockers with parents at different distances from the root).
  for (let i = 0; i < visits.length; i++) {
    const { id, hop } = visits[i];
    const adjacent = graph[direction].get(id) ?? [];
    if (blockers && (graph.issues.get(id)?.state === 'closed' ||
      (graph.issues.get(id)?.blocker_mode === 'any' && adjacent.some(done)))) continue;
    for (const next of adjacent) {
      if (blockers && done(next)) continue;
      const parents = via.get(next);
      if (parents) parents.push(id);
      else via.set(next, [id]);
      if (visited.has(next)) continue;
      const visit = { id: next, hop: hop + 1, parent: id };
      visits.push(visit);
      visited.set(next, visit);
    }
  }
  return { visits, visited, via };
}

export function issueMatches(issue: Pick<GraphIssue, 'id' | 'title'>, input: string) {
  const query = input.trim();
  if (query.startsWith('#')) return issue.id === query.slice(1);
  return issue.id.includes(query) || issue.title.toLowerCase().includes(query.toLowerCase());
}
