// Isolated UI contract test. Uses the existing optional .tools/ui-test Playwright installation.
import fs from 'node:fs/promises';
import path from 'node:path';
import assert from 'node:assert/strict';
import { createServer } from 'vite';
const { chromium } = await import('../.tools/ui-test/node_modules/playwright-core/index.mjs');
const root = path.resolve(import.meta.dirname, '..');
const fixture = path.join(root, '.tools/download-queue-fixture.html');
await fs.writeFile(fixture, `<!doctype html><html lang="ru"><meta charset="utf-8"><link rel="stylesheet" href="/src/styles.css"><style>html,body{height:auto;overflow:visible}body{padding:24px}main{max-width:900px;margin:auto}</style><body><main></main><div id="toasts"></div><script type="module">
localStorage.setItem('scdesk.lang',new URL(location.href).searchParams.get('lang')||'ru');
const {api}=await import('/src/ui/api.ts');
const {DownloadQueuePanel}=await import('/src/ui/download_queue.ts');
window.jobs=['downloading','queued','paused','failed'].map((status,i)=>({id:i+1,track:{id:i+1,title:['Очень длинное название песни, которое должно оставаться внутри строки','Следующий трек','Песня на паузе','Ошибка загрузки'][i],artist:'Исполнитель',artwork_url:null},directory:'D:/Music/SC Desk',status,progress:{completed:i===0?2:0,total:i===0?10:0,bytes:i===0?2097152:0},error:status==='failed'?'Сеть недоступна. Повторите загрузку.':null}));
window.calls=[];api.downloadsQueue=async()=>structuredClone(window.jobs);
api.downloadQueueAction=async(id,operation)=>{window.calls.push([id,operation]);for(const j of window.jobs.filter(j=>id===null||j.id===id)){if(operation==='pause'&&['queued','downloading'].includes(j.status))j.status='paused';if(operation==='resume'&&['paused','failed'].includes(j.status)){j.status='queued';j.error=null;}if(operation==='remove')j.status='removing';}window.jobs=window.jobs.filter(j=>j.status!=='removing');};
window.panel=new DownloadQueuePanel();document.querySelector('main').append(window.panel.el);await window.panel.load();window.testReady=true;
</script></html>`);
const server = await createServer({ root, configFile:path.join(root,'vite.config.ts'), server:{host:'127.0.0.1',port:1441,strictPort:true} });
let browser;
try {
  await server.listen();
  browser = await chromium.launch({executablePath:process.env.BROWSER_EXE||'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',headless:true,args:['--no-proxy-server','--disable-gpu']});
  const page = await browser.newPage({viewport:{width:1000,height:850}});
  const errors=[];page.on('pageerror',e=>errors.push(e.message));
  await page.goto('http://127.0.0.1:1441/.tools/download-queue-fixture.html',{waitUntil:'domcontentloaded'});
  await page.waitForFunction(()=>window.testReady);
  assert.equal(await page.locator('[data-download-id]').count(),4);
  const first=page.locator('[data-download-id="1"]');
  const pause=first.getByRole('button',{name:'Приостановить загрузку',exact:true});
  await pause.focus();
  await page.evaluate(()=>{window.jobs[0].progress.completed=4;window.panel.update(structuredClone(window.jobs));});
  assert.equal(await pause.evaluate(el=>el===document.activeElement),true);
  assert.match(await first.innerText(),/40%/);
  await pause.click();
  await page.waitForFunction(()=>window.calls.some(([id,a])=>id===1&&a==='pause'));
  await first.getByRole('button',{name:'Продолжить загрузку',exact:true}).waitFor();
  await page.locator('[data-download-id="4"]').getByRole('button',{name:'Повторить загрузку',exact:true}).click();
  await page.waitForFunction(()=>window.jobs.find(j=>j.id===4).status==='queued');
  await page.getByRole('button',{name:'Пауза всех',exact:true}).click();
  await page.waitForFunction(()=>window.jobs.every(j=>j.status==='paused'));
  await page.getByRole('button',{name:'Продолжить все',exact:true}).click();
  await page.waitForFunction(()=>window.jobs.every(j=>j.status==='queued'));
  await first.getByRole('button',{name:'Убрать загрузку и временные данные',exact:true}).click();
  await first.waitFor({state:'detached'});
  // A slow snapshot must not overwrite a newer progress event.
  await page.evaluate(async()=>{const {api}=await import('/src/ui/api.ts');let resolve;const old=structuredClone(window.jobs);api.downloadsQueue=()=>new Promise(r=>resolve=r);const pending=window.panel.load();window.jobs[0].status='paused';window.panel.update(structuredClone(window.jobs));resolve(old);await pending;api.downloadsQueue=async()=>structuredClone(window.jobs);});
  assert.match(await page.locator('[data-download-id="2"]').innerText(),/На паузе/);
  await page.evaluate(()=>{window.jobs[0].status='downloading';window.jobs[0].progress={completed:4,total:10,bytes:4194304};window.panel.update(structuredClone(window.jobs));});
  assert.equal(await page.getByRole('progressbar',{name:'Ход скачивания'}).first().getAttribute('value'),'40');
  for(const theme of ['dark','light','black']) {
    await page.evaluate(theme=>document.documentElement.dataset.theme=theme,theme);
    await page.screenshot({path:path.join(root,'.tools',`download-queue-${theme}.png`),fullPage:true});
  }
  await page.setViewportSize({width:560,height:850});
  assert(await page.evaluate(()=>document.documentElement.scrollWidth<=window.innerWidth));
  await page.goto('http://127.0.0.1:1441/.tools/download-queue-fixture.html?lang=en',{waitUntil:'domcontentloaded'});
  await page.waitForFunction(()=>window.testReady);
  assert.equal(await page.getByRole('button',{name:'Pause all',exact:true}).count(),1);
  assert.match(await page.locator('[data-download-id="1"]').innerText(),/Downloading: 20%/);
  assert.deepEqual(errors,[]);
  console.log('Download queue UI passed: pause, resume, retry, remove, live progress, keyboard focus, stale snapshot, themes, narrow layout and English.');
} finally {await browser?.close();await server.close();}
