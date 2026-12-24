// Warm browser diagnostics against the two local, seeded benchmark servers.
// No user profile or persistent storage. See bench/README.md.
import {createRequire} from 'node:module';
import {writeFile} from 'node:fs/promises';
import {parseArgs} from 'node:util';
const {chromium} = createRequire(new URL('../accessibility/package.json', import.meta.url))('playwright');

const {values: options} = parseArgs({options: {
  candidate: {type:'string'}, control: {type:'string'}, output:{type:'string'},
  profiles: {type:'string'},
  executable: {type:'string'}, rounds:{type:'string',default:'3'},
  samples:{type:'string',default:'5'}, rtt:{type:'string',default:'30'},
}});
if (!options.candidate || !options.output) throw Error('Supply --candidate and --output');
const builds = Object.entries({control:options.control, candidate:options.candidate}).filter(([,url]) => url);
for (const [,base] of builds) {
  const url = new URL(base);
  if (url.origin !== base || !['localhost','search.localhost','127.0.0.1'].includes(url.hostname)) {
    throw Error('Only disposable loopback origins are supported');
  }
}
const variants = [
  ['desktop',1280,900,true], ['phone',320,800,true],
  ['no-script',1280,900,false], ['phone-no-script',320,800,false],
  ['column',1059,900,true],
];
const queries = {
  mixed:'benchsearch', common:'meadow', miss:'noresultsxyzqq',
  filtered:'benchsearch in:public -has:media', setting:'notification volume',
  suggestion:'notification vol',
};
const selected = options.profiles?.split(',') || variants.map(([key])=>key);
if (!selected.every(key=>variants.some(v=>v[0]===key)) || new Set(selected).size!==selected.length ||
    ![options.rounds,options.samples].every(v=>Number.isInteger(+v) && +v>0) ||
    !Number.isFinite(+options.rtt) || +options.rtt<0) throw Error('Invalid browser workload');
const browser = await chromium.launch({executablePath:options.executable});
const results = {browser:browser.version(), rtt_ms:Number(options.rtt), profiles:selected,
  rounds:+options.rounds, samples_per_round:+options.samples, samples:[], failures:[]};
const state = new Map();

async function signIn(build,baseURL) {
  const context=await browser.newContext({baseURL,serviceWorkers:'block'});
  try {
    const page=await context.newPage();
    await page.goto('/login');
    await page.locator('[name=identifier]').fill('bench_sparse');
    await page.locator('[name=password]').fill('bench-password');
    await Promise.all([page.waitForNavigation(),page.locator('[name=password]').press('Enter')]);
    if (!await page.locator('body').getAttribute('data-viewer')) throw Error('Benchmark login failed');
    state.set(build,await context.storageState());
  } finally {await context.close();}
}

async function setup(build, baseURL, [,width,height,javaScriptEnabled]) {
  const context = await browser.newContext({baseURL,viewport:{width,height},javaScriptEnabled,
    storageState:state.get(build),locale:'en-US',serviceWorkers:'block'});
  const page = await context.newPage();
  page.setDefaultTimeout(7000);
  const cdp=await context.newCDPSession(page);
  await cdp.send('Network.enable');
  await cdp.send('Network.emulateNetworkConditions',{offline:false,latency:Number(options.rtt),
    downloadThroughput:-1,uploadThroughput:-1});
  await page.addInitScript(()=>{
    window.searchBench={long:[],shifts:[]};
    new PerformanceObserver(list=>{
      for(const item of list.getEntries()) window.searchBench.long.push(item.duration);
    }).observe({type:'longtask',buffered:true});
    new PerformanceObserver(list=>{
      for(const item of list.getEntries()) if(!item.hadRecentInput) window.searchBench.shifts.push(item.value);
    }).observe({type:'layout-shift',buffered:true});
  });
  const seen = {requests:0, bytes:0, images:0, media:0, calls:0, errors:0};
  const reset = () => {for(const key of Object.keys(seen)) seen[key]=0;};
  cdp.on('Network.requestWillBeSent',({type,request})=>{
    if(!request.url.startsWith(baseURL+'/')) return;
    seen.requests++;
    if(type==='Media')seen.media++;
    if(type==='Image')seen.images++;
    if(new URL(request.url).pathname==='/web/search/suggestions') seen.calls++;
  });
  cdp.on('Network.loadingFinished',r=>{seen.bytes+=r.encodedDataLength;});
  page.on('pageerror',()=>{ seen.errors++; });
  await page.goto('/search');
  await page.evaluate(()=>{
    localStorage.setItem('plamenu.home-columns.v1.'+document.body.dataset.viewer,
      JSON.stringify({enabled:true,live:false,columns:[{path:'/'},{path:'/search'}]}));
  });
  return {context,page,seen,reset};
}

// Run in all contexts, including no-script, solely for measurement. The app's
// own scripts stay disabled for the two no-script profiles.
function ready({caseName,root,modern}) {
  const area = document.querySelector(root);
  if (!area) return false;
  const text = el => el?.textContent.toLowerCase() || '';
  const matches = selector=>[...area.querySelectorAll(selector)];
  let first;
  if(caseName==='suggestion') {
    first=area.querySelector('[role=option][data-target$="#setting-notification-volume"]');
  } else if(caseName==='setting') {
    first=area.querySelector('a[href$="#setting-notification-volume"]');
  } else if(caseName==='miss') {
    first=matches('p.empty').find(el=>text(el).includes('noresultsxyzqq'));
  } else if(caseName==='mixed') {
    first=matches('.account-list a[href]').find(el=>text(el).includes('bench-search.invalid'));
  } else {
    const term=caseName==='filtered'?'corpus note':'meadow';
    first=matches(modern?'.find-post__body':'article.status').find(el=>text(el).includes(term));
  }
  if(!first?.getClientRects().length) return false;
  const rect=first.getBoundingClientRect();
  return {at:performance.timeOrigin+performance.now(),inView:rect.top<innerHeight && rect.bottom>0};
}

async function trial(session, build, profile, caseName, javaScriptEnabled) {
  const {page,seen,reset} = session;
  const column=profile==='column';
  const modern=build==='candidate';
  const root = column?'.home-pane:has(form.search[role=search])':'main.app-main';
  await page.goto(column?'/':'/search');
  const input = page.locator(root+' form[role=search] input[name=q]').first();
  await input.waitFor();
  if(column) await page.locator(root+' .home-pane__body').waitFor();
  if (caseName!=='suggestion') await input.fill(queries[caseName]);
  reset();
  const start=await page.evaluate(()=>{
    if(window.searchBench)window.searchBench={long:[],shifts:[]};
    return performance.timeOrigin+performance.now();
  });
  if(caseName==='suggestion') await input.fill(queries[caseName]);
  else if(column) await input.press('Enter');
  else await Promise.all([page.waitForNavigation({waitUntil:'commit'}),input.press('Enter')]);
  const first=await (await page.waitForFunction(ready,{caseName,root,modern},{polling:javaScriptEnabled?'raf':16})).jsonValue();
  await page.waitForLoadState('domcontentloaded');
  const pageStats = await page.evaluate(async ({root,modern,caseName,javaScriptEnabled})=>{
    // An isolated evaluation can inspect a document with scripts disabled.
    // Page-owned animation frame callbacks do not run in that profile.
    if(javaScriptEnabled) await new Promise(done=>requestAnimationFrame(()=>requestAnimationFrame(done)));
    const area = document.querySelector(root);
    const all = sel=>area.querySelectorAll(sel);
    const hits = all(modern?'[data-search-hit]':'article.status[id*=post-]').length;
    const expected = modern?12:20;
    const has = sel=>!!area.querySelector(sel);
    if(has('[data-incomplete],.settings__error') ||
       (caseName==='mixed' && (!has('a[href="/tags/benchsearch0"]') || !area.innerText.includes('corpus note'))) ||
       (caseName==='filtered' && hits!==20) || (caseName==='miss' && hits!==0) ||
       (['mixed','common'].includes(caseName) && (hits<1 || hits>expected)) ||
       (caseName==='suggestion' && all('[role=option]').length>5)) throw Error('Unexpected results');
    const {long,shifts}=window.searchBench||{long:[],shifts:[]};
    return {completed:performance.timeOrigin+performance.now(), nodes:all('*').length,hits,
      longTasks:javaScriptEnabled?long.length:null, layoutShift:javaScriptEnabled?shifts.reduce((a,b)=>a+b,0):null,
      width:area.clientWidth,overflow:area.scrollWidth>area.clientWidth+1 || document.documentElement.scrollWidth>innerWidth+1};
  },{root,modern,caseName,javaScriptEnabled});
  // Observe trailing lazy loads separately from time to the usable list.
  await page.waitForTimeout(120);
  const {completed,...metrics}=pageStats;
  return {...metrics,...seen,in_view:first.inView,first_ms:Math.round(first.at-start),complete_ms:Math.round(completed-start)};
}

try {
  for(const [build,base] of builds) await signIn(build,base);
  for(let round=0;round<Number(options.rounds);round++){
    for(const variant of variants) {
      const [profile,,,js] = variant;
      if (!selected.includes(profile)) continue;
      for(const [build,base] of (round%2?[...builds].reverse():builds)){
        const session=await setup(build,base,variant);
        try{
          for(let sample=0;sample<Number(options.samples);sample++){
            for(const query of Object.keys(queries)){
              if((build==='control' && ['setting','suggestion'].includes(query)) || (query==='suggestion' && !js))continue;
              const meta={round,sample,profile,build,query};
              try {
                const row = await trial(session,build,profile,query,js);
                results.samples.push({...meta,...row});
                if(row.errors || row.overflow || row.media || (build==='candidate' && !row.in_view) || (query==='suggestion' && row.calls!==1)) results.failures.push({...meta,reason:'page validation'});
              } catch(error) {
                const reason=error.name==='TimeoutError'?'timeout':error.message.includes('Unexpected results')?'result validation':'interaction';
                results.failures.push({...meta,reason});
              }
            }
          }
        } finally {await session.context.close();}
        await writeFile(options.output,JSON.stringify(results)+'\n');
      }
    }
  }
} finally {await browser.close();}
if(results.failures.length)throw Error(results.failures.length+' failed samples retained in report');
