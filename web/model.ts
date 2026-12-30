import type { Admission, SchedulerSnapshot, WorkerCapacity, WorkerOwner } from './client.mjs';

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
  result_id: string;
  accepted: Gate;
  finished_at: string;
  evidence: {
    kind: 'observation';
    observation: { outcome: string; summary: string; primary_link?: Link; facts: Record<string, Fact>;
      receipt?: { bindings: Record<string, unknown>; evidence: Record<string, Fact>; attestations: string[] } };
  } | { kind: 'runner_error'; error: { code: string; diagnostic: { text: string } } };
}
interface Issue extends Edge {
  type: string;
  epic: string | null;
  waiting: {
    wait_id: string; pending_work: string; gate?: string; phase?: string; next_run_at?: string;
    admission?: Admission;
    resumption?: 'gate' | 'human' | 'chat';
    on_pass?: string; result?: Result;
  } | null;
}
export interface Row extends Issue {
  group: typeof groups[number][0];
  tags: string[];
  updated_at: string;
  created_at: string;
  attention: string[];
  blocked_by: Edge[];
  session: { run_id?: string; actor: string; agent: string | null; alive: boolean | null } | null;
}
interface Activity { seq: number; issue_id: string | null; op: string; at: string; actor: string; payload: unknown }
export interface Failure {
  at: string; message: string; next_retry_at: string | null; consecutive_failures: number;
  exit: number | null; signal: number | null;
}
interface Intent {
  enabled: boolean; set_by: string | null; set_at: string | null; status: string; last_failure: Failure | null;
}
export interface Worker extends Intent, WorkerCapacity {
  worker: string; repository: string | null; revision: string; query: string | null; intent: string;
  last_dispatch: string | null;
  owners: WorkerOwner[];
  selection: {
    decision: string; issues: string[]; error: { message: string } | null;
    release_backoff?: { issue: string; retry_at: string };
  };
  rex_routing: 'repository' | 'fixed' | null;
  rex_profiles: string[]; destination: { profile: string | null; session_id: string } | null;
}
interface RunningCheck {
  issue_id: string; wait_id: string | null; started_at: string | null;
}
export interface Automation {
  revision: string; pause: string; no_gc: boolean;
  queue: Intent & {
    scheduler: SchedulerSnapshot;
    runner: { pid: number; host: string | null; next_pass_at: string | null; last_pass_finished_at: string | null;
      running: RunningCheck[] } | null;
    supervisor: { pid: number; host: string } | null;
  };
  workers: Worker[];
  schedule: { issue: string; title: string; wait_id: string; gate: string; phase: string; admission: Admission;
    next_run_at: string | null; started_at: string | null; interval_seconds: number; timeout_ms: number }[];
  attempts: { issue: string; gate: string; wait_id: string; attempt_id: string; started_at: string;
    result: { result_id: string; finished_at: string; evidence: Result['evidence'];
      disposition: { disposition: string; detail: string } | null; wake: { status: string; detail: string } | null } | null }[];
}

export interface Snapshot {
  issues: Row[];
  repositories: Repository[];
  epic_totals: Record<string, number>;
  epics_by_repository: Record<string, string[]>;
  queue: {
    scheduler: SchedulerSnapshot;
    status: string; enabled: boolean; last_failure: unknown;
    runner: { busy: boolean; running: RunningCheck[]; next_pass_at: string | null } | null;
  };
  workers: (WorkerCapacity & { worker: string; intent: string; status: string; attempts: WorkerOwner[]; next_action: string })[];
  activity: Activity[];
}

export interface GraphIssue {
  type: string;
  id: string; title: string; state: string; close_reason: string | null;
  priority: string; repository_id: string | null; epic: string | null; blocker_mode: 'all' | 'any';
  tags: string[];
}

export interface Navigation {
  issues: GraphIssue[];
  edges: [prerequisite: string, dependent: string][];
  epics: { name: string; description: string; archived_at: string | null; issue_count: number; revision: string }[];
  views: string[];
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
  references: { id: string; text?: string }[];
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

export interface Destination { profile: string }
interface Workspace { kind: string; cwd: string; worktree: string | null; configuration?: string }
export interface RunPreview {
  issue: string; repository: Repository | null; workspace: Workspace; base: string | null;
  agent: string; harness: string; model: string | null; reasoning: string | null;
  routing: { workflow: string; landing: string | null };
  manifests: ({ File: string } | { Builtin: { identifier: string; version: string; manifest: string } })[];
  warnings: string[];
  profiles: { name: string; rex: boolean }[];
  destination?: Destination;
  rex_session?: { name: string; decision: 'create' | 'reuse' };
  approval?: string;
}
interface RunStatus {
  id: string; actor: string; launcher: string | null; terminal: string | null; harness: string | null;
  rex?: { registered: boolean; block_id: string | null };
  authority_generation: number; phase: string; created_at: string; ended_at: string | null; outcome: string | null;
  workspace?: Workspace; worktree: string | null; branch: string | null; session_dir?: string;
  terminal_presence: boolean | null; harness_ready: boolean | null; harness_activity?: string;
  claim_authority: string; recovery: string | null; waiting: Issue['waiting']; cause?: unknown; result?: Result;
  delivery: { inbox: { message_id: string; source: string; state: string; created_at: string }[]; wake: unknown };
}
interface Current { run_id: string; generation: number; wait_id?: string | null }
export interface Runs { runs: RunStatus[]; current: Current | null; can_wait: boolean }
export interface NamedGate {
  reference: string; description: string; disabled_reason: string | null;
  purpose: 'completion' | 'prerequisite'; default_on_pass: 'wake' | 'close';
  permissions: string[]; schedule: { repeat: boolean } | null; interval: string | null;
  parameters: Record<string, {
    type: 'integer' | 'string' | 'duration' | 'instant' | 'script';
    description: string; required: boolean; default: string | number | null;
    min?: string | number | null; max?: string | number | null; max_bytes?: number | null;
  }>;
  constraints: { exactly_one: string[][] };
}
export interface Gates {
  manual: { available: boolean }; gates: NamedGate[]; disabled_reason: string | null;
}
export type SessionAction = { issue: Detail } & (
  { kind: 'launch' | 'wait' } | { kind: 'send' | 'resume'; current: Current }
);
export type SessionReceipt = { id: string } | { run_id: string; briefing_delivery: string }
  | { run_id: string; delivered: true; outcome?: 'resumed' } | { run_id: string; delivered: false; outcome: 'queued' };
export interface SessionNotice { issue: string; receipt: SessionReceipt }

export function repository(repo: Repository | null) {
  return repo?.label || repo?.primary_root.split('/').pop() || 'No repository';
}

export function timestamp(at: string) {
  return new Date(at).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' });
}

export function issueLink(route: URLSearchParams, id: string | null, runId?: string) {
  const params = new URLSearchParams(route);
  if (id) params.set('issue', id);
  else params.delete('issue');
  if (runId) params.set('run', runId);
  else params.delete('run');
  return '#' + params;
}

export type { Link };
