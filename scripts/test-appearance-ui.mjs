import fs from 'node:fs/promises';
import path from 'node:path';
import assert from 'node:assert/strict';
import {createServer} from 'vite';
const {chromium}=await import('../.tools/ui-test/node_modules/playwright-core/index.mjs');
const root=path.resolve(import.meta.dirname,'..');
await fs.writeFile(path.join(root,'.tools/appearance-fixture.html'),`<!doctype html><meta charset="utf-8"><link rel="stylesheet" href="/src/styles.css"><body><div id="app"><header id="titlebar"></header><nav id="nav"><div class="nav-panel"><div class="nav-list"></div><button class="nav-user">Профиль</button></div></nav><main id="center"><div class="view-head">Поиск</div><section id="settings"></section></main><aside id="lyrics"><div class="ly-head">Текст</div></aside><footer id="player"><span class="pb-now">Трек</span><span class="pb-center">Управление</span><span class="pb-right">Громкость</span></footer></div><div id="toasts"></div><script type="module">
window.calls=[];window.fail=false;
window.__TAURI_INTERNALS__={transformCallback:()=>1,invoke:async(cmd,args)=>{window.calls.push({cmd,args});if(window.fail&&cmd==='appearance_change')throw Error('Synthetic restart failure');return cmd==='appearance_change'?true:null}};
const {api}=await import('/src/ui/api.ts');api.configSetUi=async(ui)=>{window.calls.push({cmd:'save-prefs',ui:structuredClone(ui)})};
const {loadPrefs,prefs}=await import('/src/ui/prefs.ts');loadPrefs({theme:'oled',qualityAutoUpgrade:true});window.prefs=prefs;
const {loadAppearance,appearanceControl}=await import('/src/ui/appearance.ts');await loadAppearance(new URL(location.href).searchParams.get('mode'));
for(const label of ['Главная','Поиск','Моя волна','Лайки','Общие плейлисты','Комнаты','История','Итоги','Настройки']){const b=document.createElement('button');b.className='nav-item';b.innerHTML='<span class="icon">○</span><span class="nav-label">'+label+'</span>';b.setAttribute('aria-label',label);document.querySelector('.nav-list').append(b)}
document.querySelector('#settings').append(appearanceControl());window.ready=true;
</script>`);
const server=await createServer({root,server:{host:'127.0.0.1',port:0}});let browser;
try{
 await server.listen();browser=await chromium.launch({executablePath:'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',headless:true});
 const base=`http://127.0.0.1:${server.httpServer.address().port}/.tools/appearance-fixture.html`;
 for(const mode of ['classic','canvas']){
  const page=await browser.newPage({viewport:{width:1280,height:800}}),assets=[];
  page.on('request',r=>{if(/appearance\/(classic|canvas)\.css/.test(r.url()))assets.push(r.url())});
  await page.goto(base+'?mode='+mode);await page.waitForFunction(()=>window.ready);
  assert.equal(await page.locator('html').getAttribute('data-appearance'),mode);
  assert(assets.some(url=>url.includes('/'+mode+'.css')));assert(!assets.some(url=>url.includes('/'+(mode==='classic'?'canvas':'classic')+'.css')),'inactive layout must not be fetched');
  assert.equal(await page.locator('.nav-item').count(),9);
  for(const width of [1280,1200,960,860]){await page.setViewportSize({width,height:800});assert(await page.locator('.nav-item').evaluateAll(buttons=>buttons.every(b=>{const r=b.getBoundingClientRect();return r.x>=0&&r.right<=innerWidth})),`navigation clipped at${width}`);assert(await page.locator('#lyrics').isVisible());if(mode==='canvas')assert(await page.locator('.nav-item .nav-label').evaluateAll(labels=>labels.every(el=>{const r=el.getBoundingClientRect();return r.width>0&&getComputedStyle(el).opacity==='1'&&el.scrollWidth<=el.clientWidth+1})),`navigation labels hidden at ${width}`);}
  if(mode==='canvas')assert(await page.evaluate(()=>{const list=document.querySelector('.nav-list').getBoundingClientRect(),user=document.querySelector('.nav-user').getBoundingClientRect();return user.left>=list.right&&user.right<=innerWidth}),'profile must follow navigation without overlapping tabs');
  assert.equal(await page.locator('#lyrics').evaluate(el=>getComputedStyle(el).borderLeftWidth),mode==='classic'?'1px':'0px');
  assert.equal(await page.evaluate(()=>window.prefs().theme),'oled');
  const choice=page.getByRole('combobox',{name:'Оформление приложения'}),apply=page.getByRole('button',{name:'Применить и перезапустить'});
  assert.equal(await choice.inputValue(),mode);assert(await apply.isDisabled());
  await choice.selectOption(mode==='classic'?'canvas':'classic');assert.equal(await page.evaluate(()=>window.calls.length),0,'selection alone must not restart');
  await page.evaluate(()=>window.fail=true);await apply.click();await page.getByText('Synthetic restart failure',{exact:true}).waitFor();assert(await choice.isEnabled());
  await page.evaluate(()=>{window.fail=false;window.calls=[]});await apply.click();await page.waitForFunction(()=>window.calls.some(c=>c.cmd==='appearance_change'));
  assert.deepEqual(await page.evaluate(()=>window.calls.map(c=>c.cmd)),['save-prefs','appearance_change']);
  assert.equal(await page.evaluate(()=>window.calls[0].ui.qualityAutoUpgrade),true);assert.equal(await page.evaluate(()=>window.calls[1].args.mode),mode==='classic'?'canvas':'classic');
  assert(await choice.isDisabled());await page.close();
 }
 console.log('PASS appearance modes: one stylesheet, all tabs, shared colors, prefs-before-restart, failure recovery');
}finally{await browser?.close();await server.close()}
