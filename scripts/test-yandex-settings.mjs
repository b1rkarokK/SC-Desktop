import fs from 'node:fs/promises';import path from 'node:path';import assert from 'node:assert/strict';import {createServer} from 'vite';
const {chromium}=await import('../.tools/ui-test/node_modules/playwright-core/index.mjs');const root=path.resolve(import.meta.dirname,'..');
await fs.writeFile(path.join(root,'.tools/yandex-settings-fixture.html'),`<!doctype html><meta charset="utf-8"><link rel="stylesheet" href="/src/styles.css"><main></main><script type="module">
window.calls=[];window.connected=false;
window.__TAURI_INTERNALS__={transformCallback:()=>1,invoke:async(cmd,args)=>{window.calls.push({cmd,args});
if(cmd==='yandex_status')return{connected:window.connected,runtime_available:true};
if(cmd==='yandex_auth_begin')return{code:'TESTCODE',url:'https://ya.ru/device',expires_in:300,interval:1};
if(cmd==='yandex_auth_poll'){window.connected=true;return{pending:false,connected:true,storage_warning:!!window.vaultFailure}};
if(cmd==='yandex_logout'){window.connected=false;return null};
if(cmd==='yandex_verify')return{quality:{codec:'FLAC',lossless:true,sample_rate:44100,bit_depth:24},decoded_ms:235100,audible:true};return null}};
const{YandexPanel}=await import('/src/ui/views/yandex_settings.ts');window.panel=new YandexPanel();document.querySelector('main').append(panel.el);await panel.refresh();window.ready=true;
</script>`);
const server=await createServer({root,configFile:path.join(root,'vite.config.ts'),server:{host:'127.0.0.1',port:0,strictPort:false}});let browser;
try{await server.listen();browser=await chromium.launch({executablePath:'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',headless:true});const page=await browser.newPage();await page.goto(`http://127.0.0.1:${server.httpServer.address().port}/.tools/yandex-settings-fixture.html`);await page.waitForFunction(()=>window.ready);
assert.equal(await page.getByRole('checkbox').isChecked(),false);
await page.getByRole('button',{name:'Войти в Яндекс',exact:true}).click();await page.getByRole('textbox',{name:'Код входа в Яндекс'}).waitFor();assert.equal(await page.getByRole('textbox',{name:'Код входа в Яндекс'}).inputValue(),'TESTCODE');
await page.getByRole('button',{name:'Отмена',exact:true}).click();await page.waitForTimeout(5100);assert.equal(await page.evaluate(()=>window.calls.some(c=>c.cmd==='yandex_auth_poll')),false);
await page.evaluate(()=>window.vaultFailure=true);await page.getByRole('checkbox').check();await page.getByRole('button',{name:'Войти в Яндекс',exact:true}).click();await page.getByRole('button',{name:'Проверить воспроизведение',exact:true}).waitFor();assert.equal(await page.evaluate(()=>window.calls.find(c=>c.cmd==='yandex_auth_poll').args.remember),true);await page.getByText('Вход выполнен на время работы SC Desk. Сохранить его в системном хранилище не удалось.',{exact:true}).waitFor();
await page.getByRole('button',{name:'Проверить воспроизведение',exact:true}).click();await page.getByText(/Полная запись проверена.*FLAC.*44.1.*24/).waitFor();
await page.getByRole('button',{name:'Выйти из Яндекса',exact:true}).click();await page.getByRole('button',{name:'Войти в Яндекс',exact:true}).waitFor();const box=await page.getByRole('checkbox').boundingBox();const text=await page.locator('.yandex-remember span').boundingBox();const login=await page.getByRole('button',{name:'Войти в Яндекс',exact:true}).boundingBox();assert(text.x-box.x-box.width>=9);assert(login.y>=box.y+box.height+10);await page.screenshot({path:'.tools/yandex-checkbox-fixed.png'});console.log('PASS Yandex login, storage-failure warning, cancellation, verification, logout and checkbox spacing');
}finally{await browser?.close();await server.close()}
