import { notFound } from "next/navigation";
import { WithdrawalDetail } from "@/components/withdrawal-detail";
import { ApiFailure } from "@/lib/api";
import { readRecord, requestNetwork } from "@/lib/network-server";
import { readWithdrawal, rebuilding } from "@/lib/withdrawals";
export const dynamic = "force-dynamic";
export default async function Page({params,searchParams}:{params:Promise<{dataset:string;m6id:string}>;searchParams:Promise<{network?:string|string[]}>}) {
  const {dataset,m6id}=await params;
  if(!/^[0-9a-f-]{36}$/i.test(dataset)||!/^[0-9a-f]{64}$/i.test(m6id))notFound();
  const id=m6id.toLowerCase(), network=await requestNetwork((await searchParams).network);
  // A network whose API knows the dataset but has no record of this id is not the one that does. While a network
  // rebuilds after a chain change its histories read empty, which proves nothing: keep it and say so on the page.
  const initial=await readRecord(network,`/datasets/${dataset}/withdrawals/${id}`,async base=>{
    const w=await readWithdrawal(dataset,id,base);
    if(!w.readings.length&&!w.outcomes.length&&!rebuilding(w.context))throw new ApiFailure(404);
    return w;
  });
  return <WithdrawalDetail dataset={dataset} m6id={id} initial={initial}/>;
}
