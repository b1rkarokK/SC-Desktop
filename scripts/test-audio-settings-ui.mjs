import fs from 'node:fs/promises';
import path from 'node:path';
import assert from 'node:assert/strict';
import {createServer} from 'vite';
const {chromium}=await import('../.tools/ui-test/node_modules/playwright-core/index.mjs');
const root=path.resolve(import.meta.dirname,'..');
await fs.writeFile(path.join(root,'.tools/audio-settings-fixture.html'),`<!doctype html><meta charset="utf-8"><link rel="stylesheet" href="/src/styles.css"><body><div id="toasts"></div><main></main><footer style="position:fixed;bottom:0;height:40px;width:100%"></footer><script type="module">
localStorage.setItem('scdesk.lang','ru');
window.commands=[];window.ack=true;window.retryCount=0;
window.__TAURI_INTERNALS__={transformCallback:()=>1,unregisterCallback:()=>{},invoke:async(cmd,args)=>{window.commands.push(cmd);if(cmd==='main_close_ack')return window.ack;return null}};
const {api}=await import('/src/ui/api.ts');const {loadPrefs,prefs}=await import('/src/ui/prefs.ts');
loadPrefs({closeAction:'quit'});window.getPrefs=prefs;
api.configSetUi=async()=>{};api.soundPresetSet=async(depth,space)=>{window.preset=[depth,space]};api.retry=async()=>window.retryCount++;
const {SoundSettingsPanel}=await import('/src/ui/views/sound_settings.ts');document.querySelector('main').append(new SoundSettingsPanel().el);
const {showQuality}=await import('/src/ui/audio_quality.ts');const badge=document.createElement('span');badge.id='quality';document.body.append(badge);
window.quality=q=>showQuality(badge,{quality:q});
const {playbackErrors}=await import('/src/ui/playback_error.ts');document.querySelector('footer').append(playbackErrors.el);window.playbackErrors=playbackErrors;
const {requestMainClose}=await import('/src/ui/titlebar.ts');window.closeMain=requestMainClose;window.ready=true;
</script>`);
const server=await createServer({root,configFile:path.join(root,'vite.config.ts'),server:{host:'127.0.0.1',port:0,strictPort:false}});
let browser;
try {
 await server.listen();browser=await chromium.launch({executablePath:process.env.BROWSER_EXE||'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',headless:true,args:['--no-proxy-server','--disable-gpu']});
 const page=await browser.newPage();const errors=[];page.on('pageerror',e=>errors.push(e.message));
 await page.goto('http://127.0.0.1:'+server.httpServer.address().port+'/.tools/audio-settings-fixture.html');await page.waitForFunction(()=>window.ready);
 await page.getByLabel('Качество воспроизведения',{exact:true}).selectOption('best');assert.equal(await page.evaluate(()=>window.getPrefs().audioQuality),'best');
 for(const [name,value] of [['Глубина звука','80'],['Пространство','10']]) await page.getByLabel(name,{exact:true}).evaluate((el,value)=>{el.value=value;el.dispatchEvent(new Event('input',{bubbles:true}))},value);
 await page.getByRole('button',{name:'Применить глубину и пространство',exact:true}).click();assert.deepEqual(await page.evaluate(()=>window.preset),[80,10]);
 await page.evaluate(()=>window.quality({codec:'FLAC',lossless:true,bitrate_kbps:null,sample_rate:44100,bit_depth:16}));assert.equal(await page.locator('#quality').textContent(),'FLAC');assert(await page.locator('#quality').isVisible());
 await page.evaluate(()=>window.quality(null));assert(await page.locator('#quality').isHidden(),'an unknown/new stream must clear a previous FLAC badge');
 await page.evaluate(()=>window.quality({codec:'MP3',lossless:false,bitrate_kbps:128,sample_rate:44100,bit_depth:null}));assert(await page.locator('#quality').isHidden());
 await page.evaluate(()=>window.quality({codec:'MP3',lossless:false,bitrate_kbps:320,sample_rate:44100,bit_depth:null}));assert(await page.locator('#quality').isVisible());
 await page.evaluate(()=>window.playbackErrors.show({kind:'network',message:'Проверочная ошибка'}));assert(await page.getByRole('button',{name:'Повторить',exact:true}).isHidden());assert(await page.getByRole('button',{name:'Поиск',exact:true}).isVisible());
 await page.waitForTimeout(5100);assert(await page.locator('.playback-error').isVisible(),'a playback error must remain available after five seconds');
 await page.evaluate(()=>window.playbackErrors.show({kind:'network',message:'Проверочная ошибка',track_id:123}));await page.getByRole('button',{name:'Повторить',exact:true}).click();assert.equal(await page.evaluate(()=>window.retryCount),1);assert(await page.locator('.playback-error').isHidden());
 await page.evaluate(async()=>{window.ack=false;await window.closeMain()});assert(!await page.evaluate(()=>window.commands.includes('main_window_close')));
 await page.evaluate(async()=>{window.ack=true;await window.closeMain()});assert(await page.evaluate(()=>window.commands.includes('main_window_close')));
 assert.deepEqual(errors,[]);console.log('PASS: sound preset controls, quality preference and badge reset, persistent playback errors/retry, and native close acknowledgement.');
} finally {await browser?.close();await server.close();}
