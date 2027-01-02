// Render the built Roadmap site plus /preview/dashboard.html at the three supported widths.
// Requires an existing Playwright installation and Chromium. Pass --site-url, --audit, --output;
// MAP_METRICS_BROWSER_EXECUTABLE optionally selects an already installed Chrome executable.
const {chromium}=require('playwright');
const fs=require('fs'); const path=require('path'); const crypto=require('crypto');
const option=(name,fallback)=>{const i=process.argv.indexOf(name);return i<0?fallback:process.argv[i+1]};
const out=path.resolve(option('--output',path.join(require('os').tmpdir(),'map-metrics-render-check')));fs.mkdirSync(out,{recursive:true});
const site=option('--site-url','http://127.0.0.1:8776/').replace(/\/?$/,'/');
const auditPath=path.resolve(option('--audit',path.join(__dirname,'../metrics/scorecard.json')));
const audit=JSON.parse(fs.readFileSync(auditPath));
const expected=Object.entries(audit.types.by_kind).map(([name,scopes])=>[({'PropertyType.TypeDescriptor':'Property types','(no Instance TypeKind: root)':'Descriptor root'})[name]||name,String(scopes.authored?.total||0)]);
(async()=>{const browser=await chromium.launch({headless:true,...(process.env.MAP_METRICS_BROWSER_EXECUTABLE?{executablePath:process.env.MAP_METRICS_BROWSER_EXECUTABLE}:{})});const results=[];try{
for(const surface of ['markdown','preview'])for(const width of [320,736,1440])for(const theme of ['light','dark']){
 const context=await browser.newContext({viewport:{width,height:1000},colorScheme:'light'});const page=await context.newPage();const errors=[],external=[];
 page.on('pageerror',e=>errors.push(e.message));page.on('request',r=>{if(!r.url().startsWith(site))external.push(r.url())});
 if(surface==='preview')await context.route('**/*',route=>route.request().url().startsWith(site)?route.continue():route.abort());
 await page.goto(site+(surface==='markdown'?'metrics/':'preview/dashboard.html'),{waitUntil:'networkidle'});
 let keyboardAccessible=false;
 for(let n=0;n<20;n++){
  await page.keyboard.press('Tab');const a=await page.evaluate(()=>({id:document.activeElement.id,tag:document.activeElement.tagName}));
  if(surface==='preview'&&a.id==='theme-toggle'){
   await page.keyboard.press('Space');await page.waitForFunction(()=>document.documentElement.dataset.theme==='dark');await page.keyboard.press('Space');await page.waitForFunction(()=>document.documentElement.dataset.theme==='light');keyboardAccessible=true;break;
  }
  if(surface==='markdown'&&a.id.startsWith('__palette_')){
   await page.keyboard.press('ArrowRight');await page.waitForFunction(()=>document.body.dataset.mdColorScheme==='slate');await page.keyboard.press('ArrowLeft');await page.waitForFunction(()=>document.body.dataset.mdColorScheme==='default');keyboardAccessible=true;break;
  }
 }
 if(theme==='dark'){
  if(surface==='markdown')await page.locator('label[for="__palette_1"]').click();else await page.locator('#theme-toggle').click();
 }
 await page.waitForTimeout(150);
 const state=await page.evaluate((surface)=>{
  const root=document.querySelector(surface==='markdown'?'article':'main');const viewport=innerWidth;const tableRows=[...root.querySelectorAll('tbody tr')].map(tr=>[...tr.cells].map(td=>td.innerText.trim()));
  const overflowTables=[...root.querySelectorAll('table')].map(t=>({caption:t.caption?.textContent||t.tHead?.textContent.trim(),left:t.getBoundingClientRect().left,right:t.getBoundingClientRect().right,width:t.getBoundingClientRect().width})).filter(t=>t.left< -1||t.right>viewport+1);
  return {viewport,documentWidth:document.documentElement.scrollWidth,bodyTheme:document.body.dataset.mdColorScheme||document.documentElement.dataset.theme,text:root.innerText,tableRows,overflowTables,color:getComputedStyle(root).color,background:getComputedStyle(document.body).backgroundColor,
   bars:[...root.querySelectorAll('.bars li')].map(li=>({label:li.firstElementChild.textContent,value:li.querySelector('strong').textContent,width:li.querySelector('.bar').getBoundingClientRect().width,track:li.querySelector('.bar-track').getBoundingClientRect().width,color:getComputedStyle(li.querySelector('.bar')).backgroundColor})),themeControlName:document.querySelector(surface==='markdown'?'input[name="__palette"]:checked':'#theme-toggle')?.getAttribute('aria-label')};
 },surface);
 const pies=surface==='markdown'?await page.evaluate(async()=>Promise.all([...document.querySelectorAll('article img[src$=".svg"]')].map(async img=>{
  const svg=new DOMParser().parseFromString(await (await fetch(img.src)).text(),'image/svg+xml');const box=img.getBoundingClientRect();
  return {url:img.src,loaded:img.complete&&img.naturalWidth>0,width:box.width,left:box.left,right:box.right,total:Number(svg.documentElement.getAttribute('data-total')),inventory:svg.documentElement.getAttribute('data-inventory-sha256'),slices:[...svg.querySelectorAll('[data-value]')].map(s=>({label:s.getAttribute('data-label'),value:Number(s.getAttribute('data-value')),share:Number(s.getAttribute('data-share'))})),text:svg.documentElement.textContent};
 }))):[];
 const ownershipRows=Object.entries({authored:'Authored code and tooling',tests:'Tests and harnesses',generated:'Generated code',third_party_patches:'Third-party patch trees'}).map(([key,label])=>[label,audit.totals[key].source_code_lines]);
 const pieValuesMatch=surface!=='markdown'||(pies.length===2&&[expected,ownershipRows].every((rows,i)=>{
  const pie=pies[i],total=rows.reduce((sum,row)=>sum+Number(row[1]),0);
  return pie.loaded&&pie.width>0&&pie.left>=-1&&pie.right<=width+1&&pie.total===total&&pie.inventory===audit.inventory_sha256&&pie.slices.length===rows.filter(row=>Number(row[1])>0).length&&rows.every(([label,value])=>pie.slices.some(s=>s.label===label&&s.value===Number(value)&&Math.abs(s.share-Number(value)/total)<1e-10));
 }));
 const valuesMatch=expected.every(([label,value])=>state.tableRows.some(row=>row[0]===label&&row[1].replace(/,/g,'')===value));
 const barValuesMatch=surface==='markdown'||expected.every(([label,value])=>state.bars.some(b=>b.label===label&&b.value.replace(/,/g,'')===value&&b.width>0&&Math.abs(b.width/b.track-Number(value)/Math.max(...expected.map(row=>Number(row[1]))))<0.012));
 const noClipping=state.documentWidth<=width+1&&state.overflowTables.length===0;
 const png=`${surface}-${width}-${theme}.png`;await page.screenshot({path:path.join(out,png),fullPage:true});
 const themeMatches=state.bodyTheme===(surface==='markdown'?(theme==='dark'?'slate':'default'):theme);
 const scalars=[String(audit.types.descriptors.filter(d=>d.scope==='authored').length),String(new Set(audit.tdl.filter(d=>d.scope==='authored').map(d=>d.schema)).size),String(audit.totals.authored.source_code_lines)];
 const actualScalars=surface==='markdown'?state.tableRows[0]:await page.locator('.stat').allTextContents();
 const scalarValuesMatch=actualScalars.every((s,i)=>s.replace(/,/g,'').trim()===scalars[i])&&actualScalars.length===3;
 const categoryLabels={authored:'Authored code and tooling',tests:'Tests and harnesses',generated:'Generated code',third_party_patches:'Third-party patch trees'};
 const ownershipValuesMatch=Object.entries(categoryLabels).every(([key,label])=>state.tableRows.some(row=>row[0].replace(/&/g,'and')===label&&row[1].replace(/,/g,'')===String(audit.totals[key].source_code_lines)));
 const row={surface,width,theme,keyboardAccessible,pieValuesMatch,pies,valuesMatch,scalarValuesMatch,ownershipValuesMatch,themeMatches,barValuesMatch,noClipping,pageErrors:errors,externalRequests:[...new Set(external)],screenshot:png,...state};delete row.text;
 row.passed=pieValuesMatch&&keyboardAccessible&&valuesMatch&&scalarValuesMatch&&ownershipValuesMatch&&themeMatches&&barValuesMatch&&noClipping&&errors.length===0&&(surface!=='preview'||external.length===0);
 results.push(row);fs.writeFileSync(path.join(out,'results.json'),JSON.stringify({browser:browser.version(),auditSha256:crypto.createHash('sha256').update(fs.readFileSync(auditPath)).digest('hex'),cases:results},null,2)+'\n');
 console.log(JSON.stringify({surface,width,theme,passed:row.passed,keyboardAccessible,valuesMatch,barValuesMatch,documentWidth:state.documentWidth,overflowTables:state.overflowTables,pageErrors:errors}));await context.close();
}
}finally{await browser.close();}if(results.some(x=>!x.passed))process.exitCode=1;})().catch(e=>{console.error(e);process.exit(1)});
