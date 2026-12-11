import catalog from '../../src-tauri/src/eq_presets.json';
export const eqPresets=catalog;
export const eqPreset=(id:string)=>eqPresets.find(p=>p.id===id);
