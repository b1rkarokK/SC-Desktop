import fs from 'node:fs/promises';import path from 'node:path';import assert from 'node:assert/strict';import {createServer} from 'vite';
const {chromium}=await import('../.tools/ui-test/node_modules/playwright-core/index.mjs');const root=path.resolve(import.meta.dirname,'..');
await fs.writeFile(path.join(root,'.tools/quality-badges-fixture.html'),`<!doctype html><meta charset="utf-8"><link rel="stylesheet" href="/src/styles.css"><main></main><script type="module">
window.__TAURI_INTERNALS__={transformCallback:()=>1,invoke:async()=>null};
const{trackRowRenderer}=await import('/src/ui/track_row.ts');const{store}=await import('/src/ui/store.ts');
const row=trackRowRenderer();const el=row.create();document.querySelector('main').append(el);
const base={id:123,title:'Test recording',artist:'Artist',user_id:5,duration_ms:180000,artwork_url:null,permalink_url:null,genre:null};
window.render=(quality,available,provider)=>{store.qualityAvailable.clear();if(available)store.setAvailableQuality({track_id:123,candidate_id:456,quality:available,provider:'yandex'});row.update(el,{...base,quality,origin:provider?{reference:{provider,id:'456'},capabilities:{stream:true,download_original:false,local_favorite:true}}:undefined},0);};window.render(null,null);window.ready=true;
</script>`);
const server=await createServer({root,configFile:path.join(root,'vite.config.ts'),server:{host:'127.0.0.1',port:0}});let browser;
try{await server.listen();browser=await chromium.launch({executablePath:'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',headless:true});const page=await browser.newPage();await page.goto(`http://127.0.0.1:${server.httpServer.address().port}/.tools/quality-badges-fixture.html`);await page.waitForFunction(()=>window.ready);
const badge=page.locator('.quality-badge');assert(await badge.isHidden());
const mp3={codec:'MP3',lossless:false,bitrate_kbps:320,sample_rate:44100,bit_depth:null};const flac={codec:'FLAC',lossless:true,bitrate_kbps:1100,sample_rate:44100,bit_depth:24};
await page.evaluate(q=>window.render(q,null),mp3);assert.equal(await badge.textContent(),'320 кбит/с');
await page.evaluate(([q,a])=>window.render(q,a),[mp3,flac]);assert.equal(await badge.textContent(),'FLAC ↑');assert((await badge.getAttribute('title')).includes('YX'));
await page.evaluate(([q,a])=>window.render(q,a,'yandex'),[flac,{...flac,bit_depth:16}]);assert.equal(await badge.textContent(),'FLAC');assert.equal(await page.locator('.row-provider').textContent(),'YX');
console.log('PASS quality badges: unverified, native quality, verified upgrade, lower quality and Yandex source');
}finally{await browser?.close();await server.close()}
