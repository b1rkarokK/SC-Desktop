// UI contract test in an isolated headless Edge profile; no SoundCloud account.
// npm install --prefix .tools/ui-test --no-package-lock playwright-core@1.58.2
import fs from 'node:fs/promises';
import path from 'node:path';
import assert from 'node:assert/strict';
import { createServer } from 'vite';
const { chromium } = await import('../.tools/ui-test/node_modules/playwright-core/index.mjs');
const root = path.resolve(import.meta.dirname, '..');
const fixture = path.join(root, '.tools', 'wave-settings-fixture.html');
await fs.writeFile(fixture, `<!doctype html><html lang="ru"><meta charset="utf-8"><link rel="stylesheet" href="/src/styles.css"><style>html,body{height:auto;overflow:visible}body{padding:24px}.settings{margin:0 auto}</style><body><main class="settings"></main><div id="toasts"></div><script type="module">
localStorage.setItem('scdesk.lang',new URL(location.href).searchParams.get('lang')||'ru');
const {api}=await import('/src/ui/api.ts');
const {WaveSettingsPanel}=await import('/src/ui/views/wave_settings.ts');
const state={settings:{model:'clap_int8',keep_models:true,background:true,clips_per_hour:12,sound_weight:50,discovery:50,max_per_artist:2,recent_tracks:300},models:[['clap_fp32',117396469],['clap_fp16',60268712],['clap_int8',34168043],['basic',0]].map(([id,bytes])=>({id,bytes,installed:id==='basic'})),runtime_bytes:14854688,effective_model:'basic',progress:null,error:null,memory_tracks:12,memory_bytes:24576};
window.testState=state;window.testCalls=[];let rejectDownload;
api.waveSettingsGet=async()=>structuredClone(state);
api.waveSettingsSet=async(s)=>{window.testCalls.push('settings');state.settings=s;if(!s.keep_models)state.models.forEach(m=>m.installed=m.id==='basic'||m.id===s.model);};
api.waveModelSelect=async(id)=>{window.testCalls.push('select:'+id);const m=state.models.find(m=>m.id===id);if(!m.installed){state.progress={model:id,received:1000000,total:m.bytes,cancelling:false};await new Promise((resolve,reject)=>{rejectDownload=reject;setTimeout(resolve,1600)});state.progress=null;m.installed=true;}state.settings.model=id;state.effective_model=id;if(!state.settings.keep_models)state.models.forEach(m=>m.installed=m.id==='basic'||m.id===id);};
api.waveModelCancel=async()=>{state.progress=null;rejectDownload(new Error('Загрузка отменена'));};
api.waveModelDelete=async(id)=>{window.testCalls.push('delete:'+id);state.models.find(m=>m.id===id).installed=false};
api.waveMemoryClear=async()=>{window.testCalls.push('clear');state.memory_tracks=0;state.memory_bytes=0};
api.configSetUi=async()=>{};
window.panel=new WaveSettingsPanel();document.querySelector('main').append(window.panel.el);await window.panel.refresh();window.testReady=true;
</script></html>`);
const server = await createServer({ root, configFile: path.join(root, 'vite.config.ts'), server: { host: '127.0.0.1', port: 1437, strictPort: true } });
let browser;
try {
  await server.listen();
  browser = await chromium.launch({ executablePath: process.env.BROWSER_EXE || 'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe', headless: true, args: ['--no-proxy-server','--disable-gpu'] });
  const page = await browser.newPage({ viewport: { width: 1000, height: 900 } });
  const errors = []; page.on('pageerror', e=>errors.push(e.message));
  await page.goto('http://127.0.0.1:1437/.tools/wave-settings-fixture.html', {waitUntil:'domcontentloaded'});
  await page.waitForFunction(()=>window.testReady);
  assert.equal(await page.getByRole('radio').count(),4);
  await page.getByRole('radio',{name:/CLAP · Компактная/}).click();
  await page.getByRole('button',{name:'Отменить',exact:true}).click();
  await page.waitForFunction(()=>!window.panel.busy);
  assert.equal(await page.evaluate(()=>window.testState.effective_model),'basic');
  const choose=async(name,id)=>{await page.getByRole('radio',{name}).click();await page.waitForFunction(id=>window.testState.settings.model===id&&!window.panel.busy,id);};
  await choose(/CLAP · Компактная/,'clap_int8');
  await choose(/CLAP · Исходная/,'clap_fp32');
  assert.equal(await page.evaluate(()=>window.testState.models.filter(m=>m.installed).length),3);
  await page.getByLabel('Хранение моделей',{exact:true}).selectOption('selected');
  await page.waitForFunction(()=>!window.panel.busy);
  assert.equal(await page.evaluate(()=>window.testState.models.find(m=>m.id==='clap_int8').installed),false);
  assert.equal(await page.evaluate(()=>window.testState.memory_tracks),12);
  await page.getByLabel('Хранение моделей',{exact:true}).selectOption('all');
  await page.waitForFunction(()=>!window.panel.busy);
  await choose(/CLAP · Компактная/,'clap_int8');
  await page.getByRole('button',{name:'Удалить веса CLAP · Исходная',exact:true}).click();
  await page.waitForFunction(()=>!window.panel.busy);
  assert.equal(await page.evaluate(()=>window.testState.models.find(m=>m.id==='clap_fp32').installed),false);
  await page.getByRole('button',{name:'Очистить память Волны',exact:true}).click();
  await page.getByRole('alertdialog').getByRole('button',{name:'Отмена',exact:true}).click();
  assert.equal(await page.evaluate(()=>window.testState.memory_tracks),12);
  await page.getByRole('button',{name:'Очистить память Волны',exact:true}).click();
  await page.getByRole('alertdialog').getByRole('button',{name:'Очистить',exact:true}).click();
  await page.waitForFunction(()=>!window.panel.busy);
  assert.equal(await page.evaluate(()=>window.testState.memory_tracks),0);
  assert.equal(await page.evaluate(()=>window.testState.models.find(m=>m.id==='clap_int8').installed),true);
  await page.getByLabel('Разнообразие',{exact:true}).selectOption('100');
  await page.waitForFunction(()=>!window.panel.busy);
  assert.equal(await page.evaluate(()=>window.testState.settings.discovery),100);
  const shots=path.join(root,'scripts','ui-smoke-out'); await fs.mkdir(shots,{recursive:true});
  for(const theme of ['dark','light','oled']){
    await page.evaluate(t=>{document.documentElement.dataset.theme=t;scrollTo(0,0)},theme);
    assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false);
    await page.screenshot({path:path.join(shots,'wave-settings-'+theme+'.png'),fullPage:true});
  }
  await page.goto('http://127.0.0.1:1437/.tools/wave-settings-fixture.html?lang=en'); await page.waitForFunction(()=>window.testReady);
  assert.equal(await page.getByRole('radio',{name:/CLAP · Compact/}).count(),1);
  const untranslated=(await page.locator('main').innerText()).split('\n').filter(line=>/[А-Яа-яЁё]/.test(line));
  assert.deepEqual(untranslated,[]);
  assert.deepEqual(errors,[]);
  console.log('Wave settings UI: cancel, downloads, retention, deletion, memory, settings, 3 themes and English passed');
} finally { await browser?.close(); await server.close(); await fs.rm(fixture,{force:true}); }
