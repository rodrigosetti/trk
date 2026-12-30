<script lang="ts">
  import { issueLink, type Snapshot, type Worker } from './model';
  import Help from './Help.svelte';
  import Meta from './Meta.svelte';

  let { worker, route }: { worker: Worker | Snapshot['workers'][number]; route: URLSearchParams } = $props();
</script>

<p><Help text="Waiting sessions stay owned without occupying slots. Eligible resumptions take priority over new launches.">
  {#snippet children(description, trigger)}
    <!-- svelte-ignore a11y_no_noninteractive_tabindex (Keyboard users can read the slot help on the label.) -->
    <b {@attach trigger} tabindex="0" aria-describedby={description}>{worker.occupied}/{worker.slots ?? '–'} slots</b>
  {/snippet}
</Help> · {worker.owned} owned · {worker.available} available for new launches</p>
{#if worker.resumptions.length}
  <p>Queued resumptions:
    {#each worker.resumptions as id}
      <a href={issueLink(route, id)}><Meta kind="id" value={id} /></a>
    {/each}
  </p>
{/if}
{#each 'owners' in worker ? worker.owners : worker.attempts as owner (owner.run_id)}
  <div>
    <a href={issueLink(route, owner.issue, 'owners' in worker ? owner.run_id : undefined)}><Meta kind="id" value={owner.issue} /> · <Meta kind="state" value={owner.state} /></a>
    · {owner.phase} · {owner.occupies_slot ? 'slot occupied' : 'no slot occupied'}<small class="quiet">{owner.actor}</small>
  </div>
  {#if owner.phase === 'reserved'}<p class="warning">Preparing launch. The slot is retained until the local owner is confirmed gone.</p>
  {:else if owner.phase === 'launching'}<p class="warning">Launch unconfirmed. Inspect the launcher and session before releasing the slot. Do not retry blindly.</p>{/if}
{/each}
