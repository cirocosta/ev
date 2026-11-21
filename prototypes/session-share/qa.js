/* Offline DOM-contract check for the standalone page. No real browser or network. */
const fs=require('node:fs'), vm=require('node:vm'), assert=require('node:assert/strict');
const {execFileSync}=require('node:child_process');
const html=fs.readFileSync('index.html','utf8');
const script=html.match(/<script>([\s\S]+)<\/script>/)[1];
const registry={};
const specs=JSON.parse(execFileSync('python',['-c',`
from pathlib import Path
import json, xml.etree.ElementTree as x
def spec(e): return [e.tag.split("}")[-1], e.attrib, e.text or "", [spec(v) for v in e]]
print(json.dumps([spec(x.fromstring(p.read_text())) for p in sorted(Path("screenshots").glob("*.svg"))]))
`]));
const ids=['tabs','stage','event','hint','toast','reset','dialog','dialog-title','dialog-copy','cancel','confirm'];
const env={location:{href:'file:///index.html',hash:''},listeners:{},timers:new Map(),clock:0};
function element(tag,attrs={},text='') {
 const e={tag,attrs:{...attrs},textContent:text,style:{},children:[],events:{},hidden:false,isConnected:true,
 append(n){n.parent=this;this.children.push(n);},
 addEventListener(k,f){this.events[k]=f;},
 setAttribute(k,v){this.attrs[k]=String(v);if(k.startsWith('data-'))this.dataset[k.slice(5)]=String(v);},
 getAttribute(k){return this.attrs[k]??null;},
 removeAttribute(k){delete this.attrs[k];},
 focus(){document.activeElement=this;},
 closest(sel){return matches(this,sel)?this:this.parent?.closest(sel)??null;},
 querySelectorAll(sel){const [head,...tail]=sel.split(' ');if(tail.length)return this.querySelectorAll(head).flatMap(n=>n.querySelectorAll(tail.join(' ')));return this.children.flatMap(n=>[...(matches(n,sel)?[n]:[]),...n.querySelectorAll(sel)]);},
 querySelector(sel){return this.querySelectorAll(sel)[0]??null;},
 showModal(){this.open=true;},
 close(){this.open=false;this.events.close?.();},
 dispatch(k,event){this.events[k]?.(event);},
 dataset:Object.fromEntries(Object.entries(attrs).filter(([k])=>k.startsWith('data-')).map(([k,v])=>[k.slice(5),v]))};
 return e;
}
function matches(e,sel){const m=sel.match(/^\[([^=\]]+)(?:="([^"]+)")?\]$/);return m?m[1] in e.attrs&&(m[2]===undefined||e.attrs[m[1]]===m[2]):e.tag===sel}
function node([t,a,x,k]){const n=element(t,a,x);k.forEach(c=>n.append(node(c)));return n}
for(const id of ids)registry[id]=element(id==='dialog'?'dialog':'div');
const document={getElementById:id=>registry[id],createElement:element,addEventListener:(k,f)=>env.listeners[k]=f,activeElement:null};
const loc=env.location, media={matches:false,addEventListener(){}};
const sceneKey=['host','join','live','recovery','iphone'];
Object.defineProperty(registry.stage,'innerHTML',{set(text){const at=sceneKey.findIndex(k=>get(`ART.${k}`)===text);assert.notEqual(at,-1);this.children.forEach(n=>n.isConnected=false);this.children=[];this.append(node(specs[at]));}});
const clipboard=[];
const ctx=vm.createContext({document,URL,location:loc,window:{addEventListener(){}},history:{replaceState(a,b,u){loc.href=u.href;loc.hash=u.hash}},
 navigator:{clipboard:{writeText:async s=>clipboard.push(s)}},matchMedia:()=>media,
 setTimeout(f,delay){const id=++env.clock;env.timers.set(id,{f,delay});return id;},clearTimeout(id){env.timers.delete(id);}});
function get(js){return vm.runInContext(js,ctx)}
const el=sel=>registry.stage.querySelector(sel);
const read=sel=>el(sel).querySelector('text').textContent;
const action=k=>el(`[data-action="${k}"]`);
function click(k){const e=action(k);assert(e,k);registry.stage.dispatch('click',{target:e});}
function key(k,target,shared=false){const e={key:k,target,preventDefault(){this.defaultPrevented=true}};if(shared)env.listeners.keydown(e);else registry.stage.dispatch('keydown',e);return e}
function tick(delay){for(const [id,t] of [...env.timers])if(t.delay===delay){env.timers.delete(id);t.f()}}
get(script);
async function run(){
 assert.equal(get('scene'),'host');assert.equal(read('[data-count]'),'2 watching');
 assert.equal(key('Enter',action('copy')).defaultPrevented,true);await Promise.resolve();
 assert.deepEqual(clipboard,['https://view.ev.example/s/7H4K2']);
 click('remove-sam');assert.equal(registry.dialog.open,true);registry.cancel.onclick();
 assert.equal(read('[data-count]'),'2 watching');
 click('remove-sam');registry.confirm.onclick();
 assert.equal(read('[data-count]'),'1 watching');assert.equal(el('[data-viewer="sam"]').style.display,'none');
 click('host-close');assert.equal(el('[data-host-modal]').style.display,'none');click('host-share');assert.equal(el('[data-host-modal]').style.display,'');
 get('route("join")');click('watch');assert.equal(get('scene'),'live');
 assert.equal(get('follow'),false);el('[data-scroll]').dispatch('wheel',{deltaY:28,preventDefault(){}});assert.equal(get('offset'),28);
 registry.event.onclick();assert.equal(get('fresh'),true);assert.equal(get('offset'),28);assert.equal(read('[data-event-id]'),'#0183');
 assert.equal(key('End',el('[data-scroll]'),true).defaultPrevented,true);assert.equal(get('follow'),true);assert.equal(get('offset'),128);
 el('[data-scroll]').dispatch('wheel',{deltaY:-46,preventDefault(){}});assert.equal(read('[data-follow-text]'),'1 new event');assert.equal(get('offset'),82);
 click('recovery');assert.equal(get('recovery'),'reconnect');assert.equal(el('[data-recovery="ended"]').getAttribute('aria-hidden'),'true');
 click('retry');tick(600);assert.equal(get('scene'),'live');assert.equal(get('offset'),82);
 click('recovery');tick(3000);tick(600);assert.equal(get('scene'),'live');assert.equal(get('offset'),82);
 media.matches=true;get('route("join")');click('iphone');assert.equal(el('svg').getAttribute('viewBox'),'88 109 431 767');click('mobile-app');
 assert.equal(get('phoneNative'),true);assert.equal(el('svg').getAttribute('viewBox'),'710 109 431 767');
 click('mobile-follow');assert.equal(read('[data-native-state]'),'Following live');assert.equal(get('follow'),false);
 click('mobile-back');assert.equal(get('phoneNative'),false);
 get('route("host")');click('end-confirm');registry.confirm.onclick();assert.equal(get('shared'),false);assert.equal(get('recovery'),'ended');
 assert.equal(el('[data-recovery="reconnect"]').getAttribute('aria-hidden'),'true');click('leave');assert.equal(read('[data-invite-status]'),'Ended');
 click('watch');assert.equal(get('scene'),'join');
 registry.reset.onclick();assert.equal(get('shared'),true);assert.equal(read('[data-count]'),'2 watching');
 console.log('Pass: copy, cancel/remove, close/reopen share, link join, independent wheel+fresh event, End to follow, manual/automatic resume, native handoff+independent Follow, revoke/leave, reset.');
}
run().catch(e=>{console.error(e);process.exitCode=1});
