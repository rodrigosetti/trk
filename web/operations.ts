import type { Catalog, Detail, Navigation } from './model';

export const titles = {
  create: 'New issue', edit: 'Edit issue', note: 'Add note',
  create_epic: 'New epic', edit_epic: 'Edit epic', archive_epic: 'Archive epic',
  link: 'Add link', unlink: 'Remove link', add_blocker: 'Add blocker', remove_blocker: 'Remove blocker',
  claim: 'Claim', release: 'Release', close: 'Close issue', reopen: 'Reopen',
};
export type IssueAction = Exclude<keyof typeof titles, 'create' | 'create_epic' | 'edit_epic' | 'archive_epic'>;
export type Action = { kind: 'create' | 'create_epic'; issue?: never; target?: never; epic?: never }
  | { kind: 'edit_epic' | 'archive_epic'; epic: Navigation['epics'][number]; issue?: never; target?: never }
  | { kind: IssueAction; issue: Detail; target?: string; epic?: never };

export interface Draft {
  title: string;
  checkout: string;
  type: string;
  priority: string;
  difficulty: string;
  epic: string;
  tags: string;
  blocker_mode: 'all' | 'any';
  answers: Record<string, string>;
  convert: boolean;
  blocked_by: string;
  blocks: string;
}

export function begin(issue?: Detail): Draft {
  return {
    title: issue?.title ?? '', checkout: issue?.repository?.primary_root ?? '',
    type: issue?.type ?? '', priority: issue?.priority ?? 'P2', difficulty: issue?.difficulty ?? '',
    epic: issue?.epic ?? '', tags: issue?.tags.join(', ') ?? '', blocker_mode: issue?.blocker_mode ?? 'all',
    answers: { ...issue?.content.answers }, convert: false, blocked_by: '', blocks: '',
  };
}

// Reapply only authored changes. In particular, a title edit must not undo a
// concurrent priority change, nor should one answer replace a sibling's edit.
export function reconcile(draft: Draft, base: Detail, latest: Detail) {
  const previous = begin(base);
  const merged = begin(latest);
  for (const key of ['title', 'checkout', 'type', 'priority', 'difficulty', 'epic', 'tags'] as const) {
    if (draft[key] !== previous[key]) merged[key] = draft[key];
  }
  if (draft.blocker_mode !== previous.blocker_mode) merged.blocker_mode = draft.blocker_mode;
  merged.convert = draft.convert;
  for (const [name, answer] of Object.entries(draft.answers)) {
    if (answer !== previous.answers[name]) {
      merged.type = draft.type;
      merged.answers[name] = answer;
    }
  }
  return merged;
}

function currentValues(issue: Detail): Record<string, string> {
  const { title, checkout, type, priority, difficulty, epic, tags, blocker_mode } = begin(issue);
  return {
    title, checkout, type, priority, difficulty, epic, tags, blocker_mode,
    state: issue.state, claimant: issue.claim?.actor ?? '', description: issue.description,
    blockers: issue.deps.blocked_by.map(edge => `#${edge.id} (${edge.close_reason ?? edge.state})`).join(', '),
    links: issue.links?.map(link => `${link.label ?? ''} ${link.url ?? ''}`).join('\n') ?? '',
    ...Object.fromEntries(Object.entries(issue.content.answers ?? {}).map(([key, value]) => [`Field: ${key}`, value])),
  };
}

export function differences(base: Detail, latest: Detail) {
  const before = currentValues(base);
  const after = currentValues(latest);
  return Object.keys({ ...before, ...after }).filter(key => before[key] !== after[key])
    .map(key => ({ key, before: before[key], after: after[key] }));
}

export function incompatible(type: Catalog['types'][number], catalog: Catalog) {
  return catalog.checkout ? type.repository === 'forbidden' : type.repository === 'required';
}

// A saved issue may predate named answers or the current field list. Don't
// convert it on an unrelated edit, even if the new type has zero fields.
export function needsConversion(issue: Detail | undefined, type: Catalog['types'][number]) {
  if (!issue) return false;
  if (issue.content.kind === 'legacy_description') return true;
  const saved = issue.content.fields ?? [];
  return issue.type === type.name && (saved.length !== type.fields.length || saved.some(name => !type.fields.includes(name)));
}

export function list(text: string) {
  return [...new Set(text.split(',').map(item => item.trim()).filter(Boolean))];
}

export function issueOperation(draft: Draft, issue: Detail | undefined, catalog: Catalog) {
  const type = catalog.types.find(item => item.name === draft.type)!;
  const replace = !issue || draft.type !== issue.type || draft.convert ||
    (!needsConversion(issue, type) && type.fields.some(name => draft.answers[name] !== issue.content.answers?.[name]));
  const answers = replace ? Object.fromEntries(type.fields.map(name => [name, draft.answers[name]])) : undefined;
  const tags = list(draft.tags).sort();
  const checkout = catalog.checkout ?? '';
  const { title, priority, difficulty, epic, blocker_mode } = draft;
  if (!issue) {
    return { create: {
      catalog: catalog.catalog, checkout: checkout || undefined, title, type: type.name, answers,
      priority, difficulty: difficulty || undefined, epic: epic || undefined, tags, blocker_mode,
      blocked_by: list(draft.blocked_by), blocks: list(draft.blocks),
    } };
  }
  const changes = {
    title: title !== issue.title ? title : undefined,
    type: type.name !== issue.type ? type.name : undefined,
    checkout: checkout !== (issue.repository?.primary_root ?? '') ? checkout : undefined,
    priority: priority !== issue.priority ? priority : undefined,
    difficulty: difficulty !== (issue.difficulty ?? '') ? difficulty : undefined,
    epic: epic !== (issue.epic ?? '') ? epic : undefined,
    tags: tags.join(',') !== issue.tags.join(',') ? tags : undefined,
    blocker_mode: blocker_mode !== issue.blocker_mode ? blocker_mode : undefined,
    answers,
  };
  if (Object.values(changes).every(value => value === undefined)) return null;
  return { edit: { issue: issue.id, revision: issue.revision, catalog: catalog.catalog, ...changes } };
}

export function summary(values: Record<string, unknown>) {
  const items: [string, string][] = [];
  for (const [key, value] of Object.entries(values)) {
    if (value === undefined || ['revision', 'catalog', 'issue', 'remove'].includes(key)) continue;
    if (key === 'answers') {
      const entries = Object.entries(value as Record<string, string>);
      if (!entries.length) items.push(['Named fields', 'None required']);
      for (const [field, answer] of entries) items.push([field, answer]);
    } else {
      const text = Array.isArray(value) ? value.join(', ') : String(value);
      items.push([key.replaceAll('_', ' '), text || 'None']);
    }
  }
  return items;
}
