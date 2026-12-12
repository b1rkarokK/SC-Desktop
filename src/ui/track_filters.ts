import {api,type Track} from './api';
import {h} from './dom';
import {T} from './i18n';
import {newFeature} from './new_feature';
import {store} from './store';
export interface TrackDates {id:number;published_at:string|null;liked_at:string|null}
export interface FilterState {sort:string;artist:string;title:string;min:string;max:string;quality:string;source:string;publishedFrom:string;publishedTo:string;likedFrom:string;likedTo:string;publishedKnown:string;likedKnown:string}
const defaults:FilterState={sort:'default',artist:'',title:'',min:'',max:'',quality:'all',source:'all',publishedFrom:'',publishedTo:'',likedFrom:'',likedTo:'',publishedKnown:'all',likedKnown:'all'};
const names=new Intl.Collator('ru',{numeric:true,sensitivity:'base'});
const fold=(s:string)=>s.toLocaleLowerCase('ru').replace(/ё/g,'е').trim();
function dateDay(s:string|null|undefined):string|null {const m=s?.match(/^(\d{4})[-/](\d{2})[-/](\d{2})/);return m?`${m[1]}-${m[2]}-${m[3]}`:null;}
function qualityRank(q:Track['quality']):number{return !q?-1:q.lossless?1e9+(q.bit_depth??0)*1e6+q.sample_rate:(q.bitrate_kbps??0)*1000+q.sample_rate/1000;}
function quality(t:Track):Track['quality'] {const q=store.trackDetails.get(t.id)?.quality??t.quality;const found=store.qualityAvailable.get(t.id)?.quality;return qualityRank(found)>qualityRank(q)?found:q;}
function dateMatches(value:string|null|undefined,from:string,to:string,known:string):boolean {
  const day=dateDay(value);if(known==='unknown')return day===null;if(known==='known'&&!day)return false;
  return (!from&&!to)||!!day&&(!from||day>=from)&&(!to||day<=to);
}
export function filterTracks(items:Track[],state:FilterState,dates:Map<number,TrackDates>):Track[]{
  const artistNeedle=fold(state.artist),titleNeedle=fold(state.title);
  const out=items.map((track,index)=>({track,index})).filter(({track:t})=>{
    const source=t.origin?.reference.provider??(t.id>=2**52?'local':'soundcloud');const q=quality(t);const date=dates.get(t.id);
    if(state.source!=='all'&&source!==state.source||artistNeedle&&!fold(t.artist).includes(artistNeedle)||titleNeedle&&!fold(t.title).includes(titleNeedle))return false;
    if(state.min&&t.duration_ms<Math.max(0,Number(state.min))*60000||state.max&&t.duration_ms>Math.max(0,Number(state.max))*60000)return false;
    if(state.quality==='lossless'&&!q?.lossless||state.quality==='high'&&!(q?.lossless||(q?.bitrate_kbps??0)>=320)||state.quality==='unknown'&&!!q||state.quality==='standard'&&(!q||q.lossless||(q.bitrate_kbps??0)>=320))return false;
    return dateMatches(date?.published_at,state.publishedFrom,state.publishedTo,state.publishedKnown)&&dateMatches(date?.liked_at,state.likedFrom,state.likedTo,state.likedKnown);
  });
  const [sort,direction]=state.sort.split('-');const sign=direction==='desc'?-1:1;
  out.sort((a,b)=>{
    let value=0;
    if(sort==='title'||sort==='artist')value=names.compare(a.track[sort],b.track[sort]);
    else if(sort==='duration')value=a.track.duration_ms-b.track.duration_ms;
    else if(sort==='quality') {const x=qualityRank(quality(a.track)),y=qualityRank(quality(b.track));if(x<0||y<0)return x===y?a.index-b.index:x<0?1:-1;value=x-y;}
    else if(sort==='published'||sort==='liked') {const key=sort==='published'?'published_at':'liked_at';const x=dates.get(a.track.id)?.[key],y=dates.get(b.track.id)?.[key];const dx=dateDay(x),dy=dateDay(y);if(!dx||!dy)return dx===dy?a.index-b.index:!dx?1:-1;value=(Date.parse(x!.replace(/\//g,'-'))||Date.parse(dx))-(Date.parse(y!.replace(/\//g,'-'))||Date.parse(dy));}
    return sign*value||a.index-b.index;
  });
  return out.map(x=>x.track);
}
export class TrackFilters {
  readonly el=h('details',{class:'track-filters'});
  state:FilterState={...defaults};
  readonly dates=new Map<number,TrackDates>();
  private content=h('div',{class:'track-filter-grid'});
  private summary=h('summary',{text:T('Фильтры и сортировка')});
  private count=h('span',{class:'muted small','aria-live':'polite'});
  constructor(private changed:()=>void,private sources=true){this.el.append(this.summary,this.content);newFeature(this.el,'track-filters-v2');this.render();}
  get active(){return Object.keys(defaults).some(key=>this.state[key as keyof FilterState]!==defaults[key as keyof FilterState]);}
  setCount(filtered:number,total:number,loadedOnly=false){this.count.textContent=loadedOnly?T('Показано: {0} из {1} загруженных',filtered,total):T('Показано: {0} из {1}',filtered,total);this.summary.textContent=this.active?T('Фильтры и сортировка · включены'):T('Фильтры и сортировка');}
  apply(items:Track[]){return filterTracks(items,this.state,this.dates);}
  async loadDates(items:Track[]){const ids=items.filter(t=>!this.dates.has(t.id)).map(t=>t.id);for(let n=0;n<ids.length;n+=500){for(const row of await api.trackDates(ids.slice(n,n+500)))this.dates.set(row.id,row);}}
  invalidateDates(){this.dates.clear();}
  private render(){
    const select=(key:keyof FilterState,label:string,options:[string,string][])=>{
      const input=h('select',{class:'input select','aria-label':label},...options.map(([value,text])=>h('option',{value,text:T(text)})));input.value=this.state[key];input.addEventListener('change',()=>{this.state[key]=input.value;this.changed();});return h('label',{},h('span',{class:'muted small',text:label}),input);
    };
    const input=(key:keyof FilterState,label:string,type='text')=>{const el=h('input',{class:'input',type,'aria-label':label,...(type==='number'?{min:'0',step:'0.5'}:{})});el.value=this.state[key];let timer=0;el.addEventListener('input',()=>{this.state[key]=el.value;window.clearTimeout(timer);timer=window.setTimeout(()=>this.changed(),type==='text'?180:0);});return h('label',{},h('span',{class:'muted small',text:label}),el);};
    const sort:[string,string][]=[['default','По умолчанию'],['liked-desc','Добавлены в лайки: сначала новые'],['liked-asc','Добавлены в лайки: сначала старые'],['published-desc','Публикация: сначала новые'],['published-asc','Публикация: сначала старые'],['duration-asc','Сначала короткие'],['duration-desc','Сначала длинные'],['artist-asc','Исполнитель: А—Я'],['artist-desc','Исполнитель: Я—А'],['title-asc','Название: А—Я'],['title-desc','Название: Я—А'],['quality-desc','Сначала лучшее качество'],['quality-asc','Качество по возрастанию']];
    const fields=[select('sort',T('Сортировка'),sort),input('artist',T('Исполнитель')),input('title',T('Название песни')),input('min',T('Длительность от, мин'),'number'),input('max',T('Длительность до, мин'),'number'),select('quality',T('Качество'),[['all','Любое качество'],['lossless','Lossless'],['high','320 кбит/с и выше'],['standard','Обычное качество'],['unknown','Качество не проверено']])];
    if(this.sources)fields.push(select('source',T('Источник'),[['all','Все источники'],['soundcloud','SoundCloud'],['yandex','Яндекс Музыка'],['audius','Audius'],['archive','Internet Archive'],['local','Мои файлы']]));
    fields.push(input('publishedFrom',T('Публикация от'),'date'),input('publishedTo',T('Публикация до'),'date'),select('publishedKnown',T('Дата публикации'),[['all','Любая дата'],['known','Дата известна'],['unknown','Дата неизвестна']]),input('likedFrom',T('В лайках с'),'date'),input('likedTo',T('В лайках по'),'date'),select('likedKnown',T('Дата добавления в лайки'),[['all','Любая дата'],['known','Добавлены в лайки'],['unknown','Без даты добавления']]));
    const reset=h('button',{class:'btn',type:'button',text:T('Сбросить фильтры')});reset.addEventListener('click',()=>{this.state={...defaults};this.render();this.changed();});
    this.content.replaceChildren(...fields,h('div',{class:'track-filter-footer'},reset,this.count));
  }
}
