import fs from 'node:fs/promises';
import assert from 'node:assert/strict';
import {createServer} from 'vite';
const {chromium}=await import('../.tools/ui-test/node_modules/playwright-core/index.mjs');
const root=process.cwd();
await fs.writeFile('.tools/wave-layout-fixture.html',`<!doctype html><meta charset="utf-8"><link rel="stylesheet" href="/src/styles.css"><div id="app"><header id="titlebar"></header><nav id="nav"></nav><main id="center"></main><aside id="lyrics"></aside><footer id="player"></footer></div><div id="toasts"></div><script type="module">
localStorage.setItem('scdesk.lang','ru');window.calls=[];window.fail=false;
const mode=new URL(location.href).searchParams.get('mode')||'canvas',mini=new URL(location.href).searchParams.has('mini');
const track={id:123,title:'Тестовая песня',artist:'Артист',user_id:1,duration_ms:180000,artwork_url:null,permalink_url:'',genre:'',quality:{codec:'MP3',lossless:false,bitrate_kbps:320,sample_rate:44100,bit_depth:null}};
const lossless={codec:'FLAC',lossless:true,bitrate_kbps:null,sample_rate:44100,bit_depth:16};
window.__TAURI_INTERNALS__={convertFileSrc:p=>p,transformCallback:()=>1,invoke:async(cmd,args)=>{calls.push({cmd,args});if(cmd==='quality_get')return {track_id:123,status:'ready',selected:'source',checked:2,variants:[{kind:'source',provider:'soundcloud',quality:track.quality},{kind:'better',provider:'yandex',quality:lossless}]};if(cmd==='mini_is_pinned')return true;if(cmd==='plugin:event|listen')return 1;if(cmd==='sp_list')return [{channel:'a',title:'Наш плейлист',count:8,members:[],cover:{color:null,image:null,avatar:null},artworks:[],unseen:0}];if(cmd==='rooms_mine'||cmd==='rooms_live')return [];return null;}};
const {api}=await import('/src/ui/api.ts');const {store}=await import('/src/ui/store.ts');const {loadPrefs,prefs}=await import('/src/ui/prefs.ts');
let info={mood:'normal',vibe:'any',no_liked:false,reason:'На основе лайков',context:null,disliked_tracks:1,disliked_artists:[{user_id:2,name:'Другой артист'}]},disliked=[{...track,id:456}];
const cfg={appearance_mode:mode,ui:{theme:'oled',lyricsOpen:true,accentFromCover:false,seenFeatures:['track-quality-v2'],waveLang:'all'}};
const snapshot={track,playing:false,loading:false,position_ms:42000,volume:.5,shuffle:false,repeat:'off',source:'wave',queue_len:1,queue_pos:0};
for(const name of Object.keys(api))if(typeof api[name]==='function')api[name]=async(...args)=>{calls.push({cmd:name,args});if(name==='configGet')return cfg;if(name==='snapshot')return snapshot;if(name==='waveInfo')return info;if(name==='upcoming')return [track];if(name==='dislikedTracks')return disliked;if(name==='waveSetMood')info.mood=args[0];if(name==='waveSetVibe')info.vibe=args[0];if(name==='waveSetNoLiked'){if(window.fail)throw Error('Network failure');info.no_liked=args[0];}if(name==='waveUndislikeArtist')info.disliked_artists=[];if(name==='dislikeSet'&&!args[1])disliked=[];if(name==='lyrics')return {found:false,synced:false,lines:[],plain:'',source:'none'};return [];};
loadPrefs(cfg.ui);window.prefs=prefs;
if(mini){const {bootMini}=await import('/src/ui/mini.ts');await bootMini();}else{
const {loadAppearance}=await import('/src/ui/appearance.ts');await loadAppearance(mode);
const {WaveView}=await import('/src/ui/views/wave.ts');const wave=new WaveView();document.querySelector('#center').append(wave.el);store.setSnapshot(snapshot);wave.show();
const {SharedView}=await import('/src/ui/views/shared.ts');window.showShared=()=>{const v=new SharedView();document.querySelector('#center').replaceChildren(v.el);v.show()};
const {RoomsView}=await import('/src/ui/views/rooms.ts');window.showRooms=()=>{const v=new RoomsView();document.querySelector('#center').replaceChildren(v.el);v.show()};}
window.ready=true;
</script>`);
const server=await createServer({root,server:{host:'127.0.0.1',port:0}});let browser;
try{
 await server.listen();browser=await chromium.launch({executablePath:'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',headless:true});
 const url=`http://127.0.0.1:${server.httpServer.address().port}/.tools/wave-layout-fixture.html`;
 for(const mode of ['classic','canvas']){
  const page=await browser.newPage({viewport:{width:1200,height:760}});const errors=[];page.on('pageerror',e=>errors.push(e.message));
  await page.goto(url+'?mode='+mode);await page.waitForFunction(()=>window.ready);
  const menu=page.getByRole('dialog',{name:'Настроить волну'}),trigger=page.getByRole('button',{name:'Настроить волну',exact:true});
  assert(!(await menu.isVisible()));await trigger.click();await menu.waitFor();
  const modeGap=await page.evaluate(()=>{const tabs=document.querySelector('.wave-settings-tabs').getBoundingClientRect(),heading=document.querySelector('#wave-selection>.section-title').getBoundingClientRect();return heading.top-tabs.bottom});assert(modeGap>=0&&modeGap<=12,'unexpected blank space below settings tabs');
  await page.getByRole('button',{name:'Больше нового',exact:true}).click();await page.waitForFunction(()=>calls.some(c=>c.cmd==='waveSetMood'&&c.args[0]==='fresh'));
  await page.getByRole('combobox',{name:'Настроение',exact:true}).selectOption('night');await page.waitForFunction(()=>calls.some(c=>c.cmd==='waveSetVibe'&&c.args[0]==='night'));
  await page.getByRole('switch',{name:'Без лайкнутых',exact:true}).click();assert.equal(await page.getByRole('switch',{name:'Без лайкнутых',exact:true}).getAttribute('aria-checked'),'true');
  await page.evaluate(()=>window.fail=true);await page.getByRole('switch',{name:'Без лайкнутых',exact:true}).click();await page.getByText('Network failure',{exact:true}).waitFor();assert.equal(await page.getByRole('switch',{name:'Без лайкнутых',exact:true}).getAttribute('aria-checked'),'true');await page.evaluate(()=>window.fail=false);
  await page.getByRole('combobox',{name:'Язык песен',exact:true}).selectOption('ru');assert.equal(await page.evaluate(()=>prefs().waveLang),'ru');
  await page.getByRole('switch',{name:'Без слушанного',exact:true}).click();assert.equal(await page.evaluate(()=>prefs().waveNoHeard),true);
  await page.getByRole('tab',{name:'Не рекомендовать',exact:true}).click();await page.getByRole('button',{name:'Вернуть Другой артист',exact:true}).click();await page.waitForFunction(()=>calls.some(c=>c.cmd==='waveUndislikeArtist'));
  await page.locator('.disliked-row').getByRole('button',{name:'Вернуть',exact:true}).click();await page.waitForFunction(()=>calls.some(c=>c.cmd==='dislikeSet'&&c.args[0]===456&&!c.args[1]));
  await page.keyboard.press('Escape');assert(!(await menu.isVisible()));assert.equal(await trigger.evaluate(el=>el===document.activeElement),true);
  for(const [width,height] of [[1200,760],[860,520]]){await page.setViewportSize({width,height});await trigger.click();const r=await menu.boundingBox();assert(r.x>=0&&r.x+r.width<=width&&r.y>=0&&r.y+r.height<=height,'menu must fit');await page.mouse.click(Math.max(1,r.x-8),r.y+8);assert(!(await menu.isVisible()));}
  await page.evaluate(()=>showShared());await page.locator('.sp-tile').waitFor();assert.equal(await page.locator('.sp-tile').evaluate(e=>getComputedStyle(e).backgroundColor),'rgba(0, 0, 0, 0)');assert.equal(await page.locator('.sp-tile-top svg').count(),1);
  await page.evaluate(()=>showRooms());await page.getByRole('button',{name:'Создать комнату',exact:true}).first().waitFor();assert.equal(await page.locator('.rm-plus').evaluate(e=>getComputedStyle(e).borderTopWidth),'0px');assert.deepEqual(errors,[]);
  await page.close();
  const mini=await browser.newPage({viewport:{width:380,height:650}});const miniErrors=[];mini.on('pageerror',e=>miniErrors.push(e.message));await mini.goto(url+'?mode='+mode+'&mini=1');await mini.waitForFunction(()=>window.ready);await mini.locator('.mini-box').hover();
  await mini.getByRole('button',{name:'Качество трека',exact:true}).click();await mini.getByRole('dialog',{name:'Качество трека',exact:true}).waitFor();await mini.getByRole('button',{name:/Lossless.*YX/}).click();await mini.waitForFunction(()=>calls.some(c=>c.cmd==='quality_select'&&c.args.trackId===123&&c.args.kind==='better'));
  const bounds=await mini.getByRole('dialog',{name:'Качество трека',exact:true}).boundingBox();assert(bounds.x>=0&&bounds.x+bounds.width<=380,'mini quality clipped');await mini.keyboard.press('Escape');
  await mini.getByRole('button',{name:'Моя волна',exact:true}).click();await mini.waitForFunction(()=>calls.some(c=>c.cmd==='waveStart'));await mini.getByRole('button',{name:'Не нравится',exact:true}).click();await mini.waitForFunction(()=>calls.some(c=>c.cmd==='dislikeSet'&&c.args[0]===123&&c.args[1]));
  assert.equal(await mini.locator('html').getAttribute('data-appearance'),mode);assert.deepEqual(miniErrors,[]);await mini.close();
 }
 console.log('PASS Wave settings/actions, rollback, exclusions, keyboard/outside close, bounds, playlist theme, room button, mini HQ/actions in both modes');
}finally{await browser?.close();await server.close()}
