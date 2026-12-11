import fs from 'node:fs/promises';import path from 'node:path';import assert from 'node:assert/strict';import {createServer} from 'vite';
const {chromium}=await import('../.tools/ui-test/node_modules/playwright-core/index.mjs');const root=path.resolve(import.meta.dirname,'..');
await fs.writeFile(path.join(root,'.tools/presets-history-fixture.html'),`<!doctype html><meta charset="utf-8"><link rel="stylesheet" href="/src/styles.css"><body><div id="toasts"></div><main></main><script type="module">
localStorage.setItem('scdesk.lang','ru');window.__TAURI_INTERNALS__={invoke:async()=>null,transformCallback:()=>1};
const {api}=await import('/src/ui/api.ts');const {eqPresets}=await import('/src/ui/eq_presets.ts');window.calls=[];
api.eqDeviceGet=async()=>({device:'Test',per_device:false});api.eqSet=async eq=>window.lastEq=structuredClone(eq);
api.eqComparisonGet=async()=>({phase:'off',original:false,track_id:null,error:null,matched:null});
api.eqPresetApply=async(id,mode,strength,persist)=>{window.calls.push({id,mode,strength,persist});const p=eqPresets.find(p=>p.id===id);return {enabled:true,mode,preset:id,preset_strength:strength,preamp:0,gains:p.gains.map(v=>v*strength/100),parametric:p.parametric.map(b=>({...b,gain:b.gain*strength/100}))}};
const {EqPopover}=await import('/src/ui/eq_popover.ts');const eq=new EqPopover();document.body.append(eq.el);eq.init({enabled:false,gains:Array(10).fill(0),preamp:0,preset:'flat'},undefined,()=>{});eq.toggle();
api.releaseHistory=async()=>({current_version:'1.5.4',updated_at:1,stale:true,releases:[{version:'1.5.4',title:'1.5.4',published_at:'2026-12-01T10:00:00Z',notes:'Исправлен звук <img src=x onerror="window.xss=true">',prerelease:false},{version:'1.5.3',title:'1.5.3',published_at:'2026-11-30T10:00:00Z',notes:'Очередь',prerelease:false}]});
const {ReleaseHistoryPanel}=await import('/src/ui/views/release_history.ts');window.historyPanel=new ReleaseHistoryPanel();document.querySelector('main').append(window.historyPanel.el);window.ready=true;
</script>`);
const server=await createServer({root,configFile:path.join(root,'vite.config.ts'),server:{host:'127.0.0.1',port:0,strictPort:false}});let browser;
try {await server.listen();browser=await chromium.launch({executablePath:'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',headless:true,args:['--disable-gpu','--no-proxy-server']});const page=await browser.newPage();const errors=[];page.on('pageerror',e=>errors.push(e.message));await page.goto('http://127.0.0.1:'+server.httpServer.address().port+'/.tools/presets-history-fixture.html');await page.waitForFunction(()=>window.ready);
 const presets=page.getByLabel('Пресет эквалайзера',{exact:true});assert(await presets.locator('option').count()>=23);
 await presets.selectOption('bass');await page.waitForFunction(()=>window.calls.at(-1)?.id==='bass');
 await page.getByLabel('Режим эквалайзера',{exact:true}).selectOption('parametric');await page.waitForFunction(()=>window.calls.at(-1)?.mode==='parametric');assert(await presets.isVisible());assert(await page.getByLabel('Усиление полосы 1',{exact:true}).isVisible());
 await page.getByRole('slider',{name:'Выраженность пресета',exact:true}).press('ArrowLeft');await page.waitForFunction(()=>window.calls.at(-1)?.strength<100);assert.equal(await page.evaluate(()=>window.calls.at(-1).persist),true);
 await page.getByLabel('Усиление полосы 1',{exact:true}).fill('1.5');await page.getByLabel('Усиление полосы 1',{exact:true}).press('Tab');assert.equal(await presets.inputValue(),'custom');
 await page.evaluate(()=>window.historyPanel.load());assert.equal(await page.locator('.release-entry').count(),2);assert.equal(await page.locator('.release-notes img').count(),0);assert(!await page.evaluate(()=>window.xss));assert.equal(await page.getByRole('button',{name:/Скачать|Запустить|Установить/}).count(),0);
 assert.deepEqual(errors,[]);console.log('PASS: 22 graphic/parametric presets, strength, custom edits, offline release history and inert release-note text.');
} finally {await browser?.close();await server.close();}
