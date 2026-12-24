// Exercise a disposable benchmark seed. No peer requests. Writes only
// benchmark-owned saved queries and removes those rows at the end.
import {createRequire} from 'node:module';
import {writeFile} from 'node:fs/promises';
import {performance} from 'node:perf_hooks';
import {parseArgs} from 'node:util';

const {chromium} = createRequire(new URL('../accessibility/package.json', import.meta.url))('playwright');
const {values:options} = parseArgs({options: {
  candidate:{type:'string'}, output:{type:'string'}, executable:{type:'string'},
  rounds:{type:'string',default:'3'}, samples:{type:'string',default:'25'},
  rtt:{type:'string',default:'30'}, 'write-fixtures':{type:'boolean',default:false},
  'feedback-only':{type:'boolean',default:false},
}});
const baseURL = options.candidate;
if (!baseURL || !options.output || (!options['write-fixtures'] && !options['feedback-only']) ||
    !['localhost','127.0.0.1','search.localhost'].includes(new URL(baseURL).hostname) ||
    new URL(baseURL).origin !== baseURL ||
    ![options.rounds,options.samples,options.rtt].every(v => Number.isInteger(+v) && +v > 0)) {
  throw Error('Supply a disposable --candidate loopback origin, --output and --write-fixtures');
}

const browser = await chromium.launch({executablePath:options.executable});
const context = await browser.newContext({
  baseURL, viewport:{width:1280,height:870}, serviceWorkers:'block', locale:'en-US',
});
const page = await context.newPage();
page.setDefaultTimeout(10000);
const out = {browser:browser.version(), rtt_ms:+options.rtt, feedback:[], columns:[], failures:[]};
const columns = [
  ['all','benchsearch'], ['all','meadow'], ['posts','benchsearch'],
  ['people',''], ['groups',''], ['events',''], ['tags','benchsearch'],
  ['videos','benchsearch duration:5m..10m'], ['audio','type:track playlist'],
  ['apps','timer'], ['collections',''],
];
const saved = [];
let csrf;
const saveResults = () => writeFile(options.output,JSON.stringify(out)+'\n');
const problem = (stage, round, code) => out.failures.push({stage,round,code});
const local = url => new URL(url).origin === baseURL;
const path = url => new URL(url).pathname;

async function login() {
  await page.goto('/login');
  await page.locator('[name=identifier]').fill('bench_sparse');
  await page.locator('[name=password]').fill('bench-password');
  await Promise.all([page.waitForNavigation(),page.locator('[name=password]').press('Enter')]);
  await page.goto('/search');
  if (!await page.locator('body').getAttribute('data-viewer')) throw Error('Expected benchmark session');
  csrf = await page.locator('.find-form [name=csrf]').inputValue();
  const cdp=await context.newCDPSession(page);
  await cdp.send('Network.enable');
  await cdp.send('Network.emulateNetworkConditions',{offline:false,latency:+options.rtt,
    downloadThroughput:-1,uploadThroughput:-1});
}

async function save(form) {
  const result = await context.request.post('/web/search/saved', {
    headers:{Origin:baseURL}, form:{csrf,...form}, maxRedirects:0,
  });
  const location=result.headers().location || '';
  if (result.status() !== 303 || !location.startsWith('/search?')) {
    throw Error('Fixture update failed with HTTP ' + result.status());
  }
  await result.dispose();
  return new URL(location,baseURL).searchParams;
}

// Use real key events. Time the first animation frame following the value
// change. Delay only navigation responses, so we can observe the local cue
// even when the test server would otherwise unload the document immediately.
async function feedback(round,sample) {
  const row = {round,sample, keys_ms:[], suggestions:0};
  out.feedback.push(row);
  await page.goto('/search');
  await page.evaluate(() => {
    window.keyFrames = [];
    document.querySelector('#search-q').addEventListener('input', () => {
      const start = performance.now();
      requestAnimationFrame(() => window.keyFrames.push(performance.now()-start));
    });
  });
  const count = req => {if (path(req.url()) === '/web/search/suggestions') row.suggestions++;};
  page.on('request',count);
  try {
    const field=page.locator('#search-q');
    await field.pressSequentially('notification vol',{delay:19});
    await page.locator('[role=option][data-target$="#setting-notification-volume"]').waitFor();
    row.keys_ms=await page.evaluate(() => window.keyFrames);
    if(row.suggestions!==1 || row.keys_ms.length!==16) problem('typing',round,'unexpected-count');
  } finally {page.off('request',count);}
  for(const action of ['chip','address']){
    if(action==='chip') await page.goto('/search?scope=posts&rule=from%3Ame');
    else {
      await page.goto('/search');
      await page.locator('#search-q').fill('@bench_sparse@search.plamenu.local');
    }
    // A held response cannot contact an origin. Discard the navigation
    // after observing its feedback. This does not clock remote work.
    await page.route('**/search*',async route=>{
      if(!route.request().isNavigationRequest()) {await route.continue(); return;}
      await new Promise(resolve=>setTimeout(resolve,210));
      await route.fulfill({status:204});
    });
    try {
      await page.evaluate(kind=>{
        window.cue=null;
        document.addEventListener(kind==='chip'?'click':'submit',()=>{
          const at=performance.now();
          requestAnimationFrame(()=>{
            const selector=kind==='chip'?'.find-chip[data-removing]':'.find-lookup:not([hidden])';
            const cue=document.querySelector(selector);
            window.cue=cue?.getClientRects().length?performance.now()-at:-1;
          });
        },{capture:true,once:true});
      },action);
      const ready=page.waitForRequest(r => r.isNavigationRequest() && path(r.url())==='/search');
      const link=page.locator(action==='chip'?'.find-chip':'#search-q');
      await link.press('Enter',{noWaitAfter:true});
      await ready;
      await page.waitForFunction(()=>window.cue!==null);
      const ms=await page.evaluate(()=>window.cue);
      row[action+'_ms']=ms;
      if(!(ms>=0)) problem(action,round,'missing-cue');
    } finally {
      await page.unrouteAll({behavior:'wait'});
    }
  }
}

async function layout(round) {
  await page.setViewportSize({width:5120,height:900});
  await page.goto('/search');
  await page.evaluate(ids=>{
    const list=[{path:'/'}, ...ids.map((id,i)=>({path:'/search?saved='+id+'&home=1', title:'Fixture '+i}))];
    localStorage.setItem('plamenu.home-columns.v1.'+document.body.dataset.viewer,
      JSON.stringify({enabled:true,live:true,columns:list}));
  },saved);
  const row = {round,initial:[],refresh:[],narrow:[],peak:0,partial:0};
  out.columns.push(row);
  let phase='initial';
  let epoch=performance.now();
  const active=new Set();
  const onRequest=req=>{
    const url=new URL(req.url());
    if(!local(req.url()) || url.pathname!=='/search' || !url.searchParams.has('saved'))return;
    active.add(req);
    row.peak=Math.max(row.peak,active.size);
    row[phase].push(Math.round(performance.now()-epoch));
  };
  const onFinish=req=>active.delete(req);
  page.on('request',onRequest);
  page.on('requestfinished',onFinish);
  page.on('requestfailed',onFinish);
  const pane = page.locator('.home-pane:visible [data-search-page]');
  const wait = async (condition,ms) => {
    const end=performance.now()+ms;
    while (!condition() && performance.now()<end) await new Promise(resolve=>setTimeout(resolve,100));
    return condition();
  };
  try {
    await page.goto('/');
    await page.waitForFunction(n=>document.querySelectorAll('.home-pane [data-search-page]').length===n,saved.length);
    row.open_ms=Math.round(performance.now()-epoch);
    row.partial=await pane.locator('xpath=self::*[@data-incomplete]').count();
    row.refreshable=await pane.locator('xpath=self::*[@data-refreshable]').count();
    row.visible=await pane.count();
    if(row.partial||row.visible!==saved.length||row.initial.length!==saved.length||
        row.refreshable!==saved.length) problem('columns',round,'missing-initial');
    const first=pane.first().locator('form[role=search] input[name=q]');
    await first.fill('unsent draft');
    await page.locator('.home-pane__body').first().focus();
    phase='refresh';
    // Wait for a real 30-second timer. Do not override scheduling.
    if(!await wait(()=>row.refresh.length>=row.refreshable-1&&!active.size,39000)) {
      problem('columns',round,'missing-refresh');
    }
    row.draft=await first.inputValue()==='unsent draft';
    if(!row.draft||row.refresh.length!==row.refreshable-1) problem('columns',round,'draft-overwritten');
    if(row.peak>2) problem('columns',round,'too-many-in-flight');
    phase='narrow';
    await page.setViewportSize({width:1100,height:900});
    await page.waitForFunction(()=>document.querySelectorAll('.home-pane:not([hidden]) [data-search-page]').length===1);
    // Only the edited column remains on screen. Observe a second real tick.
    await page.waitForRequest(req=>local(req.url())&&path(req.url())==='/'&&req.resourceType()==='fetch',
      {timeout:40000});
    await new Promise(resolve=>setTimeout(resolve,1800));
    if(row.narrow.length) problem('columns',round,'hidden-refresh');
  } finally {
    page.off('request',onRequest);
    page.off('requestfinished',onFinish);
    page.off('requestfailed',onFinish);
    await page.setViewportSize({width:1280,height:870});
  }
}

try {
  await login();
  for (const [scope,q] of (options['feedback-only'] ? [] : columns)) {
    const params=await save({scope,q,save_action:'save',search_label:'Search fixture '+(saved.length+1)});
    const id=params.get('saved');
    if(!/^\d+$/.test(id||''))throw Error('Missing saved ID');
    saved.push(id);
  }
  for(let r=0;r<+options.rounds;r++){
    for(let i=0;i<+options.samples;i++){
      try {await feedback(r,i);}
      catch(err) {problem('feedback',r,err.name);}
    }
    try {if (!options['feedback-only']) await layout(r);}
    catch(err) {problem('layout',r,err.name);}
    await saveResults();
  }
} finally {
  for(const saved_id of saved){
    try {await save({save_action:'delete',saved_id});}
    catch(err) {problem('cleanup',null,err.name);}
  }
  await browser.close();
  await saveResults();
}
if(out.failures.length)throw Error(out.failures.length+' interaction errors retained');
