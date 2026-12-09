import { getJson } from "@/lib/api";
import { at, object, onChainM6id } from "@/lib/protocol";
import { outcomeOf } from "@/lib/explain";
import type { ProtocolItem, ProtocolPage } from "@/lib/types";

/** One withdrawal attempt: a bundle proposed in one slot at one height, with the records of its stages. */
export type Attempt = { slot?: number; m6id: string; proposed?: number; reading?: ProtocolItem; outcomes: ProtocolItem[]; ambiguous: boolean };

/** Pages of a history read one after another, up to a cap; `next` continues where the cap cut it short. */
export type Pages = { items: ProtocolItem[]; more: boolean; next?: string; context?: ProtocolPage["context"] };

/**
 * Reads `path` (an API path with its query) from cursor `from` (the newest page when absent) and follows `next_cursor`
 * for at most `maxPages` pages. A cursor pins the build it was issued in, so the pages read together are consistent.
 */
export async function readPages(path: string, maxPages: number, base?: string, signal?: AbortSignal, from?: string): Promise<Pages> {
  const pages: ProtocolPage[] = [];
  let cursor: string | null | undefined = from;
  do {
    pages.push(await getJson<ProtocolPage>(`${path}${cursor ? `&cursor=${encodeURIComponent(cursor)}` : ""}`, base, signal));
    cursor = pages[pages.length - 1].next_cursor;
  } while (cursor && pages.length < maxPages);
  return { items: pages.flatMap(p => p.items), more: !!cursor, next: cursor ?? undefined, context: pages[0]?.context };
}

/** While the projection is rebuilt after a chain change, histories read empty; an empty answer then proves nothing. */
export function rebuilding(context: ProtocolPage["context"] | undefined): boolean {
  return context?.state === "catching_up" || context?.state === "awaiting_data";
}

/** The M6 id a bundle reading or outcome names, as stored (transaction-id byte order). */
export function storedM6id(item: ProtocolItem): string {
  return String((item.kind === "bundle" ? at(item.data, "bundle", "m6id") : object(item.data).m6id) ?? "");
}

/** Whether a stored M6 id is the one asked for, written in either byte order. */
export function sameM6id(stored: string, asked: string): boolean {
  const a = asked.toLowerCase();
  return !!stored && (stored.toLowerCase() === a || onChainM6id(stored).toLowerCase() === a);
}

/** The page of one withdrawal. The id is written in M3 order, as pools and the coinbase vote message show it. */
export function withdrawalHref(dataset: string | undefined, stored: string): string | undefined {
  return dataset && /^[0-9a-f]{64}$/i.test(stored) ? `/datasets/${dataset}/withdrawals/${onChainM6id(stored).toLowerCase()}` : undefined;
}

/** Pages read for one withdrawal's records; one id has few, so the cap is only a guard. */
const WITHDRAWAL_PAGES = 10;

/**
 * Everything recorded for one M6 id (either byte order) in one dataset, on the followed chain only: an outcome in a
 * block a reorganization removed must not read as a payout. `readings` is each attempt's newest vote reading (with
 * whether it is still pending); `outcomes` is every block record (put up for a vote, paid, failed), which the
 * latest-only bundle list would collapse to the last one.
 */
export type Withdrawal = { readings: ProtocolItem[]; outcomes: ProtocolItem[]; more: boolean; context?: ProtocolPage["context"] };

/** Two answers describe the same published state: same dataset, projection generation and build. */
function sameSnapshot(a: ProtocolPage["context"] | undefined, b: ProtocolPage["context"] | undefined): boolean {
  return !!a && !!b && a.meta.dataset_id === b.meta.dataset_id && a.meta.projection_generation === b.meta.projection_generation && a.build_id === b.build_id;
}

/** The two reads of a withdrawal came from different published states (a new block or a reorganization between them). */
export class SnapshotMismatch extends Error {
  constructor() { super("The withdrawal's records changed while they were read"); }
}

export async function readWithdrawal(dataset: string, m6id: string, base?: string, signal?: AbortSignal): Promise<Withdrawal> {
  const q = `dataset=${encodeURIComponent(dataset)}&q=${encodeURIComponent(m6id)}&limit=200`;
  // The vote readings and the block outcomes are two requests, each its own snapshot. Joined, they must describe the
  // same state, or a payout from a branch a reorganization just replaced could appear beside readings of the new one.
  for (let attempt = 0; attempt < 3; attempt++) {
    const [readings, outcomes] = await Promise.all([
      readPages(`/api/v1/bundle-attempts?${q}`, WITHDRAWAL_PAGES, base, signal),
      readPages(`/api/v1/activity?${q}&kind=bundle_outcome&order=block`, WITHDRAWAL_PAGES, base, signal),
    ]);
    // While either is being rebuilt, nothing read now can be stated; the page says so.
    const rebuilt = [readings.context, outcomes.context].find(rebuilding);
    if (rebuilt) return { readings: [], outcomes: [], more: false, context: rebuilt };
    if (!sameSnapshot(readings.context, outcomes.context)) continue;
    // The search also matches transaction and other ids: keep only this withdrawal's records.
    const mine = (i: ProtocolItem) => sameM6id(storedM6id(i), m6id);
    return {
      readings: readings.items.filter(i => i.kind === "bundle" && mine(i)),
      outcomes: outcomes.items.filter(i => i.kind === "bundle_outcome" && mine(i)),
      more: readings.more || outcomes.more,
      context: readings.context,
    };
  }
  throw new SnapshotMismatch();
}

/**
 * Joins a bundle's records into one row per attempt. A vote reading and its "Submitted" outcome
 * share the proposal height; a payout or failure names only the M6 id, so it goes to the latest
 * attempt proposed before it that has not ended, and is marked ambiguous when more than one could match.
 */
export function attempts(items: ProtocolItem[]): Attempt[] {
  // The same id in two slots is two withdrawals: the slot is part of the key.
  const byId = new Map<string, Attempt[]>();
  const idOf = (i: ProtocolItem) => `${i.slot ?? "?"}:${storedM6id(i)}`;
  const attempt = (i: ProtocolItem, proposed: number | undefined) => {
    const list = byId.get(idOf(i)) ?? [];
    byId.set(idOf(i), list);
    let a = list.find(x => x.proposed === proposed);
    if (!a) list.push(a = { slot: i.slot ?? undefined, m6id: storedM6id(i), proposed, outcomes: [], ambiguous: false });
    return a;
  };
  const finals: ProtocolItem[] = [];
  for (const i of items) {
    if (i.kind === "bundle") {
      const proposed = at(i.data, "bundle", "proposal_height");
      attempt(i, typeof proposed === "number" ? proposed : undefined).reading = i;
    } else if (outcomeOf(i) === "Submitted") attempt(i, i.height ?? undefined).outcomes.push(i);
    else finals.push(i);
  }
  const ended = (a: Attempt) => a.outcomes.some(o => outcomeOf(o) !== "Submitted");
  for (const i of finals.sort((x, y) => (x.height ?? Infinity) - (y.height ?? Infinity))) {
    const height = i.height ?? Infinity;
    // Attempts already paid or failed cannot end again.
    const before = (byId.get(idOf(i)) ?? []).filter(a => !ended(a) && (a.proposed == null || a.proposed <= height));
    const target = before.sort((x, y) => (y.proposed ?? -1) - (x.proposed ?? -1))[0];
    if (target) {
      target.outcomes.push(i);
      if (before.length > 1) target.ambiguous = true;
    } else {
      // An ending with no open attempt to belong to is its own row, never merged into another ending's.
      const list = byId.get(idOf(i)) ?? [];
      byId.set(idOf(i), list);
      list.push({ slot: i.slot ?? undefined, m6id: storedM6id(i), outcomes: [i], ambiguous: false });
    }
  }
  return [...byId.values()].flat().sort((x, y) => (y.proposed ?? -1) - (x.proposed ?? -1));
}

/** A stable key for an attempt: its slot, id and proposal height, or the record that ended it when that is unknown. */
export function attemptKey(a: Attempt): string {
  return `${a.slot ?? "?"}:${a.m6id}:${a.proposed ?? `unmatched:${a.outcomes[0]?.id ?? a.reading?.id ?? "?"}`}`;
}

/** The block record that ended an attempt (paid or failed), if any. */
export function finalOf(a: Attempt): ProtocolItem | undefined {
  return a.outcomes.find(o => outcomeOf(o) !== "Submitted");
}

/**
 * An attempt's state in the words the outcome records use. A reading is pending only while the newest complete
 * reading of its slot still lists it; with no complete reading to compare against, the current state is unknown.
 */
export function attemptState(a: Attempt): string {
  const final = finalOf(a), outcome = final ? outcomeOf(final) : undefined, r = a.reading;
  if (outcome) return outcome;
  if (!r) return "Submitted";
  return r.is_current === false ? "no longer pending" : r.is_current === true ? "pending" : "last seen pending; current state unknown";
}
