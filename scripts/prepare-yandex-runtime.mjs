import fs from 'node:fs';
import path from 'node:path';
import {spawnSync} from 'node:child_process';
import {createHash} from 'node:crypto';
const root=path.resolve(import.meta.dirname,'..');
const target=path.join(root,'.tools/yandex-runtime');
const python=path.join(target,'python','python.exe');
function run(cmd,args){const r=spawnSync(cmd,args,{encoding:'utf8',windowsHide:true});if(r.status!==0)throw Error(`${cmd} failed: ${r.stderr||r.stdout}`);return r.stdout.trim()}
if(process.platform!=='win32'){console.log('Yandex Python runtime currently packaged for Windows');process.exit(0)}
if(!fs.existsSync(python)){
  let original=process.env.SCDESK_BUILD_PYTHON;
  if(!original){run('uv',['python','install','3.12']);original=path.dirname(run('uv',['python','find','3.12','--managed-python']))}
  fs.mkdirSync(target,{recursive:true});fs.cpSync(fs.realpathSync(original),path.dirname(python),{recursive:true,dereference:true});
  run('uv',['pip','install','--python',python,'--target',path.join(target,'python/Lib/site-packages'),'-r',path.join(root,'integrations/yandex/requirements.lock')]);
}
const installed=run(python,['-I','-B','-c','import importlib.metadata; print(importlib.metadata.version("yandex-music"))']);
if(installed!=='3.2.3')throw Error('Yandex runtime dependency version does not match the pinned library');
fs.copyFileSync(path.join(root,'integrations/yandex/bridge.py'),path.join(target,'bridge.py'));
console.log(`Yandex library runtime ready (${installed})`);

const pythonVersion=run(python,['-I','-B','-c','import sys; print(sys.version.split()[0])']);
const id=createHash('sha256').update(fs.readFileSync(path.join(root,'integrations/yandex/requirements.lock'))).update(pythonVersion).digest('hex').slice(0,20);
const manifestPath=path.join(root,'.tools/yandex-runtime.json');
let previous;try{previous=JSON.parse(fs.readFileSync(manifestPath,'utf8'))}catch{}
const zipPath=path.join(root,'.tools/yandex-runtime.zip');
if(previous?.id!==id||!fs.existsSync(zipPath)){
 const script="import pathlib,zipfile,sys; root=pathlib.Path(sys.argv[1]); z=zipfile.ZipFile(sys.argv[2],'w',zipfile.ZIP_DEFLATED,compresslevel=6); [z.write(p,p.relative_to(root).as_posix()) for p in (root/'python').rglob('*') if p.is_file()]; z.close()";
 run(python,['-I','-B','-c',script,target,zipPath]);
 fs.writeFileSync(manifestPath,JSON.stringify({id,library:installed,python:pythonVersion}));
}
console.log('Yandex runtime archive ready');
