import fs from 'node:fs/promises';import path from 'node:path';import assert from 'node:assert/strict';import {createServer} from 'vite';
const {chromium}=await import('../.tools/ui-test/node_modules/playwright-core/index.mjs');const root=path.resolve(import.meta.dirname,'..');
await fs.writeFile(path.join(root,'.tools/volume-fixture.html'),`<!doctype html><meta charset="utf-8"><link rel="stylesheet" href="/src/styles.css"><body><button id="other">Other area</button><main></main><script type="module">
window.__TAURI_INTERNALS__={invoke:async()=>null,transformCallback:()=>1};
const {store}=await import('/src/ui/store.ts');const {Slider}=await import('/src/ui/slider.ts');const {wheelVolume,volumeChanged}=await import('/src/ui/wheel_volume.ts');
const {api}=await import('/src/ui/api.ts');const {PlayerBar}=await import('/src/ui/player_bar.ts');
const bar=Object.create(PlayerBar.prototype);bar.muteBtn=document.createElement('button');api.setVolume=async(v)=>{window.nativeVolume=v};
window.useRealBar=()=>{window.realBar=true;window.remote(0);window.direct(0);document.addEventListener('wheel',e=>wheelVolume(e,(v,p)=>bar.applyVolume(v,p)),{passive:false})};
window.calls=[];window.value=.7;const apply=(v,persist)=>{window.value=v;window.calls.push([v,persist]);};
window.direct=v=>{volumeChanged(v);slider.set(v);apply(v,true)};
const slider=new Slider('Test volume',v=>{volumeChanged(v);apply(v,false)},v=>{volumeChanged(v);apply(v,true)});slider.el.style.cssText='width:200px;height:28px';document.querySelector('main').append(slider.el);
window.direct(.7);window.remote=v=>store.snapshot={volume:v};
document.addEventListener('contextmenu',e=>e.preventDefault());document.addEventListener('wheel',e=>{if(!window.realBar)wheelVolume(e,(v,p)=>{slider.set(v);apply(v,p)})},{passive:false});
window.ready=true;
</script>`);
const server=await createServer({root,configFile:path.join(root,'vite.config.ts'),server:{host:'127.0.0.1',port:0,strictPort:false}});let browser;
try {await server.listen();browser=await chromium.launch({executablePath:'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',headless:true,args:['--disable-gpu','--no-proxy-server']});const page=await browser.newPage();await page.goto('http://127.0.0.1:'+server.httpServer.address().port+'/.tools/volume-fixture.html');await page.waitForFunction(()=>window.ready);
 for(const button of ['left','right','middle']) {await page.evaluate(()=>window.direct(.7));await page.locator('#other').click({button});await page.mouse.wheel(0,100);await page.waitForFunction(()=>Math.abs(window.value-.69)<.0001);await page.mouse.wheel(0,-100);await page.waitForFunction(()=>Math.abs(window.value-.70)<.0001);}
 const slider=page.getByRole('slider',{name:'Test volume'});const box=await slider.boundingBox();await slider.click({position:{x:box.width*.8,y:box.height/2}});const clicked=await page.evaluate(()=>window.value);assert(clicked>.75);await page.mouse.wheel(0,100);await page.waitForFunction(v=>window.value<v,clicked);assert(Math.abs(await page.evaluate(()=>window.value)-(Math.round(clicked*100)/100-.01))<.011);
 await page.evaluate(()=>window.direct(.9));await page.waitForTimeout(500);assert.equal(await page.evaluate(()=>window.value),.9,'a previous wheel save must not overwrite a later click');
 await page.evaluate(()=>{window.remote(.4);for(let i=0;i<10;i++)document.body.dispatchEvent(new WheelEvent('wheel',{deltaY:-10,bubbles:true,cancelable:true}))});assert.equal(await page.evaluate(()=>window.value),.41,'small touchpad steps must accumulate');
 await page.evaluate(()=>document.body.dispatchEvent(new WheelEvent('wheel',{deltaY:-3,deltaMode:1,bubbles:true,cancelable:true})));assert.equal(await page.evaluate(()=>window.value),.44);
 await page.evaluate(()=>document.body.dispatchEvent(new WheelEvent('wheel',{deltaY:1e6,bubbles:true,cancelable:true})));assert.equal(await page.evaluate(()=>window.value),.39,'one large mouse delta must not jump to zero');
 await page.evaluate(()=>{window.useRealBar();document.body.dispatchEvent(new WheelEvent('wheel',{deltaY:-100,bubbles:true,cancelable:true}))});assert.equal(await page.evaluate(()=>window.nativeVolume),.01);
 await page.evaluate(()=>{for(let i=0;i<4;i++)document.body.dispatchEvent(new WheelEvent('wheel',{deltaY:-100,bubbles:true,cancelable:true}))});
 assert(await page.evaluate(()=>window.nativeVolume>=.05),'wheel must leave mute and keep increasing through real PlayerBar handler');
 console.log('PASS: left/right/middle clicks, slider changes, wheel in both directions, delayed-save cancellation, external volume, touchpad and delta units.');
} finally {await browser?.close();await server.close();}
