// Block pages after the outage and reorg scenarios: each block says why it is (or is not) on the followed chain.
// PULSE_BROWSER_BLOCKS is a JSON list of [hash, sentence the lede must contain].
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
const {chromium}=await import(process.env.PULSE_PLAYWRIGHT_MODULE??'playwright');
const base='http://127.0.0.1:13000';
const checks=JSON.parse(process.env.PULSE_BROWSER_BLOCKS??'[]');
assert(checks.length,'PULSE_BROWSER_BLOCKS names the blocks to check');
const web=spawn(process.execPath,['node_modules/next/dist/bin/next','start','--hostname','127.0.0.1','--port','13000'],{cwd:new URL('../apps/web/',import.meta.url),stdio:'ignore'});
let browser;
try {
  let ready=false;
  for(let i=0;i<80;i++){try{if((await fetch(base)).ok){ready=true;break;}}catch{}await new Promise(r=>setTimeout(r,250));}
  assert(ready,'Next must become ready');
  browser=await chromium.launch({headless:true,executablePath:process.env.PULSE_BROWSER_EXECUTABLE});
  const page=await browser.newPage({viewport:{width:1440,height:1000},reducedMotion:'reduce'});
  const errors=[];page.on('pageerror',e=>errors.push(e.message));
  const meta=await (await fetch(`http://127.0.0.1:${process.env.PULSE_TEST_API_PORT??'18080'}/api/v1/meta`)).json();
  for(const [hash,text] of checks){
    await page.goto(`${base}/datasets/${meta.dataset.dataset_id}/blocks/${hash}`);
    await page.locator('.lede',{hasText:text}).waitFor();
  }
  assert.deepEqual(errors,[]);
  console.log(`PASS official-source browser: membership wording on ${checks.length} block pages`);
} finally {if(browser)await browser.close();web.kill('SIGTERM');await new Promise(resolve=>web.once('exit',resolve));}
