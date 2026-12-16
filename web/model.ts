export const groups = [
  ['attention', 'Needs you'], ['running', 'In flight'], ['waiting', 'Waiting'],
  ['ready', 'Ready'], ['blocked', 'Blocked'],
] as const;

interface Repository { id: string; primary_root: string; label: string | null }
interface Edge {
  id: string; title: string; state: string; priority: string;
  repository: Repository | null; close_reason?: string | null;
}
interface Link { url: string | null; label?: string; warning?: string }
interface Fact { value: string | number | boolean | Link | null; unknown_reason?: string }
interface Gate {
  gate: string;
  display: { fields: { key: string; label: string }[] };
}
interface Result {
  accepted: Gate;
  finished_at: string;
  evidence: {
    kind: 'observation';
    observation: { outcome: string; summary: string; primary_link?: Link; facts: Record<string, Fact> };
  } | { kind: 'runner_error'; error: { code: string; diagnostic: { text: string } } };
}
interface Issue extends Edge {
  type: string;
  epic: string | null;
  waiting: { pending_work: string; gate?: string; phase?: string; next_run_at?: string; result?: Result } | null;
}
export interface Row extends Issue {
  group: typeof groups[number][0];
  attention: string[];
  blocked_by: Edge[];
  session: { actor: string; agent: string | null; alive: boolean | null } | null;
}
interface Activity { seq: number; issue_id: string | null; op: string; at: string; actor: string; payload: unknown }
export interface Snapshot {
  issues: Row[];
  repositories: Repository[];
  epic_totals: Record<string, number>;
  epics_by_repository: Record<string, string[]>;
  queue: {
    status: string; enabled: boolean; last_failure: unknown;
    runner: { busy: boolean; current_issue_id: string | null; next_pass_at: string | null } | null;
  };
  workers: { worker: string; intent: string; status: string; occupied: number; slots: number | null; next_action: string }[];
  activity: Activity[];
}
export interface Detail extends Issue {
  revision: string;
  blocker_mode: 'all' | 'any';
  difficulty: string | null;
  derived: { ready: boolean };
  description: string;
  content: { kind: 'fields' | 'legacy_description'; fields?: string[]; answers?: Record<string, string> };
  claim: { actor: string; worktree: string | null } | null;
  tags: string[];
  gate_result?: Result;
  deps: { blocks: Edge[]; blocked_by: Edge[] };
  links?: Link[];
  events: Activity[];
  notes: { seq: number; at: string; actor: string; body: string }[];
}

export interface Catalog {
  checkout: string | null;
  catalog: string;
  default_type: string;
  types: { name: string; fields: string[]; repository: 'required' | 'optional' | 'forbidden' }[];
  tags: string[];
  epics: string[];
}

export interface Preview { state: string; ready: boolean; title: string }
export type Receipt = { id: string } | { seq: number } | { name: string };

export function repository(repo: Repository | null) {
  return repo?.label || repo?.primary_root.split('/').pop() || 'No repository';
}

export function timestamp(at: string) {
  return new Date(at).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' });
}

export function issueLink(route: URLSearchParams, id: string | null) {
  const params = new URLSearchParams(route);
  if (id) params.set('issue', id);
  else params.delete('issue');
  return '#' + params;
}

export type { Link };
