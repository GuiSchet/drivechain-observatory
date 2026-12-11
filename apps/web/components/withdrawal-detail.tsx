"use client";
import Link from "next/link";
import { useQuery } from "@tanstack/react-query";
import { at, onChainM6id } from "@/lib/protocol";
import { blockNumber, outcomeOf, sidechainLabel, timeAgo } from "@/lib/explain";
import { n, useNetworkParams, useSidechainNames } from "@/lib/live";
import { readingTip } from "@/lib/activity";
import { useSidechainStats } from "@/lib/stats";
import { attemptKey, attempts, attemptState, finalOf, readWithdrawal, rebuilding, type Attempt, type Withdrawal } from "@/lib/withdrawals";
import type { ProtocolItem } from "@/lib/types";
import { ConfidenceChip, CopyHash } from "@/components/learn/primitives";
import { ProjectionNote, VoteCard, VoteHistory } from "@/components/live/money";
import { useNow } from "@/components/live/basics";

/** What one record of an attempt says, in words. */
function stageText(i: ProtocolItem): string {
  if (i.kind === "bundle") {
    const votes = at(i.data, "bundle", "vote_count");
    // A history row stands for every later reading of the same count; its tip is the first of them.
    return `Vote count ${n(typeof votes === "number" ? votes : undefined)}, first read at tip ${n(readingTip(i))}`;
  }
  const outcome = outcomeOf(i);
  return outcome === "Submitted" ? `Put up for a vote in ${blockNumber(i.height)}`
    : outcome === "Succeeded" ? `Paid out in ${blockNumber(i.height)}`
    : outcome === "Failed" ? `Failed in ${blockNumber(i.height)}`
    : `${outcome ?? "Outcome"} in ${blockNumber(i.height)}`;
}

function AttemptSection({ a, dataset, now, slotLabel }: { a: Attempt; dataset: string; now: number; slotLabel?: string }) {
  const { params } = useNetworkParams();
  const stats = useSidechainStats(a.slot, 144, dataset).data;
  const final = finalOf(a), r = a.reading, state = attemptState(a);
  // The projection belongs to the pending attempt: same id and proposal height.
  const projection = r && r.is_current !== false && !final
    ? stats?.withdrawals.pending.find(p => p.m6id_txid_order === a.m6id && (a.proposed == null || p.proposal_height === a.proposed)) : undefined;
  const seq = final ? at(final.data, "state", "Succeeded", "sequence_number") : undefined;
  const payout = seq != null ? stats?.treasury.steps.find(s => s.change === "withdrawal" && s.sequence === String(seq))?.txid : undefined;
  // In the order they were recorded: block records by height, the vote reading by the tip it was first read at.
  const at_ = (i: ProtocolItem) => (i.kind === "bundle" ? readingTip(i) : i.height) ?? Infinity;
  const stages = [...a.outcomes, ...(r ? [r] : [])].sort((x, y) => at_(x) - at_(y));
  return <section className="panel compact-panel">
    <h2>{a.proposed != null ? `Proposed in ${blockNumber(a.proposed)}` : "Proposal block not recorded"}{slotLabel ? ` · ${slotLabel}` : ""}</h2>
    <p>State: <strong>{state}</strong>.{a.ambiguous ? " This id was proposed more than once; this outcome may belong to another proposal." : ""}</p>
    {/* Count, tip, threshold and age all from the one reading the projection is built on. */}
    {projection && <VoteCard title="Votes so far" subtitle={`read at tip ${n(projection.confirmed_at_tip_height ?? projection.read_at_tip_height)}`}
      votes={projection.votes ?? undefined} threshold={projection.threshold ?? params.withdrawalThreshold} age={projection.age ?? undefined} maxAge={projection.max_age ?? params.withdrawalMaxAge} expiryNote={false}
      footer={<><ProjectionNote p={projection} technical/>{r && <VoteHistory item={r} threshold={params.withdrawalThreshold} showThreshold full dataset={dataset}/>}</>}/>}
    {!projection && r && <VoteHistory item={r} threshold={params.withdrawalThreshold} full dataset={dataset}/>}
    <h3>Its records</h3>
    <ol className="activity-feed">{stages.map(i => <li key={i.id}><div className="activity-body">
      <p>{stageText(i)}.{outcomeOf(i) === "Succeeded" && <> Payout transaction: <CopyHash value={payout}/></>}</p>
      <div className="activity-meta"><span>{timeAgo(i.block_time ?? i.observed_at, now)}</span><ConfidenceChip quality={i.quality}/>
        {i.evidence[0] && <Link href={`/datasets/${dataset}/events/${i.evidence[0].event_id}`}>Evidence</Link>}
        {i.hash && <Link href={`/datasets/${dataset}/blocks/${i.hash}`}>Block</Link>}</div>
    </div></li>)}</ol>
  </section>;
}

export function WithdrawalDetail({ dataset, m6id, initial }: { dataset: string; m6id: string; initial: Withdrawal | null }) {
  const query = useQuery({ queryKey: ["protocol", "withdrawal", dataset, m6id], initialData: initial ?? undefined,
    queryFn: ({ signal }) => readWithdrawal(dataset, m6id, undefined, signal) });
  const names = useSidechainNames(), now = useNow(30_000), { params: network } = useNetworkParams();
  const w = query.data, items = w ? [...w.readings, ...w.outcomes] : [];
  const rows = attempts(items), slots = [...new Set(rows.map(a => a.slot))];
  const slot = slots.length === 1 ? slots[0] : undefined, stored = rows[0]?.m6id;
  return <main className="detail-shell">
    {slot != null ? <Link className="text-link" href={`/sidechains/${slot}`}>← {sidechainLabel(slot, names)}</Link> : <Link className="text-link" href="/learn/withdrawals">← Withdrawals</Link>}
    <div className="eyebrow">WITHDRAWAL</div>
    <h1>{slot != null ? `Withdrawal from ${sidechainLabel(slot, names)}` : "Withdrawal"}</h1>
    {query.isError && (w
      ? <p className="inline-notice" role="status">Could not refresh; showing the last loaded view.</p>
      : <p className="inline-notice" role="status">The API is unavailable right now.</p>)}
    {!w && !query.isError && <p role="status">Loading the withdrawal…</p>}
    {w && !items.length && (rebuilding(w.context)
      ? <p className="lede" role="status">The records are being rebuilt after a chain change; this page fills in again shortly.</p>
      : <p className="lede">No withdrawal with this id is recorded on the chain we follow. <Link className="text-link" href={`/search?q=${m6id}`}>Search for it</Link></p>)}
    {!!items.length && <>
      <p className="lede">A bundle of withdrawals from the sidechain, proposed to L1 miners for a vote. It is paid only if more than {n(network.withdrawalThreshold)} votes come in before it gets too old. <Link className="text-link" href="/learn/withdrawals">How withdrawals work</Link></p>
      <dl className="mini-facts">
        <dt>M6 id</dt><dd><CopyHash value={stored ? onChainM6id(stored) : m6id} full/> <span className="muted">as the coinbase vote message (M3) and mining pools show it</span></dd>
        {stored && <><dt>As a transaction id</dt><dd><CopyHash value={stored} full/></dd></>}
      </dl>
      {w?.more && <p className="inline-notice">This id has more records than this page reads; the oldest attempts are not listed.</p>}
      {rows.map(a => <AttemptSection key={attemptKey(a)} a={a} dataset={dataset} now={now}
        slotLabel={slots.length > 1 ? sidechainLabel(a.slot ?? null, names) : undefined}/>)}
    </>}
  </main>;
}
