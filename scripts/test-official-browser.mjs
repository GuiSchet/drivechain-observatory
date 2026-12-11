// Browser assertions against the running, isolated official-source API fixture.
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {mkdirSync} from 'node:fs';
const {chromium}=await import(process.env.PULSE_PLAYWRIGHT_MODULE??'playwright');
const base='http://127.0.0.1:13000';
const web=spawn(process.execPath,['node_modules/next/dist/bin/next','start','--hostname','127.0.0.1','--port','13000'],{cwd:new URL('../apps/web/',import.meta.url),stdio:'ignore'});
const artifacts=process.env.PULSE_BROWSER_ARTIFACTS??'/tmp/drivechain-observatory-browser-official';
mkdirSync(artifacts,{recursive:true});
let browser;
try {
  let ready=false;
  for(let i=0;i<80;i++){try{if((await fetch(base)).ok){ready=true;break;}}catch{}await new Promise(r=>setTimeout(r,250));}
  assert(ready,'Next must become ready');
  browser=await chromium.launch({headless:true,executablePath:process.env.PULSE_BROWSER_EXECUTABLE});
  const page=await browser.newPage({viewport:{width:1440,height:1000},reducedMotion:'reduce'});
  const errors=[];page.on('pageerror',e=>errors.push(e.message));
  const api=async path=>(await fetch(`http://127.0.0.1:${process.env.PULSE_TEST_API_PORT??'18080'}`+path)).json();
  const body=async()=>await page.locator('body').innerText();
  const meta=await api('/api/v1/meta');
  const unit=meta.native_asset.symbol;
  const constants=(await api('/api/v1/chain-info?limit=1')).items[0].data.bip300_constants;

  // The home page leads into the first lesson.
  await page.goto(base);
  await page.getByRole('heading',{name:'Learn drivechains by watching one run.'}).waitFor();
  // The header fills from /status after hydration; wait for it rather than racing it.
  await page.locator('.live-pill',{hasText:meta.dataset.network_id}).waitFor();
  await page.getByRole('link',{name:'Start learning'}).click();
  await page.getByRole('heading',{name:'What is a drivechain?',exact:true}).waitFor();
  await page.getByText('Live on Betanet').first().waitFor();

  // Protocol numbers come from the enforcer's reported parameters, with the strict rule.
  await page.goto(base+'/learn/creating-a-sidechain');
  await page.getByText(`> ${constants.unused_sidechain_slot_activation_threshold.toLocaleString('en-US')} votes`,{exact:true}).first().waitFor();
  await page.getByText(`> ${constants.used_sidechain_slot_activation_threshold.toLocaleString('en-US')} votes`,{exact:true}).first().waitFor();
  await page.getByRole('link',{name:/BIP300 · M2, ACK sidechain proposal/}).first().waitFor();
  // The vote message is shown as each document defines it, and Betanet's own header is named.
  await page.getByText('Go deeper: what the messages look like, in each document').click();
  await page.getByRole('cell',{name:'D6E1C5DF'}).waitFor();
  await page.getByText(`at least ${(constants.unused_sidechain_slot_activation_threshold+1).toLocaleString('en-US')} within`).first().waitFor();

  // A pending bundle is shown against the observed threshold and age limit.
  await page.goto(base+'/learn/withdrawals');
  await page.getByText(`needs at least ${(constants.withdrawal_bundle_inclusion_threshold+1).toLocaleString('en-US')}`).first().waitFor();
  await page.getByRole('heading',{name:'What protects the coins in a treasury'}).waitFor();
  await page.getByText(`limit ${constants.withdrawal_bundle_max_age.toLocaleString('en-US')} blocks`).first().waitFor();

  // An exact u64 bid keeps every digit.
  await page.goto(base+'/learn/merged-mining');
  await page.getByText(`18,446,744,073,709,551,615 ${unit}`,{exact:true}).first().waitFor();
  await page.screenshot({path:artifacts+'/merged-mining.png',fullPage:true});

  // A sidechain's story shows its exact treasury output.
  await page.goto(base+'/sidechains/9');
  await page.getByRole('heading',{name:'Its story so far'}).waitFor();
  await page.getByText(`700 ${unit}`,{exact:false}).first().waitFor();
  await page.screenshot({path:artifacts+'/sidechain.png',fullPage:true});

  // Data quality uses the coverage window the API reports.
  const coverage=await api('/api/v1/coverage');
  await page.goto(base+'/learn/how-we-know');
  await page.getByText(`Readings in the last ${coverage.observation_quality.window_hours} hours`).first().waitFor();
  // The total counts every reading, including those taken while the tip moved (the fixture has one).
  const quality=coverage.observation_quality, consistency=quality.consistency, count=k=>Number(consistency[k]??0).toLocaleString('en-US');
  assert(Number(consistency.changed??0)>0,'the fixture has a reading taken while the tip moved');
  const readings=page.locator('.stat',{hasText:'Readings in the last'});
  assert.equal(await readings.locator('strong').innerText(),Number(quality.snapshot_groups).toLocaleString('en-US'),'the reading total includes every class');
  await readings.getByText(`${count('tip_matched')} at a stable tip, ${count('changed')} while the tip moved, ${count('unknown')} unknown`).waitFor();

  // Every glossary term links back to a lesson.
  await page.goto(base+'/glossary#ctip');
  await page.getByRole('heading',{name:'CTIP (treasury output)'}).waitFor();

  // Live activity reads block by block, newest first, starting at the selected tip.
  await page.goto(base+'/live');
  await page.locator('.timeline-blocks .tl-tag',{hasText:'newest'}).waitFor();
  const firstBlock=(await page.locator('.timeline-blocks .tl-head strong').first().textContent()).replace(/\D/g,'');
  assert.equal(Number(firstBlock),(await api('/api/v1/blocks?limit=1')).blocks[0].height,'live starts at the newest block');

  // Search reaches the block page: what happened first, its proof one click away.
  const tip=(await api('/api/v1/blocks?limit=1')).blocks[0];
  await page.goto(`${base}/search?q=${tip.height}`);
  await page.getByRole('link',{name:new RegExp(`Block ${tip.height.toLocaleString('en-US')}`)}).click();
  await page.getByRole('heading',{name:'What happened in this block'}).waitFor();
  await page.getByText('Go deeper: how we know').click();
  await page.getByText('You are looking at evidence.').first().waitFor();
  assert(!(await body()).includes('Coinbase messages'),'block detail still lists coinbase messages');
  // A proof opens with what the record says in words; the exact JSON sits behind it.
  await page.getByRole('link',{name:'report'}).first().click();
  await page.getByRole('heading',{name:'What it says'}).waitFor();
  await page.getByRole('heading',{name:/^Enforcer report for /}).waitFor();
  await page.getByText('Go deeper: the exact record').waitFor();

  // The about page shows the donation address and its QR code.
  await page.goto(base+'/about');
  await page.getByRole('heading',{name:'Help the project'}).waitFor();
  await page.getByText('bc1qkh8xcznxzd2l3useajnz22pwsdtthwhp56kt6m',{exact:true}).waitFor();
  assert.equal(await page.locator('.donate-qr svg').count(),1,'the donation QR code must render');

  // Each lesson offers its question to three assistants; about shows how to reach the maintainer.
  await page.goto(base+'/learn/withdrawals');
  const asks=page.locator('.ask-ai-buttons a');
  assert.equal(await asks.count(),3,'three Ask AI links');
  const claude=new URL(await asks.nth(1).getAttribute('href'));
  assert.equal(claude.origin+claude.pathname,'https://claude.ai/new');
  assert(claude.searchParams.get('q').includes('Withdrawals by miner vote')&&claude.searchParams.get('q').includes('/learn/withdrawals'),'prompt names the lesson');
  await page.goto(base+'/about');
  await page.locator('.about-section',{hasText:'About us'}).getByText('guischet',{exact:true}).waitFor();
  assert(!(await page.locator('.site-footer').innerText()).includes('Discord'),'Discord appears only in About us');

  // While the API catches up with a block it withholds state: that must read as updating, never as zero.
  await page.route('**/api/v1/observatory',async route=>{
    const real=await (await route.fetch()).json();
    await route.fulfill({json:{...real,context:{...real.context,state:'catching_up'},state:{}}});
  });
  await page.goto(base+'/sidechains');
  await page.getByText('is being updated to the newest block').waitFor();
  assert(!/\b256 of 256 slots are empty/.test(await body()),'an empty state must not read as 256 empty slots');
  await page.goto(base);
  await page.locator('.stat',{hasText:'Active sidechains'}).getByText('Updating…').waitFor();
  assert.equal(await page.locator('.stat',{hasText:'Withdrawals being voted on'}).locator('strong').innerText(),'Updating…');
  await page.unroute('**/api/v1/observatory',{behavior:'ignoreErrors'});
  // A family that failed to read is unknown, even when the rest of the state is fine.
  await page.route('**/api/v1/observatory',async route=>{
    const real=await (await route.fetch()).json();
    const families=real.context.families.map(f=>f.family==='treasury'?{...f,first_error_event_id:'1'}:f);
    await route.fulfill({json:{...real,context:{...real.context,state:'partial',families}}});
  });
  await page.goto(base);
  assert.equal(await page.locator('.stat',{hasText:'Coins locked in treasuries'}).locator('strong').innerText(),'Unknown');
  await page.unroute('**/api/v1/observatory',{behavior:'ignoreErrors'});
  // A stale sync says so in words on every page, even with the live connection open.
  await page.route('**/api/v1/status',async route=>{
    const real=await (await route.fetch()).json();
    await route.fulfill({json:{...real,sync_stale:true,source_reachable:false,sync_mode:'interrupted'}});
  });
  await page.goto(base+'/learn/blocks');
  await page.locator('.status-banner',{hasText:'may be behind the network'}).waitFor();
  await page.locator('.live-pill.health-delayed',{hasText:'Delayed'}).waitFor();
  await page.unroute('**/api/v1/status',{behavior:'ignoreErrors'});

  // Replaced technical views redirect to the page that now covers them.
  for(const [from,to] of [['/bmm','/learn/merged-mining'],['/explorer','/search'],['/about/data','/learn/how-we-know'],['/pegs','/learn/deposits']]){
    await page.goto(base+from);
    assert.equal(new URL(page.url()).pathname,to,`${from} must redirect to ${to}`);
  }

  // The technical view shows the same records densely; the choice persists and a shared link's ?view= wins.
  const stats=await api('/api/v1/sidechains/9/stats');
  await page.goto(base+'/live');
  await page.locator('.timeline-blocks').waitFor();
  await page.getByRole('button',{name:'Technical'}).click();
  await page.locator('.block-table').waitFor();
  await page.getByRole('heading',{name:'Right now'}).waitFor();
  await page.getByRole('heading',{name:'Time between blocks'}).waitFor();
  const tableTip=(await page.locator('.block-table tbody tr').first().locator('td').nth(1).innerText()).replace(/\D/g,'');
  assert.equal(Number(tableTip),tip.height,'the block table starts at the newest block');
  await page.reload();
  await page.locator('.block-table').waitFor();
  await page.goto(base+'/live?view=guided');
  await page.locator('.timeline-blocks').waitFor();
  assert.equal(await page.locator('.block-table').count(),0,'?view=guided overrides the stored choice');
  await page.goto(base+'/sidechains/9');
  await page.getByRole('heading',{name:'Facts at a glance'}).waitFor();
  await page.getByRole('heading',{name:'Every withdrawal bundle'}).waitFor();
  await page.locator('.kpi-grid .stat',{hasText:'Deposits'}).locator('strong').getByText(String(stats.deposits.count),{exact:true}).waitFor();
  // The paid withdrawal's payout transaction is the id of the transaction the enforcer reported.
  const payout=stats.treasury.steps.find(s=>s.change==='withdrawal').txid;
  await page.locator(`.data-table [title="${payout}"]`).waitFor();
  // Each bundle has its own page, linked from the table by its M6 id in M3 (coinbase) byte order. The fixture ids are
  // not byte palindromes, so the transaction-id order would fail here.
  const m3=hex=>Buffer.from(hex,'hex').reverse().toString('hex');
  const outcomes=(await api('/api/v1/activity?kind=bundle_outcome&slot=9&order=block&limit=200')).items;
  const paidOutcome=outcomes.find(i=>i.data.state.Succeeded), submitted=outcomes.find(i=>i.data.state.Submitted&&i.data.m6id===paidOutcome.data.m6id);
  assert(submitted&&submitted.height<paidOutcome.height&&m3(paidOutcome.data.m6id)!==paidOutcome.data.m6id,'fixture: bundle A is submitted, then paid, with a non-palindromic id');
  const pagePath=`/datasets/${meta.dataset.dataset_id}/withdrawals/${m3(paidOutcome.data.m6id)}`;
  const tableLink=page.locator(`.data-table a[title="${m3(paidOutcome.data.m6id)}"]`);
  assert(await tableLink.getAttribute('href')===pagePath,'the table links the M3-order id');
  await tableLink.click();
  await page.waitForURL('**'+pagePath);
  await page.getByRole('heading',{name:/^Withdrawal from /}).waitFor();
  // The latest-only bundle list keeps just the payout; the page reads every outcome, so the vote stage is there too.
  await page.getByRole('heading',{name:`Proposed in block ${submitted.height.toLocaleString('en-US')}`}).waitFor();
  await page.getByText(`Put up for a vote in block ${submitted.height.toLocaleString('en-US')}`).waitFor();
  await page.getByText(`Paid out in block ${paidOutcome.height.toLocaleString('en-US')}`).waitFor();
  // Stages read in the order they were recorded: the vote before the payout.
  const stageTexts=await page.locator('.activity-feed .activity-body > p').allTextContents();
  const voteAt=stageTexts.findIndex(t=>t.startsWith('Put up for a vote')), paidAt=stageTexts.findIndex(t=>t.startsWith('Paid out'));
  assert(voteAt>=0&&paidAt>voteAt,'stages in recorded order: '+JSON.stringify(stageTexts));
  await page.locator(`.activity-feed [title="${payout}"]`).waitFor();
  // A pending bundle's page carries its projection, as the sidechain page does.
  const pending=stats.withdrawals.pending[0];
  await page.goto(`${base}/datasets/${meta.dataset.dataset_id}/withdrawals/${pending.m6id_onchain}`);
  await page.getByRole('heading',{name:'Votes so far'}).waitFor();
  await page.getByText(`It needs ${pending.needed.toLocaleString('en-US')} more votes`).first().waitFor();
  // Search returns a pending bundle as an observation; it still links to the withdrawal's page.
  await page.goto(`${base}/search?q=${pending.m6id_onchain}`);
  const searchLink=page.getByRole('link',{name:'Withdrawal page'}).first();
  await searchLink.waitFor();
  assert(await searchLink.getAttribute('href')===`/datasets/${meta.dataset.dataset_id}/withdrawals/${pending.m6id_onchain}`,'search links the pending withdrawal');
  // An id with no record says so instead of showing an empty page.
  await page.goto(`${base}/datasets/${meta.dataset.dataset_id}/withdrawals/${'cd'.repeat(32)}`);
  await page.getByText('No withdrawal with this id is recorded on the chain we follow.').waitFor();
  await page.goto(base+'/sidechains');
  await page.locator('.data-table',{hasText:'BMM, 144 blocks'}).waitFor();
  await page.getByRole('button',{name:'Guided'}).click();
  await page.locator('.sidechain-cards').waitFor();

  // Lessons and both views fit a phone screen.
  await page.setViewportSize({width:390,height:844});
  for(const path of ['/','/learn/slots','/learn/deposits','/sidechains','/live?view=tech','/sidechains/9?view=tech','/sidechains?view=tech',`/datasets/${meta.dataset.dataset_id}/withdrawals/${pending.m6id_onchain}`]){
    await page.goto(base+path);
    await page.locator('main').first().waitFor();
    // Name the text that sticks out, so a failure on another machine's fonts can be read from the log.
    const wide=await page.evaluate(()=>{
      const W=window.innerWidth;if(document.documentElement.scrollWidth<=W)return null;
      const out=[],walk=document.createTreeWalker(document.body,NodeFilter.SHOW_TEXT),range=document.createRange();
      for(let t;(t=walk.nextNode());){
        if(!t.textContent.trim())continue;
        range.selectNodeContents(t);
        if(range.getBoundingClientRect().right<=W+0.5)continue;
        let clipped=false;for(let p=t.parentElement;p&&!clipped;p=p.parentElement)clipped=getComputedStyle(p).overflowX!=='visible';
        if(!clipped)out.push(`«${t.textContent.slice(0,60)}» in ${t.parentElement.tagName.toLowerCase()}.${[...t.parentElement.classList].join('.')}`);
      }
      return out.slice(0,3).join(' | ')||'an element wider than the screen';
    });
    assert.equal(wide,null,`${path} scrolls horizontally on a phone: ${wide}`);
  }
  await page.screenshot({path:artifacts+'/mobile-sidechains.png',fullPage:true});
  assert.deepEqual(errors,[]);
  console.log('PASS official-source browser: learning path, observed parameters, exact u64, treasury, coverage, proof pages, withdrawal pages, redirects, mobile');
} finally {if(browser)await browser.close();web.kill('SIGTERM');await new Promise(resolve=>web.once('exit',resolve));}
