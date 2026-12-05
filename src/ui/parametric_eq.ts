import type { ParametricBand } from './api';
import { h } from './dom';
import { iconButton, I } from './icons';
import { T } from './i18n';

type Row = { el: HTMLElement; enabled: HTMLButtonElement; inputs: HTMLInputElement[] };
export const defaultParametricBands = (): ParametricBand[] => [80, 1000, 6000].map(hz => ({enabled:true,hz,gain:0,q:1}));

export class ParametricEqPanel {
  readonly el = h('div', {class:'peq-panel'});
  private body = h('div');
  private add = h('button', {type:'button',class:'btn btn-quiet',text:T('Добавить полосу')});
  private rows: Row[] = [];
  private bands: ParametricBand[] = [];
  constructor(private onChange: (bands: ParametricBand[]) => void) {
    this.el.append(h('p',{class:'muted small',text:T('Частота выбирает участок звука. Усиление делает его громче или тише. Чем больше Q, тем уже участок.')}),
      h('div',{class:'peq-labels muted small'},h('span'),h('span',{text:T('Частота, Гц')}),h('span',{text:T('Усиление, дБ')}),h('span',{text:T('Ширина (Q)')}),h('span')),
      this.body,this.add);
    this.add.addEventListener('click',()=>this.change([...this.bands,{enabled:true,hz:1000,gain:0,q:1}]));
  }
  private change(bands: ParametricBand[]): void { this.onChange(bands.map(b=>({...b}))); }
  update(bands: ParametricBand[]): void {
    this.bands = bands.map(b=>({...b}));
    this.add.disabled = bands.length >= 8;
    while(this.rows.length > bands.length) this.rows.pop()!.el.remove();
    bands.forEach((band,index)=>{
      let row=this.rows[index];
      if(!row){
        const enabled=h('button',{type:'button',class:'toggle',role:'switch','aria-label':T('Включить полосу {0}',index+1)},h('span',{class:'toggle-knob'}));
        enabled.addEventListener('click',()=>this.change(this.bands.map((b,i)=>i===index?{...b,enabled:!b.enabled}:b)));
        const specifications: [keyof Pick<ParametricBand,'hz'|'gain'|'q'>,number,number,number,string][]=[
          ['hz',20,20000,1,T('Частота полосы {0}',index+1)],['gain',-12,12,0.5,T('Усиление полосы {0}',index+1)],['q',0.2,12,0.1,T('Ширина полосы {0}',index+1)],
        ];
        const inputs=specifications.map(([key,min,max,step,label])=>{
          const input=h('input',{type:'number',class:'input',min,max,step,'aria-label':label});
          input.addEventListener('change',()=>{
            const number=input.valueAsNumber;
            if(!Number.isFinite(number)){input.value=String(this.bands[index]![key]);return;}
            const value=Math.max(min,Math.min(max,number));input.value=String(value);
            this.change(this.bands.map((b,i)=>i===index?{...b,[key]:value}:b));
          });
          return input;
        });
        const remove=iconButton(I.close,T('Удалить полосу {0}',index+1));
        remove.addEventListener('click',()=>this.change(this.bands.filter((_,i)=>i!==index)));
        const el=h('div',{class:'peq-row'},enabled,...inputs,remove);this.body.append(el);
        row={el,enabled,inputs};this.rows.push(row);
      }
      row.enabled.classList.toggle('is-on',band.enabled);row.enabled.setAttribute('aria-checked',String(band.enabled));
      [band.hz,band.gain,band.q].forEach((value,i)=>{const input=row!.inputs[i]!;if(document.activeElement!==input)input.value=String(value);});
      row.el.classList.toggle('is-disabled',!band.enabled);
    });
  }
}

/** RBJ peaking response, same coefficients as the native audio chain. */
export function parametricResponse(bands: ParametricBand[], hz: number, rate=48000): number {
  const w=2*Math.PI*hz/rate;const c1=Math.cos(w),s1=-Math.sin(w),c2=Math.cos(2*w),s2=-Math.sin(2*w);
  let db=0;
  for(const band of bands.filter(b=>b.enabled)) {
    const a=10**(band.gain/40),w0=2*Math.PI*Math.min(band.hz,rate*0.45)/rate;
    const alpha=Math.sin(w0)/(2*band.q),a0=1+alpha/a;
    const b0=(1+alpha*a)/a0,b1=-2*Math.cos(w0)/a0,b2=(1-alpha*a)/a0,a1=b1,a2=(1-alpha/a)/a0;
    const nr=b0+b1*c1+b2*c2,ni=b1*s1+b2*s2,dr=1+a1*c1+a2*c2,di=a1*s1+a2*s2;
    db+=10*Math.log10((nr*nr+ni*ni)/(dr*dr+di*di));
  }
  return db;
}
