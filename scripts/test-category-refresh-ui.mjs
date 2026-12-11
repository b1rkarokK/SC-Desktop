import fs from 'node:fs/promises';import path from 'node:path';import assert from 'node:assert/strict';import {createServer} from 'vite';
const {chromium}=await import('../.tools/ui-test/node_modules/playwright-core/index.mjs');const root=path.resolve(import.meta.dirname,'..');
await fs.writeFile(path.join(root,'.tools/category-refresh-fixture.html'),`<!doctype html><meta charset="utf-8"><link rel="stylesheet" href="/src/styles.css"><body><div id="center" style="height:100vh;display:flex"></div><script type="module">
localStorage.setItem('scdesk.lang','ru');window.__TAURI_INTERNALS__={invoke:async()=>null,transformCallback:()=>1};
const {api}=await import('/src/ui/api.ts');const {HomeView}=await import('/src/ui/views/home.ts');window.calls=[];window.days=1;
api.categoryCovers=async(tiles,force)=>{window.calls.push(force);return {}};
api.chartHistoryStatus=async()=>Object.fromEntries([['ru:week',7],['ru:month',30],['ru:year',365]].map(([key,required])=>[key,{days:window.days,required,updated_at:1700000000}]));
window.home=new HomeView();document.querySelector('#center').append(window.home.el);window.home.show('categories');window.ready=true;
</script>`);
const server=await createServer({root,configFile:path.join(root,'vite.config.ts'),server:{host:'127.0.0.1',port:0,strictPort:false}});let browser;
try {await server.listen();browser=await chromium.launch({executablePath:'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',headless:true,args:['--disable-gpu','--no-proxy-server']});const page=await browser.newPage();const errors=[];page.on('pageerror',e=>errors.push(e.message));await page.goto('http://127.0.0.1:'+server.httpServer.address().port+'/.tools/category-refresh-fixture.html');await page.waitForFunction(()=>window.ready);
 for(const [name,days]of [['Хиты недели',7],['Хиты месяца',30],['Хиты года',365]]) {const tile=page.getByRole('button').filter({has:page.locator('.cat-title',{hasText:name})});await tile.getByText('История: 1/'+days+' дней',{exact:true}).waitFor();assert.equal(await tile.locator('img').count(),0,'incomplete history must not advertise today as a complete period');}
 await page.evaluate(()=>window.days=2);await page.getByRole('button',{name:'Обновить',exact:true}).click();await page.getByText('История: 2/7 дней',{exact:true}).waitFor();assert.equal(await page.evaluate(()=>window.calls.at(-1)),true,'refresh must refresh categories instead of the feed');
 const calls=await page.evaluate(()=>window.calls.length);await page.evaluate(()=>{window.home.show('home');window.home.show('categories')});await page.waitForTimeout(100);assert.equal(await page.evaluate(()=>window.calls.length),calls);
 await page.evaluate(()=>{const original=Date.now;Date.now=()=>original()+31*60_000;window.home.show('categories')});await page.waitForFunction(n=>window.calls.length>n,calls);
 assert.deepEqual(errors,[]);console.log('PASS: incomplete period coverage, visible category refresh and periodic refresh after returning.');
} finally {await browser?.close();await server.close();}
