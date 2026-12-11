"use client";
import Link from "next/link";
import { useInfiniteQuery } from "@tanstack/react-query";
import { getJson } from "@/lib/api";
import { at, onChainM6id } from "@/lib/protocol";
import { outcomeOf } from "@/lib/explain";
import { n, proofHref } from "@/lib/live";
import { readingTip } from "@/lib/activity";
import { attemptKey, attempts, attemptState, finalOf, withdrawalHref } from "@/lib/withdrawals";
import type { ProtocolItem, ProtocolPage, SidechainStats } from "@/lib/types";
import { ConfidenceChip, CopyHash, LivePanel, Stat } from "@/components/learn/primitives";
import { WithdrawalOutcomes, WithdrawalVotes } from "@/components/live/money";
import { OlderButton } from "@/components/live/basics";

/** Every bundle this slot has had, pending or finished: one row per attempt, with its stages. */
function BundleTable({ slot, stats }: { slot: number; stats?: SidechainStats }) {
  // Each attempt's newest records, newest proposals first; older ones load on request.
  const tableKey = ["protocol", "bundle-attempts", "table", slot];
  const page = useInfiniteQuery({
    queryKey: tableKey, initialPageParam: "",
    queryFn: ({ pageParam, signal }) => getJson<ProtocolPage>(`/api/v1/bundle-attempts?slot=${slot}&limit=200${pageParam ? `&cursor=${encodeURIComponent(pageParam)}` : ""}`, undefined, signal),
    getNextPageParam: last => last.next_cursor ?? undefined,
  });
  const items = page.data?.pages.flatMap(p => p.items) ?? [], dataset = page.data?.pages[0]?.context.meta.dataset_id;
  const rows = attempts(items);
  const payouts = new Map((stats?.treasury.steps ?? []).filter(s => s.change === "withdrawal").map(s => [s.sequence, s.txid]));
  return <LivePanel title="Every withdrawal bundle" status={{ pending: page.isPending, error: page.isError && !items.length, empty: !items.length, emptyText: "This sidechain has not proposed a withdrawal bundle yet." }}
    footer="One row per bundle proposal, joining its records: put up for a vote (Submitted, recorded in a block), the last vote reading while pending, and the payout or failure recorded in a block. M6 ids are in M3 order, as the coinbase vote message and mining pools show them.">
    <div className="table-scroll"><table className="data-table">
      <thead><tr><th>M6 id</th><th className="num">Proposed in</th><th>State</th><th className="num">Votes</th><th className="num">At block</th><th>Payout transaction</th><th>Quality</th><th>Evidence</th></tr></thead>
      <tbody>{rows.map(a => {
        const final = finalOf(a), outcome = final ? outcomeOf(final) : undefined;
        const r = a.reading, votes = r ? at(r.data, "bundle", "vote_count") : undefined;
        const seq = final ? at(final.data, "state", "Succeeded", "sequence_number") : undefined;
        const state = attemptState(a);
        const latest = final ?? r ?? a.outcomes[0];
        const stages = [...a.outcomes.filter(o => o !== final), r, final].filter((x): x is ProtocolItem => !!x);
        return <tr key={attemptKey(a)}>
          <td><CopyHash value={a.m6id ? onChainM6id(a.m6id) : undefined} href={withdrawalHref(dataset, a.m6id)}/></td>
          <td className="num">{a.proposed != null ? n(a.proposed) : "—"}</td>
          <td>{state}{a.ambiguous ? <span className="muted"> · this id was proposed more than once; the outcome may belong to another proposal</span> : null}</td>
          <td className="num">{typeof votes === "number" ? n(votes) : "—"}</td>
          <td className="num">{final?.height != null ? n(final.height) : r && readingTip(r) != null ? `tip ${n(readingTip(r))}` : a.proposed != null ? n(a.proposed) : "—"}</td>
          <td>{outcome === "Succeeded" ? <CopyHash value={payouts.get(seq != null ? String(seq) : null) ?? undefined}/> : <span className="muted">—</span>}</td>
          <td><ConfidenceChip quality={latest?.quality ?? null}/></td>
          <td>{stages.map((i, k) => { const proof = proofHref(i, dataset); return proof ? <Link key={i.id} className="proof-link" href={proof}>{k ? " · " : ""}{i.kind === "bundle" ? "votes" : (outcomeOf(i) ?? "outcome").toLowerCase()}</Link> : null; })}</td>
        </tr>;
      })}</tbody>
    </table></div>
    <OlderButton result={page} queryKey={tableKey} label="Show older bundles"/>
  </LivePanel>;
}

export function WithdrawalsSection({ slot, stats, technical }: { slot: number; stats?: SidechainStats; technical: boolean }) {
  const w = stats?.withdrawals;
  return <>
    {technical && w && <div className="stat-grid compact-stats">
      <Stat label="Pending" value={n(w.pending.length)}/>
      <Stat label="Paid out" value={n(w.succeeded)} quality={w.succeeded ? "observed" : undefined}/>
      <Stat label="Failed" value={n(w.failed)} quality={w.failed ? "observed" : undefined}/>
      <Stat label="Put up for a vote" value={n(w.submitted)} hint="Submitted outcomes recorded in blocks"/>
    </div>}
    <WithdrawalVotes slot={slot} projections={w?.pending} technical={technical}/>
    {technical ? <BundleTable slot={slot} stats={stats}/> : <WithdrawalOutcomes slot={slot} paged/>}
  </>;
}
