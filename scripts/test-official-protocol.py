"""Official-source v9 integration, with a real read-only source and public API."""
import concurrent.futures
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import time
import urllib.error
import urllib.request
from urllib.parse import quote

ROOT=Path(__file__).resolve().parents[1]
spec=importlib.util.spec_from_file_location("fixture",ROOT/"fixtures/v9.py")
fixture=importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture)
DATASET,RUN=fixture.DATASET,fixture.RUN
BASE="http://127.0.0.1:"+os.environ.get("PULSE_TEST_API_PORT","18080")
COMPOSE=["docker","compose","-p",os.environ["PULSE_TEST_COMPOSE_PROJECT"],"--env-file","deploy/.env.example","-f","deploy/compose.yaml","-f","deploy/compose.dev.yaml"]

def sql(service,statement,*,user=None,fail=False):
    source=service=="monitor_fixture"
    p=subprocess.run(COMPOSE+["exec","-T",service,"psql","-XAt","-v","ON_ERROR_STOP=1","-U",user or ("monitor_owner" if source else "pulse_admin"),"-d","bip300_monitor" if source else "drivechain_pulse"],input=statement,text=True,capture_output=True,cwd=ROOT)
    assert (p.returncode!=0)==fail,p.stderr
    return p.stdout.strip()
def sync(*args,fail=False,env=None):
    p=subprocess.run([str(Path(os.environ.get("CARGO_TARGET_DIR", ROOT/"target"))/"debug/pulse-sync"),"--once",*args],env=env,capture_output=True,text=True)
    assert (p.returncode!=0)==fail,p.stdout+p.stderr
    return p
def get(path):
    with urllib.request.urlopen(BASE+path,timeout=15) as r:return json.load(r)
def check(name):print("PASS "+name,flush=True)
def error(path,status):
    try:get(path)
    except urllib.error.HTTPError as e:
        assert e.code==status,e.read()
        return
    raise AssertionError("expected HTTP "+str(status))

def settle():
    for _ in range(30):
        sync()
        if get("/api/v1/status")["sync_mode"]=="following":return
    raise AssertionError(get("/api/v1/status"))

def writer():
    f=fixture.Fixture()
    f.event_id=int(sql("monitor_fixture","SELECT max(id) FROM event"))
    f.sequence=int(sql("monitor_fixture",f"SELECT last_capture_seq FROM extractor_run WHERE run_id='{RUN}'"))
    f.node_sequence=int(sql("monitor_fixture",f"SELECT last_capture_seq FROM extractor_run WHERE run_id='{fixture.NODE_RUN}'"))
    return f

def commit(f,n=9):
    f.finish(n);sql("monitor_fixture","\n".join(f.statements));settle()

# A page bounded by bytes keeps the cycle paging: with a one-byte budget every
# page is a single (oversized) event, and one cycle still imports them all.
sync("--event-page-bytes","1","--max-pages-per-cycle","1000")
assert sql("postgres","SELECT cursor_value FROM ops.sync_cursors WHERE stream='source_events'")==sql("monitor_fixture","SELECT max(id) FROM event")
check("byte-bounded event pages import oversized events one at a time")
# verify-local.sh resets the setting before migrating, as on a database created before 0017: the migration sets it.
assert sql("postgres","SHOW jit",user="pulse_api")=="off"
assert sql("postgres","SHOW jit")=="on","only the API role turns JIT off"
check("the API role runs without JIT (migration 0017)")
sync("--batch-size","2","--max-pages-per-cycle","1")
settle()
# Node raw blocks are imported without their body; both source hashes stay verbatim.
BLOCKS="FROM {table} WHERE source='node' AND kind='mainchain_block'"
shape=sql("postgres","SELECT count(*),bool_and(octet_length(envelope)=0),bool_and(NOT payload #> '{monitor_event,Node,event,MainchainBlock}' ? 'raw_block') "+BLOCKS.format(table="ingest.source_events"))
assert shape.split("|")[0]!="0" and shape.endswith("|t|t"),shape
hashes="string_agg({id}||':'||encode(fact_sha256,'hex')||':'||encode(envelope_sha256,'hex'),',' ORDER BY {id}) "
source_hashes=sql("monitor_fixture","SELECT "+hashes.format(id="id")+BLOCKS.format(table="event"))
imported_hashes=sql("postgres","SELECT "+hashes.format(id="source_event_id")+BLOCKS.format(table="ingest.source_events"))
assert source_hashes==imported_hashes,(source_hashes,imported_hashes)
block_event=imported_hashes.split(":")[0]
evidence=get(f"/api/v1/datasets/{DATASET}/events/{block_event}")
assert evidence["raw_block_omitted"] and evidence["envelope_hex"]=="" and "raw_block" not in evidence["payload_json"],evidence
other=sql("postgres","SELECT min(source_event_id) FROM ingest.source_events WHERE kind<>'mainchain_block'")
assert not get(f"/api/v1/datasets/{DATASET}/events/{other}")["raw_block_omitted"]
# The migration strips rows imported in full before this change, and is idempotent.
sql("postgres",f"UPDATE ingest.source_events SET envelope='\\x01'::bytea, payload=jsonb_set(payload,'{{monitor_event,Node,event,MainchainBlock,raw_block}}','\"00\"') WHERE source_event_id={block_event}")
strip=(ROOT/"migrations/0013_strip_raw_blocks.sql").read_text()
sql("postgres",strip);sql("postgres",strip)
assert sql("postgres","SELECT count(*) "+BLOCKS.format(table="ingest.source_events")+" AND (octet_length(envelope)>0 OR payload #> '{monitor_event,Node,event,MainchainBlock}' ? 'raw_block')")=="0"
settle()
check("node raw blocks import as headers with verbatim source hashes")
# A long cycle that commits pages is alive, even after an earlier failed cycle.
sql("postgres","UPDATE ops.source_status SET sync_mode='interrupted',source_reachable=false,last_cycle_at=now()-interval '10 minutes'; UPDATE ops.sync_cursors SET updated_at=now()-interval '11 minutes'")
status=get("/api/v1/status")
assert status["sync_mode"]=="interrupted" and not status["source_reachable"],status
sql("postgres","UPDATE ops.sync_cursors SET updated_at=now() WHERE stream='source_events'")
status=get("/api/v1/status")
assert status["sync_mode"]=="catching_up" and status["source_reachable"] and not status["sync_stale"],status
settle()
assert all(int(c["imported_through"])<=int(c["source_high_water"]) for c in get("/api/v1/status")["cursors"]),get("/api/v1/status")["cursors"]
check("page progress keeps status live; high water never trails the cursor")
meta=get("/api/v1/meta")
assert meta["meta"]["projection_version"]==8,meta
assert meta["current_run"]["event_contract_version"]==9
state=get("/api/v1/observatory")
assert state["context"]["state"]=="available",state
assert state["context"]["branch"]["joint_source_status"]=="matched",state
assert not state["context"]["semantics_supported"]
assert state["state"]["treasury"]["9"]["value_sats"]=="700",state
assert state["state"]["active"]["9"]["declaration"]["declaration"]["V0"]["title"]==fixture.TITLE,state
assert all(x["hash"] is None and x["height"] is None and x["quality"]=="tip_matched" for x in state["observations"]),state
for resource in ["sidechain-instances","withdrawal-bundles","ctip/history"]:
    # Snapshot rows only; block outcomes in the bundle list are anchored facts.
    items=[x for x in get("/api/v1/"+resource)["items"] if x["kind"]!="bundle_outcome"]
    assert items and all(x["hash"] is None and x["height"] is None for x in items),(resource,items)
    assert all(x["data"]["observation_window"]["atomicity_proven"] is False for x in items)
assert get("/api/v1/protocol-messages")["items"]==[]
assert len(get("/api/v1/deposits")["items"])==1
instance_ctips=get("/api/v1/sidechain-instances/"+quote(fixture.INSTANCE,safe="")+"/ctip")["items"]
assert instance_ctips and all(x["data"]["observation_window"]["sidechain_instance_id"]==fixture.INSTANCE for x in instance_ctips),instance_ctips
bundles=get("/api/v1/withdrawal-bundles?scope=all")["items"]
assert {x["kind"] for x in bundles}=={"bundle","bundle_outcome"},bundles
outcome=next(x for x in bundles if x["kind"]=="bundle_outcome")
assert "Succeeded" in outcome["data"]["state"] and outcome["data"]["m6id"]==fixture.BUNDLE_A,outcome
pending=next(x for x in bundles if x["kind"]=="bundle")
attempt=get("/api/v1/bundle-attempts?scope=all&key="+quote(pending["entity_id"],safe=""))["items"]
assert attempt and attempt[0]["entity_id"]==pending["entity_id"],attempt
gaps=get("/api/v1/coverage")["transition_gaps"]
assert gaps and gaps[0]["gap_start_height"]==fixture.ACTIVATION+7 and gaps[0]["gap_end_height"]==fixture.ACTIVATION+9,gaps
check("official observations, unanchored windows, no rules replay")
for path in ["/api/v1/status","/api/v1/coverage","/api/v1/blocks","/api/v1/events","/api/v1/bmm/commitments","/api/v1/bmm/confirmed","/api/v1/bmm/history","/api/v1/activity"]:get(path)
block=get("/api/v1/blocks/"+fixture.HASHES[9])["block"]
assert block["chain_work"]=="10" and block["block_work"]=="1",block
bmm=get("/api/v1/bmm?slot=9")
assert bmm["slots"][0]["eligible"] is None and bmm["slots"][0]["rate"] is None,bmm
check("node absolute work and unknown historical BMM eligibility")
def order_height(x):
    return x["height"] if x["height"] is not None else (x["data"].get("observation_window") or {}).get("reference_tip_height",-1)
def pages(path):
    items,cursor=[],None
    while True:
        page=get(path+("&cursor="+cursor if cursor else ""))
        items+=page["items"];cursor=page.get("next_cursor")
        if not cursor:return items
by_block=get("/api/v1/activity?order=block&scope=all&limit=200")["items"]
assert by_block and [order_height(x) for x in by_block]==sorted((order_height(x) for x in by_block),reverse=True),by_block
assert [x["id"] for x in pages("/api/v1/activity?order=block&scope=all&limit=1")]==[x["id"] for x in by_block]
assert [x["id"] for x in pages("/api/v1/deposits?limit=1")]==[x["id"] for x in get("/api/v1/deposits?order=block&limit=200")["items"]]
error("/api/v1/activity?order=height",400)
check("histories sort by block height with a stable cursor")
for bad in ["0","169","x"]:error("/api/v1/summary?hours="+bad,400)
old=get("/api/v1/summary")["window"]
assert old["blocks"]==0 and old["from_height"]==old["to_height"]+1 and old["deposits"]==0,old
# Bring the fixture's blocks into the period, then compare every figure with the lists over the same heights.
sql("postgres","UPDATE projection.chain_headers SET block_time=now()-make_interval(mins=>(SELECT max(height) FROM projection.chain_headers)-height)")
summary=get("/api/v1/summary?hours=24")
w=summary["window"]
assert w["blocks"]==w["to_height"]-w["from_height"]+1==w["blocks_on_branch"] and w["to_height"]==summary["context"]["anchor_height"],w
span="from_height=%d&to_height=%d"%(w["from_height"],w["to_height"])
deposits=pages("/api/v1/deposits?limit=1&"+span)
assert w["deposits"]==len(deposits)==1 and w["deposited_sats"]==str(sum(int(x["data"]["value_sats"]) for x in deposits)),(w,deposits)
assert w["payouts_succeeded"]==1 and w["payouts_failed"]==0 and not w["truncated"],w
assert 0<=w["bmm_committed_blocks"]<=w["bmm_observed_blocks"]<=w["blocks"],w
sql("postgres","UPDATE projection.chain_headers SET block_time=to_timestamp(%d+(height-%d)*600)"%(1790262000,fixture.ACTIVATION))
check("the period summary counts every figure over the same block heights")
def content(x):return {k:v for k,v in x["data"].items() if k not in ("observation_window","occurrences")}
every=get("/api/v1/activity?scope=all&limit=200")["items"]
changed=get("/api/v1/activity?changes=true&scope=all&limit=200")["items"]
assert changed and {x["id"] for x in changed}<={x["id"] for x in every},changed
for entity in {x["entity_id"] for x in changed}:
    rows=sorted((x for x in every if x["entity_id"]==entity),key=lambda x:int((x["evidence"][0].get("observation_id") or 0)))
    kept=[x for i,x in enumerate(rows) if i==0 or content(x)!=content(rows[i-1])]
    assert {x["id"] for x in kept}=={x["id"] for x in changed if x["entity_id"]==entity},(entity,kept)
    # A kept row reports the latest read and total occurrences of the repeats it stands for.
    for x in (y for y in changed if y["entity_id"]==entity):
        start=next(i for i,r in enumerate(rows) if r["id"]==x["id"])
        end=next((i for i in range(start+1,len(rows)) if content(rows[i])!=content(rows[i-1])),len(rows))
        group=rows[start:end]
        assert x["observed_at"]==max(r["observed_at"] for r in group),(x,group)
        assert int(x["data"]["occurrences"])==sum(int(r["data"]["occurrences"]) for r in group),(x,group)
kinds=get("/api/v1/activity?kind=deposit,bundle_outcome&scope=all&limit=200")["items"]
assert kinds and {x["kind"] for x in kinds}<={"deposit","bundle_outcome"},kinds
assert len(kinds)==len(get("/api/v1/activity?kind=deposit&scope=all&limit=200")["items"])+len(get("/api/v1/activity?kind=bundle_outcome&scope=all&limit=200")["items"])
check("change-only histories and several kinds per query")
# New upstream source SHA is provenance, never a compatibility allowlist.
sql("monitor_fixture",f"UPDATE extractor_run SET enforcer_commit=repeat('a',40) WHERE run_id='{RUN}'")
settle();assert get("/api/v1/status")["sync_mode"]=="following"
check("compatible official update accepted without hardcoded SHA")
# Same immutable snapshot fact, newer changed occurrence: no fallback to old state.
event=fixture.fixture().events["ctip-9"]
f=writer();f.observe(event,9,consistency="changed");commit(f)
state=get("/api/v1/observatory")
assert "9" not in state["state"]["treasury"],state
latest=next(x for x in state["observations"] if x["kind"]=="ctip")
assert latest["quality"]=="unknown" and latest["hash"] is None,latest
# Fact lists report the quality and time of the latest occurrence too.
fact=next(x for x in get("/api/v1/observations?kind=ctip_snapshot")["items"] if x["kind"]=="ctip_snapshot")
assert fact["quality"]=="unknown" and fact["evidence"][0]["observation_id"],fact
assert fact["observed_at"]>=fact["first_observed_at"],fact
f=writer();f.observe(event,9);commit(f)
assert get("/api/v1/observatory")["state"]["treasury"]["9"]["value_sats"]=="700"
fact=next(x for x in get("/api/v1/observations")["items"] if x["kind"]=="ctip_snapshot")
assert fact["quality"]=="tip_matched",fact
assert all(x["quality"]=="observed" for x in get("/api/v1/chain-info")["items"])
check("latest changed occurrence cannot borrow quality from a prior occurrence")
# Time filtering uses the newer occurrence, not immutable fact creation time.
latest=get("/api/v1/ctip/history?slot=9&limit=1")["items"][0]
filtered=get("/api/v1/ctip/history?slot=9&from_time="+quote(latest["observed_at"],safe=""))["items"]
assert len(filtered)==1 and filtered[0]["id"]==latest["id"],filtered
assert not get("/api/v1/ctip/history?slot=9&time_basis=block&from_time="+quote(latest["observed_at"],safe=""))["items"]
check("repeated snapshot time filters use occurrence time; block filters exclude unanchored reads")
# Invalid latest response must hide earlier valid state, even with matching tips.
f=writer();f.event("ctip","Ctip",dict(sidechain_number=9,ctip=dict(txid="ab",vout=0,value_sats=701)),9,slot=9,snapshot=True,method="poll");commit(f)
state=get("/api/v1/observatory")
assert "9" not in state["state"]["treasury"],state
assert next(x for x in state["observations"] if x["kind"]=="ctip")["quality"]=="unknown",state
f=writer();f.observe(event,9);commit(f)
assert get("/api/v1/observatory")["state"]["treasury"]["9"]["value_sats"]=="700"
state=get("/api/v1/observatory")
treasury=next(x for x in state["context"]["families"] if x["family"]=="treasury")
assert state["context"]["state"]=="partial" and treasury["first_error_event_id"],state["context"]
check("invalid latest response cannot resurrect prior state")
# Re-reading an unchanged value adds occurrences, not history rows.
before=get("/api/v1/ctip/history?slot=9")["items"]
f=writer();f.observe(event,9);f.observe(event,9);commit(f)
after=get("/api/v1/ctip/history?slot=9")["items"]
assert len(after)==len(before),(before,after)
assert int(after[0]["data"]["occurrences"])==int(before[0]["data"]["occurrences"])+2,(before[0],after[0])
assert after[0]["observed_at"]>=before[0]["observed_at"] and after[0]["first_observed_at"]==before[0]["first_observed_at"]
# The M6 identifier is the display-order bundle txid and is searchable as such.
assert get("/api/v1/withdrawal-bundles?q="+fixture.BUNDLE_B)["items"],"bundle search"
assert get("/api/v1/withdrawal-bundles?q="+bytes.fromhex(fixture.BUNDLE_B)[::-1].hex())["items"],"bundle search in M3 byte order"
check("unchanged snapshots extend their history row; m6id searchable")
# A cursor keeps the build it started on: a re-read completes a new build without a new block, and announces
# nothing because nothing changed in meaning.
listing="/api/v1/activity?order=block&scope=all&limit=1"
first=get(listing)
whole=[x["id"] for x in get("/api/v1/activity?order=block&scope=all&limit=200")["items"]]
announced=sql("postgres","SELECT max(revision) FROM ops.pulse_updates")
f=writer();f.observe(event,9);commit(f)
assert get(listing)["context"]["build_id"]!=first["context"]["build_id"],"a re-read publishes a new build"
assert sql("postgres","SELECT max(revision) FROM ops.pulse_updates")==announced,"a re-read announces nothing"
assert first["next_cursor"]
items,cursor=first["items"],first["next_cursor"]
while cursor:
    page=get(listing+"&cursor="+cursor)
    assert page["context"]["build_id"]==first["context"]["build_id"],page["context"]
    items+=page["items"];cursor=page.get("next_cursor")
assert [x["id"] for x in items]==whole,(items,whole)
forged=json.loads(bytes.fromhex(first["next_cursor"]))
forged["build"]=str(int(get(listing)["context"]["build_id"])+1000)
error(listing+"&cursor="+json.dumps(forged,separators=(",",":")).encode().hex(),409)
check("cursors continue on their own build; a build newer than the head is refused")
# A replay re-derives every block from its checkpoint. Blocks that come out the same add no version and no history
# row (they used to add a copy each), and every block-derived list reads the same after it. A late fact for an old
# block marks it dirty; the next cycle with new data (here a re-read) replays from there.
generation=sql("postgres","SELECT projection_generation FROM ops.active_dataset")
def stripped(x):
    return {k:v for k,v in x.items() if k not in ("context","next_cursor","generated_at")}
def visible(build):
    """Block history a build reads: per block, the rows of its newest version at or below the build."""
    return sql("postgres",f"SELECT md5(coalesce(string_agg(to_jsonb(p)::text,'' ORDER BY p.hash,p.ordinal),'')) FROM (SELECT hash,height,ordinal,kind,entity_key,slot,data,quality,evidence,issue FROM projection.protocol_history p WHERE p.dataset_id='{DATASET}' AND p.generation={generation} AND p.build_id<={build} AND NOT EXISTS(SELECT 1 FROM projection.protocol_block_versions v WHERE v.dataset_id=p.dataset_id AND v.generation=p.generation AND v.hash=p.hash AND v.build_id>p.build_id AND v.build_id<={build})) p")
def head():
    return int(sql("postgres",f"SELECT build_id FROM projection.protocol_head WHERE dataset_id='{DATASET}' AND generation={generation}"))
views=["/api/v1/deposits?limit=200","/api/v1/bmm/commitments?slot=9&limit=200",
       "/api/v1/activity?order=block&kind=deposit,bundle_outcome,bmm_commitment,bmm_confirmation,instance,proposal&limit=200",
       "/api/v1/activity?order=block&kind=deposit,bundle_outcome,bmm_commitment&changes=true&limit=200"]
before=[stripped(get(v)) for v in views]
assert any(b["items"] for b in before),"the fixture has block history to compare"
seen_before=visible(head())
versions=sql("postgres","SELECT count(*)||':'||(SELECT count(*) FROM projection.protocol_history) FROM projection.protocol_block_versions")
replayed=head()
sql("postgres",f"UPDATE ops.protocol_jobs SET dirty_height={fixture.ACTIVATION}")
f=writer();f.observe(event,9);commit(f)
assert head()>replayed,"the replay published a new build"
assert sql("postgres",f"SELECT coalesce(dirty_height::text,'none') FROM ops.protocol_jobs WHERE dataset_id='{DATASET}' AND generation={generation}")=="none","the dirty mark was replayed"
assert sql("postgres","SELECT count(*)||':'||(SELECT count(*) FROM projection.protocol_history) FROM projection.protocol_block_versions")==versions,"a replay of unchanged blocks writes no copies"
assert visible(head())==seen_before,"the new head reads the same block history"
assert [stripped(get(v)) for v in views]==before,"every block-derived list reads the same after the replay"
check("a replay of unchanged blocks writes no versions and reads the same")
# Retention: a cursor's build stays readable for an hour after it stops being the head, counted from when its
# successor was published (not created). Then the cursor floor refuses it (409), even while the build is still kept
# (here a checkpoint keeps it), and block versions no admitted build can read go with their history rows.
old=get(listing)
assert old["next_cursor"]
f=writer();f.observe(event,9);commit(f)
mid=get(listing)
old_build,mid_build=int(old["context"]["build_id"]),int(mid["context"]["build_id"])
assert mid_build>old_build and mid["next_cursor"]
anchor=sql("postgres",f"SELECT hash||'|'||height FROM projection.chain_members WHERE dataset_id='{DATASET}' AND generation={generation} ORDER BY height LIMIT 1").split("|")
sql("postgres",f"INSERT INTO projection.protocol_checkpoints VALUES('{DATASET}',{generation},{old_build},'{anchor[0]}',{anchor[1]},'{{}}')")
# The old head was replaced two hours ago; the build that replaced it, created long before, was replaced just now.
sql("postgres",f"UPDATE ops.protocol_builds SET published_at=now()-interval '3 hours' WHERE dataset_id='{DATASET}' AND build_id<{mid_build}; UPDATE ops.protocol_builds SET published_at=now()-interval '2 hours',created_at=now()-interval '5 hours' WHERE build_id={mid_build}")
seen=visible(mid_build)
f=writer();f.observe(event,9);commit(f)
assert sql("postgres",f"SELECT min_build FROM ops.protocol_cursor_floor WHERE dataset_id='{DATASET}' AND generation={generation}")==str(mid_build),"the floor is the head of an hour ago"
assert sql("postgres",f"SELECT count(*) FROM ops.protocol_builds WHERE build_id={old_build}")=="1","a checkpoint keeps the build"
error(listing+"&cursor="+old["next_cursor"],409)
items,cursor=mid["items"],mid["next_cursor"]
while cursor:
    page=get(listing+"&cursor="+cursor)
    assert page["context"]["build_id"]==str(mid_build),page["context"]
    items+=page["items"];cursor=page.get("next_cursor")
assert [x["id"] for x in items]==[x["id"] for x in get("/api/v1/activity?order=block&scope=all&limit=200")["items"]]
assert visible(mid_build)==seen and visible(int(get(listing)["context"]["build_id"]))==seen,"pruning removes nothing an admitted build reads"
sql("postgres",f"DELETE FROM projection.protocol_checkpoints WHERE build_id={old_build}")
check("cursors stay readable an hour after their build is replaced, then get 409 even if the build is kept")
# Stream updates leave the replay window with a raised floor, and the newest update always stays.
oldest=sql("postgres","SELECT min(revision) FROM ops.pulse_updates")
sql("postgres",f"UPDATE ops.pulse_updates SET created_at=now()-interval '8 days' WHERE revision={oldest}")
sync()
assert int(sql("postgres","SELECT replay_floor FROM ops.active_dataset"))>int(oldest)
assert int(sql("postgres","SELECT min(revision) FROM ops.pulse_updates"))>int(oldest)
assert sql("postgres","SELECT count(*) FROM ops.pulse_updates")!="0"
check("retention prunes updates past the replay window")
# One sidechain's records as typed tables from one build, in JSON and as a ZIP of CSVs.
import csv,hashlib,io,zipfile
data=get("/api/v1/sidechains/9/dataset?format=json")
tables={t["name"]:t for t in data["tables"]}
assert list(tables)==["sidechain","deposits","treasury","withdrawals","bmm_commitments","bmm_bids"],list(tables)
def column(name,col):
    i=[c["name"] for c in tables[name]["columns"]].index(col)
    return [r[i] for r in tables[name]["rows"]]
assert all(len(r)==len(t["columns"]) for t in data["tables"] for r in t["rows"]) and not any(t["truncated"] for t in data["tables"])
deposits=pages("/api/v1/deposits?slot=9&limit=1")
assert column("deposits","txid")==[x["data"]["outpoint"]["txid"] for x in reversed(deposits)]
assert column("deposits","value_sats")==["1000"] and column("deposits","sidechain_address_hex")==["abcd"] and column("deposits","sidechain_address")==[None]
assert column("sidechain","instance_id")==[fixture.INSTANCE] and column("sidechain","ack_count")==["3"]
assert len(column("bmm_commitments","height"))==len(pages("/api/v1/bmm/commitments?slot=9&limit=200"))
assert column("bmm_commitments","committed").count("true")==1
assert column("bmm_bids","bid_sats")==["18446744073709551615"] and column("bmm_bids","committed_next_block")==[None]
rows=list(zip(column("withdrawals","row"),column("withdrawals","outcome")))
outcome=rows.index(("outcome","Succeeded"))
assert ("outcome","Submitted") in rows,rows
assert column("withdrawals","m6id_onchain")[outcome]==bytes.fromhex(fixture.BUNDLE_A)[::-1].hex()
votes=column("withdrawals","row").index("votes")
assert column("withdrawals","m6id_txid_order")[votes]==fixture.BUNDLE_B and column("withdrawals","votes_needed")[votes]==str(fixture.CONSTANTS["withdrawal_bundle_inclusion_threshold"])
# The fixture run collects confirmed fees, so no note says they are missing.
assert "observed_bmm_confirmed_fees" in fixture.CAPS and not any("confirmed merged-mining fees" in n for n in data["notes"]),data["notes"]
with urllib.request.urlopen(BASE+"/api/v1/sidechains/9/dataset",timeout=15) as r:
    assert r.headers["Content-Type"]=="application/zip" and "slot9" in r.headers["Content-Disposition"],r.headers
    archive=zipfile.ZipFile(io.BytesIO(r.read()))
manifest=json.loads(archive.read("manifest.json"))
assert sorted(archive.namelist())==sorted([t+".csv" for t in tables]+["manifest.json"]),archive.namelist()
for entry in manifest["files"]:
    body=archive.read(entry["name"])
    assert hashlib.sha256(body).hexdigest()==entry["sha256"],entry
    rows=list(csv.reader(io.StringIO(body.decode())))
    assert rows[0]==[c["name"] for c in entry["columns"]] and len(rows)-1==entry["rows"],entry
assert manifest["slot"]==9 and manifest["network"]=="betanet" and manifest["notes"]==data["notes"],manifest
narrow=get("/api/v1/sidechains/9/dataset?format=json&from_height=%d&to_height=%d"%(fixture.ACTIVATION+5,fixture.ACTIVATION+5))
assert [t["rows"] for t in narrow["tables"] if t["name"]=="bmm_commitments"][0][0][0]==str(fixture.ACTIVATION+5)
for bad in ["256/dataset","9/dataset?format=xml","9/dataset?from_height=9&to_height=1"]:error("/api/v1/sidechains/"+bad,400)
check("a sidechain dataset matches the lists and its ZIP files match the manifest")
# Figures for one sidechain agree with its dataset and with the BMM windows.
stats=get("/api/v1/sidechains/9/stats")
values=[int(v) for v in column("deposits","value_sats")]
assert stats["deposits"]["count"]==len(values) and stats["deposits"]["total_sats"]==str(sum(values)) and stats["deposits"]["max_sats"]==str(max(values)),stats["deposits"]
assert stats["bids"]["count"]==len(column("bmm_bids","txid")) and stats["bids"]["max_sats"]=="18446744073709551615",stats["bids"]
for w in stats["bmm"]["windows"]:
    m=get("/api/v1/bmm?slot=9&window_blocks=%d"%w["blocks"])["slots"][0]
    assert (w["present"],w["covered"])==(m["present"],m["covered"]),(w,m)
assert stats["bmm"]["since_activation"]["present"]==column("bmm_commitments","committed").count("true"),stats["bmm"]
assert stats["withdrawals"]["succeeded"]==1 and [p["m6id_txid_order"] for p in stats["withdrawals"]["pending"]]==[fixture.BUNDLE_B],stats["withdrawals"]
pending=stats["withdrawals"]["pending"][0]
assert pending["needed"]==fixture.CONSTANTS["withdrawal_bundle_inclusion_threshold"]+1-pending["votes"] and pending["expires_after_height"]==pending["proposal_height"]+fixture.CONSTANTS["withdrawal_bundle_max_age"],pending
series=[b["height"] for b in stats["series"]]
assert len(series)==stats["window_blocks"]==144 and series==list(range(stats["context"]["anchor_height"],stats["context"]["anchor_height"]-144,-1)),series[:3]
steps=stats["treasury"]["steps"]
assert [s["delta_sats"] for s in steps if s["change"]=="deposit"]==[str(v) for v in values],steps
# The paid withdrawal replaced the treasury; its value after comes from the reading of that output.
paid=[s for s in steps if s["change"]=="withdrawal"]
assert [(s["txid"],s["value_after_sats"]) for s in paid]==[(fixture.WITHDRAW_TXID,"700")],steps
for bad in ["256/stats","9/stats?window_blocks=24"]:error("/api/v1/sidechains/"+bad,400)
check("sidechain stats agree with its dataset and the BMM windows")
net=get("/api/v1/network")
tip=get("/api/v1/blocks?limit=1")["blocks"][0]
assert net["tip"]["hash"]==tip["hash"] and abs(net["tip"]["difficulty"]-int(tip["block_work"])*65535/2**48)<1e-12,net["tip"]
assert net["series"][0]["height"]==tip["height"] and len(net["series"])==net["blocks"]<=144,net["blocks"]
# The fixture's headers are 600 seconds apart, each with one unit of work.
assert net["interval_mean_seconds"]==net["interval_median_seconds"]==600 and abs(net["hashrate_hps"]-1/600)<1e-12,net
r=net["retarget"]
assert r["epoch_start_height"]%2016==0 and r["blocks_into_epoch"]+r["blocks_remaining"]==2016 and r["next_retarget_height"]==r["epoch_start_height"]+2016,r
# Bids are counted for the block they were offered for; a bid on the tip waits for a block not yet mined.
mined=[int(h) for h in column("bmm_bids","parent_height") if h is not None and int(h)+1<=tip["height"]]
bid_rows=[b for b in net["series"] if b["bids"]]
assert sum(b["bids"] for b in bid_rows)==len(mined) and sorted(b["height"] for b in bid_rows)==sorted({h+1 for h in mined}),(bid_rows,mined)
error("/api/v1/network?window_blocks=10",400)
check("network pace and difficulty come from the selected headers")
if os.environ.get("PULSE_BROWSER_TESTS")=="1":
    subprocess.run(["node","scripts/test-official-browser.mjs"],cwd=ROOT,check=True)
# Node observations do not promote the enforcer branch.
f=writer();f.event("mainchain_block","MainchainBlock",dict(header=fixture.header(10),raw_block="00"),10,source="node");f.tip(10,source="node");commit(f)
branch=get("/api/v1/status")["branch"]
assert branch["tip_hash"]==fixture.HASHES[9] and branch["node_tip_hash"]==fixture.HASHES[10] and branch["joint_source_status"]=="different_tips",branch
check("node advances independently without moving enforcer branch")
f=writer();f.tip(10);commit(f,10)
assert get("/api/v1/status")["branch"]["joint_source_status"]=="matched"
# The enforcer reports block 11 before the node header arrives: the selected
# branch and its protocol state are kept, never wiped or marked ambiguous.
f=writer();f.tip(11);commit(f,10)
branch=get("/api/v1/status")["branch"]
assert branch["tip_hash"]==fixture.HASHES[11] and branch["basis"]=="tip_header_missing" and branch["status"]!="ambiguous",branch
assert get("/api/v1/blocks/"+fixture.HASHES[10])["block"]["membership"]=="selected"
# Partial: an earlier test recorded an invalid CTIP fact, which bounds its family.
assert get("/api/v1/observatory")["context"]["state"] in ("available","partial")
f=writer();f.event("block_connected","BlockConnected",dict(header=fixture.official_header(11),sidechain_number=9,events=[]),11,slot=9,method="live");commit(f,10)
assert get("/api/v1/status")["branch"]["status"]!="ambiguous"
f=writer();f.event("mainchain_block","MainchainBlock",dict(header=fixture.header(11),raw_block="00"),11,source="node");f.tip(11,source="node");f.tip(11);commit(f,11)
branch=get("/api/v1/status")["branch"]
assert branch["status"]=="resolved" and branch["joint_source_status"]=="matched",branch
assert get("/api/v1/blocks/"+fixture.HASHES[11])["block"]["membership"]=="selected"
check("an enforcer tip ahead of the node header keeps the selected branch")
# Runs, their workers and the extractor status are read every cycle but written only when the monitor changed them.
rows=lambda:[sql("postgres",f"SELECT {key},ctid,xmin,xmax FROM ingest.{table} ORDER BY 1,2") for table,key in
    [("extractor_runs","run_id"),("worker_status","run_id||worker"),("extractor_status","source")]]
settle();before=rows();sync();sync()
assert all(before) and rows()==before,(before,rows())
check("a cycle with nothing new rewrites no run, worker or status row")
# Enforcer stream can be stopped while node data is imported.
sql("monitor_fixture",f"UPDATE extractor_run SET status='failed',finished_at=now(),finish_reason='test offline' WHERE run_id='{RUN}'")
f=writer();f.event("mainchain_block","MainchainBlock",dict(header=fixture.header(12),raw_block="00"),12,source="node");f.tip(12,source="node");commit(f,11)
assert get("/api/v1/blocks/"+fixture.HASHES[12])["block"]["membership"]!="selected"
check("node evidence remains importable during enforcer outage")
# Read-only source user cannot write.
sql("monitor_fixture","DELETE FROM event",user="monitor_reader",fail=True)
# The sync role appends evidence; it can annotate events but never rewrite them.
sql("postgres","UPDATE ingest.event_observations SET capture_seq=capture_seq",user="pulse_sync",fail=True)
sql("postgres","UPDATE ingest.source_events SET envelope=envelope",user="pulse_sync",fail=True)
sql("postgres","UPDATE ingest.source_events SET interpretation_error=interpretation_error WHERE false",user="pulse_sync")
# A rewritten dataset manifest is not silently adopted.
caps=sql("monitor_fixture",f"SELECT capabilities FROM dataset_manifest WHERE dataset_id='{DATASET}'")
sql("monitor_fixture",f"UPDATE dataset_manifest SET capabilities=capabilities||'[\"rewritten\"]' WHERE dataset_id='{DATASET}'")
p=sync(fail=True);assert "manifest changed" in p.stdout+p.stderr,p.stdout+p.stderr
sql("monitor_fixture",f"UPDATE dataset_manifest SET capabilities='{caps}' WHERE dataset_id='{DATASET}'");settle()
check("source credentials remain read-only")
# Restore source for reorg and conflict cases.
sql('monitor_fixture',f"UPDATE extractor_run SET status='running',finished_at=NULL,finish_reason=NULL WHERE run_id='{RUN}'")
# A new node fork remains alternative until the enforcer reports the same tip.
original=fixture.HASHES[10]
fixture.HASHES[10]='da'*32
f=writer();f.event('mainchain_block','MainchainBlock',dict(header=fixture.header(10),raw_block='01'),10,source='node');f.tip(10,source='node');commit(f,10)
assert get('/api/v1/status')['branch']['tip_hash']==fixture.HASHES[11]
f=writer();f.tip(10);commit(f,10)
branch=get('/api/v1/status')['branch']
assert branch['tip_hash']==fixture.HASHES[10] and branch['joint_source_status']=='matched',branch
assert get('/api/v1/blocks/'+original)['block']['membership']=='alternative'
assert get('/api/v1/blocks/'+fixture.HASHES[9])['block']['membership']=='selected'
check('one-block reorg retains old evidence and shares certified ancestor')
if os.environ.get("PULSE_BROWSER_TESTS")=="1":
    # No disconnect was reported for the replaced block, so its page must not claim a reorganization removed it;
    # the header imported during the enforcer outage sits past the followed tip instead.
    assert get('/api/v1/blocks/'+fixture.HASHES[12])['block']['membership']=='alternative'
    blocks=[[original,"either a reorganization left it behind, or it was a competing block"],
            [fixture.HASHES[12],"past the tip of the chain we follow"]]
    subprocess.run(["node","scripts/test-official-browser-blocks.mjs"],cwd=ROOT,check=True,env={**os.environ,"PULSE_BROWSER_BLOCKS":json.dumps(blocks)})
# Distinct content for the same immutable block is not silently selected.
f=writer();f.event('mainchain_block','MainchainBlock',dict(header=fixture.header(10),raw_block='02'),10,source='node');commit(f,10)
branch=get('/api/v1/status')['branch']
assert branch['status']=='ambiguous',branch
check('conflicting node fact blocks branch certification')
# A row committed behind the import cursor is a loud incompatibility, never a
# silently skipped fact or a foreign-key stall.
f=writer();late=f.event_id+1;f.event_id+=1
f.event("mainchain_block","MainchainBlock",dict(header=fixture.header(13),raw_block="00"),13,source="node");commit(f,10)
f=writer();f.event_id=late-1
f.event("mainchain_block","MainchainBlock",dict(header=fixture.header(14),raw_block="00"),14,source="node");f.finish(10)
sql("monitor_fixture","\n".join(f.statements[:-1]))
p=sync(fail=True)
assert "committed behind the import cursor" in p.stdout+p.stderr,p.stdout+p.stderr
assert get("/api/v1/status")["sync_mode"]=="incompatible"
sql("monitor_fixture",f"DELETE FROM event_observation WHERE event_id={late}; DELETE FROM event WHERE id={late}")
settle()
check("a row committed behind the import cursor stops sync loudly")
# Rewriting an already imported monitor row is detected and recorded.
def tampered(stream,change,restore):
    audited="SELECT stream,next_id FROM ops.import_audit ORDER BY stream"
    before=sql("postgres",audited)
    sql("monitor_fixture",change)
    p=sync(fail=True)
    assert "content differs" in p.stdout+p.stderr and stream in p.stdout+p.stderr,p.stdout+p.stderr
    assert sql("postgres",audited)==before,"an audit that fails must not advance"
    sql("monitor_fixture",restore);settle()
first_event=sql("monitor_fixture","SELECT min(id) FROM event")
tampered("source_events",f"UPDATE event SET envelope_sha256=sha256('x') WHERE id={first_event}",
    f"UPDATE event SET envelope_sha256=sha256(envelope) WHERE id={first_event}")
first_observation=sql("monitor_fixture","SELECT min(observation_id) FROM event_observation")
tampered("event_observations",f"UPDATE event_observation SET capture_seq=capture_seq+100000 WHERE observation_id={first_observation}",
    f"UPDATE event_observation SET capture_seq=capture_seq-100000 WHERE observation_id={first_observation}")
group=sql("monitor_fixture","SELECT snapshot_group_id FROM event_observation WHERE snapshot_group_id IS NOT NULL ORDER BY observation_id LIMIT 1")
original=sql("monitor_fixture",f"SELECT consistency FROM snapshot_group WHERE snapshot_group_id='{group}'")
tampered("event_observations",f"UPDATE snapshot_group SET consistency='unknown' WHERE snapshot_group_id='{group}'",
    f"UPDATE snapshot_group SET consistency='{original}' WHERE snapshot_group_id='{group}'")
first_tip=sql("monitor_fixture","SELECT min(tip_observation_id) FROM tip_observation")
tampered("tip_observations",f"UPDATE tip_observation SET capture_seq=capture_seq+100000 WHERE tip_observation_id={first_tip}",
    f"UPDATE tip_observation SET capture_seq=capture_seq-100000 WHERE tip_observation_id={first_tip}")
first_revision=sql("monitor_fixture","SELECT min(revision_id) FROM history_coverage_revision")
tampered("coverage_revisions",f"UPDATE history_coverage_revision SET row_data=row_data||'{{\"tampered\":1}}' WHERE revision_id={first_revision}",
    f"UPDATE history_coverage_revision SET row_data=row_data-'tampered' WHERE revision_id={first_revision}")
assert int(sql("postgres","SELECT count(*) FROM ingest.import_conflicts"))==5
check("rewritten imported rows are detected in every audited stream")
